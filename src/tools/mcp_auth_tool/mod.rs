//! Maps to: CC `tools/McpAuthTool/McpAuthTool.ts`.

/// Maps to: CC `tools/McpAuthTool/McpAuthTool.ts:27` `McpAuthOutput.status`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpAuthStatus {
    AuthUrl,
    Unsupported,
    Error,
}

/// Maps to: CC `tools/McpAuthTool/McpAuthTool.ts:26-30` `McpAuthOutput`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpAuthOutput {
    pub status: McpAuthStatus,
    pub message: String,
    pub auth_url: Option<String>,
}

/// Rust registry projection of the Tool object returned by
/// CC `tools/McpAuthTool/McpAuthTool.ts:49-215` `createMcpAuthTool`.
pub struct McpAuthTool {
    server_name: String,
    config: crate::services::mcp::types::ScopedMcpServerConfig,
    tool: crate::types::tools::Tool,
    user_facing_name: String,
    tool_use_message: String,
}

/// Maps to: CC `tools/McpAuthTool/McpAuthTool.ts:32-35` `getConfigUrl`.
fn get_config_url(config: &crate::services::mcp::types::ScopedMcpServerConfig) -> Option<&str> {
    config.url.as_deref()
}

/// Maps to: CC `tools/McpAuthTool/McpAuthTool.ts:23` `inputSchema` — a plain
/// `z.object({})`, so a stray key is stripped. The tool spreads no `MCPTool`,
/// so this, not `MCPTool`'s passthrough, is what its parses run.
pub fn input_schema() -> &'static crate::utils::zod::Schema {
    static SCHEMA: std::sync::OnceLock<crate::utils::zod::Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| crate::utils::zod::object(Vec::new()))
}

/// Maps to: CC `tools/McpAuthTool/McpAuthTool.ts:49-215` `createMcpAuthTool`.
pub fn create_mcp_auth_tool(
    server_name: &str,
    config: &crate::services::mcp::types::ScopedMcpServerConfig,
) -> McpAuthTool {
    let transport = config.transport.as_str();
    let location = get_config_url(config)
        .map(|url| format!("{transport} at {url}"))
        .unwrap_or_else(|| transport.to_string());
    let description = format!(
        "The `{server_name}` MCP server ({location}) is installed but requires authentication. Call this tool to start the OAuth flow — you'll receive an authorization URL to share with the user. Once the user completes authorization in their browser, the server's real tools will become available automatically."
    );

    McpAuthTool {
        server_name: server_name.to_string(),
        config: config.clone(),
        user_facing_name: format!("{server_name} - authenticate (MCP)"),
        tool_use_message: format!("Authenticate {server_name} MCP server"),
        // CC `:62-84`: always the prefixed name; `description()` and
        // `prompt()` both return the description; `isReadOnly()` and
        // `isConcurrencySafe()` are false. No title, so
        // `mcp_user_facing_name()` is `:70`'s string.
        tool: crate::types::tools::Tool {
            name: crate::services::mcp::mcp_string_utils::build_mcp_tool_name(
                server_name,
                "authenticate",
            ),
            description: description.clone(),
            // No `inputJSONSchema`: the API gets `zodToJsonSchema(inputSchema)`.
            input_schema: crate::utils::zod_to_json_schema::zod_to_json_schema(input_schema()),
            input_zod_schema: Some(crate::types::tools::InputSchema(input_schema())),
            is_mcp: true,
            mcp_info: Some(crate::types::tools::McpToolInfo {
                server_name: server_name.to_string(),
                tool_name: "authenticate".to_string(),
            }),
            mcp_description: description,
            mcp_connection: Some(crate::types::tools::McpToolConnection::Authenticate {
                server_name: server_name.to_string(),
                config: config.clone(),
            }),
            ..Default::default()
        },
    }
}

impl McpAuthTool {
    /// The tool object `createMcpAuthTool` returns, as it joins `mcp.tools`.
    pub fn tool(&self) -> crate::types::tools::Tool {
        self.tool.clone()
    }

    /// Maps to: CC `tools/McpAuthTool/McpAuthTool.ts:70`
    /// `createMcpAuthTool(...).userFacingName`.
    pub fn user_facing_name(&self) -> &str {
        &self.user_facing_name
    }

