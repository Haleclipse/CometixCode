//! Maps to: CC `services/mcpServerApproval.tsx`.
//!
//! The approval of the project's `.mcp.json` servers that setup asks for
//! once the workspace is trusted; the dialogs record the answers.

use crate::components::mcp_server_approval_dialog::MCPServerApprovalDialog;
use crate::components::mcp_server_multiselect_dialog::MCPServerMultiselectDialog;
use crate::keybindings::keybinding_provider_setup::KeybindingSetup;
use crate::services::mcp::config::get_mcp_configs_by_scope;
use crate::services::mcp::types::ConfigScope;
use crate::services::mcp::utils::{ProjectMcpServerStatus, get_project_mcp_server_status};
use crate::state::app_state::{AppStateProvider, ProviderChildren};
use iocraft::prelude::*;

/// Maps to: CC `mcpServerApproval.tsx:15-49` `handleMcpjsonServerApprovals`:
/// the element `showSetupScreens` renders for this step, resolving through
/// `on_done`.
pub fn handle_mcpjson_server_approvals(
    on_done: impl FnMut(()) + Send + Sync + 'static,
) -> AnyElement<'static> {
    element! { McpjsonServerApprovals(on_done: on_done) }.into_any()
}

#[derive(Default, Props)]
struct McpjsonServerApprovalsProps<'a> {
    on_done: HandlerMut<'a, ()>,
}

/// Maps to: CC `mcpServerApproval.tsx:15-49`: the project servers still
/// pending, read once as the step starts (`:16-19`); none resolves at once
/// (`:21-23`), one gets `MCPServerApprovalDialog`, more
/// `MCPServerMultiselectDialog`, each under its own `AppStateProvider` and
/// `KeybindingSetup` (`:25-48`).
#[component]
fn McpjsonServerApprovals<'a>(
    props: &mut McpjsonServerApprovalsProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let pending_servers = hooks.use_const(|| {
        get_mcp_configs_by_scope(ConfigScope::Project)
            .servers
            .keys()
            .filter(|server_name| {
                get_project_mcp_server_status(server_name) == ProjectMcpServerStatus::Pending
            })
            .cloned()
            .collect::<Vec<_>>()
    });
    // The dialog's `done`, handed to this body, which holds `on_done`; and
    // whether it has been called, so it is called once.
    let mut dialog_done = hooks.use_state(|| false);
    let mut resolved = hooks.use_state(|| false);
    if (pending_servers.is_empty() || dialog_done.get()) && !resolved.get() {
        resolved.set(true);
        (props.on_done)(());
    }
    if pending_servers.is_empty() {
        return element! { Fragment }.into_any();
    }

    element! {
        AppStateProvider(
            children: ProviderChildren::new(move || {
                let dialog = if let [server_name] = pending_servers.as_slice() {
                    element! {
                        MCPServerApprovalDialog(
                            server_name: server_name.clone(),
                            on_done: move |_| dialog_done.set(true),
                        )
                    }
                    .into_any()
                } else {
                    element! {
                        MCPServerMultiselectDialog(
                            server_names: pending_servers.clone(),
                            on_done: move |_| dialog_done.set(true),
                        )
                    }
                    .into_any()
                };
                element! { KeybindingSetup { #(dialog) } }.into_any()
            }),
        )
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootstrap::state::{get_is_interactive, set_is_interactive};
    use crate::utils::settings::settings_cache::reset_settings_cache;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK, TempProjectDir};
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use std::sync::{Arc, Mutex};

    /// Plays the step in an interactive session's project with `files`;
    /// returns the frames and the `on_done` calls, counted to the end.
    fn play(files: &[(&str, &str)], keys: Vec<KeyBatch>) -> (Vec<String>, usize) {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _non_interactive = [
            "CLAUDE_CODE_NON_INTERACTIVE",
            "COMETIX_NON_INTERACTIVE",
            "COMETIX_NON_INTERACTIVE_SESSION",
        ]
        .map(EnvVarGuard::unset);
        let previous_interactive = get_is_interactive();
        set_is_interactive(true);
        let _project = TempProjectDir::with_files(files);
        reset_settings_cache();
        let dones = Arc::new(Mutex::new(0usize));
        let dones_for_handler = Arc::clone(&dones);
        let app = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                #(handle_mcpjson_server_approvals(move |_| *dones_for_handler.lock().unwrap() += 1))
            }
        }
        .into_any();
        let played = play_keys(app, (120, 30), keys);
        reset_settings_cache();
        set_is_interactive(previous_interactive);
        let frames = played.frames.iter().map(ToString::to_string).collect();
        let dones = *dones.lock().unwrap();
        (frames, dones)
    }

    const MCP_JSON: (&str, &str) = (
        ".mcp.json",
        r#"{"mcpServers": {"fs": {"command": "echo"}, "git": {"command": "echo"}}}"#,
    );

    /// CC `mcpServerApproval.tsx:16-23`: no pending server resolves at once.
    #[test]
    fn no_pending_server_resolves_at_once() {
        let (frames, dones) = play(&[], Vec::new());
        assert_eq!(dones, 1);
        assert!(
            !frames.iter().any(|frame| frame.contains("MCP server")),
            "{frames:?}"
        );
        let (_, dones) = play(
            &[
                MCP_JSON,
                (
                    ".claude/settings.local.json",
                    r#"{"enabledMcpjsonServers": ["fs"], "disabledMcpjsonServers": ["git"]}"#,
                ),
            ],
            Vec::new(),
        );
        assert_eq!(dones, 1);
    }

    /// CC `mcpServerApproval.tsx:27-35`: one pending server gets the single
    /// dialog; its answer resolves the step, once.
    #[test]
    fn one_pending_server_gets_the_approval_dialog() {
        let (frames, dones) = play(
            &[
                MCP_JSON,
                (
                    ".claude/settings.local.json",
                    r#"{"enabledMcpjsonServers": ["git"]}"#,
                ),
            ],
            vec![KeyBatch::after(
                "New MCP server found in .mcp.json: fs",
                vec![TerminalEvent::Key(KeyEvent::new(
                    KeyEventKind::Press,
                    KeyCode::Esc,
                ))],
            )],
        );
        assert_eq!(dones, 1, "{frames:?}");
    }

    /// CC `mcpServerApproval.tsx:36-46`: more get the multiselect dialog.
    #[test]
    fn several_pending_servers_get_the_multiselect_dialog() {
        let (frames, dones) = play(&[MCP_JSON], Vec::new());
        assert!(
            frames
                .iter()
                .any(|frame| frame.contains("2 new MCP servers found in .mcp.json")),
            "{frames:?}"
        );
        assert_eq!(dones, 0);
    }
}
