//! Maps to: CC `utils/secureStorage/macOsKeychainStorage.ts`.

use super::mac_os_keychain_helpers::{
    CREDENTIALS_SERVICE_SUFFIX, get_mac_os_keychain_storage_service_name, get_username,
};
use super::{SecureStorageBackend, SecureStorageData, SecureStorageUpdate};

pub(crate) struct MacOsKeychainStorage;

impl SecureStorageBackend for MacOsKeychainStorage {
    /// Maps to: CC `utils/secureStorage/macOsKeychainStorage.ts:27` `name`.
    fn name(&self) -> &str {
        "keychain"
    }

    /// Maps to: CC `utils/secureStorage/macOsKeychainStorage.ts:28-67` `read`.
    ///
    /// Rust-only (PORTING.md A7): CC's read is synchronous, so no write of
    /// the store starts and ends while it runs; here one on another thread
    /// can, and what the `security` call returned may predate it. Every
    /// write moves the cache to a new generation (`clearKeychainCache`, and
    /// the entry an update leaves), so the result is cached only when the
    /// generation is still the one this read started under — the check
    /// `readAsync`'s `.then` already makes (`:80-82`).
    fn read(&self) -> Option<SecureStorageData> {
        let (previous, generation) = {
            let state = super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (state.cache.clone(), state.generation)
        };
        if previous.cached_at.is_some_and(|cached_at| {
            cached_at.elapsed() < super::mac_os_keychain_helpers::KEYCHAIN_CACHE_TTL
        }) {
            return previous.data;
        }

        #[cfg(all(target_os = "macos", not(test)))]
        let parsed = (|| -> Option<SecureStorageData> {
            let username = get_username();
            let service_name =
                get_mac_os_keychain_storage_service_name(CREDENTIALS_SERVICE_SUFFIX).ok()?;
            crate::utils::auth::record_auth_io(
                crate::utils::auth::AuthIoOperation::KeychainSubprocess,
            );
            let mut security = std::process::Command::new("security");
            // CC `execSyncWithDefaults_DEPRECATED` passes `env: process.env`; the carrier is its counterpart.
            crate::utils::subprocess_env::apply_process_env_std(&mut security);
            let output = security
                .args([
                    "find-generic-password",
                    "-a",
                    &username,
                    "-w",
                    "-s",
                    &service_name,
                ])
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let value = String::from_utf8(output.stdout).ok()?;
            serde_json::from_str(value.trim()).ok()
        })();
        #[cfg(test)]
        let parsed: Option<SecureStorageData> = {
            crate::utils::auth::record_auth_io(
                crate::utils::auth::AuthIoOperation::KeychainSubprocess,
            );
            scripted_sync_read()
        };
        #[cfg(all(not(target_os = "macos"), not(test)))]
        let parsed: Option<SecureStorageData> = None;
        if parsed.is_none() && previous.data.is_some() {
            crate::utils::debug::log_for_debugging_with_level(
                "[keychain] read failed; serving stale cache",
                crate::utils::debug::DebugLogLevel::Warn,
            );
        }
        let data = parsed.or(previous.data);
        let mut state = super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.generation == generation {
            state.cache = super::mac_os_keychain_helpers::KeychainCacheRecord {
                data: data.clone(),
                cached_at: Some(std::time::Instant::now()),
            };
        }
        data
    }

