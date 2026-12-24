//! The MCP server `claude mcp serve` runs over stdio.
//! Maps to: CC `entrypoints/mcp.ts`.
//!
//! A listed call runs without a permission check of its own, as in CC: the
//! connected client decides what to ask for.
//!
//! Differences from CC:
//! - A call that lacks or mistypes a required field, where CC's tool would
//!   throw reading it, is refused in words of this port's own.
//! - `tools/list` carries no `outputSchema`: tools here declare none.
//! - CC spreads the tool object into each entry, so `aliases`, `searchHint`,
//!   `maxResultSizeChars`, `shouldDefer` and `strict` ride along; `rmcp`'s
//!   `Tool` has no place for them.

use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ClientRequest, ContentBlock,
    Implementation, JsonRpcMessage, ListToolsResult, PaginatedRequestParams, ServerCapabilities,
    ServerConfig,
};
use rmcp::service::{RequestContext, RxJsonRpcMessage, ServerInitializeError, TxJsonRpcMessage};
use rmcp::transport::{Transport, async_rw::AsyncRwTransport};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt as _};

use crate::tool::{
    SharedFileStateCache, ToolPermissionContext, ToolPromptOptions, ToolUseContext,
    ValidationResult,
};
use crate::types::message::AssistantMessage;
use crate::types::permissions::{PermissionDecision, PermissionMode};
use crate::types::tools::{Tool, find_tool_by_name};

/// Maps to: CC `MCP_COMMANDS` (`mcp.ts:31`).
fn mcp_commands() -> Arc<Vec<crate::commands::Command>> {
    Arc::new(vec![crate::commands::review::command()])
}

#[derive(Clone)]
struct McpServer {
    debug: bool,
    verbose: bool,
    /// Shared by every call, so an `Edit` sees what an earlier `Read` read.
    read_file_state: SharedFileStateCache,
}

/// Held by a `tools/call` request while its tool runs.
type Running = Arc<tokio::sync::OwnedRwLockReadGuard<()>>;

/// The transport, holding back the end of stdin until the calls in progress
/// are done: CC's server answers however long they take, while `rmcp` allows
/// five seconds once it hears of the end.
struct AnswerBeforeClose<T> {
    inner: T,
    in_flight: Arc<tokio::sync::RwLock<()>>,
    closed: bool,
}

impl<T: Transport<RoleServer>> Transport<RoleServer> for AnswerBeforeClose<T> {
    type Error = T::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleServer>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        self.inner.send(item)
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleServer>> {
        if !self.closed {
            if let Some(mut message) = self.inner.receive().await {
                let is_call = matches!(
                    &message,
                    JsonRpcMessage::Request(request)
                        if matches!(request.request, ClientRequest::CallToolRequest(_))
                );
                if is_call && let Ok(running) = self.in_flight.clone().try_read_owned() {
                    message.insert_extension::<Running>(Arc::new(running));
                }
                return Some(message);
            }
            self.closed = true;
        }
        // Dropped and asked again whenever a reply has to be sent.
        drop(self.in_flight.write().await);
        None
    }

