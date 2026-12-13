//! Maps to: CC `utils/claudeInChrome/setup.ts`.
//!
//! Ported: `shouldEnableClaudeInChrome` and `isChromeExtensionInstalled`.
//! `setupClaudeInChrome` (the MCP server, tools and system prompt),
//! `shouldAutoEnableClaudeInChrome` and the native host install are not.

use crate::bootstrap::state::get_is_non_interactive_session;
use crate::utils::config::load_global_config;
use crate::utils::debug::log_for_debugging;
use crate::utils::env_utils::{is_env_defined_falsy, is_env_truthy};
use crate::utils::platform::get_platform;
use crate::utils::process_env;

use super::common::get_all_browser_data_paths;
use super::setup_portable::is_chrome_extension_installed_portable;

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
    use crate::bootstrap::state::{get_is_interactive, set_is_interactive};
    use crate::utils::config::{GlobalConfig, replace_test_global_config};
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
