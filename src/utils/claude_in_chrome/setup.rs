//! Maps to: CC `utils/claudeInChrome/setup.ts`.
//!
//! Ported: `shouldEnableClaudeInChrome`, the native host install
//! (`getNativeMessagingHostsDirs`, `installChromeNativeHostManifest`,
//! `registerWindowsNativeHosts`, `createWrapperScript`) and
//! `isChromeExtensionInstalled`. `setupClaudeInChrome` (the MCP server, tools
//! and system prompt, and the install's caller),
//! `shouldAutoEnableClaudeInChrome` and
//! `isChromeExtensionInstalled_CACHED_MAY_BE_STALE` are not, so nothing
//! installs the native host yet. Paths that leave the process (the manifest's
//! `path`, the registry value) are joined as Node's `path.join` joins them.
//!
//! @cometix offset: the native host is registered as
//! `dev.cometix.cometix_code_browser_extension` where CC registers
//! `com.anthropic.claude_code_browser_extension`, so this port's manifest is
//! a file of its own. The manifest's description, the wrapper script's text
//! and its path under the config home stay CC's; while the config home is
//! CC's `~/.claude`, both write the same wrapper script, the one CC's
//! manifest also points at.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use crate::bootstrap::state::get_is_non_interactive_session;
use crate::utils::build_profile::{InternalCapability, has_internal_capability};
use crate::utils::config::load_global_config;
use crate::utils::debug::log_for_debugging;
use crate::utils::env_utils::{get_claude_config_home_dir, is_env_defined_falsy, is_env_truthy};
use crate::utils::fs_operations::native::{join_path, join_paths};
use crate::utils::fs_operations::native_fs_error;
use crate::utils::node_os::homedir;
use crate::utils::platform::{Platform, get_platform};
use crate::utils::process_env::{self, JsTruthy};
use crate::utils::process_runtime::run_to_end;
use crate::utils::slow_operations::json_stringify;

use super::common::{
    WindowsRegistryKey, get_all_browser_data_paths, get_all_native_messaging_hosts_dirs,
    get_all_windows_registry_keys, open_in_chrome,
};
use super::setup_portable::is_chrome_extension_installed_portable;

/// Maps to: CC `setup.ts:34` `CHROME_EXTENSION_RECONNECT_URL`.
const CHROME_EXTENSION_RECONNECT_URL: &str = "https://clau.de/chrome/reconnect";

/// Maps to: CC `setup.ts:36` `NATIVE_HOST_IDENTIFIER`.
///
/// @cometix offset: this port's own host name (module docs).
const NATIVE_HOST_IDENTIFIER: &str = "dev.cometix.cometix_code_browser_extension";
/// Maps to: CC `setup.ts:37` `NATIVE_HOST_MANIFEST_NAME`.
static NATIVE_HOST_MANIFEST_NAME: LazyLock<String> =
    LazyLock::new(|| format!("{NATIVE_HOST_IDENTIFIER}.json"));

/// Maps to: CC `setup.ts:39-68` `shouldEnableClaudeInChrome(chromeFlag?)`:
/// off by default in a non-interactive session unless the flag is `true`;
/// then the flag, `CLAUDE_CODE_ENABLE_CFC`, and the global config's
/// `claudeInChromeDefaultEnabled`.
pub fn should_enable_claude_in_chrome(chrome_flag: Option<bool>) -> bool {
    if get_is_non_interactive_session() && chrome_flag != Some(true) {
        return false;
    }

    if let Some(chrome_flag) = chrome_flag {
        return chrome_flag;
    }

    let enable_cfc = process_env::var("CLAUDE_CODE_ENABLE_CFC");
    if is_env_truthy(enable_cfc.as_deref()) {
        return true;
    }
    if is_env_defined_falsy(enable_cfc.as_deref()) {
        return false;
    }

    let config = load_global_config();
    if let Some(default_enabled) = config.claude_in_chrome_default_enabled {
        return default_enabled;
    }

    false
}

