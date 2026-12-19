//! Maps to: CC components/Settings/Status.tsx
//! Status tab — shows session info, model, version, account diagnostics.

use crate::components::design_system::keyboard_shortcut_hint::keyboard_shortcut_hint_segments;
use crate::constants::figures::figures;
use crate::constants::product;
use crate::hooks::use_main_loop_model::use_main_loop_model;
use crate::services::mcp::types::{McpServerConnection, McpServerConnectionType};
use crate::utils::ide::IDEExtensionInstallationStatus;
use crate::utils::model::model::render_model_name;
use crate::utils::settings::SettingsJson;
use crate::utils::status::{
    Property as StatusPropertyData, build_account_properties, build_api_provider_properties,
    build_installation_diagnostics, build_installation_health_diagnostics,
    build_memory_diagnostics,
};
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct StatusProps {
    pub session_id: Option<String>,
    pub session_name: Option<String>,
    /// CC `diagnosticsPromise` (`Status.tsx:30`), which Settings starts once
    /// when the pane opens: `None` while it is pending, the `<Suspense
    /// fallback={null}>` around `<Diagnostics>` (`:154-156`) drawing nothing.
    pub diagnostics: Option<Vec<String>>,
}

/// Maps to: CC `components/Settings/Status.tsx:74-80` `buildDiagnostics`.
pub fn build_diagnostics() -> Vec<String> {
    let mut diagnostics = build_installation_diagnostics();
    diagnostics.extend(build_installation_health_diagnostics());
    diagnostics.extend(build_memory_diagnostics());
    diagnostics
}

/// Maps to: CC `components/Settings/Status.tsx:109-169` `Status`.
#[component]
pub fn Status(props: &StatusProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let settings_snapshot =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.settings.clone());
    let settings = settings_snapshot.as_ref();
    let resolved_model = use_main_loop_model(settings.model.as_deref(), None);
    let model_display_name = render_model_name(&resolved_model);
    // CC `Status.tsx:42` `{ label: 'cwd', value: getCwd() }`.
    let cwd = crate::utils::cwd::get_cwd().display().to_string();
    let diagnostics = props.diagnostics.clone().unwrap_or_default();
    let session_id = props
        .session_id
        .clone()
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(crate::bootstrap::state::get_session_id);
    let session_name = props
        .session_name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "/rename to add a name".to_string());
    let account_properties = build_account_properties();
    let api_provider_properties = build_api_provider_properties();
    // CC `useAppState(s => s.mcp)` (`Status.tsx:114`).
    let mcp_clients =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.mcp.clients.clone());
    // CC `buildIDEProperties(mcp.clients, context.options.ideInstallationStatus,
    // theme)` (`Status.tsx:62-66`). The command context carries the REPL's
    // `ideInstallationStatus` state (`REPL.tsx:1116`, `:3202`), which only
    // `useIDEIntegration` sets (`:2337-2343`); that hook is not ported
    // (`docs/MODULE_MAP.tsv` row `hooks/useIDEIntegration.tsx`), so the state
    // keeps its initial `null`.
    let ide_properties = ide_status_properties(&mcp_clients, None);
    let mcp_properties = mcp_status_properties(&mcp_clients);
    let sandbox_properties = sandbox_status_properties(settings);
    let setting_sources = crate::utils::status::build_setting_sources_properties();
    let setting_sources_text = (!setting_sources.is_empty()).then(|| setting_sources.join(", "));
    // CC `:158-165`: `<Text dimColor><ConfigurableShortcutHint action="confirm:no"
    // context="Settings" fallback="Esc" description="cancel" /></Text>`, one
    // flow in ThemedText's inactive foreground (`ThemedText.tsx:108-113`).
    let cancel_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "confirm:no",
        crate::keybindings::types::ContextName::Settings,
        "Esc",
    );
    let footer = keyboard_shortcut_hint_segments(&cancel_shortcut, "cancel", false, false);

    // CC `:137-166`: an unpadded column; the properties and diagnostics sit
    // in an inner column, the footer directly below it.
    element! {
        View(flex_direction: FlexDirection::Column) {
            View(flex_direction: FlexDirection::Column) {
                StatusProperty(label: "Version", value: product::VERSION.to_string())
                StatusProperty(label: "Session name", value: session_name)
                StatusProperty(label: "Session ID", value: session_id)
                StatusProperty(label: "cwd", value: cwd.clone())
                #(account_properties.into_iter().map(|property| element! {
                    StatusProperty(label: property.label, value: property.value)
                }).collect::<Vec<_>>())
                #(api_provider_properties.into_iter().map(|property| element! {
                    StatusProperty(label: property.label, value: property.value)
                }).collect::<Vec<_>>())
                StatusProperty(label: "Model", value: model_display_name.clone())
                #(ide_properties.into_iter().map(|property| element! {
                    StatusProperty(label: property.label, value: property.value)
                }).collect::<Vec<_>>())
                #(mcp_properties.into_iter().map(|property| element! {
                    StatusProperty(label: property.label, value: property.value)
                }).collect::<Vec<_>>())
                #(sandbox_properties.into_iter().map(|property| element! {
                    StatusProperty(label: property.label, value: property.value)
                }).collect::<Vec<_>>())
                #(setting_sources_text.map(|sources| element! {
                    StatusProperty(label: "Setting sources", value: sources)
                }))
                #(if diagnostics.is_empty() {
                    None
                } else {
                    // CC `:177-190`: `paddingBottom={1}` keeps a blank row
                    // between the diagnostics and the footer.
                    Some(element! {
                        View(flex_direction: FlexDirection::Column, margin_top: 1u32, padding_bottom: 1u32) {
                            Text(content: "System Diagnostics", weight: Weight::Bold)
                            #(diagnostics.into_iter().map(|diagnostic| element! {
                                View(flex_direction: FlexDirection::Row, padding_left: 1u32, padding_right: 1u32) {
                                    Text(content: figures().warning, color: theme.error, wrap: TextWrap::NoWrap)
                                    Text(content: " ")
                                    Text(content: diagnostic)
                                }
                            }).collect::<Vec<_>>())
                        }
                    })
                })
            }
            Text(segments: Some(footer), color: theme.inactive)
        }
    }
}