    /// Maps to: CC `utils/secureStorage/macOsKeychainStorage.ts:67-96`
    /// `readAsync`: a fresh cache entry is returned; otherwise every caller
    /// joins one `security` subprocess, started now ([`start_read`]), whose
    /// result is cached unless the cache was invalidated meanwhile (a newer
    /// generation), and a failed read keeps serving the previous value.
    fn read_async(&self) -> futures::future::BoxFuture<'_, Option<SecureStorageData>> {
        let mut state = super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = state.cache.clone();
        if previous.cached_at.is_some_and(|cached_at| {
            cached_at.elapsed() < super::mac_os_keychain_helpers::KEYCHAIN_CACHE_TTL
        }) {
            return Box::pin(std::future::ready(previous.data));
        }
        let promise = match &state.read_in_flight {
            Some(in_flight) => in_flight.clone(),
            None => {
                // The subprocess starts now, as CC's `execFileNoThrow` does.
                crate::utils::auth::record_auth_io(
                    crate::utils::auth::AuthIoOperation::KeychainSubprocess,
                );
                let promise = start_read(previous, state.generation);
                state.read_in_flight = Some(promise.clone());
                promise
            }
        };
        drop(state);
        Box::pin(promise)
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

impl MacOsKeychainStorage {
    /// Maps to: CC `utils/secureStorage/macOsKeychainStorage.ts:97-157` `update`,
    /// under the build's credential-store switch, an argument so both values
    /// can be tested.
    fn update_with(
        &self,
        use_claude_code_stores: bool,
        data: &SecureStorageData,
    ) -> anyhow::Result<SecureStorageUpdate> {
        const SECURITY_STDIN_LINE_LIMIT: usize = 4096 - 64;
        let json_string = match serde_json::to_string(data) {
            Ok(value) => value,
            Err(_) => return Ok(SecureStorageUpdate::default()),
        };
        let username = get_username();
        // CC looks the service name up inside its `try` (`:101-104`): a
        // failure (an unapproved custom OAuth URL) is `{ success: false }`,
        // after the cache is cleared, below the refusals.
        let service_name_result =
            get_mac_os_keychain_storage_service_name(CREDENTIALS_SERVICE_SUFFIX);
        let service_name = service_name_result.as_deref().unwrap_or_default();
        let hex_value = json_string
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let quoted_username = username.replace('\\', "\\\\").replace('"', "\\\"");
        let quoted_service_name = service_name.replace('\\', "\\\\").replace('"', "\\\"");
        let command = format!(
            "add-generic-password -U -a \"{quoted_username}\" -s \"{quoted_service_name}\" -X \"{hex_value}\"\n"
        );

        // Deviation (user-authorized): Claude Code's keychain is read-only.
        crate::constants::oauth::refuse_write_to_claude_code_credential_stores(
            use_claude_code_stores,
        )?;
        // Deviation (L2, user-authorized OAuth safety gate): all source
        // serialization and key selection above remain live; reject immediately
        // before cache invalidation or the `security` process outlet.
        if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
            return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
        }
        #[cfg(test)]
        super::assert_in_store_section();
        super::mac_os_keychain_helpers::clear_keychain_cache();
        if service_name_result.is_err() {
            return Ok(SecureStorageUpdate::default());
        }