/// Maps to: CC `setup.ts:177-189` `getNativeMessagingHostsDirs`: where the
/// native host manifest is installed — every browser's native messaging
/// hosts directory on macOS and Linux, one directory on Windows, where the
/// registry points each browser at it.
fn get_native_messaging_hosts_dirs() -> Vec<PathBuf> {
    let platform = get_platform();

    if platform == Platform::Windows {
        // Windows uses a single location with registry entries pointing to it
        let home = homedir();
        let app_data = process_env::var("APPDATA").truthy().map_or_else(
            || join_paths(&[&home, Path::new("AppData"), Path::new("Local")]),
            PathBuf::from,
        );
        return vec![join_paths(&[
            &app_data,
            Path::new("Claude Code"),
            Path::new("ChromeNativeHost"),
        ])];
    }

    // macOS and Linux: return all browser native messaging directories
    get_all_native_messaging_hosts_dirs()
        .into_iter()
        .map(|browser_path| browser_path.path)
        .collect()
}

/// Maps to: CC `setup.ts:191-266` `installChromeNativeHostManifest`: writes
/// the manifest that points Chrome at `manifest_binary_path` into every
/// hosts directory whose copy differs (a directory that cannot be written is
/// logged and skipped), registers it on Windows, and when a copy was written
/// and the extension is installed, opens the reconnect page so the extension
/// restarts its host. The extension check, the browser launch and the
/// registry writes run on after this returns, as CC's `void`s do; the first
/// two ride the process runtime, so a caller without one published loses
/// them.
pub async fn install_chrome_native_host_manifest(
    manifest_binary_path: &Path,
) -> std::io::Result<()> {
    let manifest_dirs = get_native_messaging_hosts_dirs();
    if manifest_dirs.is_empty() {
        return Err(std::io::Error::other(
            "Claude in Chrome Native Host not supported on this platform",
        ));
    }

    let mut allowed_origins = vec![
        "chrome-extension://fcoeoabgfenejglbffodgkkbkcdhcgfn/", // PROD_EXTENSION_ID
    ];
    // `USER_TYPE === 'ant'` is the build's internal capability.
    if has_internal_capability(InternalCapability::Tools) {
        allowed_origins.extend([
            "chrome-extension://dihbgbndebgnbjfmelmegjepbnkhlgni/", // DEV_EXTENSION_ID
            "chrome-extension://dngcpimnedloihjnnfngkgjoidhnaolf/", // ANT_EXTENSION_ID
        ]);
    }
    let manifest = serde_json::json!({
        "name": NATIVE_HOST_IDENTIFIER,
        "description": "Claude Code Browser Extension Native Host",
        "path": manifest_binary_path.to_string_lossy(),
        "type": "stdio",
        "allowed_origins": allowed_origins,
    });

    let manifest_content = json_stringify(&manifest, 2);
    let mut any_manifest_updated = false;

    // Install manifest to all browser directories
    for manifest_dir in &manifest_dirs {
        let manifest_path = join_path(manifest_dir, Path::new(&*NATIVE_HOST_MANIFEST_NAME));

        // Check if content matches to avoid unnecessary writes
        let existing_content = tokio::fs::read(&manifest_path)
            .await
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
        if existing_content.as_deref() == Some(manifest_content.as_str()) {
            continue;
        }

        let written = async {
            tokio::fs::create_dir_all(manifest_dir)
                .await
                .map_err(|error| native_fs_error(error, "mkdir", manifest_dir, None))?;
            tokio::fs::write(&manifest_path, &manifest_content)
                .await
                .map_err(|error| native_fs_error(error, "open", &manifest_path, None))
        };
        match written.await {
            Ok(()) => {
                log_for_debugging(&format!(
                    "[Claude in Chrome] Installed native host manifest at: {}",
                    manifest_path.display()
                ));
                any_manifest_updated = true;
            }
            Err(error) => {
                // Log but don't fail - the browser might not be installed
                log_for_debugging(&format!(
                    "[Claude in Chrome] Failed to install manifest at {}: Error: {error}",
                    manifest_path.display()
                ));
            }
        }
    }

    // Windows requires registry entries pointing to the manifest for each browser
    if get_platform() == Platform::Windows {
        let manifest_path = join_path(&manifest_dirs[0], Path::new(&*NATIVE_HOST_MANIFEST_NAME));
        register_windows_native_hosts(&manifest_path);
    }

    // Restart the native host if we have rewritten any manifest
    if any_manifest_updated {
        let is_installed = is_chrome_extension_installed();
        drop(run_to_end(async move {
            // A failed check leaves CC's `.then` unrun.
            let snapshot = crate::utils::process_runtime::AsyncContextSnapshot::capture();
            let checked = tokio::task::spawn_blocking(move || snapshot.sync_scope(is_installed));
            let Ok(Ok(is_installed)) = checked.await else {
                return;
            };
            if is_installed {
                log_for_debugging(
                    "[Claude in Chrome] First-time install detected, opening reconnect page in browser",
                );
                let _ = open_in_chrome(CHROME_EXTENSION_RECONNECT_URL).await;
            } else {
                log_for_debugging(
                    "[Claude in Chrome] First-time install detected, but extension not installed, skipping reconnect",
                );
            }
        }));
    }

    Ok(())
}

