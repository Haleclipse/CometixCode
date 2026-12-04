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

/// Maps to: CC `SystemInitInputs` (`utils/messages/systemInit.ts:29-39`).
pub(crate) struct SystemInitInputs<'a> {
    pub(crate) tools: &'a [crate::types::tools::Tool],
    pub(crate) mcp_clients: &'a [crate::services::mcp::types::McpServerConnection],
    pub(crate) model: &'a str,
    pub(crate) permission_mode: crate::types::permissions::PermissionMode,
    pub(crate) commands: &'a [crate::commands::Command],
    pub(crate) agents: &'a [crate::tools::agent_tool::load_agents_dir::AgentDefinition],
    pub(crate) skills: &'a [crate::commands::Command],
    pub(crate) plugins: &'a [crate::types::plugin::LoadedPlugin],
    pub(crate) fast_mode: bool,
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
/// `buildSystemInitMessage(inputs)`. Keys go in CC's literal order; `betas`
/// is `getSdkBetas()`, which drops out of the JSON when undefined.
pub(crate) fn build_system_init_message(inputs: SystemInitInputs<'_>) -> serde_json::Value {
    use serde_json::{Value, json};
    let settings = crate::utils::settings::get_initial_settings();
    let output_style = settings
        .output_style
        .as_deref()
        .unwrap_or(crate::constants::output_styles::DEFAULT_OUTPUT_STYLE_NAME);

    let mut init = serde_json::Map::new();
    init.insert("type".into(), json!("system"));
    init.insert("subtype".into(), json!("init"));
    init.insert("cwd".into(), json!(crate::utils::cwd::get_cwd()));
    init.insert(
        "session_id".into(),
        json!(crate::bootstrap::state::get_session_id()),
    );
    init.insert(
        "tools".into(),
        inputs
            .tools
            .iter()
            .map(|tool| json!(sdk_compat_tool_name(&tool.name)))
            .collect(),
    );
    init.insert(
        "mcp_servers".into(),
        inputs
            .mcp_clients
            .iter()
            .map(|client| json!({"name": client.name(), "status": client.connection_type().as_str()}))
            .collect(),
    );
    init.insert("model".into(), json!(inputs.model));
    // `inputs.permissionMode` as given: the internal mode, not its external
    // projection.
    init.insert(
        "permissionMode".into(),
        json!(
            crate::utils::permissions::permission_mode::permission_mode_internal_name(
                inputs.permission_mode
            )
        ),
    );
    // CC `systemInit.ts:69-71`: the command's own `name` (an MCP prompt is
    // `mcp__server__prompt`, not its display name).
    init.insert(
        "slash_commands".into(),
        inputs
            .commands
            .iter()
            .filter(|command| command.user_invocable)
            .map(|command| json!(command.name))
            .collect(),
    );
    init.insert("apiKeySource".into(), json!(sdk_api_key_source()));
    if let Some(betas) = crate::bootstrap::state::get_sdk_betas() {
        init.insert("betas".into(), json!(betas));
    }
    init.insert(
        "claude_code_version".into(),
        json!(env!("CARGO_PKG_VERSION")),
    );
    init.insert("output_style".into(), json!(output_style));
    init.insert(
        "agents".into(),
        inputs
            .agents
            .iter()
            .map(|agent| json!(agent.agent_type))
            .collect(),
    );
    init.insert(
        "skills".into(),
        inputs
            .skills
            .iter()
            .filter(|skill| skill.user_invocable)
            .map(|skill| json!(skill.name))
            .collect(),
    );
    init.insert(
        "plugins".into(),
        inputs
            .plugins
            .iter()
            .map(
                |plugin| json!({"name": plugin.name, "path": plugin.path, "source": plugin.source}),
            )
            .collect(),
    );
    init.insert("uuid".into(), json!(uuid::Uuid::new_v4().to_string()));
    // `messaging_socket_path` is `feature('UDS_INBOX')`-only (`:86-92`), off
    // in production builds.
    init.insert(
        "fast_mode_state".into(),
        json!(crate::utils::fast_mode::get_fast_mode_state(
            Some(inputs.model),
            inputs.fast_mode
        )),
    );
    Value::Object(init)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs<'a>(
        context: &'a crate::tool::ToolUseContext,
        skills: &'a [crate::commands::Command],
    ) -> SystemInitInputs<'a> {
        SystemInitInputs {
            tools: &context.tools,
            mcp_clients: &context.mcp_clients,
            model: "claude-sonnet-4-5",
            permission_mode: context.get_app_state().tool_permission_context.mode,
            commands: &context.commands,
            agents: &context.agent_definitions.active_agents,
            skills,
            plugins: &[],
            fast_mode: false,
        }
    }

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
        let init = build_system_init_message(inputs(&context, &[]));
        assert_eq!(
            init["slash_commands"],
            serde_json::json!(["mcp__docs__summarize"])
        );
    }

    /// CC `systemInit.ts:57-94`: the literal's key order with `betas` absent
    /// while `getSdkBetas()` is undefined and in its place once set, the
    /// permission mode as given (an internal `auto` stays `auto`), only
    /// user-invocable skills, and `fast_mode_state` last.
    #[test]
    fn the_init_message_carries_official_keys_and_values() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let previous_betas = crate::bootstrap::state::get_sdk_betas();
        let context = crate::tool::ToolUseContext::default();
        context.tool_permission_context_mut().mode =
            crate::types::permissions::PermissionMode::Auto;
        let skill = |name: &str, user_invocable| {
            let mut command =
                crate::services::mcp::client::mcp_command_for_test("s", name, None, &[]);
            command.user_invocable = user_invocable;
            command
        };
        let skills = [skill("shown", true), skill("hidden", false)];
        let keys = |init: &serde_json::Value| {
            init.as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
        };

        crate::bootstrap::state::set_sdk_betas(None);
        let init = build_system_init_message(inputs(&context, &skills));
        assert_eq!(
            keys(&init),
            [
                "type",
                "subtype",
                "cwd",
                "session_id",
                "tools",
                "mcp_servers",
                "model",
                "permissionMode",
                "slash_commands",
                "apiKeySource",
                "claude_code_version",
                "output_style",
                "agents",
                "skills",
                "plugins",
                "uuid",
                "fast_mode_state",
            ]
        );
        assert_eq!(init["permissionMode"], "auto");
        assert_eq!(init["skills"], serde_json::json!(["mcp__s__shown"]));
        assert_eq!(init["fast_mode_state"], "off");

        crate::bootstrap::state::set_sdk_betas(Some(vec!["probe-2025-01-01".to_string()]));
        let init = build_system_init_message(inputs(&context, &skills));
        crate::bootstrap::state::set_sdk_betas(previous_betas);
        let keys = keys(&init);
        let api_key_source = keys.iter().position(|key| key == "apiKeySource").unwrap();
        assert_eq!(keys[api_key_source + 1], "betas");
        assert_eq!(init["betas"], serde_json::json!(["probe-2025-01-01"]));
    }
}