        #[cfg(all(target_os = "macos", not(test)))]
        let updated = if command.len() <= SECURITY_STDIN_LINE_LIMIT {
            let mut security = std::process::Command::new("security");
            // CC `execaSync('security', ...)` inherits process.env; the carrier is its counterpart.
            crate::utils::subprocess_env::apply_process_env_std(&mut security);
            let mut child = match security
                .arg("-i")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                Ok(child) => child,
                Err(_) => return Ok(SecureStorageUpdate::default()),
            };
            if let Some(stdin) = child.stdin.as_mut() {
                use std::io::Write;
                if stdin.write_all(command.as_bytes()).is_err() {
                    return Ok(SecureStorageUpdate::default());
                }
            }
            child.wait().map(|status| status.success()).unwrap_or(false)
        } else {
            let mut security = std::process::Command::new("security");
            // CC `execaSync('security', ...)` inherits process.env; the carrier is its counterpart.
            crate::utils::subprocess_env::apply_process_env_std(&mut security);
            security
                .args([
                    "add-generic-password",
                    "-U",
                    "-a",
                    &username,
                    "-s",
                    service_name,
                    "-X",
                    &hex_value,
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
        };
        #[cfg(test)]
        let updated = {
            let _ = (SECURITY_STDIN_LINE_LIMIT, command, hex_value);
            scripted_write()
        };
        #[cfg(all(not(target_os = "macos"), not(test)))]
        let updated = {
            let _ = (SECURITY_STDIN_LINE_LIMIT, command, hex_value);
            false
        };

        if updated {
            let mut state = super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Rust-only (PORTING.md A7): CC's update is synchronous, so the
            // invalidation above is the last state a read can see before
            // this entry. Here a read on another thread can start during the
            // write and get the keychain as it was before it; a new
            // generation keeps that result out of the cache, as the
            // invalidation keeps out a read started before the write.
            state.generation = state.generation.wrapping_add(1);
            state.read_in_flight = None;
            state.cache = super::mac_os_keychain_helpers::KeychainCacheRecord {
                data: Some(data.clone()),
                cached_at: Some(std::time::Instant::now()),
            };
        }
        Ok(SecureStorageUpdate {
            success: updated,
            warning: None,
        })
    }

    /// Maps to: CC `utils/secureStorage/macOsKeychainStorage.ts:159-177` `delete`,
    /// under the build's credential-store switch.
    fn delete_with(&self, use_claude_code_stores: bool) -> anyhow::Result<bool> {
        let username = get_username();
        // CC looks the service name up inside its `try` (`:164-166`): a
        // failure is `false`, after the cache is cleared, below the refusals.
        let service_name_result =
            get_mac_os_keychain_storage_service_name(CREDENTIALS_SERVICE_SUFFIX);
        // Deviation (user-authorized): Claude Code's keychain is read-only.
        crate::constants::oauth::refuse_write_to_claude_code_credential_stores(
            use_claude_code_stores,
        )?;
        if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
            return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
        }
        #[cfg(test)]
        super::assert_in_store_section();
        super::mac_os_keychain_helpers::clear_keychain_cache();
        let Ok(service_name) = service_name_result else {
            return Ok(false);
        };

        #[cfg(all(target_os = "macos", not(test)))]
        let deleted = {
            let mut security = std::process::Command::new("security");
            // CC `execSyncWithDefaults_DEPRECATED` passes `env: process.env`; the carrier is its counterpart.
            crate::utils::subprocess_env::apply_process_env_std(&mut security);
            security
                .args([
                    "delete-generic-password",
                    "-a",
                    &username,
                    "-s",
                    &service_name,
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
        };
        #[cfg(test)]
        let deleted = {
            let _ = (&username, &service_name);
            scripted_write()
        };
        #[cfg(all(not(target_os = "macos"), not(test)))]
        let deleted = {
            let _ = (&username, &service_name);
            false
        };

        // Rust-only (PORTING.md A7): as in `update_with`, a read that
        // started on another thread during the delete may hold what was
        // deleted; invalidating again leaves the cache as CC's delete does.
        super::mac_os_keychain_helpers::clear_keychain_cache();
        Ok(deleted)
    }
}

/// Starts the read `readInFlight` holds (`:76-95`). CC's promise starts the
/// subprocess during the call and its `.then` runs whether or not anyone
/// awaits it, so the read, the cache write and the clearing of
/// `readInFlight` run on a thread of their own, and an awaiter that is
/// dropped leaves nothing half done. Should the thread not start, the read
/// runs on its awaiters instead.
fn start_read(
    previous: super::mac_os_keychain_helpers::KeychainCacheRecord,
    generation: u64,
) -> super::mac_os_keychain_helpers::KeychainReadInFlight {
    use futures::FutureExt;
    let read = do_read_async();
    let (sender, receiver) = futures::channel::oneshot::channel();
    let payload = std::sync::Arc::new(std::sync::Mutex::new(Some((previous, read, sender))));
    let worker = std::sync::Arc::clone(&payload);
    let spawned = std::thread::Builder::new()
        .name("keychain-read-async".to_string())
        .spawn(move || {
            let taken = worker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            let Some((previous, read, sender)) = taken else {
                return;
            };
            let _unwind = ClearInFlightOnUnwind(generation);
            let next = futures::executor::block_on(finish_read(previous, generation, read));
            let _ = sender.send(next);
        });
    if spawned.is_err() {
        let taken = payload
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some((previous, read, _sender)) = taken {
            return finish_read(previous, generation, read).boxed().shared();
        }
    }
    receiver
        .map(|result| result.ok().flatten())
        .boxed()
        .shared()
}

/// A read that panics clears its `readInFlight`, so later reads do not
/// join a read that will never settle the cache; CC's rejected promise is
/// caught by its callers (`utils/auth.ts:1418-1421`).
struct ClearInFlightOnUnwind(u64);

impl Drop for ClearInFlightOnUnwind {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let mut state = super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.generation == self.0 {
                state.read_in_flight = None;
            }
        }
    }
}