/// Maps to: CC `utils/status.tsx:69-146` `buildIDEProperties`.
fn ide_status_properties(
    mcp_clients: &[McpServerConnection],
    ide_installation_status: Option<&IDEExtensionInstallationStatus>,
) -> Vec<StatusPropertyData> {
    let ide_client = mcp_clients.iter().find(|client| client.name() == "ide");

    if let Some(status) = ide_installation_status {
        let ide_name = ide_display_name(status.ide_type.as_deref());
        let plugin_or_extension = if is_jetbrains_ide(status.ide_type.as_deref()) {
            "plugin"
        } else {
            "extension"
        };

        if let Some(error) = status
            .error
            .as_deref()
            .map(str::trim)
            .filter(|error| !error.is_empty())
        {
            return vec![status_property(
                "IDE",
                format!(
                    "{} Error installing {ide_name} {plugin_or_extension}: {error}\nPlease restart your IDE and try again.",
                    figures().cross
                ),
            )];
        }

        if status.installed {
            let installed_version = status
                .installed_version
                .as_deref()
                .map(str::trim)
                .filter(|version| !version.is_empty())
                .unwrap_or("unknown");
            if let Some(client) = ide_client.and_then(McpServerConnection::as_connected) {
                let server_version = client
                    .server_info
                    .as_ref()
                    .map(|info| info.version.as_str());
                if server_version
                    .map(str::trim)
                    .filter(|version| !version.is_empty())
                    .is_some_and(|server_version| server_version != installed_version)
                {
                    return vec![status_property(
                        "IDE",
                        format!(
                            "Connected to {ide_name} {plugin_or_extension} version {installed_version} (server version: {})",
                            server_version.unwrap_or_default()
                        ),
                    )];
                }
                return vec![status_property(
                    "IDE",
                    format!(
                        "Connected to {ide_name} {plugin_or_extension} version {installed_version}"
                    ),
                )];
            }
            return vec![status_property(
                "IDE",
                format!("Installed {ide_name} {plugin_or_extension}"),
            )];
        }
    } else if let Some(client) = ide_client {
        let ide_name = crate::utils::ide::get_ide_client_name(Some(client))
            .unwrap_or_else(|| "IDE".to_string());
        if client.connection_type() == McpServerConnectionType::Connected {
            return vec![status_property(
                "IDE",
                format!("Connected to {ide_name} extension"),
            )];
        }
        return vec![status_property(
            "IDE",
            format!("{} Not connected to {ide_name}", figures().cross),
        )];
    }

    Vec::new()
}