/// Maps to: CC `setup.ts:271-299` `registerWindowsNativeHosts`: points each
/// browser's native messaging key at the manifest with `reg add`. Each write
/// starts at once (CC `execFileNoThrowWithCwd` with its defaults: stdin a
/// pipe, a 10-minute timeout, the process's cwd) and is logged when it ends,
/// on the process runtime (without one the log is skipped, not the write).
/// Test builds never write the registry.
fn register_windows_native_hosts(manifest_path: &Path) {
    let registry_keys = get_all_windows_registry_keys();
    let manifest_path = manifest_path.to_string_lossy();

    for WindowsRegistryKey { browser, key } in registry_keys {
        let full_key = format!(r"{key}\{NATIVE_HOST_IDENTIFIER}");
        if cfg!(test) {
            continue;
        }
        // Use reg.exe to add the registry entry
        // https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging
        let registered = crate::utils::exec_file_no_throw::exec_file_no_throw_with_cwd_options(
            "reg",
            &[
                "add",
                &full_key,
                "/ve", // Set the default (unnamed) value
                "/t",
                "REG_SZ",
                "/d",
                &manifest_path,
                "/f", // Force overwrite without prompt
            ],
            crate::utils::exec_file_no_throw::ExecFileWithCwdOptions::default(),
        );
        drop(run_to_end(async move {
            let result = registered.await;
            if result.code == 0 {
                log_for_debugging(&format!(
                    "[Claude in Chrome] Registered native host for {} in Windows registry: {full_key}",
                    browser.as_str()
                ));
            } else {
                log_for_debugging(&format!(
                    "[Claude in Chrome] Failed to register native host for {} in Windows registry: {}",
                    browser.as_str(),
                    result.stderr
                ));
            }
        }));
    }
}

