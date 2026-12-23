//! Maps to: CC `setup.ts`. The steps of `setup()` are written out in the two
//! launches that run it, `main::run` and `cli::print::run`; the one with a
//! decision of its own is here.

use crate::types::permissions::PermissionMode;
use crate::utils::env_utils::is_env_truthy;
use crate::utils::process_env::EnvSnapshot;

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
