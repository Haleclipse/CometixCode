//! `/mcp` command seam.
//! Maps to: CC `commands/mcp/mcp.tsx`.
//!
//! Item-2 state delegates UI to `components/mcp/MCPSettings.tsx` and
//! `MCPReconnect.tsx` equivalents. Toggle/reconnect dispatch stays at the
//! command/component seam and forwards runtime work to `services/mcp/*`, matching
//! official `useMcpToggleEnabled()` / `useMcpReconnect()` boundaries.

use crate::components::mcp::MCPSettings;
use crate::components::mcp::mcp_reconnect::MCPReconnect;
use crate::services::mcp::types::{McpServerConnection, McpServerConnectionType};
use iocraft::prelude::*;

#[cfg(test)]
pub const NO_MCP_SERVERS_CONFIGURED: &str =
    crate::components::mcp::mcp_settings::NO_MCP_SERVERS_CONFIGURED;

/// Maps to: CC `mcp.tsx:66` `args.trim().split(/\s+/)`, JS whitespace. Blank
/// `args` split to CC's `[""]`, which no branch matches; the empty list here
/// reaches the same external-build `MCPSettings` (CC's internal-audience
/// redirect to `PluginSettings`, `:93-102`, is not ported).
fn parts(args: &str) -> Vec<&str> {
    use crate::utils::string_utils::{JsTrim, is_js_whitespace};
    args.js_trim()
        .split(is_js_whitespace)
        .filter(|part| !part.is_empty())
        .collect()
}