    /// Maps to: CC `tools/McpAuthTool/McpAuthTool.ts:72`
    /// `createMcpAuthTool(...).renderToolUseMessage`.
    pub fn render_tool_use_message(&self) -> &str {
        &self.tool_use_message
    }

    /// Maps to: CC `tools/McpAuthTool/McpAuthTool.ts:71`
    /// `createMcpAuthTool(...).maxResultSizeChars`.
    pub fn max_result_size_chars(&self) -> usize {
        10_000
    }

    /// Maps to: CC `tools/McpAuthTool/McpAuthTool.ts:69`
    /// `createMcpAuthTool(...).toAutoClassifierInput`.
    pub fn to_auto_classifier_input(&self) -> &str {
        &self.server_name
    }

    /// Maps to: CC `tools/McpAuthTool/McpAuthTool.ts:82-84`
    /// `createMcpAuthTool(...).checkPermissions` — starting a server's OAuth
    /// flow needs no approval: `{ behavior: 'allow', updatedInput: input }`.
    pub fn check_permissions(
        &self,
        input: &serde_json::Value,
    ) -> crate::utils::permissions::permission_result::PermissionResult {
        crate::utils::permissions::permission_result::PermissionResult::Allow {
            updated_input: Some(input.clone()),
            user_modified: None,
            decision_reason: None,
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        }
    }

