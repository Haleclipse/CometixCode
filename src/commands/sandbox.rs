//! `/sandbox` command seam.
//! Maps to: CC `commands/sandbox-toggle/index.ts` and
//! `commands/sandbox-toggle/sandbox-toggle.tsx`.
//!
//! This module ports the official command metadata/status strings and `call`
//! (platform and policy checks, the `exclude` subcommand), dispatching
//! settings updates through `utils/sandbox/sandbox_adapter.rs`. The
//! no-argument path opens `components/sandbox/SandboxSettings` as REPL's
//! local command UI.

use crate::utils::sandbox::sandbox_adapter::{
    add_to_excluded_commands, are_sandbox_settings_locked_by_policy,
    are_unsandboxed_commands_allowed, check_dependencies_readonly,
    is_auto_allow_bash_if_sandboxed_enabled, is_platform_in_enabled_list, is_sandboxing_enabled,
    is_supported_platform,
};
use crate::utils::settings::constants::SettingSource;
use crate::utils::settings::{get_initial_settings, get_settings_file_path_for_source};

/// Maps to: CC `commands/sandbox-toggle/index.ts:7-37` `get description()`.
pub fn description() -> String {
    let figures = crate::constants::figures::figures();
    let icon = if !check_dependencies_readonly().errors.is_empty() {
        figures.warning
    } else if is_sandboxing_enabled() {
        figures.tick
    } else {
        figures.circle
    };
    format!("{icon} {} (⏎ to configure)", sandbox_status_text())
}

/// Maps to: CC `commands/sandbox-toggle/index.ts:22-34` dynamic `description`
/// status text.
pub fn sandbox_status_text() -> String {
    let settings = get_initial_settings();
    let currently_enabled = is_sandboxing_enabled();
    let auto_allow = is_auto_allow_bash_if_sandboxed_enabled(&settings);
    let allow_unsandboxed = are_unsandboxed_commands_allowed(&settings);
    let is_locked = are_sandbox_settings_locked_by_policy();

    let mut status = if currently_enabled {
        let mut text = if auto_allow {
            "sandbox enabled (auto-allow)".to_string()
        } else {
            "sandbox enabled".to_string()
        };
        if allow_unsandboxed {
            text.push_str(", fallback allowed");
        }
        text
    } else {
        "sandbox disabled".to_string()
    };

    if is_locked {
        status.push_str(" (managed)");
    }

    status
}

/// Maps to: CC `commands/sandbox-toggle/index.ts:39-44` `get isHidden()`.
pub fn is_hidden() -> bool {
    is_hidden_for(is_supported_platform(), is_platform_in_enabled_list())
}

fn is_hidden_for(supported_platform: bool, platform_in_enabled_list: bool) -> bool {
    !supported_platform || !platform_in_enabled_list
}

/// CC `commandPattern.replace(/^["']|["']$/g, '')` (`sandbox-toggle.tsx:94`):
/// one leading and one trailing quote, each on its own.
fn strip_quotes(value: &str) -> &str {
    let value = value.strip_prefix(['"', '\'']).unwrap_or(value);
    value.strip_suffix(['"', '\'']).unwrap_or(value)
}

/// What CC `sandbox-toggle.tsx:17-125` `call` does with its args.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SandboxCall {
    /// `onDone(message)`.
    Done(String),
    /// `<SandboxSettings onComplete={onDone} depCheck={depCheck} />`.
    Settings,
}

