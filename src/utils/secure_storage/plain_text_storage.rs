//! Maps to: CC `utils/secureStorage/plainTextStorage.ts`.

use super::{SecureStorageBackend, SecureStorageData, SecureStorageUpdate};
use std::path::PathBuf;

pub(crate) struct PlainTextStorage;

/// Maps to: CC `utils/secureStorage/plainTextStorage.ts:10-14` `getStoragePath`,
/// under the user-authorized
/// [`crate::constants::oauth::USE_CLAUDE_CODE_CREDENTIAL_STORES`]: CC's
/// `.credentials.json` only when the build reads Claude Code's stores,
/// `.cometix-credentials.json` otherwise.
pub(crate) fn get_storage_path() -> (PathBuf, PathBuf) {
    storage_path(crate::constants::oauth::USE_CLAUDE_CODE_CREDENTIAL_STORES)
}

fn storage_path(use_claude_code_stores: bool) -> (PathBuf, PathBuf) {
    let storage_dir = crate::utils::env_utils::get_claude_config_home_dir();
    let storage_path = storage_dir.join(storage_file_name(use_claude_code_stores));
    (storage_dir, storage_path)
}

/// The file name [`get_storage_path`] uses in this build. Tests that seed
/// stored credentials in a config home of their own join it.
#[cfg(test)]
pub(crate) fn get_storage_file_name() -> &'static str {
    storage_file_name(crate::constants::oauth::USE_CLAUDE_CODE_CREDENTIAL_STORES)
}

fn storage_file_name(use_claude_code_stores: bool) -> &'static str {
    if use_claude_code_stores {
        ".credentials.json"
    } else {
        ".cometix-credentials.json"
    }
}

impl SecureStorageBackend for PlainTextStorage {
    /// Maps to: CC `utils/secureStorage/plainTextStorage.ts:20` `name`.
    fn name(&self) -> &str {
        "plaintext"
    }

    /// Maps to: CC `utils/secureStorage/plainTextStorage.ts:21-32` `read`.
    fn read(&self) -> Option<SecureStorageData> {
        let (_, storage_path) = get_storage_path();
        crate::utils::auth::record_auth_io(crate::utils::auth::AuthIoOperation::TokenFileRead);
        crate::utils::fs_operations::get_fs_implementation()
            .read_file_sync(
                &storage_path,
                crate::utils::fs_operations::BufferEncoding::Utf8,
            )
            .map(|text| text.to_string_lossy())
            .ok()
            .and_then(|data| serde_json::from_str(&data).ok())
    }

    /// Maps to: CC `utils/secureStorage/plainTextStorage.ts:33-43`
    /// `readAsync`: the same file through the async `readFile`.
    fn read_async(&self) -> futures::future::BoxFuture<'_, Option<SecureStorageData>> {
        let (_, storage_path) = get_storage_path();
        crate::utils::auth::record_auth_io(crate::utils::auth::AuthIoOperation::TokenFileRead);
        let read = crate::utils::fs_operations::get_fs_implementation().read_file(
            &storage_path,
            crate::utils::fs_operations::BufferEncoding::Utf8,
        );
        Box::pin(async move {
            read.await
                .map(|text| text.to_string_lossy())
                .ok()
                .and_then(|data| serde_json::from_str(&data).ok())
        })
    }

    fn update(&self, data: &SecureStorageData) -> anyhow::Result<SecureStorageUpdate> {
        self.update_with(
            crate::constants::oauth::USE_CLAUDE_CODE_CREDENTIAL_STORES,
            data,
        )
    }

    fn delete(&self) -> anyhow::Result<bool> {
        self.delete_with(crate::constants::oauth::USE_CLAUDE_CODE_CREDENTIAL_STORES)
    }
}

