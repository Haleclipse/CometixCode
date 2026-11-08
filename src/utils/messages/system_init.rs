//! SDK `system/init` message construction.
//!
//! Maps to CC `utils/messages/systemInit.ts:1-95`.

/// Maps to: CC `sdkCompatToolName(name)` (`utils/messages/systemInit.ts:23-25`):
/// SDK consumers still see the Agent tool under its legacy name.
pub(crate) fn sdk_compat_tool_name(name: &str) -> &str {
    if name == crate::tools::agent_tool::constants::AGENT_TOOL_NAME {
        crate::tools::agent_tool::constants::LEGACY_AGENT_TOOL_NAME
    } else {
        name
    }
}

fn mcp_server_statuses(state: &crate::state::app_state_store::McpState) -> Vec<serde_json::Value> {
    state
        .clients
        .iter()
        .map(|server| {
            let status = server.connection_type().as_str();
            serde_json::json!({"name": server.name(), "status": status})
        })
        .collect()
}

fn sdk_api_key_source() -> &'static str {
    match crate::utils::auth::get_anthropic_api_key_with_source(
        crate::utils::auth::GetAnthropicApiKeyOptions {
            skip_retrieving_key_from_api_key_helper: true,
        },
    )
    .source
    {
        crate::utils::auth::ApiKeySource::None => "none",
        crate::utils::auth::ApiKeySource::AnthropicApiKey => "ANTHROPIC_API_KEY",
        crate::utils::auth::ApiKeySource::ApiKeyHelper => "apiKeyHelper",
        crate::utils::auth::ApiKeySource::LoginManagedKey => "/login managed key",
    }
}

/// Maps to CC `utils/messages/systemInit.ts:53-95`
/// `buildSystemInitMessage(...)`.
pub(crate) fn build_system_init_message(
    context: &crate::tool::ToolUseContext,
) -> serde_json::Value {
    // CC `systemInit.ts:60` `cwd: getCwd()`.
    let cwd = crate::utils::cwd::get_cwd();
    let tools = context
        .tools
        .iter()
        .map(|tool| sdk_compat_tool_name(&tool.name).to_string())
        .collect::<Vec<_>>();
    let mcp_servers = mcp_server_statuses(&context.mcp_state);
    // CC `systemInit.ts:69-71`: the command's own `name` (an MCP prompt is
    // `mcp__server__prompt`, not its display name).
    let commands = context
        .commands
        .iter()
        .filter(|command| command.user_invocable)
        .map(|command| command.name.to_string())
        .collect::<Vec<_>>();
    let agents = context
        .agent_definitions
        .active_agents
        .iter()
        .map(|agent| agent.agent_type.clone())
        .collect::<Vec<_>>();
    let settings = crate::utils::settings::get_initial_settings();
    serde_json::json!({
        "type": "system",
        "subtype": "init",
        "cwd": cwd,
        "session_id": crate::bootstrap::state::get_session_id(),
        "tools": tools,
        "mcp_servers": mcp_servers,
        "model": context.main_loop_model.clone().unwrap_or_else(
            crate::utils::model::model::get_main_loop_model
        ),
        "permissionMode": crate::utils::permissions::permission_mode::to_external_permission_mode(
            context.tool_permission_context.mode
        ),
        "slash_commands": commands,
        "apiKeySource": sdk_api_key_source(),
        "betas": [],
        "claude_code_version": env!("CARGO_PKG_VERSION"),
        "output_style": settings.output_style.as_deref().unwrap_or(
            crate::constants::output_styles::DEFAULT_OUTPUT_STYLE_NAME
        ),
        "agents": agents,
        "skills": [],
        "plugins": [],
        "uuid": uuid::Uuid::new_v4().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `systemInit.ts:69-71` lists `c.name`: an MCP prompt goes out as
    /// `mcp__server__prompt`, not as its `server:prompt (MCP)` display name.
    #[test]
    fn slash_commands_list_command_names_like_official() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let mut context = crate::tool::ToolUseContext::default();
        context.commands =
            std::sync::Arc::new(vec![crate::services::mcp::client::mcp_command_for_test(
                "docs",
                "summarize",
                None,
                &[],
            )]);
        let init = build_system_init_message(&context);
        assert_eq!(
            init["slash_commands"],
            serde_json::json!(["mcp__docs__summarize"])
        );
    }
}
