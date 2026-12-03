//! Maps to: CC components/Settings/Status.tsx
//! Status tab — shows session info, model, version, account diagnostics.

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

    element! {
        View(flex_direction: FlexDirection::Column, padding_left: 1u32) {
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
                Some(element! {
                    View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                        Text(content: "System Diagnostics", weight: Weight::Bold)
                        #(diagnostics.into_iter().map(|diagnostic| element! {
                            View(flex_direction: FlexDirection::Row, padding_left: 1u32) {
                                Text(content: figures().warning, color: theme.error, wrap: TextWrap::NoWrap)
                                Text(content: " ")
                                Text(content: diagnostic)
                            }
                        }).collect::<Vec<_>>())
                    }
                })
            })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::mcp::types::{ConfigScope, ScopedMcpServerConfig, Transport};
    use crate::utils::config::GlobalConfig;
    use crate::utils::ide::IDEExtensionInstallationStatus;
    use crate::utils::theme;
    use std::sync::Arc;

    /// The `ide` client's config as the IDE integration builds it: an
    /// `sse-ide` transport carrying the IDE's `ideName`, which is what CC
    /// `getIdeClientName` (`utils/ide.ts:1188-1196`) reads.
    fn ide_config(ide_name: &str) -> ScopedMcpServerConfig {
        ScopedMcpServerConfig {
            scope: ConfigScope::Dynamic,
            transport: Transport::SseIde,
            command: None,
            url: Some("http://127.0.0.1:1234/sse".to_string()),
            ide_name: Some(ide_name.to_string()),
            ..ScopedMcpServerConfig::stdio_for_test("unused")
        }
    }

    /// A connected `ide` client whose `serverInfo.version` is `server_version`.
    fn connected_ide(ide_name: &str, server_version: &str) -> McpServerConnection {
        let mut client = McpServerConnection::connected_for_test("ide", ide_config(ide_name));
        if let McpServerConnection::Connected(connected) = &mut client {
            connected.server_info = Some(rmcp::model::Implementation::new("ide", server_version));
        }
        client
    }

    fn stdio_client(name: &str, connection_type: McpServerConnectionType) -> McpServerConnection {
        let config = ScopedMcpServerConfig::stdio_for_test(&format!("{name}-mcp"));
        match connection_type {
            McpServerConnectionType::Connected => {
                McpServerConnection::connected_for_test(name, config)
            }
            McpServerConnectionType::Failed => McpServerConnection::failed(name, config, None),
            McpServerConnectionType::NeedsAuth => McpServerConnection::needs_auth(name, config),
            McpServerConnectionType::Pending => McpServerConnection::pending(name, config),
            McpServerConnectionType::Disabled => McpServerConnection::disabled(name, config),
        }
    }

    #[test]
    fn ide_status_properties_match_official_installation_and_client_rows_readonly() {
        let connected_ide = connected_ide("Cursor", "1.2.0");
        let status = IDEExtensionInstallationStatus {
            installed: true,
            error: None,
            installed_version: Some("1.3.0".to_string()),
            ide_type: Some("cursor".to_string()),
        };

        assert_eq!(
            ide_status_properties(std::slice::from_ref(&connected_ide), Some(&status)),
            vec![status_property(
                "IDE",
                "Connected to Cursor extension version 1.3.0 (server version: 1.2.0)"
            )]
        );

        let matching_status = IDEExtensionInstallationStatus {
            installed_version: Some("1.2.0".to_string()),
            ..status.clone()
        };
        assert_eq!(
            ide_status_properties(std::slice::from_ref(&connected_ide), Some(&matching_status)),
            vec![status_property(
                "IDE",
                "Connected to Cursor extension version 1.2.0"
            )]
        );

        let error_status = IDEExtensionInstallationStatus {
            installed: false,
            error: Some("permission denied".to_string()),
            installed_version: None,
            ide_type: Some("pycharm".to_string()),
        };
        assert_eq!(
            ide_status_properties(&[], Some(&error_status)),
            vec![status_property(
                "IDE",
                format!(
                    "{} Error installing PyCharm plugin: permission denied\nPlease restart your IDE and try again.",
                    figures().cross
                )
            )]
        );

        let disconnected_ide = McpServerConnection::failed("ide", ide_config("VS Code"), None);
        assert_eq!(
            ide_status_properties(&[disconnected_ide], None),
            vec![status_property(
                "IDE",
                format!("{} Not connected to VS Code", figures().cross)
            )]
        );

        assert_eq!(
            ide_status_properties(std::slice::from_ref(&connected_ide), None),
            vec![status_property("IDE", "Connected to Cursor extension")]
        );
    }

    #[test]
    fn mcp_status_properties_match_official_summary_counts_readonly() {
        let rows = mcp_status_properties(&[
            connected_ide("Cursor", "1.0"),
            stdio_client("memory", McpServerConnectionType::Connected),
            stdio_client("docs", McpServerConnectionType::NeedsAuth),
            stdio_client("repo", McpServerConnectionType::Pending),
            stdio_client("slack", McpServerConnectionType::Failed),
            stdio_client("old", McpServerConnectionType::Disabled),
        ]);

        assert_eq!(
            rows,
            vec![status_property(
                "MCP servers",
                "1 connected, 1 need auth, 1 pending, 2 failed · /mcp"
            )]
        );
        assert!(mcp_status_properties(&[]).is_empty());
    }

    #[test]
    fn sandbox_status_properties_match_official_internal_gate_readonly() {
        use crate::utils::build_profile::BuildAudience;

        let mut settings = SettingsJson::default();
        settings.sandbox = Some(serde_json::json!({ "enabled": true }));

        assert_eq!(
            sandbox_status_properties_for_audience(&settings, BuildAudience::AnthropicInternal,),
            vec![status_property("Bash Sandbox", "Enabled")]
        );

        settings.sandbox = Some(serde_json::json!({ "enabled": false }));
        assert_eq!(
            sandbox_status_properties_for_audience(&settings, BuildAudience::AnthropicInternal,),
            vec![status_property("Bash Sandbox", "Disabled")]
        );
        assert!(
            sandbox_status_properties_for_audience(&settings, BuildAudience::External,).is_empty()
        );
    }

    #[test]
    fn status_reads_readonly_runtime_model_and_session_metadata() {
        crate::utils::config::set_test_global_config(Some(GlobalConfig::default()));
        let mut settings = SettingsJson::default();
        settings.model = Some("opus".to_string());
        let mut initial = crate::state::app_state_store::AppState::default();
        initial.settings = Arc::new(settings);
        let test_store = crate::state::store::AppStore::new(initial, None);

        let text = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(test_store),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        Status(
                            session_id: Some("session-123".to_string()),
                            session_name: Some("Investigation".to_string()),
                        )
                    }.into_any()),
                )
            }
        }
        .render(None)
        .to_string();

        assert!(text.contains("Session name"), "canvas=\n{text}");
        assert!(text.contains("Investigation"), "canvas=\n{text}");
        assert!(text.contains("Session ID"), "canvas=\n{text}");
        assert!(text.contains("session-123"), "canvas=\n{text}");
        assert!(text.contains("Model"), "canvas=\n{text}");
        assert!(text.contains("Opus"), "canvas=\n{text}");
    }

    /// CC `Status.tsx:74-80`: the installation messages (none: `checkInstall`
    /// is not ported), then the installation health — the invalid settings
    /// files — then the memory files.
    #[test]
    fn build_diagnostics_puts_installation_health_before_memory() {
        use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK, TempProjectDir};
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = crate::utils::node_os::tmpdir().join(format!(
            "cometix-status-diagnostics-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(home.join("config")).unwrap();
        std::fs::create_dir_all(home.join("managed")).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", home.join("config"));
        let _managed = EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", home.join("managed"));
        let previous = crate::utils::config::replace_test_global_config(Some(
            crate::utils::config::GlobalConfig::default(),
        ));
        let large = "x".repeat(40_001);
        let project = TempProjectDir::with_files(&[
            ("CLAUDE.md", &large),
            (".claude/settings.json", r#"{"model": 5}"#),
        ]);
        crate::utils::settings::settings_cache::reset_settings_cache();

        let settings_file = project.path().join(".claude").join("settings.json");
        assert_eq!(
            build_diagnostics(),
            vec![
                format!(
                    "Found invalid settings files: {}. They will be ignored.",
                    settings_file.display()
                ),
                "Large CLAUDE.md will impact performance (40.0k chars > 40.0k)".to_string(),
            ]
        );

        crate::utils::config::replace_test_global_config(previous);
        crate::utils::settings::settings_cache::reset_settings_cache();
        let _ = std::fs::remove_dir_all(home);
    }

    /// Status draws the diagnostics Settings hands it.
    fn render_status_with(diagnostics: Option<Vec<String>>) -> String {
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                // Status reads `state.settings` for the model row and
                // `state.mcp` for the IDE/MCP rows; the defaults are the
                // fixture.
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        Status(
                            session_id: Some("session-123".to_string()),
                            session_name: Some("Investigation".to_string()),
                            diagnostics: diagnostics.clone(),
                        )
                    }.into_any()),
                )
            }
        }
        .render(None)
        .to_string()
    }

    /// CC `Status.tsx:154-156`, `:171-190`: the resolved diagnostics under
    /// "System Diagnostics"; nothing while the promise is pending (the
    /// Suspense fallback is `null`) or when it resolved to none.
    #[test]
    fn status_draws_the_diagnostics_once_they_resolve() {
        let text = render_status_with(Some(vec![
            "Found invalid settings files: a.json. They will be ignored.".to_string(),
            "Large CLAUDE.md will impact performance (40.0k chars > 40.0k)".to_string(),
        ]));
        assert!(text.contains("System Diagnostics"), "canvas=\n{text}");
        assert!(
            text.contains("Found invalid settings files: a.json. They will be ignored."),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Large CLAUDE.md will impact performance (40.0k chars > 40.0k)"),
            "canvas=\n{text}"
        );

        for pending_or_empty in [None, Some(Vec::new())] {
            let text = render_status_with(pending_or_empty);
            assert!(text.contains("Session ID"), "canvas=\n{text}");
            assert!(!text.contains("System Diagnostics"), "canvas=\n{text}");
        }
    }

    #[test]
    fn status_renders_readonly_ide_and_mcp_summary_from_app_state_clients() {
        // CC `Status.tsx:114` reads `useAppState(s => s.mcp)` and hands
        // `mcp.clients` to both `buildIDEProperties` and `buildMcpProperties`;
        // with no installation status the IDE row is the client's.
        let initial_state = crate::state::app_state_store::AppState {
            mcp: Arc::new(crate::state::app_state_store::McpState {
                clients: vec![
                    connected_ide("Cursor", "1.2.0"),
                    stdio_client("memory", McpServerConnectionType::Connected),
                    stdio_client("repo", McpServerConnectionType::Failed),
                ],
                ..Default::default()
            }),
            ..Default::default()
        };

        let text = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    initial_state: Some(initial_state),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        Status(
                            session_id: Some("session-123".to_string()),
                            session_name: Some("Investigation".to_string()),
                        )
                    }.into_any()),
                )
            }
        }
        .render(None)
        .to_string();

        assert!(text.contains("IDE"), "canvas=\n{text}");
        assert!(
            text.contains("Connected to Cursor extension"),
            "canvas=\n{text}"
        );
        assert!(!text.contains("extension version"), "canvas=\n{text}");
        assert!(text.contains("MCP servers"), "canvas=\n{text}");
        assert!(
            text.contains("1 connected, 1 failed · /mcp"),
            "canvas=\n{text}"
        );
    }
}
