//! Maps to: CC `utils/envDynamic.ts`: `envDynamic.terminal`.
//!
//! The IDE that `init()` looks for among the ancestor processes (`:61-140`)
//! reaches nothing in CC: `terminal` is set as the module loads, before that
//! search starts, and the getter that waits for it has no caller. The Docker,
//! bubblewrap and musl checks are not ported.

use crate::utils::env::Platform;
use std::sync::LazyLock;

/// CC `terminal: getTerminalWithJetBrainsDetection()` (`:114-129`, `:145`): off
/// macOS a JetBrains terminal is `pycharm`, whatever else the environment makes
/// of it. An import-time constant, which `entrypoints/cli.rs` forces.
static TERMINAL: LazyLock<Option<String>> = LazyLock::new(|| {
    let env = crate::utils::env::get();
    let is_jetbrains = crate::utils::process_env::var("TERMINAL_EMULATOR").as_deref()
        == Some("JetBrains-JediTerm");
    if is_jetbrains && env.platform != Platform::MacOS {
        return Some("pycharm".to_string());
    }
    env.terminal.clone()
});

/// CC `envDynamic.terminal`.
pub fn terminal() -> Option<&'static str> {
    TERMINAL.as_deref()
}