    fn close(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send {
        self.inner.close()
    }
}

impl ServerHandler for McpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new("claude/tengu", crate::constants::product::VERSION),
        )
    }

    /// Maps to: CC the `ListToolsRequestSchema` handler (`mcp.ts:59-97`).
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        // TODO: Also re-expose any MCP tools
        let permission_context = ToolPermissionContext::default();
        let tools = crate::tools::get_tools(&permission_context);
        let listed = tools
            .iter()
            .map(|tool| {
                let description = tool.prompt(&ToolPromptOptions {
                    tool_permission_context: &permission_context,
                    tools: &tools,
                    agents: &[],
                    allowed_agent_types: None,
                });
                let input_schema = tool.input_schema.as_object().cloned().unwrap_or_default();
                rmcp::model::Tool::new(tool.name.clone(), description, Arc::new(input_schema))
            })
            .collect();
        Ok(ListToolsResult::with_all_items(listed))
    }

    /// Maps to: CC the `CallToolRequestSchema` handler (`mcp.ts:99-188`).
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.as_ref();
        // TODO: Also re-expose any MCP tools
        let tools = crate::tools::get_tools(&ToolPermissionContext::default());
        let Some(tool) = find_tool_by_name(&tools, name) else {
            return Err(ErrorData::internal_error(
                format!("Tool {name} not found"),
                None,
            ));
        };
        let tool = tool.clone();
        let args = serde_json::Value::Object(request.arguments.unwrap_or_default());
        // A tool body blocks, so a call gets a thread and a runtime of its
        // own, as in the executor, and its panic is its error.
        let running = context.extensions.get::<Running>().cloned();
        let server = self.clone();
        let worker = tokio::task::spawn_blocking(move || {
            let _running = running;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())?;
            runtime.block_on(server.run_tool(&tool, &tools, args))
        });
        let outcome = match worker.await {
            Ok(outcome) => outcome,
            Err(error) => Err(match error.try_into_panic() {
                Ok(payload) => {
                    crate::services::tools::streaming_tool_executor::panic_payload_message(
                        payload.as_ref(),
                    )
                }
                Err(error) => error.to_string(),
            }),
        };
        let result = match outcome {
            Ok(text) => {
                let mut result = CallToolResult::success(vec![ContentBlock::text(text)]);
                // CC leaves the field off a successful result.
                result.is_error = None;
                result
            }
            Err(text) => {
                crate::utils::log::log_error(crate::utils::log::LogError::new(text.clone()));
                CallToolResult::error(vec![ContentBlock::text(text)])
            }
        };
        Ok(result.into())
    }
}

impl McpServer {
    /// The `try` of CC's call handler: the result text, or the error text.
    async fn run_tool(
        &self,
        tool: &Tool,
        tools: &[Tool],
        args: serde_json::Value,
    ) -> Result<String, String> {
        let name = tool.name.as_str();
        let Some(call) = crate::services::tools::tool_execution::find_tool_call(name) else {
            return Err(format!("Tool {name} is not enabled"));
        };
        let context = self.tool_use_context(tools);
        if !call.is_enabled() {
            return Err(format!("Tool {name} is not enabled"));
        }
        match call.validate_input(&args, &context) {
            ValidationResult::Ok => {}
            ValidationResult::Error { message, .. } => {
                return Err(format!("Tool {name} input is invalid: {message}"));
            }
            // CC's `validateInput` threw.
            ValidationResult::Fatal { message } => return Err(message),
        }
        if let Some(problem) = required_field_problem(&tool.input_schema, &args) {
            return Err(format!("Tool {name} input is invalid: {problem}"));
        }

        let tool_use_id = uuid::Uuid::new_v4().to_string();
        let request = crate::utils::permissions::permissions::mock_permission_request_with_input(
            uuid::Uuid::new_v4().to_string(),
            tool_use_id.clone(),
            name,
            "",
            args.clone(),
            PermissionMode::Default,
        );
        let parent_message = crate::utils::messages::create_assistant_message(String::new());
        // CC hands the tool `hasPermissionsToUseTool`, for the calls it makes itself.
        let can_use_tool = |tool: &Tool,
                            input: &serde_json::Value,
                            context: &ToolUseContext,
                            assistant_message: &AssistantMessage,
                            tool_use_id: &str,
                            force_decision: Option<PermissionDecision>| {
            Ok(context
                .can_use_tool
                .decide(
                    tool,
                    input,
                    context,
                    assistant_message,
                    tool_use_id,
                    force_decision,
                )?
                .expect("the context's canUseTool decides"))
        };
        let result = call
            .call(
                &args,
                &request,
                &context,
                Some(&can_use_tool),
                Some(&parent_message),
                None,
            )
            .await;

        let (content, status) =
            call.map_tool_result_to_tool_result_block_param(&result.data, &tool_use_id);
        if call.thrown_error(&result.data, status).is_some() {
            return Err(thrown_error_text(&result.data, content));
        }
        let data = call
            .tool_use_result(&result.data)
            .unwrap_or(serde_json::Value::String(content));
        serde_json::to_string(&data).map_err(|error| error.to_string())
    }

