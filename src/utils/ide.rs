//! Maps to: CC `utils/ide.ts` helpers used by IDE onboarding dialogs.
//!
//! This module is a pure/read-only boundary for the dialog slice. It does not
//! detect processes, inspect lockfiles, install IDE extensions, call MCP IDE RPC,
//! or write global config.

use crate::utils::config::GlobalConfig;
use crate::utils::string_utils::JsTrim;
use std::collections::HashMap;
use std::path::Path;

/// Maps to: CC `utils/ide.ts` `IdeType`.
pub type IdeType = String;

/// Maps to: CC `utils/ide.ts` `IDEExtensionInstallationStatus`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IDEExtensionInstallationStatus {
    pub installed: bool,
    pub error: Option<String>,
    pub installed_version: Option<String>,
    pub ide_type: Option<IdeType>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IdeKind {
    VSCode,
    JetBrains,
}

fn supported_ide_config(ide: &str) -> Option<(IdeKind, &'static str)> {
    match ide {
        "cursor" => Some((IdeKind::VSCode, "Cursor")),
        "windsurf" => Some((IdeKind::VSCode, "Windsurf")),
        "vscode" => Some((IdeKind::VSCode, "VS Code")),
        "intellij" => Some((IdeKind::JetBrains, "IntelliJ IDEA")),
        "pycharm" => Some((IdeKind::JetBrains, "PyCharm")),
        "webstorm" => Some((IdeKind::JetBrains, "WebStorm")),
        "phpstorm" => Some((IdeKind::JetBrains, "PhpStorm")),
        "rubymine" => Some((IdeKind::JetBrains, "RubyMine")),
        "clion" => Some((IdeKind::JetBrains, "CLion")),
        "goland" => Some((IdeKind::JetBrains, "GoLand")),
        "rider" => Some((IdeKind::JetBrains, "Rider")),
        "datagrip" => Some((IdeKind::JetBrains, "DataGrip")),
        "appcode" => Some((IdeKind::JetBrains, "AppCode")),
        "dataspell" => Some((IdeKind::JetBrains, "DataSpell")),
        "aqua" => Some((IdeKind::JetBrains, "Aqua")),
        "gateway" => Some((IdeKind::JetBrains, "Gateway")),
        "fleet" => Some((IdeKind::JetBrains, "Fleet")),
        "androidstudio" => Some((IdeKind::JetBrains, "Android Studio")),
        _ => None,
    }
}

fn editor_display_name(command: &str) -> Option<&'static str> {
    match command {
        "code" => Some("VS Code"),
        "cursor" => Some("Cursor"),
        "windsurf" => Some("Windsurf"),
        "antigravity" => Some("Antigravity"),
        "vi" | "vim" => Some("Vim"),
        "nano" => Some("nano"),
        "notepad" | "start /wait notepad" => Some("Notepad"),
        "emacs" => Some("Emacs"),
        "subl" => Some("Sublime Text"),
        "atom" => Some("Atom"),
        _ => None,
    }
}

/// lodash `capitalize` (`ide.ts:4`): `upperFirst(string.toLowerCase())`.
fn capitalize(value: &str) -> String {
    let lower = value.to_lowercase();
    let mut chars = lower.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    first.to_uppercase().collect::<String>() + chars.as_str()
}

/// Maps to: CC `utils/ide.ts` `isJetBrainsIde`.
pub fn is_jetbrains_ide(ide: Option<&str>) -> bool {
    ide.and_then(supported_ide_config)
        .map(|(kind, _)| kind == IdeKind::JetBrains)
        .unwrap_or(false)
}

/// Maps to: CC `utils/ide.ts` `isVSCodeIde`.
pub fn is_vscode_ide(ide: Option<&str>) -> bool {
    ide.and_then(supported_ide_config)
        .map(|(kind, _)| kind == IdeKind::VSCode)
        .unwrap_or(false)
}

/// Maps to: CC `utils/ide.ts` `toIDEDisplayName`.
pub fn to_ide_display_name(terminal: Option<&str>) -> String {
    let Some(terminal) = terminal.filter(|value| !value.is_empty()) else {
        return "IDE".to_string();
    };

    if let Some((_, display_name)) = supported_ide_config(terminal) {
        return display_name.to_string();
    }

    let trimmed_lower = terminal.to_lowercase();
    let trimmed_lower = trimmed_lower.js_trim();
    if let Some(display_name) = editor_display_name(trimmed_lower) {
        return display_name.to_string();
    }

    let command = terminal.split(' ').next().unwrap_or_default();
    let command_name = Path::new(command)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(command)
        .to_lowercase();

    if !command_name.is_empty() {
        if let Some(display_name) = editor_display_name(&command_name) {
            return display_name.to_string();
        }
        return capitalize(&command_name);
    }

    capitalize(terminal)
}

/// Maps to: CC `utils/ide.ts:275-277` `isSupportedJetBrainsTerminal`. CC
/// reads `envDynamic.terminal` and memoizes; `env.terminal` and no memo here,
/// as in [`is_supported_terminal`].
pub fn is_supported_jetbrains_terminal() -> bool {
    is_jetbrains_ide(crate::utils::env::get().terminal.as_deref())
}

/// Maps to: CC `utils/ide.ts:287-292` `getTerminalIdeType`.
pub fn get_terminal_ide_type() -> Option<String> {
    if !is_supported_terminal() {
        return None;
    }
    crate::utils::env::get().terminal.clone()
}