/// Maps to: CC `commands/sandbox-toggle/sandbox-toggle.tsx:17-125` `call`.
/// Nothing in it throws: a failed `excludedCommands` write is logged inside
/// `addToExcludedCommands` and the success message still follows.
pub fn call(args: &str) -> SandboxCall {
    use crate::components::design_system::color::{ColorType, colorize};
    use crate::utils::string_utils::JsTrim;
    // CC `:22-23`: `(settings.theme as ThemeName) || 'light'`. Seam: the
    // port's SettingsJson drops unknown keys (CC's schema passes them
    // through), so a settings.json `theme` never reaches here.
    let theme = crate::utils::theme::get_theme(crate::utils::theme::ThemeName::Light);
    let error = |text: &str| colorize(text, Some(theme.error), ColorType::Foreground);
    let platform = crate::utils::platform::get_platform();

    if !is_supported_platform() {
        // WSL1 users will see this since isSupportedPlatform returns false
        // for WSL1.
        return SandboxCall::Done(error(
            if platform == crate::utils::platform::Platform::Wsl {
                "Error: Sandboxing requires WSL2. WSL1 is not supported."
            } else {
                "Error: Sandboxing is currently only supported on macOS, Linux, and WSL2."
            },
        ));
    }
    // CC `:39` checks the dependencies for the panel; SandboxSettings probes
    // them itself on mount.
    if !is_platform_in_enabled_list() {
        return SandboxCall::Done(error(&format!(
            "Error: Sandboxing is disabled for this platform ({}) via the enabledPlatforms setting.",
            platform.as_str()
        )));
    }
    if are_sandbox_settings_locked_by_policy() {
        return SandboxCall::Done(error(
            "Error: Sandbox settings are overridden by a higher-priority configuration and cannot be changed locally.",
        ));
    }

    let trimmed_args = args.js_trim();
    if trimmed_args.is_empty() {
        return SandboxCall::Settings;
    }
    let subcommand = trimmed_args.split(' ').next().unwrap_or_default();
    if subcommand != "exclude" {
        return SandboxCall::Done(error(&format!(
            "Error: Unknown subcommand \"{subcommand}\". Available subcommand: exclude"
        )));
    }
    // `trimmedArgs.slice('exclude '.length).trim()`.
    let command_pattern = trimmed_args
        .get("exclude ".len()..)
        .unwrap_or_default()
        .js_trim();
    if command_pattern.is_empty() {
        return SandboxCall::Done(error(
            "Error: Please provide a command pattern to exclude (e.g., /sandbox exclude \"npm run test:*\")",
        ));
    }
    let clean_pattern = strip_quotes(command_pattern);
    add_to_excluded_commands(clean_pattern, None);
    // `relative(getCwdState(), localSettingsPath)`.
    let relative_path = get_settings_file_path_for_source(SettingSource::Local)
        .map(|path| {
            crate::utils::path::node_path_relative(&crate::bootstrap::state::get_cwd_state(), &path)
        })
        .unwrap_or_else(|| ".claude/settings.local.json".to_string());
    SandboxCall::Done(colorize(
        &format!("Added \"{clean_pattern}\" to excluded commands in {relative_path}"),
        Some(theme.success),
        ColorType::Foreground,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};
    use std::path::{Path, PathBuf};

    /// `call`'s `onDone` text; chalk level 0 keeps it free of the colors.
    fn done_text(args: &str) -> String {
        chalk::set_stdout_level(0);
        match call(args) {
            SandboxCall::Done(text) => text,
            other => panic!("expected onDone for {args:?}, got {other:?}"),
        }
    }

    /// A temporary user/managed/project settings layout, so neither the host's
    /// settings nor its managed policy reach `call`'s checks.
    struct SettingsRoots {
        root: PathBuf,
        config_home: PathBuf,
        managed: PathBuf,
        _cwd: CwdGuard,
        _config: EnvVarGuard,
        _managed: EnvVarGuard,
    }

    impl SettingsRoots {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "cometix-sandbox-{name}-{}",
                uuid::Uuid::new_v4().simple()
            ));
            let config_home = root.join("user-config");
            let managed = root.join("managed");
            let workspace = root.join("workspace");
            for dir in [&config_home, &managed, &workspace.join(".claude")] {
                std::fs::create_dir_all(dir).unwrap();
            }
            let _cwd = CwdGuard::set(&workspace);
            let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);
            let _managed = EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", &managed);
            crate::utils::settings::settings_cache::reset_settings_cache();
            Self {
                root,
                config_home,
                managed,
                _cwd,
                _config,
                _managed,
            }
        }

        fn workspace(&self) -> PathBuf {
            self.root.join("workspace")
        }
    }

    impl Drop for SettingsRoots {
        fn drop(&mut self) {
            // Leave the workspace before removing it (Windows cannot remove
            // the current directory); the guard's own drop repeats this.
            let _ = std::env::set_current_dir(&self._cwd.old);
            crate::utils::settings::settings_cache::reset_settings_cache();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    struct CwdGuard {
        old: PathBuf,
        _project: PinnedProjectDir,
    }

    impl CwdGuard {
        fn set(path: &Path) -> Self {
            let old = std::env::current_dir().unwrap();
            std::env::set_current_dir(path).unwrap();
            let _project = PinnedProjectDir::at(path);
            Self { old, _project }
        }
    }

    impl Drop for CwdGuard {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.old);
        }
    }

    #[test]
    fn sandbox_call_matches_official_checks_errors_and_panel() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let roots = SettingsRoots::new("call");
        if !is_supported_platform() {
            // CC `sandbox-toggle.tsx:27-36`, before any argument parsing.
            let expected = if crate::utils::platform::get_platform()
                == crate::utils::platform::Platform::Wsl
            {
                "Error: Sandboxing requires WSL2. WSL1 is not supported."
            } else {
                "Error: Sandboxing is currently only supported on macOS, Linux, and WSL2."
            };
            assert_eq!(done_text(""), expected);
            return;
        }

        // `:42-51`: an empty `enabledPlatforms` leaves this platform out.
        std::fs::write(
            roots.config_home.join("settings.json"),
            br#"{"sandbox":{"enabledPlatforms":[]}}"#,
        )
        .unwrap();
        crate::utils::settings::settings_cache::reset_settings_cache();
        assert_eq!(
            done_text("exclude npm"),
            format!(
                "Error: Sandboxing is disabled for this platform ({}) via the enabledPlatforms setting.",
                crate::utils::platform::get_platform().as_str()
            )
        );
        std::fs::remove_file(roots.config_home.join("settings.json")).unwrap();

        // `:54-63`: a managed `sandbox.enabled` locks the local settings.
        std::fs::write(
            roots.managed.join("managed-settings.json"),
            br#"{"sandbox":{"enabled":true}}"#,
        )
        .unwrap();
        crate::utils::settings::settings_cache::reset_settings_cache();
        assert_eq!(
            done_text(""),
            "Error: Sandbox settings are overridden by a higher-priority configuration and cannot be changed locally."
        );
        std::fs::remove_file(roots.managed.join("managed-settings.json")).unwrap();
        crate::utils::settings::settings_cache::reset_settings_cache();

        assert_eq!(call(""), SandboxCall::Settings);
        assert_eq!(call("   "), SandboxCall::Settings);
        assert_eq!(
            done_text("exclude"),
            "Error: Please provide a command pattern to exclude (e.g., /sandbox exclude \"npm run test:*\")"
        );
        assert_eq!(
            done_text("wat now"),
            "Error: Unknown subcommand \"wat\". Available subcommand: exclude"
        );
        // `split(' ')`: a tab does not end the subcommand.
        assert_eq!(
            done_text("exclude\tnpm"),
            "Error: Unknown subcommand \"exclude\tnpm\". Available subcommand: exclude"
        );
    }

    #[test]
    fn sandbox_strip_quotes_matches_the_official_regex() {
        // `/^["']|["']$/g`: each end on its own, mixed or one-sided.
        assert_eq!(strip_quotes("\"npm run test:*\""), "npm run test:*");
        assert_eq!(strip_quotes("\"npm test'"), "npm test");
        assert_eq!(strip_quotes("'npm"), "npm");
        assert_eq!(strip_quotes("npm\""), "npm");
        assert_eq!(strip_quotes("\""), "");
        assert_eq!(strip_quotes("n\"p"), "n\"p");
    }

    #[test]
    fn sandbox_hidden_condition_matches_official_predicate_pair() {
        assert!(!is_hidden_for(true, true));
        assert!(is_hidden_for(false, true));
        assert!(is_hidden_for(true, false));
        assert!(is_hidden_for(false, false));
    }

    #[test]
    fn sandbox_command_leaves_the_command_list_on_unsupported_platforms() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-sandbox-hidden-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let config_home = root.join("user-config");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&config_home).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();

        {
            let _cwd_guard = CwdGuard::set(&workspace);
            let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);
            let _managed_guard = EnvVarGuard::set(
                "CLAUDE_CODE_MANAGED_SETTINGS_PATH",
                root.join("missing-managed-settings.json"),
            );

            // An empty `enabledPlatforms` excludes every platform, which is the
            // only runtime-reachable arm of the official pair on a host that
            // `isSupportedPlatform()` already accepts.
            std::fs::write(
                config_home.join("settings.json"),
                br#"{"sandbox":{"enabledPlatforms":[]}}"#,
            )
            .unwrap();
            crate::utils::settings::settings_cache::reset_settings_cache();

            let catalog = crate::commands::commands();
            let sandbox = catalog
                .iter()
                .find(|command| command.name == "sandbox")
                .expect("/sandbox is declared");
            assert!(crate::commands::is_command_hidden(sandbox));
            assert!(
                !crate::commands::filter_commands(&catalog, "sandbox")
                    .iter()
                    .any(|command| command.name == "sandbox")
            );

            std::fs::write(config_home.join("settings.json"), br#"{"sandbox":{}}"#).unwrap();
            crate::utils::settings::settings_cache::reset_settings_cache();
            assert_eq!(
                crate::commands::filter_commands(&catalog, "sandbox")
                    .iter()
                    .any(|command| command.name == "sandbox"),
                is_supported_platform()
            );
        }

        crate::utils::settings::settings_cache::reset_settings_cache();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sandbox_exclude_writes_local_settings_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let roots = SettingsRoots::new("exclude");
        if !is_supported_platform() {
            return;
        }
        let local_settings = roots.workspace().join(".claude/settings.local.json");

        // `addToExcludedCommands` never throws: a failed write is logged in
        // `updateSettingsForSource` and the success message still follows.
        {
            let _write_guard = EnvVarGuard::unset("COMETIX_WRITE_ENABLED");
            assert_eq!(
                done_text("exclude npm"),
                "Added \"npm\" to excluded commands in .claude/settings.local.json"
            );
            assert!(!local_settings.exists());
        }

        let _write_guard = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let output = done_text("exclude \"npm run test:*\"");
        assert_eq!(
            output,
            "Added \"npm run test:*\" to excluded commands in .claude/settings.local.json"
        );
        let settings = std::fs::read_to_string(&local_settings).unwrap();
        assert!(
            settings.contains("npm run test:*"),
            "settings.local.json=\n{settings}"
        );

        let output_again = done_text("exclude 'npm run test:*'");
        assert_eq!(
            output_again,
            "Added \"npm run test:*\" to excluded commands in .claude/settings.local.json"
        );
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&local_settings).unwrap()).unwrap();
        let excluded = value
            .pointer("/sandbox/excludedCommands")
            .and_then(serde_json::Value::as_array)
            .unwrap();
        assert_eq!(excluded.len(), 1);
    }
}