/// The `.then` of `readAsync` (`:80-94`): unless the cache was invalidated
/// meanwhile, the result — or, when it failed, the previous value — is
/// cached and `readInFlight` cleared. The warning is logged after the cache
/// lock is released.
async fn finish_read(
    previous: super::mac_os_keychain_helpers::KeychainCacheRecord,
    generation: u64,
    read: futures::future::BoxFuture<'static, Option<SecureStorageData>>,
) -> Option<SecureStorageData> {
    let data = read.await;
    let (stale, next) = {
        let mut state = super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // If the cache was invalidated or updated while we were reading, our
        // subprocess result is stale — don't overwrite the newer entry.
        if generation != state.generation {
            return data;
        }
        let stale = data.is_none() && previous.data.is_some();
        let next = data.or(previous.data);
        state.cache = super::mac_os_keychain_helpers::KeychainCacheRecord {
            data: next.clone(),
            cached_at: Some(std::time::Instant::now()),
        };
        state.read_in_flight = None;
        (stale, next)
    };
    if stale {
        crate::utils::debug::log_for_debugging_with_level(
            "[keychain] readAsync failed; serving stale cache",
            crate::utils::debug::DebugLogLevel::Warn,
        );
    }
    next
}

/// The arguments of `doReadAsync`'s `security` call (`:184-186`).
fn read_args<'a>(username: &'a str, storage_service_name: &'a str) -> [&'a str; 6] {
    [
        "find-generic-password",
        "-a",
        username,
        "-w",
        "-s",
        storage_service_name,
    ]
}

/// `code === 0 && stdout`, then `jsonParse(stdout.trim())`, a parse failure
/// caught (`:189-194`).
#[cfg_attr(all(not(target_os = "macos"), not(test)), allow(dead_code))]
fn parse_read_output(code: i32, stdout: &str) -> Option<SecureStorageData> {
    if code != 0 || stdout.is_empty() {
        return None;
    }
    serde_json::from_str(stdout.trim()).ok()
}

/// Maps to: CC `utils/secureStorage/macOsKeychainStorage.ts:178-195`
/// `doReadAsync`: `security find-generic-password` through
/// `execFileNoThrow` (`useCwd: false`, `preserveOutputOnError: false`). As
/// a JS async function runs up to its first await during the call, the
/// service name is read and the process started now; the future only waits.
/// The process is compiled out of test builds, where the result is the
/// next [`script_keychain_read`], taken now.
fn do_read_async() -> futures::future::BoxFuture<'static, Option<SecureStorageData>> {
    let Ok(storage_service_name) =
        get_mac_os_keychain_storage_service_name(CREDENTIALS_SERVICE_SUFFIX)
    else {
        return Box::pin(std::future::ready(None));
    };
    let username = get_username();
    #[cfg(all(target_os = "macos", not(test)))]
    {
        let output = crate::utils::exec_file_no_throw::exec_file_no_throw_with_cwd_options(
            "security",
            &read_args(&username, &storage_service_name),
            crate::utils::exec_file_no_throw::ExecFileWithCwdOptions {
                preserve_output_on_error: false,
                ..Default::default()
            },
        );
        Box::pin(async move {
            let output = output.await;
            parse_read_output(output.code, &output.stdout)
        })
    }
    #[cfg(test)]
    {
        let _ = read_args(&username, &storage_service_name);
        scripted_read()
    }
    #[cfg(all(not(target_os = "macos"), not(test)))]
    {
        let _ = read_args(&username, &storage_service_name);
        Box::pin(std::future::ready(None))
    }
}

/// What a test makes the next keychain read give.
#[cfg(test)]
pub(crate) enum ScriptedRead {
    Ready(Option<SecureStorageData>),
    /// The read waits for the value sent on the paired sender.
    Pending(futures::channel::oneshot::Receiver<Option<SecureStorageData>>),
    Panic,
}

#[cfg(test)]
static SCRIPTED_READS: std::sync::Mutex<std::collections::VecDeque<ScriptedRead>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

/// Queues the result of the next keychain read; an unscripted read fails.
#[cfg(test)]
pub(crate) fn script_keychain_read(read: ScriptedRead) {
    SCRIPTED_READS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push_back(read);
}

/// A sync read's `security` call in a test build: `read` runs while the call
/// is under way and gives its result.
#[cfg(test)]
type ScriptedSyncRead = Box<dyn FnOnce() -> Option<SecureStorageData> + Send>;