/// Returns the official `onComplete(...)` output for the current no-client MCP
/// state. This mirrors the visible strings from `MCPSettings`, `MCPToggle`, and
/// `MCPReconnect` without instantiating MCP clients or touching settings.
#[cfg(test)]
fn local_output_for_args(args: &str) -> String {
    let parts = parts(args);
    match parts.as_slice() {
        [] | ["no-redirect"] => NO_MCP_SERVERS_CONFIGURED.to_string(),
        ["reconnect", rest @ ..] if !rest.is_empty() => {
            format!("MCP server \"{}\" not found", rest.join(" "))
        }
        ["enable"] => "All MCP servers are already enabled".to_string(),
        ["disable"] => "All MCP servers are already disabled".to_string(),
        ["enable", rest @ ..] | ["disable", rest @ ..] if !rest.is_empty() => {
            let target = rest.join(" ");
            if target == "all" {
                if parts[0] == "enable" {
                    "All MCP servers are already enabled".to_string()
                } else {
                    "All MCP servers are already disabled".to_string()
                }
            } else {
                format!("MCP server \"{target}\" not found")
            }
        }
        _ => NO_MCP_SERVERS_CONFIGURED.to_string(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct McpTogglePlan {
    names: Vec<String>,
    result: String,
}

/// Maps to: CC `commands/mcp/mcp.tsx#MCPToggle` target selection and
/// `onComplete(...)` string generation.
fn mcp_toggle_plan_for_clients(
    action: &str,
    target: &str,
    clients: &[McpServerConnection],
) -> McpTogglePlan {
    let is_enabling = action == "enable";
    let clients = clients
        .iter()
        .filter(|client| client.name() != "ide")
        .collect::<Vec<_>>();
    let names = if target == "all" {
        clients
            .iter()
            .filter(|client| {
                if is_enabling {
                    client.connection_type() == McpServerConnectionType::Disabled
                } else {
                    client.connection_type() != McpServerConnectionType::Disabled
                }
            })
            .map(|client| client.name().to_owned())
            .collect::<Vec<_>>()
    } else {
        clients
            .iter()
            .filter(|client| client.name() == target)
            .map(|client| client.name().to_owned())
            .collect::<Vec<_>>()
    };

    let result = if names.is_empty() {
        if target == "all" {
            format!(
                "All MCP servers are already {}",
                if is_enabling { "enabled" } else { "disabled" }
            )
        } else {
            format!("MCP server \"{target}\" not found")
        }
    } else if target == "all" {
        format!(
            "{} {} MCP server(s)",
            if is_enabling { "Enabled" } else { "Disabled" },
            names.len()
        )
    } else {
        format!(
            "MCP server \"{target}\" {}",
            if is_enabling { "enabled" } else { "disabled" }
        )
    };

    McpTogglePlan { names, result }
}

fn dispatch_mcp_toggle_plan(
    plan: &McpTogglePlan,
    toggle_mcp_server: crate::services::mcp::mcp_connection_manager::ToggleMcpServer,
) {
    if plan.names.is_empty() {
        return;
    }

    for name in plan.names.clone() {
        // Maps to: CC `commands/mcp/mcp.tsx:21,` — dispatch through
        // `useMcpToggleEnabled()`. The manager owns config lookup (cached
        // getGlobalConfig-equivalent), pending update, persisted enable
        // mutation, and reconnect/disable lifecycle.
        let toggle_mcp_server = toggle_mcp_server.clone();
        tokio::spawn(async move {
            let _ = toggle_mcp_server.call(&name).await;
        });
    }
}

#[derive(Default, Props)]
pub struct McpCommandProps<'a> {
    pub args: String,
    /// CC `onDone`, which `call` hands to every panel as `onComplete`.
    pub on_done: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
}

/// Maps to: CC `commands/mcp/mcp.tsx:60-105` `call`, with `MCPToggle`'s
/// state (`:11-58`) for `enable`/`disable`.
#[component]
pub fn McpCommand<'a>(
    props: &mut McpCommandProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // Maps to: CC `commands/mcp/mcp.tsx:20-21` — `useAppState(s => s.mcp.clients)`
    // for the read and `useMcpToggleEnabled()` for the write. There is no
    // `useMcp` at the source.
    let mcp_clients =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.mcp.clients.clone());
    let toggle_mcp_server =
        crate::services::mcp::mcp_connection_manager::use_mcp_toggle_enabled(&mut hooks);
    let mut pending_result =
        hooks.use_state(|| Option::<crate::types::command::LocalCommandUiDone>::None);
    let mut did_run_effect = hooks.use_state(|| false);

    let pending_result_value = { pending_result.read().clone() };
    if let Some(result) = pending_result_value {
        pending_result.set(None);
        (props.on_done)(result);
    }

    let arg_parts = parts(&props.args);

    if arg_parts.is_empty() || arg_parts.first() == Some(&"no-redirect") {
        let complete_state = pending_result;
        return element! {
            MCPSettings(on_complete: move |done| {
                let mut complete_state = complete_state;
                complete_state.set(Some(done));
            })
        }
        .into_any();
    }

    if let ["reconnect", rest @ ..] = arg_parts.as_slice() {
        if !rest.is_empty() {
            let complete_state = pending_result;
            return element! {
                MCPReconnect(
                    server_name: rest.join(" "),
                    on_complete: move |done| {
                        let mut complete_state = complete_state;
                        complete_state.set(Some(done));
                    },
                )
            }
            .into_any();
        }
    }

    if matches!(arg_parts.first().copied(), Some("enable" | "disable")) {
        let action = arg_parts[0];
        let target = if arg_parts.len() > 1 {
            arg_parts[1..].join(" ")
        } else {
            "all".to_string()
        };
        let plan = mcp_toggle_plan_for_clients(action, &target, &mcp_clients);
        if !did_run_effect.get() {
            did_run_effect.set(true);
            dispatch_mcp_toggle_plan(&plan, toggle_mcp_server);
            // CC mcp.tsx:38-54: both results are the default display.
            (props.on_done)(crate::types::command::LocalCommandUiDone {
                result: Some(plan.result.clone()),
                ..Default::default()
            });
        }
        return element! { View {} }.into_any();
    }

    let complete_state = pending_result;
    element! {
        MCPSettings(on_complete: move |done| {
            let mut complete_state = complete_state;
            complete_state.set(Some(done));
        })
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::command::LocalCommandUiDone;
    use crate::utils::test_env::TEST_ENV_LOCK;
    use crate::utils::theme;
    use futures::StreamExt;
    use std::sync::Arc;

    fn app_state_with_mcp_clients(
        clients: Vec<McpServerConnection>,
    ) -> crate::state::app_state_store::AppState {
        crate::state::app_state_store::AppState {
            mcp: Arc::new(crate::state::app_state_store::McpState {
                clients,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn mcp_outputs_match_official_no_client_on_complete_paths() {
        assert_eq!(local_output_for_args(""), NO_MCP_SERVERS_CONFIGURED);
        assert_eq!(
            local_output_for_args("no-redirect"),
            NO_MCP_SERVERS_CONFIGURED
        );
        assert_eq!(
            local_output_for_args("enable"),
            "All MCP servers are already enabled"
        );
        assert_eq!(
            local_output_for_args("disable"),
            "All MCP servers are already disabled"
        );
        assert_eq!(
            local_output_for_args("enable docs server"),
            "MCP server \"docs server\" not found"
        );
        assert_eq!(
            local_output_for_args("reconnect docs"),
            "MCP server \"docs\" not found"
        );
    }

    /// CC `mcp.tsx:66` `args.trim().split(/\s+/)`: JS trim takes U+FEFF and
    /// `\s` does not match U+0085 (Node 24 and Bun 1.4 both give
    /// `["enable\u0085x","y"]`).
    #[test]
    fn mcp_args_split_matches_official_js_whitespace() {
        assert_eq!(
            parts("\u{feff}enable\u{85}x y "),
            vec!["enable\u{85}x", "y"]
        );
    }

    #[test]
    fn mcp_toggle_plan_matches_official_mcp_toggle_selection_and_copy() {
        use crate::services::mcp::types::{ScopedMcpServerConfig, Transport};

        let ide_config = ScopedMcpServerConfig {
            transport: Transport::SseIde,
            command: None,
            url: Some("http://127.0.0.1:1234/sse".to_string()),
            ide_name: Some("IDE".to_string()),
            ..ScopedMcpServerConfig::stdio_for_test("unused")
        };
        let clients = vec![
            McpServerConnection::connected_for_test(
                "enabled",
                ScopedMcpServerConfig::stdio_for_test("enabled-mcp"),
            ),
            McpServerConnection::disabled(
                "disabled",
                ScopedMcpServerConfig::stdio_for_test("disabled-mcp"),
            ),
            McpServerConnection::connected_for_test("ide", ide_config),
        ];

        assert_eq!(
            mcp_toggle_plan_for_clients("enable", "all", &clients),
            McpTogglePlan {
                names: vec!["disabled".to_string()],
                result: "Enabled 1 MCP server(s)".to_string(),
            }
        );
        assert_eq!(
            mcp_toggle_plan_for_clients("disable", "all", &clients),
            McpTogglePlan {
                names: vec!["enabled".to_string()],
                result: "Disabled 1 MCP server(s)".to_string(),
            }
        );
        assert_eq!(
            mcp_toggle_plan_for_clients("enable", "enabled", &clients),
            McpTogglePlan {
                names: vec!["enabled".to_string()],
                result: "MCP server \"enabled\" enabled".to_string(),
            }
        );
        assert_eq!(
            mcp_toggle_plan_for_clients("disable", "missing", &clients).result,
            "MCP server \"missing\" not found"
        );
    }

    /// Drives `app` until its panel calls onDone, sending Esc once a frame
    /// shows `esc_after` (when given). Returns the onDone and every frame
    /// rendered before it; the onDone ends the wait because it need not
    /// change the frame (iocraft skips identical ones).
    fn drive_to_on_done(
        app: impl FnOnce(async_channel::Sender<LocalCommandUiDone>) -> AnyElement<'static>,
        esc_after: Option<&str>,
    ) -> (Option<LocalCommandUiDone>, Vec<String>) {
        use futures::future::{Either, select};
        let (done_tx, done_rx) = async_channel::unbounded();
        let (keys, events) = async_channel::unbounded();
        let mut app = app(done_tx);
        futures::executor::block_on(async move {
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(120, 24),
            ));
            let mut frames = Vec::new();
            let mut esc_after = esc_after;
            loop {
                match select(render_loop.next(), Box::pin(done_rx.recv())).await {
                    Either::Right((done, _)) => break (done.ok(), frames),
                    Either::Left((None, _)) => break (None, frames),
                    Either::Left((Some(canvas), _)) => {
                        let text = canvas.to_string();
                        if esc_after.is_some_and(|needle| text.contains(needle)) {
                            esc_after = None;
                            keys.try_send(TerminalEvent::Key(KeyEvent::new(
                                KeyEventKind::Press,
                                KeyCode::Esc,
                            )))
                            .expect("event channel open");
                        }
                        frames.push(text);
                    }
                }
            }
        })
    }

    /// Renders `/mcp <args>` over the default AppState, which has no MCP
    /// clients, and returns what it completed with and the frames before.
    fn render_panel_without_clients(args: &str) -> (Option<LocalCommandUiDone>, Vec<String>) {
        let args = args.to_string();
        drive_to_on_done(
            move |done_tx| {
                let current_theme = *theme::current();
                element! {
                    ContextProvider(value: Context::owned(current_theme)) {
                        crate::state::app_state::AppStateProvider(
                            children: crate::state::app_state::ProviderChildren::new(move || {
                                let done_tx = done_tx.clone();
                                element! {
                                    crate::services::mcp::mcp_connection_manager::McpConnectionManager() {
                                        McpCommand(
                                            args: args.clone(),
                                            on_done: move |done| done_tx.try_send(done).expect("done channel open"),
                                        )
                                    }
                                }.into_any()
                            }),
                        )
                    }
                }
                .into_any()
            },
            None,
        )
    }

    #[test]
    fn mcp_panel_no_servers_completes_with_official_message_without_ui_only_panel() {
        // A server configured but not in `mcp.clients` is not listed: the
        // settings view reads AppState only, as CC's does.
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let mut global_config = crate::utils::config::GlobalConfig::default();
        global_config.mcp_servers = Some(serde_json::json!({"docs":{"command":"docs-mcp"}}));
        crate::utils::config::set_test_global_config(Some(global_config));

        let (done, frames) = render_panel_without_clients("");
        crate::utils::config::set_test_global_config(None);

        // CC MCPSettings.tsx:140: the default display.
        assert_eq!(
            done,
            Some(LocalCommandUiDone {
                result: Some(NO_MCP_SERVERS_CONFIGURED.to_string()),
                ..Default::default()
            })
        );
        for frame in &frames {
            assert!(!frame.contains("UI-only build"), "canvas=\n{frame}");
            assert!(!frame.contains("Manage MCP servers"), "canvas=\n{frame}");
        }
    }

    /// CC `commands/mcp/mcp.tsx:20`: `/mcp enable|disable` reads
    /// `s.mcp.clients` and nothing else; its result is the default display
    /// (`:38-54`).
    #[test]
    fn mcp_toggle_without_clients_reports_the_server_not_found() {
        let (done, _) = render_panel_without_clients("disable docs");
        assert_eq!(
            done,
            Some(LocalCommandUiDone {
                result: Some("MCP server \"docs\" not found".to_string()),
                ..Default::default()
            })
        );
    }

    #[test]
    fn mcp_panel_unknown_args_falls_back_to_live_settings_state_like_official_call() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let temp_dir =
            std::env::temp_dir().join(format!("cometix-mcp-panel-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp_dir).unwrap();

        // MCPSettings reads agent definitions from the cwd; a scratch cwd keeps
        // the repository's own `.claude/agents` out of the server list.
        struct CwdGuard(std::path::PathBuf);
        impl Drop for CwdGuard {
            fn drop(&mut self) {
                let _ = std::env::set_current_dir(&self.0);
            }
        }

        let _cwd = CwdGuard(std::env::current_dir().unwrap());
        std::env::set_current_dir(&temp_dir).unwrap();
        // The `.mcp.json` walk starts at `getCwd()` (`config.ts:915`).
        let _project = crate::utils::test_env::PinnedProjectDir::at(&temp_dir);

        let current_theme = *theme::current();
        let initial_state = app_state_with_mcp_clients(vec![McpServerConnection::pending(
            "docs",
            crate::services::mcp::types::ScopedMcpServerConfig::stdio_for_test("docs-mcp"),
        )]);

        let mut app = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                // AppStateProvider is OUTSIDE the manager, matching
                // production nesting (Provider -> REPL -> manager). The
                // configured server is already a `pending` record in
                // `mcp.clients`, as `initializeServersAsPending` leaves it
                // before the settings view can render.
                crate::state::app_state::AppStateProvider(
                    initial_state: Some(initial_state),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        crate::services::mcp::mcp_connection_manager::McpConnectionManager() {
                            McpCommand(args: "unexpected".to_string())
                        }
                    }.into_any()),
                )
            }
        };
        // CC lists the servers once `prepareServers` settles
        // (`MCPSettings.tsx:46-131`), a frame after the first.
        let text = futures::executor::block_on(async {
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(futures::stream::pending()).with_size(120, 40),
            ));
            loop {
                let text = render_loop
                    .next()
                    .await
                    .expect("the panel ended")
                    .to_string();
                if text.contains("1 server") {
                    break text;
                }
            }
        });

        assert!(text.contains("Manage MCP servers"), "canvas=\n{text}");
        assert!(text.contains("1 server"), "canvas=\n{text}");
        assert!(text.contains("docs"), "canvas=\n{text}");
        assert!(!text.contains("0 servers"), "canvas=\n{text}");
        assert_eq!(
            text.matches("↑↓ to navigate").count(),
            1,
            "the command wrapper must not duplicate MCPListPanel's footer: canvas=\n{text}"
        );

        let _ = std::fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn mcp_panel_esc_completes_through_mcp_settings_without_outer_footer_or_cancel_owner() {
        let initial_state = app_state_with_mcp_clients(vec![McpServerConnection::pending(
            "docs",
            crate::services::mcp::types::ScopedMcpServerConfig::stdio_for_test("docs-mcp"),
        )]);
        let (done, _) = drive_to_on_done(
            move |done_tx| {
                let current_theme = *theme::current();
                element! {
                    ContextProvider(value: Context::owned(
                        crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
                    )) {
                        ContextProvider(value: Context::owned(current_theme)) {
                            // The pending client this test drives Esc against
                            // is a `mcp.clients` record, which is all the
                            // settings view reads (CC `MCPSettings.tsx:32-34`).
                            crate::state::app_state::AppStateProvider(
                                initial_state: Some(initial_state),
                                children: crate::state::app_state::ProviderChildren::new(move || {
                                    let done_tx = done_tx.clone();
                                    element! {
                                        crate::services::mcp::mcp_connection_manager::McpConnectionManager() {
                                            McpCommand(
                                                args: String::new(),
                                                on_done: move |done| done_tx.try_send(done).expect("done channel open"),
                                            )
                                        }
                                    }.into_any()
                                }),
                            )
                        }
                    }
                }
                .into_any()
            },
            Some("Manage MCP servers"),
        );

        // CC MCPListPanel.tsx:134-138: the list's cancel is system.
        assert_eq!(
            done,
            Some(LocalCommandUiDone {
                result: Some("MCP dialog dismissed".to_string()),
                display: Some(crate::types::command::CommandResultDisplay::System),
                ..Default::default()
            })
        );
    }
}