/// Maps to: CC `utils/ide.ts:271-285` `isSupportedTerminal`: the terminal is a
/// supported VS Code or JetBrains one, or `FORCE_CODE_TERMINAL` is set.
///
/// CC reads the JetBrains half off `envDynamic.terminal`, which is not ported;
/// both halves read `env.terminal` here. The two differ only off macOS when
/// `TERMINAL_EMULATOR=JetBrains-JediTerm` and an earlier `detectTerminal`
/// branch matched first (`CURSOR_TRACE_ID`, `VSCODE_GIT_ASKPASS_MAIN`,
/// `__CFBundleIdentifier`, `VisualStudioVersion`): `envDynamic` then says
/// `pycharm`. CC memoizes the result; it is computed on every call here.
pub fn is_supported_terminal() -> bool {
    use crate::utils::process_env::JsTruthy as _;
    let terminal = crate::utils::env::get().terminal.as_deref();
    is_vscode_ide(terminal)
        || is_jetbrains_ide(terminal)
        || crate::utils::process_env::var("FORCE_CODE_TERMINAL")
            .truthy()
            .is_some()
}

/// Maps to: CC `utils/ide.ts:1188-1196` `getIdeClientName`: an IDE
/// transport's configured `ideName`, else the supported terminal's display
/// name. The terminal is `env.terminal`, standing in for CC's
/// `envDynamic.terminal` as in [`is_supported_terminal`].
pub fn get_ide_client_name(
    ide_client: Option<&crate::services::mcp::types::McpServerConnection>,
) -> Option<String> {
    use crate::services::mcp::types::Transport;
    match ide_client.map(|client| client.config()) {
        Some(config) if matches!(config.transport, Transport::SseIde | Transport::WsIde) => {
            config.ide_name.clone()
        }
        _ => is_supported_terminal()
            .then(|| to_ide_display_name(crate::utils::env::get().terminal.as_deref())),
    }
}

/// Maps to: CC `utils/ide.ts:1179-1186` `getConnectedIdeName`. Without a
/// connected client it is still the terminal's name when that is a supported
/// IDE's, as `getIdeClientName(undefined)` answers.
pub fn get_connected_ide_name(
    mcp_clients: &[crate::services::mcp::types::McpServerConnection],
) -> Option<String> {
    get_ide_client_name(mcp_clients.iter().find(|client| {
        client
            .as_connected()
            .is_some_and(|client| client.name == "ide")
    }))
}

/// Maps to: CC `utils/ide.ts:838-845` `hasAccessToIDEExtensionDiffFeature`:
/// whether the given MCP clients include a connected one named `ide`.
pub fn has_access_to_ide_extension_diff_feature(
    mcp_clients: &[crate::services::mcp::types::McpServerConnection],
) -> bool {
    get_connected_ide_client(mcp_clients).is_some()
}

/// Maps to: CC `utils/ide.ts:1251-1264` `getConnectedIdeClient`: the
/// connected record named exactly `ide`.
pub fn get_connected_ide_client(
    mcp_clients: &[crate::services::mcp::types::McpServerConnection],
) -> Option<&crate::services::mcp::types::ConnectedMcpServer> {
    mcp_clients
        .iter()
        .filter_map(crate::services::mcp::types::McpServerConnection::as_connected)
        .find(|client| client.name == "ide")
}

/// Maps to: CC `utils/ide.ts:829-836` `maybeNotifyIDEConnected`: tells the IDE
/// which process has connected.
pub(crate) async fn maybe_notify_ide_connected(
    client: &crate::services::mcp::client::McpClient,
) -> anyhow::Result<()> {
    let params = serde_json::json!({ "pid": std::process::id() });
    client.notification("ide_connected", params).await
}

/// Maps to: CC `utils/ide.ts:1266-1278` `closeOpenDiffs`: tells the IDE a
/// new prompt was submitted so it closes its diff tabs; a failure is
/// ignored.
pub async fn close_open_diffs(ide_client: &crate::services::mcp::types::ConnectedMcpServer) {
    let _ = crate::services::mcp::client::call_ide_rpc(
        "closeAllDiffTabs",
        serde_json::Map::new(),
        ide_client,
    )
    .await;
}

/// Maps to: CC `components/IdeAutoConnectDialog.tsx`
/// `shouldShowAutoConnectDialog`, with `isSupportedTerminal()` supplied as an
/// already-known input.
pub fn should_show_auto_connect_dialog(config: &GlobalConfig, supported_terminal: bool) -> bool {
    !supported_terminal
        && config.auto_connect_ide != Some(true)
        && config.has_ide_auto_connect_dialog_been_shown != Some(true)
}

/// Maps to: CC `components/IdeAutoConnectDialog.tsx`
/// `shouldShowDisableAutoConnectDialog`, with `isSupportedTerminal()` supplied
/// as an already-known input.
pub fn should_show_disable_auto_connect_dialog(
    config: &GlobalConfig,
    supported_terminal: bool,
) -> bool {
    !supported_terminal && config.auto_connect_ide == Some(true)
}

/// Maps to: CC `components/IdeOnboardingDialog.tsx`
/// `hasIdeOnboardingDialogBeenShown`.
pub fn has_ide_onboarding_dialog_been_shown(config: &GlobalConfig, terminal: Option<&str>) -> bool {
    let terminal = terminal.unwrap_or("unknown");
    config
        .has_ide_onboarding_been_shown
        .as_ref()
        .and_then(|seen: &HashMap<String, bool>| seen.get(terminal))
        == Some(&true)
}

/// Maps to: CC `components/IdeOnboardingDialog.tsx` shortcut selection.
pub fn ide_mention_shortcut(platform: Option<&str>) -> &'static str {
    let platform = platform.unwrap_or(if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        "linux"
    });
    if platform == "darwin" {
        "Cmd+Option+K"
    } else {
        "Ctrl+Alt+K"
    }
}