#[cfg(test)]
static SCRIPTED_SYNC_READ: std::sync::Mutex<Option<ScriptedSyncRead>> = std::sync::Mutex::new(None);

/// Scripts the next sync keychain read; an unscripted one fails.
#[cfg(test)]
pub(crate) fn script_keychain_sync_read(
    read: impl FnOnce() -> Option<SecureStorageData> + Send + 'static,
) {
    *SCRIPTED_SYNC_READ
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(read));
}

#[cfg(test)]
fn scripted_sync_read() -> Option<SecureStorageData> {
    let read = SCRIPTED_SYNC_READ
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    read.and_then(|read| read())
}

/// A keychain write's `security` call (an add or a delete) in a test build:
/// `write` runs while the call is under way and says whether it succeeded.
#[cfg(test)]
type ScriptedWrite = Box<dyn FnOnce() -> bool + Send>;

#[cfg(test)]
static SCRIPTED_WRITES: std::sync::Mutex<std::collections::VecDeque<ScriptedWrite>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

/// Queues the next keychain write; an unscripted one fails.
#[cfg(test)]
pub(crate) fn script_keychain_write(write: impl FnOnce() -> bool + Send + 'static) {
    SCRIPTED_WRITES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push_back(Box::new(write));
}

#[cfg(test)]
fn scripted_write() -> bool {
    let write = SCRIPTED_WRITES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pop_front();
    write.is_some_and(|write| write())
}