    /// Maps to: CC `tools/McpAuthTool/McpAuthTool.ts:85-206`
    /// `createMcpAuthTool(...).call`.
    pub async fn call(&self, context: &crate::tool::ToolUseContext) -> McpAuthOutput {
        use crate::services::mcp::types::Transport;

        if self.config.transport == Transport::ClaudeAiProxy {
            return McpAuthOutput {
                status: McpAuthStatus::Unsupported,
                message: format!(
                    "This is a claude.ai MCP connector. Ask the user to run /mcp and select \"{}\" to authenticate.",
                    self.server_name
                ),
                auth_url: None,
            };
        }

        if self.config.transport != Transport::Sse && self.config.transport != Transport::Http {
            return McpAuthOutput {
                status: McpAuthStatus::Unsupported,
                message: format!(
                    "Server \"{}\" uses {} transport which does not support OAuth from this tool. Ask the user to run /mcp and authenticate manually.",
                    self.server_name,
                    self.config.transport.as_str()
                ),
                auth_url: None,
            };
        }

        let (sender, receiver) = tokio::sync::oneshot::channel::<Result<Option<String>, String>>();
        let sender = std::sync::Arc::new(std::sync::Mutex::new(Some(sender)));
        let url_sender = sender.clone();
        let completion_sender = sender.clone();
        let background_server_name = self.server_name.clone();
        let background_config = self.config.clone();
        let background_app_store = context.app_store.clone();
        tokio::spawn(async move {
            let on_authorization_url = std::sync::Arc::new(move |url: String| {
                if let Ok(mut sender) = url_sender.lock() {
                    if let Some(sender) = sender.take() {
                        let _ = sender.send(Ok(Some(url)));
                    }
                }
            });
            let result = crate::services::mcp::auth::perform_mcp_oauth_flow(
                &background_server_name,
                &background_config,
                crate::services::mcp::auth::McpOAuthFlowOptions {
                    skip_browser_open: true,
                    on_authorization_url: Some(on_authorization_url),
                    ..Default::default()
                },
            )
            .await;
            match result {
                Ok(_) => {
                    if let Ok(mut sender) = completion_sender.lock() {
                        if let Some(sender) = sender.take() {
                            let _ = sender.send(Ok(None));
                        }
                    }
                    // Background continuation: once OAuth completes, reconnect
                    // and swap the real tools into appState. Prefix-based
                    // replacement removes this pseudo-tool since it shares the
                    // `mcp__<server>__` prefix.
                    crate::services::mcp::client::clear_mcp_auth_cache();
                    let result = crate::services::mcp::client::reconnect_mcp_server_impl(
                        &background_server_name,
                        &background_config,
                    )
                    .await;
                    let tool_count = result.tools.len();
                    // CC `:142` — the `setAppState` taken off the context at
                    // `:124`, a no-op for an async subagent.
                    background_app_store.set_app_state(|app| {
                        let mut mcp = (*app.mcp).clone();
                        // Maps to: CC McpAuthTool.ts:146-168, whose updater
                        // intentionally differs from the hook: map existing
                        // clients only; use prefix-only command removal;
                        // retain absent resources.
                        let prefix = format!(
                            "mcp__{}__",
                            crate::services::mcp::normalization::normalize_name_for_mcp(
                                &background_server_name
                            )
                        );
                        if let Some(existing) = mcp
                            .clients
                            .iter_mut()
                            .find(|client| client.name() == background_server_name)
                        {
                            *existing = result.server;
                        }
                        mcp.tools.retain(|tool| !tool.name.starts_with(&prefix));
                        mcp.tools.extend(result.tools);
                        mcp.commands
                            .retain(|command| !command.name.starts_with(&prefix));
                        mcp.commands.extend(result.commands);
                        if let Some(resources) = result.resources {
                            mcp.resources
                                .insert(background_server_name.clone(), resources);
                        }
                        app.mcp = std::sync::Arc::new(mcp);
                    });
                    tracing::debug!(
                        server = %background_server_name,
                        "OAuth complete, reconnected with {tool_count} tool(s)"
                    );
                }
                Err(error) => {
                    if let Ok(mut sender) = completion_sender.lock() {
                        if let Some(sender) = sender.take() {
                            let _ = sender.send(Err(error.to_string()));
                        }
                    }
                    tracing::warn!(server = %background_server_name, error = %error, "MCP auth pseudo-tool flow failed");
                }
            }
        });

        match receiver.await {
            Ok(Ok(Some(auth_url))) => McpAuthOutput {
                status: McpAuthStatus::AuthUrl,
                message: format!(
                    "Ask the user to open this URL in their browser to authorize the {} MCP server:\n\n{}\n\nOnce they complete the flow, the server's tools will become available automatically.",
                    self.server_name, auth_url
                ),
                auth_url: Some(auth_url),
            },
            Ok(Ok(None)) => McpAuthOutput {
                status: McpAuthStatus::AuthUrl,
                message: format!(
                    "Authentication completed silently for {}. The server's tools should now be available.",
                    self.server_name
                ),
                auth_url: None,
            },
            Ok(Err(error)) => McpAuthOutput {
                status: McpAuthStatus::Error,
                message: format!(
                    "Failed to start OAuth flow for {}: {}. Ask the user to run /mcp and authenticate manually.",
                    self.server_name, error
                ),
                auth_url: None,
            },
            // L1-only branch with no CC counterpart: a JS Promise.race always
            // settles with a value, but a dropped oneshot sender (background
            // task panic) closes the channel. The copy mirrors the catch-arm
            // framing so the model sees the same guidance shape.
            Err(_) => McpAuthOutput {
                status: McpAuthStatus::Error,
                message: format!(
                    "Failed to start OAuth flow for {}: authentication task ended before producing an authorization URL. Ask the user to run /mcp and authenticate manually.",
                    self.server_name
                ),
                auth_url: None,
            },
        }
    }

    /// Maps to: CC `tools/McpAuthTool/McpAuthTool.ts:207-213`
    /// `mapToolResultToToolResultBlockParam`: the block's content,
    /// `data.message`; the caller builds the row around it.
    pub fn map_tool_result_to_tool_result_block_param(&self, data: &serde_json::Value) -> String {
        // `data` is the tool's own output or what a PostToolUse hook's
        // `updatedMCPToolOutput` replaced it with, so `data.message` may be
        // missing (an empty result) or not a string.
        data.get("message")
            .filter(|message| !message.is_null())
            .map(crate::services::mcp::client::mcp_content_summary)
            .unwrap_or_default()
    }
}