impl PlainTextStorage {
    /// Maps to: CC `utils/secureStorage/plainTextStorage.ts:44-68` `update`,
    /// under the build's credential-store switch, an argument so both values
    /// can be tested.
    fn update_with(
        &self,
        use_claude_code_stores: bool,
        data: &SecureStorageData,
    ) -> anyhow::Result<SecureStorageUpdate> {
        let (storage_dir, storage_path) = storage_path(use_claude_code_stores);
        let serialized = match serde_json::to_string(data) {
            Ok(serialized) => serialized,
            Err(_) => return Ok(SecureStorageUpdate::default()),
        };
        // Deviation (user-authorized): Claude Code's plaintext store is
        // read-only.
        crate::constants::oauth::refuse_write_to_claude_code_credential_stores(
            use_claude_code_stores,
        )?;
        // Deviation (L2, user-authorized OAuth safety gate): CC writes the
        // prepared plaintext credential object here. Directory creation,
        // bytes, and permissions remain untouched while the sole switch is off.
        if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
            return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
        }
        #[cfg(test)]
        super::assert_in_store_section();
        let updated = (|| -> std::io::Result<()> {
            if let Err(error) =
                crate::utils::fs_operations::get_fs_implementation().mkdir_sync(&storage_dir, None)
            {
                if crate::utils::errors::io_errno_code(&error) != Some("EEXIST") {
                    return Err(error);
                }
            }
            std::fs::write(&storage_path, serialized)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&storage_path, std::fs::Permissions::from_mode(0o600))?;
            }
            Ok(())
        })()
        .is_ok();
        Ok(SecureStorageUpdate {
            success: updated,
            warning: updated.then(|| "Warning: Storing credentials in plaintext.".to_string()),
        })
    }

    /// Maps to: CC `utils/secureStorage/plainTextStorage.ts:70-84` `delete`,
    /// under the build's credential-store switch.
    fn delete_with(&self, use_claude_code_stores: bool) -> anyhow::Result<bool> {
        let (_, storage_path) = storage_path(use_claude_code_stores);
        // Deviation (user-authorized): Claude Code's plaintext store is
        // read-only.
        crate::constants::oauth::refuse_write_to_claude_code_credential_stores(
            use_claude_code_stores,
        )?;
        if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
            return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
        }
        #[cfg(test)]
        super::assert_in_store_section();
        match crate::utils::fs_operations::get_fs_implementation().unlink_sync(&storage_path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(_) => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC's `.credentials.json` only when the build reads Claude Code's
    /// stores; its own file in the same directory otherwise.
    #[test]
    fn the_plaintext_store_is_claude_codes_only_when_the_build_reads_it() {
        assert_eq!(storage_file_name(true), ".credentials.json");
        let config_home = crate::utils::env_utils::get_claude_config_home_dir();
        assert_eq!(
            get_storage_path(),
            (
                config_home.clone(),
                config_home.join(".cometix-credentials.json")
            )
        );
    }

    /// Reading Claude Code's store, a write and a delete are refused with the
    /// typed error before any effect: its file keeps its bytes, and a missing
    /// config directory is not created.
    #[test]
    fn claude_codes_plaintext_store_is_read_only() {
        use crate::constants::oauth::ClaudeCodeCredentialStoresReadOnly;
        use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!("cometix-cc-store-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let cc_file = root.join(".credentials.json");
        std::fs::write(&cc_file, b"{\"claudeAiOauth\":{}}").unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);

        let read_only = |error: anyhow::Error| error.is::<ClaudeCodeCredentialStoresReadOnly>();
        let data = serde_json::json!({"claudeAiOauth": {"accessToken": "x"}});
        let update = PlainTextStorage.update_with(true, &data).unwrap_err();
        assert!(read_only(update));
        assert!(read_only(PlainTextStorage.delete_with(true).unwrap_err()));
        assert_eq!(std::fs::read(&cc_file).unwrap(), b"{\"claudeAiOauth\":{}}");

        let missing = root.join("missing");
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &missing);
        PlainTextStorage
            .update_with(true, &serde_json::json!({}))
            .unwrap_err();
        assert!(!missing.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// CC `readAsync` (`plainTextStorage.ts:33-43`): the file's JSON, and
    /// `None` for a missing file or one that is not JSON.
    #[test]
    fn read_async_parses_the_file_or_gives_none() {
        use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root =
            std::env::temp_dir().join(format!("cometix-plain-read-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let read = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(PlainTextStorage.read_async())
        };
        assert_eq!(read(), None);
        let (_, path) = get_storage_path();
        std::fs::write(&path, b"not json").unwrap();
        assert_eq!(read(), None);
        std::fs::write(&path, b"{\"claudeAiOauth\":{\"accessToken\":\"a\"}}").unwrap();
        assert_eq!(
            read(),
            Some(serde_json::json!({"claudeAiOauth": {"accessToken": "a"}}))
        );
        assert_eq!(read(), PlainTextStorage.read());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `readAsync` reads through the async `readFile`, not the sync one.
    #[test]
    fn read_async_goes_through_the_async_read() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_restore, fs) = crate::utils::fs_operations::injection_tests::install_virtual_fs();
        let _ = futures::executor::block_on(PlainTextStorage.read_async());
        assert_eq!(*fs.calls.lock().unwrap(), ["read_file"]);
    }

    /// The harness seeds its mock identity (`justfile` `_prep`) under the
    /// file name this build reads, so tests run logged in.
    #[test]
    fn the_harness_mock_identity_is_under_the_builds_file_name() {
        let (_, path) = get_storage_path();
        assert!(path.exists(), "{}", path.display());
    }
}