fn sandbox_status_properties(settings: &SettingsJson) -> Vec<StatusPropertyData> {
    sandbox_status_properties_for_audience(settings, crate::utils::build_profile::build_audience())
}

fn sandbox_status_properties_for_audience(
    settings: &SettingsJson,
    audience: crate::utils::build_profile::BuildAudience,
) -> Vec<StatusPropertyData> {
    if !crate::utils::build_profile::audience_has_internal_capability(
        audience,
        crate::utils::build_profile::InternalCapability::Ui,
    ) {
        return Vec::new();
    }

    let enabled = settings
        .sandbox
        .as_ref()
        .and_then(|sandbox| sandbox.get("enabled"))
        .and_then(|enabled| enabled.as_bool())
        .unwrap_or(false);

    vec![status_property(
        "Bash Sandbox",
        if enabled { "Enabled" } else { "Disabled" },
    )]
}

/// Maps to: CC `utils/status.tsx:148-182` `buildMcpProperties`.
fn mcp_status_properties(mcp_clients: &[McpServerConnection]) -> Vec<StatusPropertyData> {
    let mut connected = 0usize;
    let mut pending = 0usize;
    let mut needs_auth = 0usize;
    let mut failed = 0usize;

    for client in mcp_clients.iter().filter(|client| client.name() != "ide") {
        match client.connection_type() {
            McpServerConnectionType::Connected => connected += 1,
            McpServerConnectionType::Pending => pending += 1,
            McpServerConnectionType::NeedsAuth => needs_auth += 1,
            McpServerConnectionType::Failed | McpServerConnectionType::Disabled => failed += 1,
        }
    }

    let mut parts = Vec::new();
    if connected > 0 {
        parts.push(format!("{connected} connected"));
    }
    if needs_auth > 0 {
        parts.push(format!("{needs_auth} need auth"));
    }
    if pending > 0 {
        parts.push(format!("{pending} pending"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }

    if parts.is_empty() {
        Vec::new()
    } else {
        vec![status_property(
            "MCP servers",
            format!("{} · /mcp", parts.join(", ")),
        )]
    }
}

fn ide_display_name(ide_type: Option<&str>) -> String {
    let Some(ide_type) = ide_type.map(str::trim).filter(|value| !value.is_empty()) else {
        return "IDE".to_string();
    };

    match ide_type.to_ascii_lowercase().as_str() {
        "code" | "vscode" | "visual-studio-code" => "VS Code".to_string(),
        "cursor" => "Cursor".to_string(),
        "windsurf" => "Windsurf".to_string(),
        "antigravity" => "Antigravity".to_string(),
        "intellij" | "intellijidea" | "idea" => "IntelliJ IDEA".to_string(),
        "pycharm" => "PyCharm".to_string(),
        "webstorm" => "WebStorm".to_string(),
        "phpstorm" => "PhpStorm".to_string(),
        "rubymine" => "RubyMine".to_string(),
        "goland" => "GoLand".to_string(),
        "clion" => "CLion".to_string(),
        "rider" => "Rider".to_string(),
        "androidstudio" | "android-studio" => "Android Studio".to_string(),
        other => other
            .split(|ch: char| matches!(ch, '-' | '_' | '.'))
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn is_jetbrains_ide(ide_type: Option<&str>) -> bool {
    ide_type
        .map(|ide_type| {
            matches!(
                ide_type.trim().to_ascii_lowercase().as_str(),
                "intellij"
                    | "intellijidea"
                    | "idea"
                    | "pycharm"
                    | "webstorm"
                    | "phpstorm"
                    | "rubymine"
                    | "goland"
                    | "clion"
                    | "rider"
                    | "androidstudio"
                    | "android-studio"
            )
        })
        .unwrap_or(false)
}

fn status_property(label: &'static str, value: impl Into<String>) -> StatusPropertyData {
    StatusPropertyData {
        label: Some(label),
        value: value.into(),
    }
}

#[derive(Default, Props)]
struct StatusPropertyProps {
    label: Option<&'static str>,
    value: String,
}

#[component]
fn StatusProperty(props: &StatusPropertyProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    element! {
        View(flex_direction: FlexDirection::Row) {
            #(props.label.map(|label| element! {
                View(width: 20u32) {
                    Text(content: label, color: theme.inactive)
                }
            }))
            Text(content: props.value.clone(), color: theme.text)
        }
    }
}