/// Maps to: CC `setup.ts:308-346` `createWrapperScript`: writes
/// `<config home>/chrome/chrome-native-host` (Windows: `.bat`), a script that
/// runs `command`, unless it already holds exactly that, and returns its
/// path. Chrome's manifest `path` cannot carry arguments, so the manifest
/// points here. Private in CC; public here until its caller in this file,
/// `setupClaudeInChrome`, is ported.
pub async fn create_wrapper_script(command: &str) -> std::io::Result<PathBuf> {
    let platform = get_platform();
    let chrome_dir = join_path(&get_claude_config_home_dir(), Path::new("chrome"));
    let wrapper_path = if platform == Platform::Windows {
        join_path(&chrome_dir, Path::new("chrome-native-host.bat"))
    } else {
        join_path(&chrome_dir, Path::new("chrome-native-host"))
    };

    let script_content = if platform == Platform::Windows {
        format!(
            "@echo off\nREM Chrome native host wrapper script\nREM Generated by Claude Code - do not edit manually\n{command}\n"
        )
    } else {
        format!(
            "#!/bin/sh\n# Chrome native host wrapper script\n# Generated by Claude Code - do not edit manually\nexec {command}\n"
        )
    };

    // Check if content matches to avoid unnecessary writes
    let existing_content = tokio::fs::read(&wrapper_path)
        .await
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    if existing_content.as_deref() == Some(script_content.as_str()) {
        return Ok(wrapper_path);
    }

    tokio::fs::create_dir_all(&chrome_dir)
        .await
        .map_err(|error| native_fs_error(error, "mkdir", &chrome_dir, None))?;
    tokio::fs::write(&wrapper_path, &script_content)
        .await
        .map_err(|error| native_fs_error(error, "open", &wrapper_path, None))?;

    if platform != Platform::Windows {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            tokio::fs::set_permissions(&wrapper_path, std::fs::Permissions::from_mode(0o755))
                .await
                .map_err(|error| native_fs_error(error, "chmod", &wrapper_path, None))?;
        }
    }

    log_for_debugging(&format!(
        "[Claude in Chrome] Created Chrome native host wrapper script: {}",
        wrapper_path.display()
    ));
    Ok(wrapper_path)
}

/// Maps to: CC `setup.ts:391-400` `isChromeExtensionInstalled`. As the async
/// function runs up to its first `await` when called, the browser paths
/// (`homedir()`, `getPlatform()`) and the unsupported-platform log happen
/// here; the returned probe does the directory reads (synchronous, see
/// `detect_extension_installation_portable`), which a caller on the render
/// path runs off the render thread.
pub fn is_chrome_extension_installed() -> impl FnOnce() -> std::io::Result<bool> + Send + 'static {
    let browser_paths = get_all_browser_data_paths();
    let unsupported = browser_paths.is_empty();
    if unsupported {
        log_for_debugging(&format!(
            "[Claude in Chrome] Unsupported platform for extension detection: {}",
            get_platform().as_str()
        ));
    }
    move || {
        if unsupported {
            return Ok(false);
        }
        is_chrome_extension_installed_portable(&browser_paths, Some(&log_for_debugging))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    /// CC `setup.ts:391-400`: the paths are taken when the check is called
    /// (before its first `await`), not when the reads run.
    #[test]
    fn the_extension_check_takes_its_paths_when_called() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root =
            std::env::temp_dir().join(format!("cometix-chrome-check-{}", uuid::Uuid::new_v4()));
        let installed_home = root.join("installed");
        let chrome = match get_platform() {
            crate::utils::platform::Platform::MacOS => installed_home
                .join("Library")
                .join("Application Support")
                .join("Google")
                .join("Chrome"),
            crate::utils::platform::Platform::Windows => installed_home
                .join("AppData")
                .join("Local")
                .join("Google")
                .join("Chrome")
                .join("User Data"),
            _ => installed_home.join(".config").join("google-chrome"),
        };
        std::fs::create_dir_all(
            chrome
                .join("Default")
                .join("Extensions")
                .join("fcoeoabgfenejglbffodgkkbkcdhcgfn"),
        )
        .unwrap();
        let empty_home = root.join("empty");
        std::fs::create_dir_all(&empty_home).unwrap();
        let home = |path: &std::path::Path| {
            [
                EnvVarGuard::set("HOME", path),
                EnvVarGuard::set("USERPROFILE", path),
            ]
        };

        let probe = {
            let _home = home(&installed_home);
            is_chrome_extension_installed()
        };
        let _home = home(&empty_home);
        assert!(probe().unwrap());
        assert!(!is_chrome_extension_installed()().unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }
}
