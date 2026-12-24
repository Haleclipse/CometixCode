//! Maps to: CC `commands/mcp/index.ts`.

pub mod add_command;
pub mod mcp;
pub mod xaa_idp_command;

/// Maps to: CC `commands/mcp/index.ts:3-10` default descriptor: the
/// immediate local UI `/mcp`, its `call` in `mcp.rs` (≙ `mcp.tsx`).
pub fn command() -> crate::commands::Command {
    crate::commands::Command::local_ui("mcp", "Manage MCP servers")
        .argument_hint("[enable|disable [server-name]]")
        .immediate()
        .executable(crate::utils::process_user_input::process_slash_command::call_mcp)
}