#[cfg(test)]
fn scripted_read() -> futures::future::BoxFuture<'static, Option<SecureStorageData>> {
    let next = SCRIPTED_READS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pop_front();
    Box::pin(async move {
        match next {
            None => None,
            Some(ScriptedRead::Ready(data)) => data,
            Some(ScriptedRead::Pending(receiver)) => receiver.await.ok().flatten(),
            Some(ScriptedRead::Panic) => panic!("scripted keychain read panic"),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::TEST_ENV_LOCK;

    /// The justfile's keychain fence: `security` resolves to its stand-in
    /// first on PATH, so nothing a test runs can reach the host's keychain.
    /// Resolved only — nothing is run.
    #[test]
    fn security_resolves_to_the_test_fence() {
        let path = crate::utils::process_env::var("PATH").unwrap_or_default();
        let found = std::env::split_paths(&path)
            .map(|dir| dir.join("security"))
            .find(|candidate| candidate.is_file())
            .expect("a `security` on PATH");
        let content = std::fs::read_to_string(&found).unwrap_or_default();
        assert!(
            content.contains("cometix test fence"),
            "`security` resolves to {} — run the tests through `just`",
            found.display()
        );
    }

    #[test]
    fn keychain_read_serves_stale_cache_when_refresh_fails_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sentinel = serde_json::json!({"claudeAiOauth": {"accessToken": "stale"}});
        super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cache = super::super::mac_os_keychain_helpers::KeychainCacheRecord {
            data: Some(sentinel.clone()),
            cached_at: Some(
                std::time::Instant::now()
                    - super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_TTL
                    - std::time::Duration::from_secs(1),
            ),
        };

        assert_eq!(MacOsKeychainStorage.read(), Some(sentinel));
        assert!(
            super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .cache
                .cached_at
                .is_some_and(|cached_at| {
                    cached_at.elapsed() < super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_TTL
                })
        );
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
    }

    #[test]
    fn keychain_update_and_delete_are_default_closed_before_cache_mutation() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sentinel = serde_json::json!({"sentinel": true});
        super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cache = super::super::mac_os_keychain_helpers::KeychainCacheRecord {
            data: Some(sentinel.clone()),
            cached_at: Some(std::time::Instant::now()),
        };
        let storage = MacOsKeychainStorage;
        let update_error = storage
            .update(&serde_json::json!({"claudeAiOauth": {"accessToken": "new"}}))
            .expect_err("keychain update must be default-closed");
        assert!(
            update_error
                .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>()
                .is_some()
        );
        assert_eq!(
            super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .cache
                .data,
            Some(sentinel.clone())
        );
        storage
            .delete()
            .expect_err("keychain delete must be default-closed");
        assert_eq!(
            super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .cache
                .data,
            Some(sentinel)
        );
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
    }

    /// Reading Claude Code's keychain, a write and a delete are refused with
    /// the read-only error before the cache is invalidated.
    #[test]
    fn claude_codes_keychain_is_read_only() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        use crate::constants::oauth::ClaudeCodeCredentialStoresReadOnly;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sentinel = serde_json::json!({"sentinel": true});
        let cached = super::super::mac_os_keychain_helpers::KeychainCacheRecord {
            data: Some(sentinel.clone()),
            cached_at: Some(std::time::Instant::now()),
        };
        let cache = || {
            super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .cache
                .clone()
        };
        super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cache = cached.clone();

        let read_only = |error: anyhow::Error| error.is::<ClaudeCodeCredentialStoresReadOnly>();
        let data = serde_json::json!({"claudeAiOauth": {"accessToken": "x"}});
        let update = MacOsKeychainStorage.update_with(true, &data).unwrap_err();
        assert!(read_only(update));
        let delete = MacOsKeychainStorage.delete_with(true).unwrap_err();
        assert!(read_only(delete));
        assert_eq!(cache().data, cached.data);
        assert_eq!(cache().cached_at, cached.cached_at);

        // A service name that cannot be built (an unapproved custom OAuth
        // URL) is CC's caught failure, which comes after the refusals.
        let _custom = crate::utils::test_env::EnvVarGuard::set(
            "CLAUDE_CODE_CUSTOM_OAUTH_URL",
            "https://evil.example",
        );
        assert!(read_only(
            MacOsKeychainStorage.update_with(true, &data).unwrap_err()
        ));
        assert!(read_only(
            MacOsKeychainStorage.delete_with(true).unwrap_err()
        ));
        let gate = |error: anyhow::Error| {
            error.is::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>()
        };
        assert!(gate(
            MacOsKeychainStorage.update_with(false, &data).unwrap_err()
        ));
        assert!(gate(MacOsKeychainStorage.delete_with(false).unwrap_err()));
        assert_eq!(cache().data, cached.data);
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn seed_cache(data: Option<SecureStorageData>, age: std::time::Duration) {
        let mut state = super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.cache = super::super::mac_os_keychain_helpers::KeychainCacheRecord {
            data,
            cached_at: Some(std::time::Instant::now() - age),
        };
    }

    fn cache_state() -> super::super::mac_os_keychain_helpers::KeychainCacheRecord {
        super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cache
            .clone()
    }

    fn subprocesses() -> usize {
        crate::utils::auth::auth_io_probe_snapshot().keychain_subprocesses
    }

    /// CC `readAsync` (`macOsKeychainStorage.ts:67-72`): a fresh cache entry
    /// is returned with no subprocess.
    #[test]
    fn read_async_returns_a_fresh_cache_entry() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::utils::auth::reset_auth_io_probe();
        let cached = serde_json::json!({"claudeAiOauth": {"accessToken": "cached"}});
        seed_cache(Some(cached.clone()), std::time::Duration::ZERO);
        assert_eq!(block_on(MacOsKeychainStorage.read_async()), Some(cached));
        assert_eq!(subprocesses(), 0);
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
    }

    /// An expired entry is read again; a failed read (every read fails in a
    /// test build) keeps serving the previous value, cached afresh.
    #[test]
    fn read_async_serves_the_previous_value_when_the_read_fails() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::utils::auth::reset_auth_io_probe();
        let stale = serde_json::json!({"claudeAiOauth": {"accessToken": "stale"}});
        seed_cache(
            Some(stale.clone()),
            super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_TTL
                + std::time::Duration::from_secs(1),
        );
        assert_eq!(
            block_on(MacOsKeychainStorage.read_async()),
            Some(stale.clone())
        );
        assert_eq!(subprocesses(), 1);
        let cached = cache_state();
        assert_eq!(cached.data, Some(stale));
        assert!(cached.cached_at.is_some_and(|at| {
            at.elapsed() < super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_TTL
        }));
        assert!(
            super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
                .lock()
                .unwrap()
                .read_in_flight
                .is_none()
        );
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
    }

    fn expired() -> std::time::Duration {
        super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_TTL
            + std::time::Duration::from_secs(1)
    }

    fn in_flight() -> bool {
        super::super::mac_os_keychain_helpers::KEYCHAIN_CACHE_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .read_in_flight
            .is_some()
    }

    /// A read held open until the returned sender sends its result.
    fn pending_read() -> futures::channel::oneshot::Sender<Option<SecureStorageData>> {
        let (sender, receiver) = futures::channel::oneshot::channel();
        script_keychain_read(ScriptedRead::Pending(receiver));
        sender
    }

    /// A successful read replaces the previous value and is cached.
    #[test]
    fn a_successful_read_is_returned_and_cached() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let old = serde_json::json!({"claudeAiOauth": {"accessToken": "old"}});
        let new = serde_json::json!({"claudeAiOauth": {"accessToken": "new"}});
        seed_cache(Some(old), expired());
        script_keychain_read(ScriptedRead::Ready(Some(new.clone())));
        assert_eq!(
            block_on(MacOsKeychainStorage.read_async()),
            Some(new.clone())
        );
        assert_eq!(cache_state().data, Some(new));
        assert!(!in_flight());
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
    }

    /// A caller arriving while a read is pending joins it: one subprocess,
    /// one result for both.
    #[test]
    fn a_read_pending_is_joined_by_later_callers() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::utils::auth::reset_auth_io_probe();
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
        let release = pending_read();
        let first = MacOsKeychainStorage.read_async();
        let second = MacOsKeychainStorage.read_async();
        assert_eq!(subprocesses(), 1);
        let value = serde_json::json!({"claudeAiOauth": {"accessToken": "v"}});
        release.send(Some(value.clone())).unwrap();
        let (first, second) = block_on(futures::future::join(first, second));
        assert_eq!((first, second), (Some(value.clone()), Some(value)));
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
    }

    /// A read the cache was invalidated during returns its own result and
    /// leaves the newer state alone — the cache written since and the newer
    /// read in flight — and the newer read did not join it.
    #[test]
    fn a_read_overtaken_by_an_invalidation_leaves_the_newer_state_alone() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::utils::auth::reset_auth_io_probe();
        seed_cache(None, expired());
        let release_overtaken = pending_read();
        let overtaken = MacOsKeychainStorage.read_async();
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
        let since = serde_json::json!({"written": "since"});
        seed_cache(Some(since.clone()), expired());
        let release_newer = pending_read();
        let newer = MacOsKeychainStorage.read_async();
        assert_eq!(subprocesses(), 2);

        let old = serde_json::json!({"read": "overtaken"});
        release_overtaken.send(Some(old.clone())).unwrap();
        assert_eq!(block_on(overtaken), Some(old));
        assert_eq!(cache_state().data, Some(since));
        assert!(in_flight());

        let fresh = serde_json::json!({"read": "newer"});
        release_newer.send(Some(fresh.clone())).unwrap();
        assert_eq!(block_on(newer), Some(fresh.clone()));
        assert_eq!(cache_state().data, Some(fresh));
        assert!(!in_flight());
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
    }

    /// The L2 gate open while it lives, for a test whose keychain writes are
    /// scripted.
    struct OpenGate;

    impl OpenGate {
        fn open() -> Self {
            crate::constants::oauth::set_oauth_credential_side_effects_for_test(true);
            Self
        }
    }

    impl Drop for OpenGate {
        fn drop(&mut self) {
            crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        }
    }

    type StartedRead = std::sync::Arc<
        std::sync::Mutex<Option<futures::future::BoxFuture<'static, Option<SecureStorageData>>>>,
    >;

    /// Scripts the next keychain write to start an async read while it runs
    /// (another thread's, which CC's synchronous write leaves no room for)
    /// and succeed; the read is held open until the returned sender sends.
    fn read_during_next_write() -> (
        StartedRead,
        futures::channel::oneshot::Sender<Option<SecureStorageData>>,
    ) {
        let release = pending_read();
        let started = StartedRead::default();
        let during = std::sync::Arc::clone(&started);
        script_keychain_write(move || {
            *during.lock().unwrap() = Some(MacOsKeychainStorage.read_async());
            true
        });
        (started, release)
    }

    /// A read started while an update writes (PORTING.md A7) returns what
    /// it read, and the cache keeps the update's entry.
    #[test]
    fn a_read_started_during_an_update_leaves_its_entry_alone() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gate = OpenGate::open();
        seed_cache(None, expired());
        let old = serde_json::json!({"claudeAiOauth": {"accessToken": "old"}});
        let new = serde_json::json!({"claudeAiOauth": {"accessToken": "new"}});
        let (started, release) = read_during_next_write();

        let section = super::super::enter_store_section();
        assert!(
            MacOsKeychainStorage
                .update_with(false, &new)
                .unwrap()
                .success
        );
        drop(section);
        assert_eq!(cache_state().data, Some(new.clone()));

        release.send(Some(old.clone())).unwrap();
        let read = started.lock().unwrap().take().unwrap();
        assert_eq!(block_on(read), Some(old));
        assert_eq!(cache_state().data, Some(new));
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
    }

    /// A sync read an update overtook (PORTING.md A7) returns what it read
    /// and leaves the update's entry in the cache.
    #[test]
    fn a_sync_read_overtaken_by_an_update_leaves_its_entry_alone() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gate = OpenGate::open();
        seed_cache(None, expired());
        let old = serde_json::json!({"claudeAiOauth": {"accessToken": "old"}});
        let new = serde_json::json!({"claudeAiOauth": {"accessToken": "new"}});
        script_keychain_write(|| true);
        let (read, written) = (old.clone(), new.clone());
        script_keychain_sync_read(move || {
            let _section = super::super::enter_store_section();
            assert!(
                MacOsKeychainStorage
                    .update_with(false, &written)
                    .unwrap()
                    .success
            );
            Some(read)
        });

        assert_eq!(MacOsKeychainStorage.read(), Some(old));
        assert_eq!(cache_state().data, Some(new));
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
    }

    /// A read started while a delete runs (PORTING.md A7) returns what it
    /// read, and the cache is left invalidated, as CC's delete leaves it.
    #[test]
    fn a_read_started_during_a_delete_leaves_the_cache_invalidated() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gate = OpenGate::open();
        let old = serde_json::json!({"claudeAiOauth": {"accessToken": "old"}});
        seed_cache(Some(old.clone()), std::time::Duration::ZERO);
        let (started, release) = read_during_next_write();

        let section = super::super::enter_store_section();
        assert!(MacOsKeychainStorage.delete_with(false).unwrap());
        drop(section);

        release.send(Some(old.clone())).unwrap();
        let read = started.lock().unwrap().take().unwrap();
        assert_eq!(block_on(read), Some(old));
        let cached = cache_state();
        assert_eq!((cached.data, cached.cached_at), (None, None));
        assert!(!in_flight());
    }

    /// A read whose awaiter is dropped still settles: the cache is written
    /// and the in-flight read cleared, as CC's promise settles on its own.
    #[test]
    fn a_read_settles_when_its_awaiter_is_dropped() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
        let release = pending_read();
        drop(MacOsKeychainStorage.read_async());
        let value = serde_json::json!({"claudeAiOauth": {"accessToken": "v"}});
        release.send(Some(value.clone())).unwrap();
        while in_flight() {
            std::thread::yield_now();
        }
        assert_eq!(cache_state().data, Some(value));
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
    }

    /// A read that panics clears its in-flight entry and gives `None`.
    #[test]
    fn a_panicking_read_clears_its_in_flight_entry() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
        script_keychain_read(ScriptedRead::Panic);
        assert_eq!(block_on(MacOsKeychainStorage.read_async()), None);
        assert!(!in_flight());
        super::super::mac_os_keychain_helpers::clear_keychain_cache();
    }

    /// `doReadAsync`'s arguments and its reading of the output
    /// (`macOsKeychainStorage.ts:184-194`).
    #[test]
    fn the_read_command_and_its_output_match_official() {
        assert_eq!(
            read_args("me", "Cometix Code-credentials"),
            [
                "find-generic-password",
                "-a",
                "me",
                "-w",
                "-s",
                "Cometix Code-credentials"
            ]
        );
        assert_eq!(
            parse_read_output(0, " {\"a\":1}\n"),
            Some(serde_json::json!({"a": 1}))
        );
        assert_eq!(parse_read_output(0, ""), None);
        assert_eq!(parse_read_output(44, "{\"a\":1}"), None);
        assert_eq!(parse_read_output(0, "not json"), None);
    }
}
