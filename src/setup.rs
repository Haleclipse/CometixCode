//! Maps to: CC `setup.ts`. The steps of `setup()` are written out where it is
//! run: `main::run`, `cli::print::run` and `claude mcp serve`'s handler. Here
//! are the ones with a decision of their own or more than one caller.

use crate::types::permissions::PermissionMode;
use crate::utils::env_utils::is_env_truthy;
use crate::utils::process_env::EnvSnapshot;

/// Maps to: CC `setup.ts:112-158`: an interactive run restores a Terminal.app
/// setup that was interrupted before setup continues. Backup policy stays with
/// `utils/appleTerminalBackup`; the iTerm2 half (`:117-134`) is not ported.
pub(crate) fn restore_interrupted_terminal_backup(rt: &tokio::runtime::Runtime) {
    if crate::bootstrap::state::get_is_non_interactive_session() {
        return;
    }
    use crate::utils::apple_terminal_backup::{RestoreResult, check_and_restore_terminal_backup};
    match rt.block_on(check_and_restore_terminal_backup()) {
        Ok(RestoreResult::Restored) => println!(
            "{}",
            chalk::Chalk::new().yellow().apply(
                "Detected an interrupted Terminal.app setup. Your original settings have been restored. You may need to restart Terminal.app for the changes to take effect."
            )
        ),
        Ok(RestoreResult::Failed { backup_path }) => eprintln!(
            "{}",
            chalk::Chalk::new().red().apply(&format!(
                "Failed to restore Terminal.app settings. Please manually restore your original settings with: defaults import com.apple.Terminal {backup_path}."
            ))
        ),
        Ok(RestoreResult::NoBackup) => {}
        Err(error) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()))
        }
    }
}

/// Maps to: CC `setup.ts:395-415`: with bypass permissions mode on, or
/// allowed to be switched to, the launch has to be in a safe environment.
/// Returns what CC writes to stderr before its `process.exit(1)`: root is
/// refused, unless in a sandbox (e.g., TPU devspaces that require root).
///
/// `env` is the environment `setup()` runs in. A project's settings have only
/// their safe variables in it: they must not be able to claim the sandbox.
///
/// The internal build's further condition (`:416-441`: a container or a
/// sandbox, without internet access) is not ported; nor are the probes it
/// takes (`utils/env_dynamic.rs`).
pub(crate) fn bypass_permissions_refusal(
    permission_mode: PermissionMode,
    allow_dangerously_skip_permissions: bool,
    env: &EnvSnapshot,
) -> Option<&'static str> {
    if permission_mode != PermissionMode::BypassPermissions && !allow_dangerously_skip_permissions {
        return None;
    }
    // Check if running as root/sudo on Unix-like systems
    #[cfg(unix)]
    // SAFETY: `getuid` takes nothing and cannot fail.
    let is_root = unsafe { libc::getuid() } == 0;
    #[cfg(not(unix))]
    let is_root = false;
    if is_root
        && env.var("IS_SANDBOX") != Some("1")
        && !is_env_truthy(env.var("CLAUDE_CODE_BUBBLEWRAP"))
    {
        return Some(
            "--dangerously-skip-permissions cannot be used with root/sudo privileges for security reasons",
        );
    }
    None
}