impl McpAuthOutput {
    /// The `data` CC's `call` returns (`McpAuthTool.ts:26-30`): recorded as
    /// `toolUseResult`, and what PostToolUse reads as `tool_response`.
    /// `createMcpAuthTool` defines no renderToolResultMessage, so the render
    /// layer hides the success row by name+status
    /// (`success_tool_result_is_nonvisual`).
    pub fn into_value(self) -> serde_json::Value {
        let mut raw = serde_json::Map::new();
        raw.insert(
            "status".to_string(),
            serde_json::json!(match self.status {
                McpAuthStatus::AuthUrl => "auth_url",
                McpAuthStatus::Unsupported => "unsupported",
                McpAuthStatus::Error => "error",
            }),
        );
        raw.insert("message".to_string(), serde_json::json!(self.message));
        if let Some(auth_url) = self.auth_url {
            raw.insert("authUrl".to_string(), serde_json::json!(auth_url));
        }
        serde_json::Value::Object(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http_config() -> crate::services::mcp::types::ScopedMcpServerConfig {
        crate::services::mcp::types::ScopedMcpServerConfig {
            name: None,
            scope: crate::services::mcp::types::ConfigScope::Local,
            transport: crate::services::mcp::types::Transport::Http,
            command: None,
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            url: Some("https://mcp.example.com".to_string()),
            headers: std::collections::BTreeMap::new(),
            headers_helper: None,
            oauth: None,
            ide_running_in_windows: None,
            ide_name: None,
            auth_token: None,
            id: None,
            plugin_source: None,
        }
    }

    /// Maps to: CC `McpAuthTool.ts:82-84` reached through
    /// `permissions.ts:1215-1216`: the auth tool in the pool allows itself
    /// with its parsed input (`z.object({})` strips a stray key), so starting
    /// a server's OAuth asks no one; a connected server's own tool keeps
    /// `MCPTool`'s passthrough and asks (`MCPTool.ts:56-61`).
    #[test]
    fn the_auth_tool_in_the_pool_needs_no_approval() {
        let auth = create_mcp_auth_tool("linear", &http_config()).tool();
        let mut context = crate::tool::ToolUseContext::default();
        context.tools = vec![auth.clone()];
        let decide = |context: &crate::tool::ToolUseContext, name: &str| {
            crate::utils::permissions::permissions::has_permissions_to_use_tool_with_context(
                crate::utils::permissions::permissions::HasPermissionsToUseToolParams {
                    tool_use_id: "toolu_auth",
                    tool_name: name,
                    mcp_info: auth.mcp_info.as_ref(),
                    input_summary: "",
                    input: &serde_json::json!({"made_up": true}),
                    context: &crate::tool::ToolPermissionContext::default(),
                    messages: &[],
                    app_store: None,
                    local_denial_tracking: None,
                    abort_signal: None,
                },
                Some(context),
            )
        };
        let crate::utils::permissions::permissions::HasPermissionsToUseToolResult::Allow {
            updated_input,
            ..
        } = decide(&context, &auth.name)
        else {
            panic!("the auth tool allows itself");
        };
        assert_eq!(updated_input, Some(serde_json::json!({})));

        // The same name with no auth tool in the pool is an MCP tool CC asks for.
        context.tools.clear();
        assert!(matches!(
            decide(&context, &auth.name),
            crate::utils::permissions::permissions::HasPermissionsToUseToolResult::Ask(_)
        ));
    }

    #[test]
    fn create_mcp_auth_tool_keeps_official_descriptor_copy() {
        let config = http_config();
        let tool = create_mcp_auth_tool("linear", &config);
        let descriptor = tool.tool();
        assert_eq!(descriptor.name, "mcp__linear__authenticate");
        // `McpAuthTool.ts:23`: its own `z.object({})`, not `MCPTool`'s
        // passthrough — a stray key is stripped wherever the input is parsed.
        let schema = crate::services::tools::tool_execution::tool_input_schema(&descriptor)
            .expect("the instance carries its schema");
        assert_eq!(
            crate::utils::zod::safe_parse(schema, &serde_json::json!({"made_up": true})),
            Ok(serde_json::json!({}))
        );
        assert_eq!(
            descriptor.input_schema,
            crate::utils::zod_to_json_schema::zod_to_json_schema(input_schema())
        );
        assert!(descriptor.is_mcp);
        assert!(
            descriptor
                .description
                .contains("http at https://mcp.example.com")
        );
        assert_eq!(descriptor.mcp_description, descriptor.description);
        assert!(!descriptor.mcp_annotations.read_only_hint);
        assert_eq!(tool.user_facing_name(), "linear - authenticate (MCP)");
        assert_eq!(
            descriptor.mcp_user_facing_name().as_deref(),
            Some(tool.user_facing_name())
        );
        assert_eq!(
            tool.render_tool_use_message(),
            "Authenticate linear MCP server"
        );
    }
}