    /// Maps to: CC `toolUseContext` (`mcp.ts:117-139`).
    fn tool_use_context(&self, tools: &[Tool]) -> ToolUseContext {
        let mut context = ToolUseContext::default();
        // CC's `setAppState: () => {}`.
        context.app_store.writable = false;
        context.commands = mcp_commands();
        context.tools = tools.to_vec();
        context.main_loop_model = Some(crate::utils::model::model::get_main_loop_model());
        context.thinking_config = Some(crate::utils::thinking::ThinkingConfig::Disabled);
        context.is_non_interactive_session = true;
        context.debug = self.debug;
        context.verbose = self.verbose;
        context.read_file_state = self.read_file_state.clone();
        context.can_use_tool =
            crate::utils::permissions::permissions::has_permissions_to_use_tool_callback();
        context
    }
}

/// The first required field the arguments lack or mistype. CC's tools throw
/// when they read one; the parsers here default it and would run, so
/// `TodoWrite {}` would empty the list.
fn required_field_problem(schema: &serde_json::Value, args: &serde_json::Value) -> Option<String> {
    schema["required"]
        .as_array()?
        .iter()
        .filter_map(serde_json::Value::as_str)
        .find_map(|key| {
            let Some(value) = args.get(key) else {
                return Some(format!("missing required parameter `{key}`"));
            };
            let fits = match schema["properties"][key]["type"].as_str() {
                Some("string") => value.is_string(),
                Some("array") => value.is_array(),
                Some("object") => value.is_object(),
                Some("boolean") => value.is_boolean(),
                Some("number" | "integer") => value.is_number(),
                _ => true,
            };
            (!fits).then(|| format!("parameter `{key}` has the wrong type"))
        })
}

/// Maps to: CC the handler's `catch` (`mcp.ts:171-185`): the parts of
/// `getErrorParts`, uncut.
fn thrown_error_text(data: &crate::tool::ToolOutput, content: String) -> String {
    let text = match data {
        crate::tool::ToolOutput::Bash(output) if output.shell_error.is_some() => {
            let error = output.shell_error.clone().map(anyhow::Error::new);
            error
                .map(|error| crate::utils::tool_errors::get_error_parts(&error))
                .unwrap_or_default()
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_string()
        }
        // The other tools hand back the row the error was formatted into.
        _ => crate::utils::messages::extract_tag(&content, "tool_use_error").unwrap_or(content),
    };
    if text.is_empty() {
        "Error".to_string()
    } else {
        text
    }
}

/// Maps to: CC `startMCPServer` (`mcp.ts:35-196`). Returns when the client
/// closes stdin.
pub async fn start_mcp_server(cwd: &str, debug: bool, verbose: bool) -> anyhow::Result<()> {
    crate::utils::shell::set_cwd(std::path::Path::new(cwd), None).map_err(anyhow::Error::msg)?;
    let server = McpServer {
        debug,
        verbose,
        read_file_state: SharedFileStateCache::default(),
    };
    let (stdin, stdout) = rmcp::transport::stdio();
    let transport = AnswerBeforeClose {
        inner: AsyncRwTransport::new_server(stdin, stdout),
        in_flight: Arc::default(),
        closed: false,
    };
    let service = match server.serve(transport).await {
        Ok(service) => service,
        // Stdin closed before a client said anything.
        Err(ServerInitializeError::ConnectionClosed(_)) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    service.waiting().await?;
    Ok(())
}
