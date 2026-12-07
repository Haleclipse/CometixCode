//! Maps to CC `utils/computerUse/common.ts` (complete file).

/// Maps to CC `common.ts:4`.
pub const COMPUTER_USE_MCP_SERVER_NAME: &str = "computer-use";

/// Maps to CC `common.ts:13`: the sentinel bundle ID for the frontmost gate.
/// A terminal has no window, so it never matches a real frontmost
/// application.
pub const CLI_HOST_BUNDLE_ID: &str = "com.anthropic.claude-code.cli-no-window";

/// Maps to CC `common.ts:21-28` `TERMINAL_BUNDLE_ID_FALLBACK`: `env.terminal`
/// → bundle ID when `__CFBundleIdentifier` is unset. macOS terminals only.
const TERMINAL_BUNDLE_ID_FALLBACK: &[(&str, &str)] = &[
    ("iTerm.app", "com.googlecode.iterm2"),
    ("Apple_Terminal", "com.apple.Terminal"),
    ("ghostty", "com.mitchellh.ghostty"),
    ("kitty", "net.kovidgoyal.kitty"),
    ("WarpTerminal", "dev.warp.Warp-Stable"),
    ("vscode", "com.microsoft.VSCode"),
];

/// Maps to CC `common.ts:43-47` `getTerminalBundleId`: the inherited
/// `__CFBundleIdentifier` when set (JS truthiness), else the fallback table
/// keyed by the detected terminal.
pub fn get_terminal_bundle_id() -> Option<String> {
    use crate::utils::process_env::JsTruthy;
    if let Some(cf_bundle_id) = crate::utils::process_env::var("__CFBundleIdentifier").truthy() {
        return Some(cf_bundle_id);
    }
    let terminal = crate::utils::env::get()
        .terminal
        .clone()
        .unwrap_or_default();
    TERMINAL_BUNDLE_ID_FALLBACK
        .iter()
        .find(|(name, _)| *name == terminal)
        .map(|(_, bundle_id)| (*bundle_id).to_string())
}

/// Maps to CC `common.ts:54-57` `CLI_CU_CAPABILITIES`: static capabilities
/// for the macOS CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CliCuCapabilities {
    pub screenshot_filtering: &'static str,
    pub platform: &'static str,
}

/// Maps to CC `common.ts:54-57`.
pub const CLI_CU_CAPABILITIES: CliCuCapabilities = CliCuCapabilities {
    screenshot_filtering: "native",
    platform: "darwin",
};

/// Maps to CC `common.ts:59-61` `isComputerUseMCPServer`: the name as MCP
/// normalizes it.
pub fn is_computer_use_mcp_server(name: &str) -> bool {
    crate::services::mcp::normalization::normalize_name_for_mcp(name)
        == COMPUTER_USE_MCP_SERVER_NAME
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn computer_use_server_names_compare_as_normalized() {
        assert!(is_computer_use_mcp_server("computer-use"));
        // Normalization maps the space to `_`, not `-`.
        assert!(!is_computer_use_mcp_server("computer use"));
        assert!(!is_computer_use_mcp_server("computer-user"));
    }

    #[test]
    fn the_inherited_bundle_id_wins_over_the_terminal_table() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _bundle = EnvVarGuard::set("__CFBundleIdentifier", "com.example.term");
        assert_eq!(
            get_terminal_bundle_id().as_deref(),
            Some("com.example.term")
        );
    }
}
