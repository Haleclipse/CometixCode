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
