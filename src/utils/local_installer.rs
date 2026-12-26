//! Maps to: CC `utils/localInstaller.ts` (partial port).
//!
//! Ported: `getLocalInstallDir` (`:19-21`) and `localInstallationExists`
//! (`:144-151`) — the pure existence probe the `AutoUpdater` child uses for its
//! `hasLocalInstall` state (CC `AutoUpdater.tsx:53-55`) and
//! `doctorDiagnostic`'s installation checks read. The install/update actions
//! (`ensureLocalPackageEnvironment`, `installOrUpdateClaudePackage`,
//! wrapper-script setup) remain unported; their control-flow stand-ins are
//! short-circuited in [`crate::utils::auto_updater`].

use std::path::PathBuf;

/// Maps to: CC `localInstaller.ts:19-21` `getLocalInstallDir` —
/// `join(getClaudeConfigHomeDir(), 'local')`, evaluated lazily so
/// `CLAUDE_CONFIG_DIR` set after process start is respected.
pub fn get_local_install_dir() -> PathBuf {
    crate::utils::env_utils::get_claude_config_home_dir().join("local")
}

/// Maps to: CC `localInstaller.ts:144-151` `localInstallationExists` —
/// pure existence probe of `<localInstallDir>/node_modules/.bin/claude`;
/// callers use this to choose update path / UI hints.
pub fn local_installation_exists() -> bool {
    get_local_install_dir()
        .join("node_modules")
        .join(".bin")
        .join("claude")
        .exists()
}
