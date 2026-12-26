//! MCP client layer.
//! Maps to: CC `services/mcp/client.ts`.
//!
//! Claude Code uses `@modelcontextprotocol/sdk`'s `Client`,
//! `StdioClientTransport`, and `StreamableHTTPClientTransport`. Cometix maps
//! those responsibilities to the official Rust SDK for MCP
//! (`modelcontextprotocol/rust-sdk`, crate `rmcp`). This module owns transport
//! startup, client connection, tool/prompt/resource discovery, reconnect cache
//! invalidation, and MCP tool calls. Session callbacks
//! (`onclose` / notification handlers) are owned by
//! [`crate::services::mcp::use_manage_mcp_connections`] (CC `onConnectionAttempt`). UI
//! components and slash commands must not instantiate transports directly.

use super::elicitation_handler::{
    ElicitationAction, ElicitationMode, ElicitationRequestEvent, ElicitationRequestParams,
    ElicitationResult, ElicitationWaitingDismissAction, ElicitationWaitingState,
    elicitation_request_json, elicitation_result_json, parse_elicit_request, run_elicitation_hooks,
    run_elicitation_result_hooks,
};
use super::types::{
    ConnectedMcpServer, McpServerConnection, McpServerConnectionType, ScopedMcpServerConfig,
    ServerResource, Transport, same_entries,
};
use crate::state::app_state_store::McpState;
// CC's `String(...)` / template-literal conversion on MCP payload fields
// (`client.ts:2505` `String(resultContent.data)`, `:2670`
// `String(result.toolResult)`, and the `${resource.uri}` / `${resource.text}` /
// `${resourceLink.name}` templates inside `transformResultContent`). The
// conversion belongs to the zod carrier's `z.coerce.string()` port, which is the
// only place `Number::toString` (`1`, not `1.0`), `[object Object]`, and the
// array comma-join are implemented.
use crate::utils::zod::js_string;
use serde_json::{Map, Value};

/// Maps to: CC `DEFAULT_MCP_TOOL_TIMEOUT_MS`.
pub const DEFAULT_MCP_TOOL_TIMEOUT_MS: u64 = 100_000_000;

/// Maps to: CC `client.ts:224-229` `getMcpToolTimeoutMs()`:
/// `parseInt(process.env.MCP_TOOL_TIMEOUT || '', 10) ||
/// DEFAULT_MCP_TOOL_TIMEOUT_MS`. A negative value, or one above 2^31-1,
/// would make CC's `setTimeout` time the call out after 1 ms; those take the
/// default here (deviation, `ENV_REDESIGN` D9).
pub fn get_mcp_tool_timeout_ms() -> u64 {
    let parsed = crate::utils::string_utils::js_parse_int(
        &crate::utils::process_env::var("MCP_TOOL_TIMEOUT").unwrap_or_default(),
        Some(10),
    );
    if (1.0..=f64::from(i32::MAX)).contains(&parsed) {
        parsed as u64
    } else {
        DEFAULT_MCP_TOOL_TIMEOUT_MS
    }
}

/// Maps to: CC `services/mcp/client.ts#areMcpConfigsEqual`.
pub fn are_mcp_configs_equal(a: &ScopedMcpServerConfig, b: &ScopedMcpServerConfig) -> bool {
    if a.transport != b.transport {
        return false;
    }

    // CC excludes `scope` because it is provenance metadata, not connection
    // config. The Rust projection compares the remaining connection fields
    // explicitly instead of relying on struct-level PartialEq (which includes
    // scope).
    a.name == b.name
        && a.ide_running_in_windows == b.ide_running_in_windows
        && a.command == b.command
        && a.args == b.args
        && same_entries(&a.env, &b.env)
        && a.url == b.url
        && same_entries(&a.headers, &b.headers)
        && a.headers_helper == b.headers_helper
        && a.oauth == b.oauth
        && a.ide_name == b.ide_name
        && a.auth_token == b.auth_token
        && a.id == b.id
        && a.plugin_source == b.plugin_source
}

/// Maps to: CC `mcpToolInputToAutoClassifierInput(input, toolName)`.
pub fn mcp_tool_input_to_auto_classifier_input(
    input: &Map<String, Value>,
    tool_name: &str,
) -> String {
    if input.is_empty() {
        return tool_name.to_string();
    }
    // `Object.keys` lists integer-like keys first; `String(input[k])` is
    // ECMAScript ToString, not JSON.
    crate::utils::process_env::ecmascript_object_entries(input)
        .into_iter()
        .map(|(key, value)| format!("{key}={}", crate::utils::zod::js_string(value)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Maps to: CC `callMCPTool(...)` `_meta` payload carrying
/// `claudecode/toolUseId` from `extractToolUseId(parentMessage)`.
pub fn mcp_tool_use_id_meta(tool_use_id: &str) -> Map<String, Value> {
    let mut meta = Map::new();
    meta.insert(
        "claudecode/toolUseId".to_string(),
        Value::String(tool_use_id.to_string()),
    );
    meta
}

/// Maps to: CC `services/mcp/client.ts` `inferCompactSchema(value, depth = 2)`.
pub fn infer_compact_schema(value: &Value, depth: i32) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Array(values) => values
            .first()
            .map(|first| format!("[{}]", infer_compact_schema(first, depth - 1)))
            .unwrap_or_else(|| "[]".to_string()),
        Value::Object(object) => {
            if depth <= 0 {
                return "{...}".to_string();
            }
            let props = object
                .iter()
                .take(10)
                .map(|(key, value)| format!("{key}: {}", infer_compact_schema(value, depth - 1)))
                .collect::<Vec<_>>()
                .join(", ");
            let suffix = if object.len() > 10 { ", ..." } else { "" };
            format!("{{{props}{suffix}}}")
        }
        Value::Bool(_) => "boolean".to_string(),
        Value::Number(_) => "number".to_string(),
        Value::String(_) => "string".to_string(),
    }
}

/// Maps to: CC `services/mcp/client.ts` `TransformedMCPResult`.
#[derive(Clone, Debug, PartialEq)]
pub struct TransformedMcpResult {
    pub content: Value,
    pub result_type: crate::utils::mcp_output_storage::McpResultType,
    pub schema: Option<String>,
}

fn json_stringify(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

fn mcp_image_mime_type(mime_type: Option<&str>) -> String {
    let ext = mime_type
        .and_then(|mime_type| mime_type.split('/').nth(1))
        .filter(|ext| !ext.is_empty())
        .unwrap_or("png");
    format!("image/{ext}")
}

fn is_mcp_image_mime_type(mime_type: Option<&str>) -> bool {
    matches!(
        mime_type,
        Some("image/jpeg" | "image/png" | "image/gif" | "image/webp")
    )
}

fn mcp_text_content_block(text: String) -> Value {
    serde_json::json!({ "type": "text", "text": text })
}

fn mcp_image_content_block(data: String, mime_type: Option<&str>) -> Value {
    serde_json::json!({
        "type": "image",
        "source": {
            "data": data,
            "media_type": mcp_image_mime_type(mime_type),
            "type": "base64",
        }
    })
}

fn mcp_resized_image_content_block(data: String, mime_type: Option<&str>) -> anyhow::Result<Value> {
    let resized =
        crate::utils::image_resizer::maybe_resize_and_downsample_image_base64(&data, mime_type)?;
    Ok(mcp_image_content_block(
        crate::utils::image_resizer::resize_result_base64(&resized),
        Some(&resized.media_type),
    ))
}

fn decode_mcp_base64(data: &str) -> anyhow::Result<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|error| anyhow::anyhow!(error))
}

/// Maps to: CC `services/mcp/client.ts` `persistBlobToTextBlock(...)`.
fn persist_blob_to_text_block(
    bytes: anyhow::Result<Vec<u8>>,
    mime_type: Option<&str>,
    server_name: &str,
    source_description: &str,
) -> Vec<Value> {
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(error) => {
            return vec![mcp_text_content_block(format!(
                "{source_description}Binary content ({}, 0 bytes) could not be saved to disk: {error}",
                mime_type.unwrap_or("unknown type")
            ))];
        }
    };
    let persist_id = format!(
        "mcp-{}-blob-{}",
        crate::services::mcp::normalization::normalize_name_for_mcp(server_name),
        uuid::Uuid::new_v4()
    );
    match crate::utils::mcp_output_storage::persist_binary_content(&bytes, mime_type, &persist_id) {
        crate::utils::mcp_output_storage::PersistBinaryResult::Saved(result) => {
            vec![mcp_text_content_block(
                crate::utils::mcp_output_storage::get_binary_blob_saved_message(
                    &result.filepath.to_string_lossy(),
                    mime_type,
                    result.size,
                    source_description,
                ),
            )]
        }
        crate::utils::mcp_output_storage::PersistBinaryResult::Error { error } => {
            vec![mcp_text_content_block(format!(
                "{source_description}Binary content ({}, {} bytes) could not be saved to disk: {error}",
                mime_type.unwrap_or("unknown type"),
                bytes.len()
            ))]
        }
    }
}

/// Maps to: CC `services/mcp/client.ts` `transformResultContent(...)`.
pub fn transform_result_content(
    result_content: &Value,
    server_name: &str,
) -> anyhow::Result<Vec<Value>> {
    let Some(content_type) = result_content.get("type").and_then(Value::as_str) else {
        return Ok(Vec::new());
    };
    match content_type {
        "text" => Ok(vec![mcp_text_content_block(
            result_content
                .get("text")
                .map(js_string)
                .unwrap_or_default(),
        )]),
        "audio" => {
            let data = result_content
                .get("data")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mime_type = result_content.get("mimeType").and_then(Value::as_str);
            Ok(persist_blob_to_text_block(
                decode_mcp_base64(data),
                mime_type,
                server_name,
                &format!("[Audio from {server_name}] "),
            ))
        }
        "image" => {
            let data = result_content
                .get("data")
                .map(js_string)
                .unwrap_or_default();
            let mime_type = result_content.get("mimeType").and_then(Value::as_str);
            // Maps to: CC `transformResultContent(...)` image case calling
            // `maybeResizeAndDownsampleImageBuffer(...)` before emitting the
            // API image block.
            Ok(vec![mcp_resized_image_content_block(data, mime_type)?])
        }
        "resource" => {
            let Some(resource) = result_content.get("resource").and_then(Value::as_object) else {
                return Ok(Vec::new());
            };
            let uri = resource.get("uri").map(js_string).unwrap_or_default();
            let prefix = format!("[Resource from {server_name} at {uri}] ");
            if let Some(text) = resource.get("text") {
                return Ok(vec![mcp_text_content_block(format!(
                    "{prefix}{}",
                    js_string(text)
                ))]);
            }
            if let Some(blob) = resource.get("blob") {
                let blob = js_string(blob);
                let mime_type = resource.get("mimeType").and_then(Value::as_str);
                if is_mcp_image_mime_type(mime_type) {
                    return Ok(vec![
                        mcp_text_content_block(prefix),
                        mcp_resized_image_content_block(blob, mime_type)?,
                    ]);
                }
                return Ok(persist_blob_to_text_block(
                    decode_mcp_base64(&blob),
                    mime_type,
                    server_name,
                    &prefix,
                ));
            }
            Ok(Vec::new())
        }
        "resource_link" => {
            let name = result_content
                .get("name")
                .map(js_string)
                .unwrap_or_default();
            let uri = result_content.get("uri").map(js_string).unwrap_or_default();
            let mut text = format!("[Resource link: {name}] {uri}");
            if let Some(description) = result_content
                .get("description")
                .and_then(Value::as_str)
                .filter(|description| !description.is_empty())
            {
                text.push_str(&format!(" ({description})"));
            }
            Ok(vec![mcp_text_content_block(text)])
        }
        _ => Ok(Vec::new()),
    }
}

/// Maps to: CC `services/mcp/client.ts` `transformMCPResult(...)`.
pub fn transform_mcp_result(
    result: &Value,
    tool: &str,
    name: &str,
) -> anyhow::Result<TransformedMcpResult> {
    if let Some(object) = result.as_object() {
        if let Some(tool_result) = object.get("toolResult") {
            return Ok(TransformedMcpResult {
                content: Value::String(js_string(tool_result)),
                result_type: crate::utils::mcp_output_storage::McpResultType::ToolResult,
                schema: None,
            });
        }

        if object.contains_key("structuredContent") {
            let structured_content = object
                .get("structuredContent")
                .expect("contains_key checked");
            return Ok(TransformedMcpResult {
                content: Value::String(json_stringify(structured_content)),
                result_type: crate::utils::mcp_output_storage::McpResultType::StructuredContent,
                schema: Some(infer_compact_schema(structured_content, 2)),
            });
        }

        if let Some(content) = object.get("content").and_then(Value::as_array) {
            let mut transformed_content = Vec::new();
            for item in content {
                transformed_content.extend(transform_result_content(item, name)?);
            }
            let transformed_value = Value::Array(transformed_content);
            return Ok(TransformedMcpResult {
                schema: Some(infer_compact_schema(&transformed_value, 2)),
                content: transformed_value,
                result_type: crate::utils::mcp_output_storage::McpResultType::ContentArray,
            });
        }
    }

    let message = format!("MCP server \"{name}\" tool \"{tool}\": unexpected response format");
    crate::utils::log::log_mcp_error(name, Value::String(message.clone()));
    Err(crate::utils::errors::TelemetrySafeError {
        message,
        telemetry_message: "MCP tool unexpected response format".to_string(),
    }
    .into())
}

/// The text of an MCP tool's output — what `processMCPResult` left, or what a
/// PostToolUse hook's `updatedMCPToolOutput` replaced it with. A string is
/// what `mapToolResultToToolResultBlockParam` (`MCPTool.ts:70-76`) passes
/// through to the model; an array goes there as its blocks, and this is only
/// its row's text, which leaves an image's data to them.
pub fn mcp_content_summary(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| match block.get("text").and_then(Value::as_str) {
                Some(text) => text.to_string(),
                None if block.get("type").and_then(Value::as_str) == Some("image") => {
                    "[Image]".to_string()
                }
                None => json_stringify(block),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        other => json_stringify(other),
    }
}

/// Maps to: CC `services/mcp/client.ts:2711-2718` `contentContainsImages`.
fn content_contains_images(content: &Value) -> bool {
    matches!(
        content,
        Value::Array(blocks) if blocks.iter().any(|block| block.get("type").and_then(Value::as_str) == Some("image"))
    )
}

/// Maps to: CC `services/mcp/client.ts:2720-2798` `processMCPResult`.
pub async fn process_mcp_result(
    result: &Value,
    tool: &str,
    name: &str,
) -> anyhow::Result<TransformedMcpResult> {
    let mut transformed = transform_mcp_result(result, tool, name)?;
    if name == "ide" {
        return Ok(transformed);
    }

    if !crate::utils::mcp_validation::mcp_content_needs_truncation(&transformed.content).await {
        return Ok(transformed);
    }

    if crate::utils::env_utils::is_env_defined_falsy(
        crate::utils::process_env::var("ENABLE_MCP_LARGE_OUTPUT_FILES").as_deref(),
    ) || content_contains_images(&transformed.content)
    {
        transformed.content =
            crate::utils::mcp_validation::truncate_mcp_content_if_needed(&transformed.content)
                .await;
        return Ok(transformed);
    }

    let persist_id = format!(
        "mcp-{}-{}-{}",
        crate::services::mcp::normalization::normalize_name_for_mcp(name),
        crate::services::mcp::normalization::normalize_name_for_mcp(tool),
        chrono::Utc::now().timestamp_millis()
    );
    let content_string = match &transformed.content {
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_else(|_| json_stringify(other)),
    };
    transformed.content = Value::String(
        match crate::utils::tool_result_storage::persist_tool_result_text(
            &content_string,
            &persist_id,
        ) {
            Ok(result) => {
                let format_description = crate::utils::mcp_output_storage::get_format_description(
                    transformed.result_type,
                    transformed.schema.as_deref(),
                );
                crate::utils::mcp_output_storage::get_large_output_instructions(
                    &result.filepath.to_string_lossy(),
                    result.original_size,
                    &format_description,
                    None,
                )
            }
            Err(error) => format!(
                "Error: result ({} characters) exceeds maximum allowed tokens. Failed to save output to file: {}. If this MCP server provides pagination or filtering tools, use them to retrieve specific portions of the data.",
                crate::utils::mcp_output_storage::format_us_locale_number(
                    content_string.encode_utf16().count()
                ),
                error.error
            ),
        },
    );
    transformed.result_type = crate::utils::mcp_output_storage::McpResultType::ToolResult;
    transformed.schema = None;
    Ok(transformed)
}

/// Maps to: CC `MAX_MCP_DESCRIPTION_LENGTH` in `services/mcp/client.ts`.
pub const MAX_MCP_DESCRIPTION_LENGTH: usize = 2048;

fn truncate_mcp_description(description: Option<String>) -> String {
    let Some(description) = description else {
        return String::new();
    };
    if description.chars().count() > MAX_MCP_DESCRIPTION_LENGTH {
        format!(
            "{}… [truncated]",
            description
                .chars()
                .take(MAX_MCP_DESCRIPTION_LENGTH)
                .collect::<String>()
        )
    } else {
        description
    }
}

/// Maps to: CC `isIncludedMcpTool` (`client.ts:569-573`), which
/// `fetchToolsForClient` applies to each finished tool (`:1990`), so to its
/// final name.
fn is_included_mcp_tool(tool: &crate::types::tools::Tool) -> bool {
    const ALLOWED_IDE_TOOLS: &[&str] = &["mcp__ide__executeCode", "mcp__ide__getDiagnostics"];
    !tool.name.starts_with("mcp__ide__") || ALLOWED_IDE_TOOLS.contains(&tool.name.as_str())
}

/// Maps to: CC `fetchToolsForClient`'s `skipPrefix` (`client.ts:1761-1763`):
/// an SDK server's tools keep their own names under
/// `CLAUDE_AGENT_SDK_MCP_NO_PREFIX`.
fn skips_mcp_tool_prefix(config: &ScopedMcpServerConfig) -> bool {
    config.transport == Transport::Sdk
        && crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("CLAUDE_AGENT_SDK_MCP_NO_PREFIX").as_deref(),
        )
}

/// Maps to: CC `fetchToolsForClient`'s per-tool map (`client.ts:1767-1988`):
/// the server's tool as an `mcp.tools` entry, bound to the `client` it was
/// fetched from. Resource helper tools are added by the discovery and
/// reconnect callers, not here.
fn mcp_tool_from_server_tool(
    client: &std::sync::Arc<ConnectedMcpServer>,
    skip_prefix: bool,
    tool: rmcp::model::Tool,
) -> crate::types::tools::Tool {
    use crate::utils::string_utils::is_js_whitespace;
    let server_name = client.name.as_str();
    let annotations = tool.annotations.unwrap_or_default();
    let tool_name = tool.name.to_string();
    let description = tool.description.map(|description| description.to_string());
    let meta = tool.meta.as_deref();
    // `_meta` is open to any server, and a newline would inject lines into the
    // deferred-tool list: `.replace(/\s+/g, ' ').trim() || undefined`.
    let search_hint = meta
        .and_then(|meta| meta.get("anthropic/searchHint"))
        .and_then(Value::as_str)
        .map(|hint| {
            hint.split(is_js_whitespace)
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|hint| !hint.is_empty());
    let always_load = meta
        .and_then(|meta| meta.get("anthropic/alwaysLoad"))
        .and_then(Value::as_bool)
        == Some(true);
    crate::types::tools::Tool {
        name: if skip_prefix {
            tool_name.clone()
        } else {
            crate::services::mcp::mcp_string_utils::build_mcp_tool_name(server_name, &tool_name)
        },
        description: truncate_mcp_description(description.clone()),
        input_schema: Value::Object((*tool.input_schema).clone()),
        is_mcp: true,
        // Maps to: CC `client.ts:1774` — populated for both prefixed and
        // skip-prefix tools, so permission rule matching can rebuild the
        // qualified name either way.
        mcp_info: Some(crate::types::tools::McpToolInfo {
            server_name: server_name.to_string(),
            tool_name,
        }),
        // CC reads `tool.annotations?.title` only (`client.ts:1974`), not the
        // tool's top-level `title`.
        mcp_annotations: crate::types::tools::McpToolAnnotations {
            title: annotations.title,
            read_only_hint: annotations.read_only_hint.unwrap_or(false),
            destructive_hint: annotations.destructive_hint.unwrap_or(false),
            open_world_hint: annotations.open_world_hint.unwrap_or(false),
        },
        mcp_description: description.unwrap_or_default(),
        mcp_connection: Some(crate::types::tools::McpToolConnection::Connected(
            client.clone(),
        )),
        mcp_rendering_overrides: mcp_rendering_overrides(server_name, &client.config),
        search_hint,
        always_load,
        ..Default::default()
    }
}

/// Maps to: CC `client.ts:1977-1987`, the two spreads' conditions: a stdio
/// (or untyped) Claude in Chrome server, and under `feature('CHICAGO_MCP')` a
/// stdio Computer Use server.
fn mcp_rendering_overrides(
    server_name: &str,
    config: &ScopedMcpServerConfig,
) -> Option<crate::types::tools::McpRenderingOverrides> {
    use crate::types::tools::McpRenderingOverrides;
    let stdio = config.transport == Transport::Stdio;
    let mut overrides = None;
    if crate::utils::claude_in_chrome::common::is_claude_in_chrome_mcp_server(server_name) && stdio
    {
        overrides = Some(McpRenderingOverrides::ClaudeInChrome);
    }
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::ChicagoMcp,
    ) && stdio
        && crate::utils::computer_use::common::is_computer_use_mcp_server(server_name)
    {
        overrides = Some(McpRenderingOverrides::ComputerUse);
    }
    overrides
}

/// Maps to: CC `fetchToolsForClient`'s result (`client.ts:1766-1990`): one
/// `tools/list`'s tools, mapped and filtered by `isIncludedMcpTool`.
fn mcp_tools_from_server_tools(
    client: &std::sync::Arc<ConnectedMcpServer>,
    tools: Vec<rmcp::model::Tool>,
) -> Vec<crate::types::tools::Tool> {
    let skip_prefix = skips_mcp_tool_prefix(&client.config);
    tools
        .into_iter()
        .map(|tool| mcp_tool_from_server_tool(client, skip_prefix, tool))
        .filter(is_included_mcp_tool)
        .collect()
}

/// A server tool as `fetchToolsForClient` makes it, from the `tools/list`
/// entry's JSON, for tests that need an `mcp.tools` entry. It is bound to a
/// connected record with no connection behind it.
#[cfg(test)]
pub(crate) fn mcp_tool_for_test(server_name: &str, tool: Value) -> crate::types::tools::Tool {
    mcp_tool_from_server_tool(
        &connected_record_for_test(server_name),
        false,
        serde_json::from_value(tool).expect("an MCP tool"),
    )
}

/// A connected record with no connection behind it, as a tool or command
/// binding.
#[cfg(test)]
fn connected_record_for_test(server_name: &str) -> std::sync::Arc<ConnectedMcpServer> {
    match McpServerConnection::connected_for_test(
        server_name,
        ScopedMcpServerConfig::stdio_for_test(server_name),
    ) {
        McpServerConnection::Connected(connected) => std::sync::Arc::new(connected),
        _ => unreachable!("connected_for_test makes a connected record"),
    }
}

/// Maps to: CC `options.hasPendingMCPServers` request option.
pub fn has_pending_mcp_servers(state: &McpState) -> bool {
    state
        .clients
        .iter()
        .any(|server| server.connection_type() == McpServerConnectionType::Pending)
}

/// Maps to: CC `fetchCommandsForClient(...)` MCP prompt command name:
/// `'mcp__' + normalizeNameForMCP(client.name) + '__' + prompt.name`.
pub fn mcp_prompt_command_name(server_name: &str, prompt_name: &str) -> String {
    format!(
        "mcp__{}__{}",
        crate::services::mcp::normalization::normalize_name_for_mcp(server_name),
        prompt_name
    )
}

/// Maps to: CC `fetchCommandsForClient(...)` `userFacingName()` for MCP prompt
/// commands.
pub fn mcp_prompt_user_facing_name(server_name: &str, prompt_name: &str) -> String {
    format!("{server_name}:{prompt_name} (MCP)")
}

/// Maps to: CC `services/mcp/client.ts:1972-1976` — the `userFacingName()` that
/// `fetchToolsForClient(...)` hangs on every dynamic MCP tool:
///
/// ```ts
/// userFacingName() {
///   const displayName = tool.annotations?.title || tool.name
///   return `${client.name} - ${displayName} (MCP)`
/// }
/// ```
///
/// This had no Rust producer at all, so `extractMcpToolDisplayName`'s
/// `" - "`/`" (MCP)"` parsing (`mcp_string_utils.rs:61`) and the fallback
/// permission dialog's `" (MCP)"` strip branch
/// (`FallbackPermissionRequest.tsx:33-35`) were both unreachable.
pub fn mcp_tool_user_facing_name(server_name: &str, display_name: &str) -> String {
    format!("{server_name} - {display_name} (MCP)")
}

/// Maps to: CC `client.ts:1973` `tool.annotations?.title || tool.name` — the
/// `||` is JS truthiness, so an empty title falls through to the tool name.
pub fn mcp_tool_display_name(annotation_title: Option<&str>, tool_name: &str) -> String {
    annotation_title
        .filter(|title| !title.is_empty())
        .unwrap_or(tool_name)
        .to_string()
}

/// Maps to: CC `fetchCommandsForClient(...)` `zipObject(argNames,
/// args.split(' '))` in `getPromptForCommand(args)`: a name without a word
/// gets `undefined`, which the request's JSON leaves out.
pub fn mcp_prompt_arguments_from_args(arg_names: &[String], args: &str) -> Map<String, Value> {
    arg_names
        .iter()
        .zip(args.split(' '))
        .map(|(name, arg)| (name.clone(), Value::String(arg.to_string())))
        .collect()
}

/// A server prompt as `fetchCommandsForClient` makes it, for tests that need
/// an `mcp.commands` entry. It is bound to a connected record with no
/// connection behind it.
#[cfg(test)]
pub(crate) fn mcp_command_for_test(
    server_name: &str,
    prompt_name: &str,
    description: Option<&str>,
    arg_names: &[&str],
) -> crate::commands::Command {
    crate::commands::Command::from_mcp_prompt(
        &connected_record_for_test(server_name),
        prompt_name,
        description,
        arg_names.iter().map(|name| name.to_string()).collect(),
    )
}

/// Maps to: CC `client.ts:147-159` `McpAuthError` — a tool call failed for
/// authentication (an expired or invalid OAuth token answering 401). The
/// tool execution's catch turns the server's AppState client needs-auth
/// (`toolExecution.ts:1601-1628`).
#[derive(Debug)]
pub struct McpAuthError {
    pub server_name: String,
    message: String,
}

impl McpAuthError {
    pub fn new(server_name: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            server_name: server_name.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for McpAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for McpAuthError {}

/// Maps to: CC `client.ts:177-186` `McpToolCallError`: what an MCP tool whose
/// result says `isError: true` throws. It carries the result's `_meta`, so
/// SDK consumers still get it.
#[derive(Clone, Debug, PartialEq)]
pub struct McpToolCallError {
    pub message: String,
    pub telemetry_message: String,
    /// `{ _meta }`.
    pub mcp_meta: Option<Value>,
}

impl std::fmt::Display for McpToolCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for McpToolCallError {}

/// Maps to: CC `client.ts:2806-2810` `MCPToolCallResult`, what `callMCPTool`
/// returns.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct McpToolCallResult {
    /// `None` is `undefined`, a call aborted before its request went out
    /// (`:3234-3238`).
    pub content: Option<Value>,
    pub meta: Option<Value>,
    pub structured_content: Option<Value>,
}

/// CC `callMCPTool`'s `onProgress?: (data: MCPProgress) => void`.
pub type McpProgressCallback =
    std::sync::Arc<dyn Fn(crate::types::tools::McpProgress) + Send + Sync>;

/// Maps to: CC `client.ts:161-170` `McpSessionExpiredError` — the server
/// dropped the session and the connection cache was cleared; the caller gets
/// a fresh client through `ensureConnectedClient` and retries.
#[derive(Debug)]
pub struct McpSessionExpiredError {
    server_name: String,
}

impl McpSessionExpiredError {
    pub fn new(server_name: impl Into<String>) -> Self {
        Self {
            server_name: server_name.into(),
        }
    }
}

impl std::fmt::Display for McpSessionExpiredError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MCP server \"{}\" session expired", self.server_name)
    }
}

impl std::error::Error for McpSessionExpiredError {}

/// Maps to the callback result of getMcpToolsCommandsAndResources and
/// reconnectMcpServerImpl. Keep the actual capability payload separately from
/// the connection record: resource helper tools are callback-local.
#[derive(Clone, Debug)]
pub struct McpConnectionDiscovery {
    pub server: McpServerConnection,
    pub tools: Vec<crate::types::tools::Tool>,
    pub commands: Vec<crate::commands::Command>,
    pub resources: Option<Vec<super::types::ServerResource>>,
}

/// A connection with nothing fetched from it: CC's
/// `onConnectionAttempt({ client, tools: [], commands: [] })`.
impl From<McpServerConnection> for McpConnectionDiscovery {
    fn from(server: McpServerConnection) -> Self {
        Self {
            server,
            tools: Vec::new(),
            commands: Vec::new(),
            resources: None,
        }
    }
}

/// CC `client.type === 'connected' && client.capabilities?.resources`.
fn supports_resources(server: &McpServerConnection) -> bool {
    server
        .as_connected()
        .is_some_and(|server| server.capabilities.resources.is_some())
}

impl McpConnectionDiscovery {
    /// Maps to client.ts resourceTools arrays at startup and reconnection.
    fn append_resource_tools(&mut self) {
        self.tools
            .push(crate::tools::list_mcp_resources_tool::list_mcp_resources_tool_schema());
        self.tools
            .push(crate::tools::read_mcp_resource_tool::read_mcp_resource_tool_schema());
    }

    // Native extraction of client.ts's per-invocation resourceToolsAdded branch.
    fn add_discovery_resource_tools(&mut self, added: &std::sync::atomic::AtomicBool) {
        if supports_resources(&self.server)
            && !added.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            self.append_resource_tools();
        }
    }

    fn add_reconnect_resource_tools(&mut self) {
        if self.server.connection_type() != McpServerConnectionType::Connected {
            self.tools.clear();
            self.commands.clear();
            self.resources = None;
            return;
        }
        if supports_resources(&self.server)
            && !self.tools.iter().any(|tool| {
                crate::types::tools::tool_matches_name(
                    tool,
                    crate::tools::list_mcp_resources_tool::prompt::LIST_MCP_RESOURCES_TOOL_NAME,
                ) || crate::types::tools::tool_matches_name(
                    tool,
                    crate::tools::read_mcp_resource_tool::prompt::READ_MCP_RESOURCE_TOOL_NAME,
                )
            })
        {
            self.append_resource_tools();
        }
    }
}

/// Maps to: CC `services/mcp/client.ts#setupSdkMcpClients` return object.
#[derive(Clone, Debug)]
pub struct SdkMcpClientsSetup {
    pub clients: Vec<McpServerConnection>,
    pub tools: Vec<crate::types::tools::Tool>,
}

impl McpConnectionDiscovery {
    pub fn failed(
        name: impl Into<String>,
        config: &ScopedMcpServerConfig,
        error: impl Into<String>,
    ) -> Self {
        Self::from(McpServerConnection::failed(
            name,
            config.clone(),
            Some(error.into()),
        ))
    }

    /// Maps to: CC `useManageMCPConnections.ts` pending-client AppState rows.
    pub fn pending(name: impl Into<String>, config: &ScopedMcpServerConfig) -> Self {
        Self::from(McpServerConnection::pending(name, config.clone()))
    }

    /// Maps to: CC `useManageMCPConnections.ts` disabled-client AppState rows.
    pub fn disabled(name: impl Into<String>, config: &ScopedMcpServerConfig) -> Self {
        Self::from(McpServerConnection::disabled(name, config.clone()))
    }

    /// Maps to: CC `processServer`'s needs-auth result (`client.ts:2312-2333`):
    /// the connection plus `createMcpAuthTool(name, config)`.
    pub fn needs_auth(name: impl Into<String>, config: &ScopedMcpServerConfig) -> Self {
        let name = name.into();
        let mut discovery = Self::from(McpServerConnection::needs_auth(
            name.clone(),
            config.clone(),
        ));
        discovery.tools =
            vec![crate::tools::mcp_auth_tool::create_mcp_auth_tool(&name, config).tool()];
        discovery
    }
}

/// Maps to: CC `services/mcp/client.ts:2214-2225#processBatched`.
/// `pMap`'s returned array is discarded: each processor publishes its own
/// completion, and a finished item immediately releases its concurrency slot.
pub(super) async fn process_batched<T, F, Fut>(items: Vec<T>, concurrency: usize, processor: F)
where
    F: Fn(T) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    use futures::StreamExt;
    futures::stream::iter(items)
        .for_each_concurrent(concurrency.max(1), processor)
        .await;
}

mod runtime {
    use super::*;
    use crate::services::mcp::sdk_control_transport::{
        SdkControlClientTransport, SendMcpMessageCallback,
    };
    use crate::utils::mcp_sdk::client::auth::UnauthorizedError;
    use crate::utils::mcp_sdk::client::sse::{
        EventSourceFetch, SseClientTransport, SseTransportError,
    };
    use crate::utils::mcp_sdk::client::streamable_http::{
        AuthorizedHttpClient, AuthorizedHttpError, FetchHttpClient, FetchHttpError,
        ReportingHttpClient, unauthorized_challenge,
    };
    use crate::utils::mcp_sdk::shared::transport::{
        FetchError, FetchLike, FetchRequest, FetchResponse, GlobalFetch,
    };
    use futures::stream::BoxStream;
    use http::{HeaderName, HeaderValue};
    use rmcp::handler::client::ClientHandler;
    use rmcp::model::{
        CallToolRequestParams, ClientCapabilities, ClientJsonRpcMessage, ClientNotification,
        CustomNotification, CustomRequest, CustomResult,
        ElicitRequestParams as RmcpElicitRequestParams, ElicitResult as RmcpElicitResult,
        ElicitationAction as RmcpElicitationAction, ElicitationCapability, ErrorCode,
        GetPromptRequestParams, Implementation, InitializeRequestParams, ProgressNotificationParam,
        ProgressToken, ProtocolVersion, ReadResourceRequestParams, RequestMetaObject,
        RootsCapabilities,
    };
    use sse_stream::Sse;
    // SEP-2577 deprecates roots in the 2026-07-28 draft; CC's SDK (1.27.1)
    // still serves `roots/list`, on the 2025-11-25 protocol Cometix speaks.
    #[allow(deprecated)]
    use rmcp::model::{ListRootsResult, Root};
    use rmcp::service::{
        ClientInitializeError, NotificationContext, Peer, RequestContext, RunningService,
        RunningServiceCancellationToken, ServiceError,
    };
    use rmcp::transport::streamable_http_client::{
        SseError, StreamableHttpClient, StreamableHttpClientTransportConfig, StreamableHttpError,
        StreamableHttpPostResponse,
    };
    use rmcp::transport::{
        DynamicTransportError, StreamableHttpClientTransport, TokioChildProcess,
    };
    use rmcp::{ErrorData as McpError, RoleClient};
    use serde::{Deserialize, Serialize};
    use std::collections::{BTreeMap, HashMap};
    use std::fmt;
    use std::future::Future;
    use std::path::PathBuf;
    use std::process::Stdio;
    use std::str::FromStr;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, LazyLock, OnceLock};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use tokio::process::Command;
    use tokio::sync::oneshot;

    const DEFAULT_MCP_CONNECTION_TIMEOUT_MS: u64 = 30_000;
    const MCP_AUTH_CACHE_TTL_MS: u64 = 15 * 60 * 1000;
    const MAX_URL_ELICITATION_RETRIES: usize = 3;
    /// CC SDK `ErrorCode.UrlElicitationRequired` (`types.ts`). rmcp dropped
    /// the constant in 3.x along with its URL-elicitation error helpers.
    pub(super) const URL_ELICITATION_REQUIRED: ErrorCode = ErrorCode(-32042);
    /// CC SDK `LATEST_PROTOCOL_VERSION`, the version `Client.connect` sends
    /// in `initialize`. rmcp's default (`ProtocolVersion::LATEST`) is the
    /// 2026-07-28 draft, which has no `initialize` handshake at all.
    const LATEST_PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::V_2025_11_25;

    /// CC `client.connect(transport)`: the `initialize` handshake.
    ///
    /// rmcp's client also keeps a response cache (SEP-2549) that the SDK CC
    /// runs on (1.27.1) does not have: `resources/read` and the `*/list`
    /// helpers answer from it while a server's `ttlMs` lasts, and fall back
    /// to a stale entry when a refetch fails. CC sends every request and
    /// surfaces every failure, so the cache is off for every connection
    /// ([`request_with_options`] goes past those helpers, and so past the
    /// cache, already).
    ///
    /// CC's `client.connect(transport)` passes no options, so the `initialize`
    /// request has the SDK's default timeout, whatever `MCP_TIMEOUT` is
    /// (`client/index.js:285-300`).
    async fn serve_client<T, E, A>(
        handler: CometixMcpClientHandler,
        transport: T,
    ) -> anyhow::Result<RunningService<RoleClient, CometixMcpClientHandler>>
    where
        T: rmcp::transport::IntoTransport<RoleClient, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        let transport = ProgressInOrder {
            transport: rmcp::transport::IntoTransport::into_transport(transport),
            client: Arc::clone(&handler.client),
        };
        // Boxed: rmcp 3's handshake future is deep enough that inlining it
        // into every caller's state machine overflows rustc's layout query
        // depth (`cli::print::run_stream_json`).
        let connect = Box::pin(rmcp::serve_client(handler, transport));
        let service = tokio::time::timeout(MCP_REQUEST_TIMEOUT, connect)
            .await
            .map_err(|_| {
                anyhow::Error::new(ServiceError::Timeout {
                    timeout: MCP_REQUEST_TIMEOUT,
                })
            })
            .and_then(|connected| connected.map_err(anyhow::Error::new))
            .map_err(sdk_error)?;
        // `client/index.js:304-306`, whose catch closes the connection; here
        // dropping `service` does. rmcp takes any version, and has sent
        // `notifications/initialized` by now, which the SDK has not.
        if let Some(info) = service.peer().peer_info() {
            let version = info.protocol_version.as_str();
            if !crate::utils::mcp_sdk::types::SUPPORTED_PROTOCOL_VERSIONS.contains(&version) {
                anyhow::bail!("Server's protocol version is not supported: {version}");
            }
        }
        service
            .peer()
            .set_response_cache_config(rmcp::ClientCacheConfig::disabled())
            .await;
        Ok(service)
    }

    /// A connection's transport, handing each progress notification to its
    /// request's handler as it arrives: rmcp gives every notification a task
    /// of its own, which may run out of order, where the SDK's handlers run
    /// in the order of arrival (`shared/protocol.js:269-278`).
    struct ProgressInOrder<T> {
        transport: T,
        client: Arc<OnceLock<std::sync::Weak<McpClientInner>>>,
    }

    impl<T: rmcp::transport::Transport<RoleClient>> rmcp::transport::Transport<RoleClient>
        for ProgressInOrder<T>
    {
        type Error = T::Error;

        fn name() -> std::borrow::Cow<'static, str> {
            T::name()
        }

        fn send(
            &mut self,
            item: rmcp::service::TxJsonRpcMessage<RoleClient>,
        ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
            self.transport.send(item)
        }

        async fn receive(&mut self) -> Option<rmcp::service::RxJsonRpcMessage<RoleClient>> {
            use rmcp::model::{JsonRpcMessage, JsonRpcNotification, ServerNotification};
            loop {
                match self.transport.receive().await? {
                    JsonRpcMessage::Notification(JsonRpcNotification {
                        notification: ServerNotification::ProgressNotification(progress),
                        ..
                    }) => {
                        let client = self.client.get().and_then(std::sync::Weak::upgrade);
                        if let Some(client) = client.map(McpClient) {
                            client.on_progress(progress.params);
                        }
                    }
                    message => return Some(message),
                }
            }
        }

        async fn close(&mut self) -> Result<(), Self::Error> {
            self.transport.close().await
        }
    }

    static NEXT_CONNECTION_ID: AtomicU64 = AtomicU64::new(1);

    /// A connection being made or made, shared by every caller that asks for
    /// it: CC's memoized promise.
    type SharedConnection =
        futures::future::Shared<futures::future::BoxFuture<'static, McpServerConnection>>;

    /// One [`connect_to_server`] memo entry. `connection_id` is assigned when
    /// the entry is made, so the connection is made under it and its close
    /// deletes exactly this entry.
    struct MemoizedConnection {
        config: ScopedMcpServerConfig,
        connection_id: u64,
        connection: SharedConnection,
    }

    /// CC `connectToServer`'s lodash `memoize` cache (`client.ts:595`), keyed
    /// by `getServerCacheKey(name, serverRef)` (`:581-586`): the name, then
    /// the config.
    static CONNECT_TO_SERVER_CACHE: LazyLock<
        std::sync::Mutex<HashMap<String, Vec<MemoizedConnection>>>,
    > = LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

    fn connect_to_server_cache()
    -> std::sync::MutexGuard<'static, HashMap<String, Vec<MemoizedConnection>>> {
        CONNECT_TO_SERVER_CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `connectToServer.cache.delete(key)` for one connection (`client.ts:1396`
    /// in its `onclose`): only its own entry, so a newer connection made under
    /// the same key stays cached.
    fn delete_memoized_connection(name: &str, connection_id: u64) {
        let mut cache = connect_to_server_cache();
        let Some(entries) = cache.get_mut(name) else {
            return;
        };
        entries.retain(|entry| entry.connection_id != connection_id);
        if entries.is_empty() {
            cache.remove(name);
        }
    }

    /// The entries `clearServerCache` deletes (`client.ts:1666`): `server_ref`'s,
    /// or every config under `name` when the caller names none.
    fn take_memoized_connections(
        name: &str,
        server_ref: Option<&ScopedMcpServerConfig>,
    ) -> Vec<SharedConnection> {
        let mut cache = connect_to_server_cache();
        let Some(entries) = cache.get_mut(name) else {
            return Vec::new();
        };
        let mut taken = Vec::new();
        entries.retain(|entry| {
            let matches = server_ref.is_none_or(|config| config == &entry.config);
            if matches {
                taken.push(entry.connection.clone());
            }
            !matches
        });
        if entries.is_empty() {
            cache.remove(name);
        }
        taken
    }

    /// Maps to: CC a connected server's SDK `Client`
    /// (`ConnectedMCPServer.client`, `services/mcp/types.ts:181`). Clones
    /// share the one connection, and equality is identity, as JS compares the
    /// `Client` object by reference. The name and config are what
    /// `connectToServer`'s closures capture (`name`, `serverRef`);
    /// [`McpClient::cancel`] is the connection's `cleanup()`
    /// (`client.ts:1404-1580`), and [`close_connection`] that with what its
    /// `onclose` wrapper does.
    #[derive(Clone)]
    pub struct McpClient(Arc<McpClientInner>);

    /// A connection's `cleanup()`, to be waited for by whoever wants to.
    type ConnectionEnd = futures::future::Shared<futures::future::BoxFuture<'static, ()>>;

    struct McpClientInner {
        /// The connection's identity outside the handle: a memoized
        /// connection's entry carries it from before the connection is made,
        /// and the fetch caches mark their entries with it.
        connection_id: u64,
        name: String,
        config: ScopedMcpServerConfig,
        /// `None` only for a test handle with no connection behind it; every
        /// request on such a handle fails as not connected.
        peer: Option<Peer<RoleClient>>,
        /// Taken by whichever ends the connection first: [`McpClient::cancel`],
        /// or its close watcher once it has quit on its own. Gone, the
        /// connection is closed.
        cancellation_token: std::sync::Mutex<Option<RunningServiceCancellationToken>>,
        /// A stdio server's process.
        stdio_pid: Option<u32>,
        /// CC `cleanupUnregister` (`client.ts:1574`), until a stdio server is
        /// gone.
        exit_cleanup: std::sync::Mutex<Option<crate::utils::cleanup_registry::CleanupRegistration>>,
        /// The end of a stdio server that has been told to go.
        ending: std::sync::Mutex<Option<ConnectionEnd>>,
        /// CC `client.onclose`: none until `onConnectionAttempt` assigns its
        /// handler (`useManageMCPConnections.ts:333`), and none again once
        /// `client.onclose = undefined` (`:809`) clears it. A connection that
        /// never goes through `onConnectionAttempt` — an agent's, one
        /// `ensureConnectedClient` makes — has none.
        onclose: std::sync::Mutex<Option<OncloseHandler>>,
        /// Whether `client.onclose` was ever assigned or cleared: it is then
        /// no longer `connectToServer`'s own.
        onclose_replaced: AtomicBool,
        /// `connectionStartTime`, `hasErrorOccurred` and
        /// `consecutiveConnectionErrors` (`client.ts:1217-1227`).
        connection_start_time: std::time::Instant,
        has_error_occurred: AtomicBool,
        consecutive_connection_errors: std::sync::atomic::AtomicU32,
        /// SDK `Client.setNotificationHandler`'s handlers, by method.
        notification_handlers: std::sync::Mutex<HashMap<String, NotificationHandler>>,
        /// SDK `Client.setRequestHandler(ElicitRequestSchema, ..)`'s handler.
        /// None stands for the default `connectToServer` registers, which
        /// cancels (`client.ts:1188-1197`).
        elicitation_handler: std::sync::Mutex<Option<ElicitationHandler>>,
        /// SDK `Protocol._progressHandlers`: the `onprogress` of each request
        /// that is out with one, by the progress token it carries.
        progress_handlers: std::sync::Mutex<HashMap<i64, ProgressHandler>>,
    }

    /// The SDK's `RequestOptions.onprogress`. It runs in the connection's
    /// read loop, so it must not block.
    pub(crate) type ProgressHandler = Arc<dyn Fn(ProgressNotificationParam) + Send + Sync>;

    /// `Number(progressToken)` (`shared/protocol.js:418`): a server may send
    /// the number it was given back as a string.
    fn progress_message_id(token: &ProgressToken) -> Option<i64> {
        match &token.0 {
            rmcp::model::NumberOrString::Number(number) => Some(*number),
            rmcp::model::NumberOrString::String(text) => {
                let number = crate::utils::string_utils::js_string_to_number(text);
                (number.fract() == 0.0).then_some(number as i64)
            }
        }
    }

    /// A request's entry in `progress_handlers`, which goes with it.
    struct ProgressRegistration<'a> {
        client: &'a McpClient,
        message_id: i64,
    }

    impl Drop for ProgressRegistration<'_> {
        fn drop(&mut self) {
            self.client
                .0
                .progress_handlers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&self.message_id);
        }
    }

    /// A handler [`McpClient::set_elicitation_handler`] registers: it gets the
    /// request's params, its id, and the SDK's `extra.signal` — aborted when
    /// the request is cancelled — and answers the request.
    pub(crate) type ElicitationHandler = Arc<
        dyn Fn(
                ElicitationRequestParams,
                String,
                crate::tool::AbortController,
            ) -> futures::future::BoxFuture<'static, ElicitationResult>
            + Send
            + Sync,
    >;

    /// A handler [`McpClient::set_notification_handler`] registers: it gets
    /// the notification's params, and its work is the future it returns, as
    /// an SDK handler's is the promise it returns.
    pub(crate) type NotificationHandler =
        Arc<dyn Fn(Option<Value>) -> futures::future::BoxFuture<'static, ()> + Send + Sync>;

    /// A handler [`McpClient::set_onclose`] assigns.
    pub(crate) type OncloseHandler =
        Arc<dyn Fn() -> futures::future::BoxFuture<'static, ()> + Send + Sync>;

    impl McpClient {
        fn new(
            connection_id: u64,
            name: String,
            config: ScopedMcpServerConfig,
            service: &RunningService<RoleClient, CometixMcpClientHandler>,
        ) -> Self {
            let client = Self(Arc::new(McpClientInner {
                connection_id,
                name,
                config,
                peer: Some(service.peer().clone()),
                cancellation_token: std::sync::Mutex::new(Some(service.cancellation_token())),
                stdio_pid: service.service().stdio_pid,
                exit_cleanup: std::sync::Mutex::new(None),
                ending: std::sync::Mutex::new(None),
                onclose: std::sync::Mutex::new(None),
                onclose_replaced: AtomicBool::new(false),
                connection_start_time: std::time::Instant::now(),
                has_error_occurred: AtomicBool::new(false),
                consecutive_connection_errors: Default::default(),
                notification_handlers: std::sync::Mutex::new(HashMap::new()),
                elicitation_handler: std::sync::Mutex::new(None),
                progress_handlers: std::sync::Mutex::new(HashMap::new()),
            }));
            let _ = service.service().client.set(Arc::downgrade(&client.0));
            client
        }

        /// A handle with no connection behind it, for records that only need
        /// to say they are connected.
        #[cfg(test)]
        pub(crate) fn detached_for_test(name: &str, config: &ScopedMcpServerConfig) -> Self {
            Self(Arc::new(McpClientInner {
                connection_id: NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed),
                name: name.to_owned(),
                config: config.clone(),
                peer: None,
                cancellation_token: std::sync::Mutex::new(None),
                stdio_pid: None,
                exit_cleanup: std::sync::Mutex::new(None),
                ending: std::sync::Mutex::new(None),
                onclose: std::sync::Mutex::new(None),
                onclose_replaced: AtomicBool::new(false),
                connection_start_time: std::time::Instant::now(),
                has_error_occurred: AtomicBool::new(false),
                consecutive_connection_errors: Default::default(),
                notification_handlers: std::sync::Mutex::new(HashMap::new()),
                elicitation_handler: std::sync::Mutex::new(None),
                progress_handlers: std::sync::Mutex::new(HashMap::new()),
            }))
        }

        pub(crate) fn connection_id(&self) -> u64 {
            self.0.connection_id
        }

        pub(crate) fn name(&self) -> &str {
            &self.0.name
        }

        pub(crate) fn config(&self) -> &ScopedMcpServerConfig {
            &self.0.config
        }

        /// The connection's peer; a test handle has none and is not
        /// connected.
        fn peer(&self) -> anyhow::Result<&Peer<RoleClient>> {
            self.0
                .peer
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("MCP server \"{}\" is not connected", self.0.name))
        }

        /// Maps to: SDK `Client.notification({ method, params })`. A failed
        /// send reaches the connection's `onerror` first. A notification never
        /// rejects with an `McpError`: on a closed transport it throws
        /// `Not connected` (`protocol.js:781-784`), otherwise the transport's
        /// own error.
        pub(crate) async fn notification(&self, method: &str, params: Value) -> anyhow::Result<()> {
            let notification = CustomNotification::new(method.to_string(), Some(params));
            self.peer()?
                .send_notification(ClientNotification::CustomNotification(notification))
                .await
                .map_err(|error| {
                    let error = anyhow::Error::new(error);
                    on_connection_error(self, &error);
                    match error.downcast_ref::<ServiceError>() {
                        Some(ServiceError::TransportClosed) => error.context("Not connected"),
                        _ => error,
                    }
                })
        }

        /// Maps to: SDK `Client.callTool` with a `timeout` and, if given, a
        /// `signal` and an `onprogress`: the raw `tools/call` request, without
        /// `callMCPTool`'s handling. Under an aborted `signal` nothing is sent
        /// and the error is [`abort_reason_error`]'s; the SDK's own timeout
        /// and an abort while the request is out reject with an `McpError`.
        /// The result is what the SDK's `CallToolResultSchema` makes of it.
        ///
        /// Cometix-specific deviation: rmcp has read the result by then. Of
        /// one with a `content`, `structuredContent`, `isError` or `_meta` it
        /// keeps only the keys it knows, so a `toolResult` or an `error`
        /// beside them is gone, where the SDK's loose schema keeps both; and
        /// a `null` it takes for a missing value, which the SDK refuses. One
        /// with a key of another request's result, such as `tools` or
        /// `messages`, it takes for that, without the `content`: it is
        /// refused, where the SDK ignores the key.
        pub(crate) async fn call_tool(
            &self,
            params: CallToolRequestParams,
            timeout: Duration,
            signal: Option<&crate::tool::AbortController>,
            on_progress: Option<ProgressHandler>,
        ) -> anyhow::Result<Value> {
            let peer = self.peer()?;
            // `signal.throwIfAborted()` (`shared/protocol.js:628`).
            if let Some(signal) = signal.filter(|signal| signal.is_aborted()) {
                return Err(abort_reason_error(signal));
            }
            let request = rmcp::model::ClientRequest::CallToolRequest(
                rmcp::model::CallToolRequest::new(params),
            );
            let response =
                request_with_options(self, peer, request, timeout, signal, on_progress).await;
            use rmcp::model::ServerResult;
            let result = match response {
                // `{}`, and one with a `toolResult` alone, are no
                // `CallToolResult` to rmcp; neither has lost anything.
                Ok(
                    result @ (ServerResult::CallToolResult(_)
                    | ServerResult::TaskAckResult(_)
                    | ServerResult::EmptyResult(_)
                    | ServerResult::CustomResult(_)),
                ) => serde_json::to_value(result)?,
                Ok(_) => {
                    let error = anyhow::Error::new(ServiceError::UnexpectedResponse);
                    return Err(request_failed(self, error));
                }
                Err(error) => return Err(request_failed(self, anyhow::Error::new(error))),
            };
            // `safeParse(resultSchema, response.result)` (`:688-695`).
            crate::utils::zod::safe_parse(
                crate::utils::mcp_sdk::types::call_tool_result_schema(),
                &result,
            )
            .map_err(|error| {
                anyhow::Error::msg(crate::utils::errors::McpSdkError {
                    class: "$ZodError",
                    message: error.message(),
                })
            })
        }

        /// Maps to: SDK `Protocol._onprogress` (`shared/protocol.js:416-440`):
        /// the handler of the request the notification is about, if it is
        /// still out and has one. The SDK hands `onerror` one with an unknown
        /// token, a debug line in CC.
        fn on_progress(&self, params: ProgressNotificationParam) {
            let handler = progress_message_id(&params.progress_token).and_then(|message_id| {
                self.0
                    .progress_handlers
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&message_id)
                    .cloned()
            });
            if let Some(handler) = handler {
                handler(params);
            }
        }

        fn register_progress_handler(
            &self,
            token: &ProgressToken,
            handler: ProgressHandler,
        ) -> Option<ProgressRegistration<'_>> {
            let message_id = progress_message_id(token)?;
            self.0
                .progress_handlers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(message_id, handler);
            Some(ProgressRegistration {
                client: self,
                message_id,
            })
        }

        /// The connection's cancellation token, for the first of whoever
        /// closes the connection and its close watcher to ask: only that one
        /// does what follows the close.
        fn take_cancellation_token(&self) -> Option<RunningServiceCancellationToken> {
            self.0
                .cancellation_token
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        }

        /// Ends the connection, unless it has ended already or is ending; its
        /// close watcher then sees it quit. The future is the end of
        /// [`McpClient::end`], whoever began it.
        fn cancel(&self) -> ConnectionEnd {
            use futures::FutureExt as _;
            if let Some(token) = self.take_cancellation_token() {
                return self.end(token);
            }
            self.0
                .ending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
                .unwrap_or_else(|| std::future::ready(()).boxed().shared())
        }

        /// Maps to: CC `cleanup()` from the signals on (`client.ts:1426-1569`):
        /// a stdio server's process is told to go, then the connection
        /// closes, `token` being its. All of it is under way when this
        /// returns and goes on by itself; the future is its end.
        fn end(&self, token: RunningServiceCancellationToken) -> ConnectionEnd {
            use futures::FutureExt as _;
            let Some(pid) = self.0.stdio_pid else {
                token.cancel();
                self.log_closed();
                return std::future::ready(()).boxed().shared();
            };
            let (ended, end) = oneshot::channel::<()>();
            let end = async move {
                let _ = end.await;
            }
            .boxed()
            .shared();
            *self
                .0
                .ending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(end.clone());
            // A thread, as the exit's cleanup runs outside any runtime.
            let client = self.clone();
            std::thread::spawn(move || {
                terminate_stdio_server(client.name(), pid);
                token.cancel();
                client.log_closed();
                client.unregister_exit_cleanup();
                let _ = ended.send(());
            });
            end
        }

        /// The debug lines of `connectToServer`'s `onclose`
        /// (`client.ts:1374-1397`), unless another has taken its place; an
        /// SDK server's client has none. A stdio server is `UNKNOWN` to CC
        /// there when its config has no `type`, which is not known here.
        fn log_closed(&self) {
            if self.0.onclose_replaced.load(Ordering::Acquire)
                || self.config().transport == Transport::Sdk
            {
                return;
            }
            let log = |line: &str| crate::utils::log::log_mcp_debug(self.name(), line);
            log(&format!(
                "{} connection closed after {}s ({})",
                self.config().transport.as_str().to_uppercase(),
                self.0.connection_start_time.elapsed().as_secs(),
                if self.0.has_error_occurred.load(Ordering::Acquire) {
                    "with errors"
                } else {
                    "cleanly"
                }
            ));
            log("Cleared connection cache for reconnection");
        }

        /// Maps to: CC `registerCleanup(cleanup)` (`client.ts:1572-1574`), for
        /// a stdio server: its process must not outlive this one. The other
        /// transports' connections end with this process, a WebSocket's
        /// without the close frame CC's `ws.close()` sends.
        fn register_exit_cleanup(&self) {
            if self.0.stdio_pid.is_none() {
                return;
            }
            let client = Arc::downgrade(&self.0);
            let registration = crate::utils::cleanup_registry::register_cleanup(move || {
                let ended = client.upgrade().map(|client| McpClient(client).cancel());
                async move {
                    if let Some(ended) = ended {
                        ended.await;
                    }
                }
            });
            *self
                .0
                .exit_cleanup
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(registration);
        }

        /// CC `cleanupUnregister?.()` (`client.ts:1578`), once the server is
        /// gone: an exit meanwhile still waits for that.
        fn unregister_exit_cleanup(&self) {
            let registration = self
                .0
                .exit_cleanup
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(registration) = registration {
                registration.unregister();
            }
        }

        /// Whether the connection has ended: cancelled here, or seen to quit
        /// by its close watcher. A test handle has no connection and is
        /// closed.
        pub(crate) fn is_closed(&self) -> bool {
            self.0
                .cancellation_token
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_none()
        }

        /// CC `client.onclose = handler`: replaces the one assigned before.
        /// It runs if the connection ends on its own, or is closed because
        /// its transport gave up or its session expired
        /// ([`close_transport_and_reconnect`]).
        pub(crate) fn set_onclose(
            &self,
            handler: impl Fn() -> futures::future::BoxFuture<'static, ()> + Send + Sync + 'static,
        ) {
            self.0.onclose_replaced.store(true, Ordering::Release);
            *self
                .0
                .onclose
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(handler));
        }

        /// CC `client.onclose = undefined`.
        pub(crate) fn clear_onclose(&self) {
            self.0.onclose_replaced.store(true, Ordering::Release);
            *self
                .0
                .onclose
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }

        /// CC `client.onclose`.
        pub(crate) fn onclose(&self) -> Option<OncloseHandler> {
            self.0
                .onclose
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }

        /// Maps to: SDK `Client.setNotificationHandler(schema, handler)`
        /// (`shared/protocol.js:913-919`): one handler per method, a later
        /// one replacing the earlier.
        pub(crate) fn set_notification_handler(
            &self,
            method: &str,
            handler: impl Fn(Option<Value>) -> futures::future::BoxFuture<'static, ()>
            + Send
            + Sync
            + 'static,
        ) {
            self.0
                .notification_handlers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(method.to_owned(), Arc::new(handler));
        }

        /// Maps to: SDK `Client.removeNotificationHandler(method)`
        /// (`shared/protocol.js:923-925`); safe when none is registered.
        pub(crate) fn remove_notification_handler(&self, method: &str) {
            self.0
                .notification_handlers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(method);
        }

        /// Maps to: SDK `Client.setRequestHandler(ElicitRequestSchema,
        /// handler)` (`client/index.js:169-279`, over
        /// `shared/protocol.js:878-885`), replacing the handler registered
        /// before.
        pub(crate) fn set_elicitation_handler(
            &self,
            handler: impl Fn(
                ElicitationRequestParams,
                String,
                crate::tool::AbortController,
            ) -> futures::future::BoxFuture<'static, ElicitationResult>
            + Send
            + Sync
            + 'static,
        ) {
            *self
                .0
                .elicitation_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(handler));
        }

        fn elicitation_handler(&self) -> Option<ElicitationHandler> {
            self.0
                .elicitation_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }

        /// The handlers a test installs through another module, which it
        /// calls as the SDK dispatch would.
        #[cfg(test)]
        pub(crate) fn elicitation_handler_for_test(&self) -> Option<ElicitationHandler> {
            self.elicitation_handler()
        }

        #[cfg(test)]
        pub(crate) fn notification_handler_for_test(
            &self,
            method: &str,
        ) -> Option<NotificationHandler> {
            self.notification_handler(method)
        }

        /// What a handler stored on this connection may hold of it.
        pub(crate) fn downgrade(&self) -> WeakMcpClient {
            WeakMcpClient(Arc::downgrade(&self.0))
        }

        pub(super) fn notification_handler(&self, method: &str) -> Option<NotificationHandler> {
            self.0
                .notification_handlers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(method)
                .cloned()
        }
    }

    /// A [`McpClient`] that does not keep the connection's handle alive. A
    /// handler stored on a connection holds its client this way: a JS
    /// closure holds the client itself and the garbage collector reclaims
    /// the cycle, which a strong handle here would leak.
    #[derive(Clone)]
    pub(crate) struct WeakMcpClient(std::sync::Weak<McpClientInner>);

    impl WeakMcpClient {
        /// The connection's connected record while its handle lives, built as
        /// `connectToServer` built it: equal to the record it made.
        pub(crate) fn connected_record(&self) -> Option<McpServerConnection> {
            let client = McpClient(self.0.upgrade()?);
            Some(McpServerConnection::Connected(connected_mcp_server(client)))
        }
    }

    impl PartialEq for McpClient {
        fn eq(&self, other: &Self) -> bool {
            Arc::ptr_eq(&self.0, &other.0)
        }
    }

    impl fmt::Debug for McpClient {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "McpClient(#{})", self.0.connection_id)
        }
    }

    /// Maps to: CC `connectToServer`'s connected result (`client.ts:1595-1604`):
    /// the server's capabilities (`{}` when it sent none), its `serverInfo`
    /// and its instructions, from what the server sent in the handshake. An
    /// SDK server's record has capabilities only (`setupSdkMcpClients`,
    /// `:3301-3310`).
    fn connected_mcp_server(client: McpClient) -> ConnectedMcpServer {
        let info = client.peer().ok().and_then(|peer| peer.peer_info());
        let sdk = client.config().transport == Transport::Sdk;
        ConnectedMcpServer {
            name: client.name().to_owned(),
            capabilities: info
                .as_ref()
                .map(|info| info.capabilities.clone())
                .unwrap_or_default(),
            server_info: info
                .as_ref()
                .filter(|_| !sdk)
                .and_then(|info| info.server_info.clone()),
            instructions: info
                .as_ref()
                .filter(|_| !sdk)
                .and_then(|info| info.instructions.as_deref())
                .map(truncate_mcp_instructions),
            config: client.config().clone(),
            client,
        }
    }

    /// Maps to: CC `client.ts:1159-1171`: instructions longer than
    /// `MAX_MCP_DESCRIPTION_LENGTH` UTF-16 code units are cut there and
    /// marked.
    pub(super) fn truncate_mcp_instructions(raw: &str) -> String {
        if raw.encode_utf16().count() <= MAX_MCP_DESCRIPTION_LENGTH {
            return raw.to_owned();
        }
        let kept = raw
            .encode_utf16()
            .take(MAX_MCP_DESCRIPTION_LENGTH)
            .collect::<Vec<_>>();
        format!("{}… [truncated]", String::from_utf16_lossy(&kept))
    }

    #[derive(Clone, Debug, Deserialize, Serialize)]
    struct McpAuthCacheEntry {
        timestamp: u64,
    }

    type McpAuthCacheData = BTreeMap<String, McpAuthCacheEntry>;

    #[derive(Clone, Debug)]
    struct CometixMcpClientHandler {
        server_name: String,
        /// The connection this handler serves, set when its handle is made:
        /// its notifications go to the handlers registered on it. Weak, so
        /// the handler does not keep the handle alive on its own.
        client: Arc<OnceLock<std::sync::Weak<McpClientInner>>>,
        /// CC `stdioTransport.pid`, for the handle.
        stdio_pid: Option<u32>,
        /// Whether the client is one `setupSdkMcpClients` makes, which
        /// declares no capabilities and serves no request
        /// (`client.ts:3288-3290`).
        is_sdk: bool,
    }

    impl CometixMcpClientHandler {
        fn new(server_name: &str) -> Self {
            Self {
                server_name: server_name.to_string(),
                client: Arc::new(OnceLock::new()),
                stdio_pid: None,
                is_sdk: false,
            }
        }

        /// SDK `Protocol._onnotification` (`shared/protocol.js:273-283`): the
        /// handler registered on this client for `method`. Without one the
        /// SDK drops the notification.
        fn registered_handler(&self, method: &str) -> Option<NotificationHandler> {
            McpClient(self.client.get()?.upgrade()?).notification_handler(method)
        }

        /// Answers an `elicitation/create`, whichever way rmcp read it. What
        /// its own types turn down, an integer field's `10.0` among it, comes
        /// as a custom request with the params as sent. What they take comes
        /// as they left it, and they take some requests the SDK refuses or
        /// reads otherwise (docs/TODO.md): an optional key that is `null`,
        /// a `mode` that is neither `form` nor `url`, a field with both
        /// `enum` and `oneOf`, a `task`.
        fn answer_elicitation(
            &self,
            params: Option<Value>,
            context: RequestContext<RoleClient>,
        ) -> impl Future<Output = Result<ElicitationResult, McpError>> + Send + '_ {
            let server_name = self.server_name.clone();
            let handler = self
                .client
                .get()
                .and_then(std::sync::Weak::upgrade)
                .and_then(|client| McpClient(client).elicitation_handler());
            let request_id = context.id.to_string();
            let ct = context.ct.clone();
            async move {
                if self.is_sdk {
                    return Err(method_not_found());
                }
                // `Protocol.setRequestHandler` parses the request before any
                // handler (`shared/protocol.js:881-883`); the `ZodError` it
                // throws has no code of its own (`:390-398`).
                let params = parse_elicit_request(params).map_err(|error| {
                    McpError::new(ErrorCode::INTERNAL_ERROR, error.message(), None)
                })?;
                // SDK `Client.setRequestHandler`'s elicitation wrapper
                // (`client/index.js:191-207`): the client declares an empty
                // `elicitation: {}` (`get_info` below, CC `client.ts:999`),
                // which `getSupportedElicitationModes` (`:60-70`) reads as
                // form mode only, so a URL-mode request is refused before any
                // handler sees it.
                if matches!(params, ElicitationRequestParams::Url { .. }) {
                    return Err(crate::utils::mcp_sdk::types::mcp_error(
                        ErrorCode::INVALID_PARAMS,
                        "Client does not support URL-mode elicitation requests",
                    ));
                }
                let result = match handler {
                    // `Protocol._onrequest` (`shared/protocol.js:310-316`)
                    // hands the handler `extra.signal`, which `_oncancel`
                    // (`:169-177`) aborts when the server cancels the
                    // request; the handler runs on to its answer. The SDK
                    // also aborts it the moment the transport closes
                    // (`_onclose`, `:254-258`); rmcp cancels the request's
                    // token only once its service ends, after up to five
                    // seconds of draining (registered in docs/TODO.md).
                    Some(handler) => {
                        let signal = crate::tool::AbortController::default();
                        let answered = handler(params, request_id, signal.clone());
                        let aborted = async {
                            ct.cancelled().await;
                            signal.abort();
                        };
                        tokio::pin!(answered, aborted);
                        tokio::select! {
                            biased;
                            () = &mut aborted => answered.await,
                            result = &mut answered => result,
                        }
                    }
                    // Maps to: CC the default handler `connectToServer`
                    // registers (`client.ts:1188-1197`), until
                    // `onConnectionAttempt` registers the real one.
                    None => {
                        crate::utils::log::log_mcp_debug(
                            &server_name,
                            &format!(
                                "Elicitation request received during initialization: {}",
                                elicitation_request_json(&params)
                            ),
                        );
                        ElicitationResult::new(ElicitationAction::Cancel)
                    }
                };
                // The wrapper's `safeParse(ElicitResultSchema, result)`
                // (`:220-226`): what fails it is answered with an
                // InvalidParams error, and what passes is sent as the schema
                // left it — a `null` content dropped.
                match crate::utils::zod::safe_parse(
                    crate::utils::mcp_sdk::types::elicit_result_schema(),
                    &elicitation_result_json(&result),
                ) {
                    Ok(data) => Ok(ElicitationResult {
                        content: data.get("content").cloned(),
                        ..result
                    }),
                    Err(error) => Err(crate::utils::mcp_sdk::types::mcp_error(
                        ErrorCode::INVALID_PARAMS,
                        &format!("Invalid elicitation result: {}", error.message()),
                    )),
                }
            }
        }
    }

    fn elicitation_result_to_rmcp(result: ElicitationResult) -> RmcpElicitResult {
        let action = match result.action {
            ElicitationAction::Accept => RmcpElicitationAction::Accept,
            ElicitationAction::Decline => RmcpElicitationAction::Decline,
            ElicitationAction::Cancel => RmcpElicitationAction::Cancel,
        };
        let mut out = RmcpElicitResult::new(action);
        if let Some(content) = result.content {
            out.content = Some(content);
        }
        out
    }

    /// `Protocol._onrequest` without a handler for the method
    /// (`shared/protocol.js:286-294`).
    fn method_not_found() -> McpError {
        McpError::new(ErrorCode::METHOD_NOT_FOUND, "Method not found", None)
    }

    impl ClientHandler for CometixMcpClientHandler {
        fn get_info(&self) -> InitializeRequestParams {
            // Maps to: CC `new Client({ name:'claude-code', title:'Claude Code', ... },
            // { capabilities:{ roots:{}, elicitation:{} } })`, initialized at the
            // SDK's `LATEST_PROTOCOL_VERSION`.
            let mut implementation = Implementation::new(
                "claude-code",
                option_env!("CARGO_PKG_VERSION").unwrap_or("unknown"),
            );
            implementation.title = Some("Claude Code".to_string());
            implementation.description = Some("Anthropic's agentic coding tool".to_string());
            implementation.website_url = Some(crate::constants::product::PRODUCT_URL.to_string());

            let mut capabilities = ClientCapabilities::default();
            if !self.is_sdk {
                capabilities.roots = Some(RootsCapabilities::default());
                // CC intentionally sends an empty elicitation object, not
                // form/url subcapabilities, for Java MCP SDK compatibility.
                capabilities.elicitation = Some(ElicitationCapability::default());
            }

            InitializeRequestParams::new(capabilities, implementation)
                .with_protocol_version(LATEST_PROTOCOL_VERSION)
        }

        #[allow(deprecated)]
        fn list_roots(
            &self,
            _context: RequestContext<RoleClient>,
        ) -> impl Future<Output = Result<ListRootsResult, McpError>> + Send + '_ {
            // CC `client.ts:1009-1018`: `file://${getOriginalCwd()}`, read
            // on each request, so entering or leaving a worktree after the
            // connection moves the root with it.
            let roots = if self.is_sdk {
                Err(method_not_found())
            } else {
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    "Received ListRoots request from server",
                );
                let cwd = crate::bootstrap::state::get_original_cwd();
                Ok(ListRootsResult::new(vec![Root::new(format!(
                    "file://{}",
                    cwd.to_string_lossy()
                ))]))
            };
            std::future::ready(roots)
        }

        #[allow(deprecated)]
        fn create_message(
            &self,
            _params: rmcp::model::CreateMessageRequestParams,
            _context: RequestContext<RoleClient>,
        ) -> impl Future<Output = Result<rmcp::model::CreateMessageResult, McpError>> + Send + '_
        {
            std::future::ready(Err(method_not_found()))
        }

        fn create_elicitation(
            &self,
            request: RmcpElicitRequestParams,
            context: RequestContext<RoleClient>,
        ) -> impl Future<Output = Result<RmcpElicitResult, McpError>> + Send + '_ {
            let answered = self.answer_elicitation(serde_json::to_value(request).ok(), context);
            async move { answered.await.map(elicitation_result_to_rmcp) }
        }

        fn on_custom_request(
            &self,
            request: CustomRequest,
            context: RequestContext<RoleClient>,
        ) -> impl Future<Output = Result<CustomResult, McpError>> + Send + '_ {
            use rmcp::model::ConstString as _;
            async move {
                if request.method != rmcp::model::ElicitationCreateRequestMethod::VALUE {
                    return Err(method_not_found());
                }
                self.answer_elicitation(request.params, context)
                    .await
                    .map(|result| CustomResult(elicitation_result_json(&result)))
            }
        }

        // The three list_changed notifications go to the handler registered
        // for them on this client — `onConnectionAttempt` registers one per
        // list the server declared can change
        // (`useManageMCPConnections.ts:615-751`) — or nowhere.

        fn on_tool_list_changed(
            &self,
            _context: NotificationContext<RoleClient>,
        ) -> impl Future<Output = ()> + Send + '_ {
            use rmcp::model::ConstString as _;
            let handler =
                self.registered_handler(rmcp::model::ToolListChangedNotificationMethod::VALUE);
            async move {
                if let Some(handler) = handler {
                    handler(None).await;
                }
            }
        }

        fn on_prompt_list_changed(
            &self,
            _context: NotificationContext<RoleClient>,
        ) -> impl Future<Output = ()> + Send + '_ {
            use rmcp::model::ConstString as _;
            let handler =
                self.registered_handler(rmcp::model::PromptListChangedNotificationMethod::VALUE);
            async move {
                if let Some(handler) = handler {
                    handler(None).await;
                }
            }
        }

        fn on_resource_list_changed(
            &self,
            _context: NotificationContext<RoleClient>,
        ) -> impl Future<Output = ()> + Send + '_ {
            use rmcp::model::ConstString as _;
            let handler =
                self.registered_handler(rmcp::model::ResourceListChangedNotificationMethod::VALUE);
            async move {
                if let Some(handler) = handler {
                    handler(None).await;
                }
            }
        }

        fn on_custom_notification(
            &self,
            notification: CustomNotification,
            _context: NotificationContext<RoleClient>,
        ) -> impl Future<Output = ()> + Send + '_ {
            let server_name = self.server_name.clone();
            let registered = self.registered_handler(&notification.method);
            async move {
                if crate::services::mcp::vscode_sdk_mcp::handle_vscode_log_event_notification(
                    &server_name,
                    &notification,
                ) {
                    return;
                }
                if let Some(handler) = registered {
                    handler(notification.params).await;
                }
            }
        }
    }

    /// Maps to: CC `client.ts:648-670`, the SSE transport's
    /// `eventSourceInit.fetch`: the provider's token asked for each connect,
    /// the user agent and the server's own headers, through the proxy, no
    /// timeout. The headers the SDK hands it are a `Headers` object, which
    /// `...init?.headers` spreads to nothing, so they are not sent.
    struct SseEventSourceFetch {
        provider: Arc<crate::services::mcp::auth::ClaudeAuthProvider>,
        combined_headers: indexmap::IndexMap<String, String>,
    }

    impl EventSourceFetch for SseEventSourceFetch {
        fn fetch(
            &self,
            url: reqwest::Url,
            _headers: Vec<(String, String)>,
        ) -> futures::future::BoxFuture<'_, anyhow::Result<reqwest::Response>> {
            Box::pin(async move {
                let mut headers = vec![(
                    "User-Agent".to_string(),
                    crate::utils::http::get_mcp_user_agent(),
                )];
                if let Some(tokens) = self.provider.tokens().await? {
                    headers.push((
                        "Authorization".to_string(),
                        format!("Bearer {}", tokens.access_token.unwrap_or_default()),
                    ));
                }
                headers.extend(self.combined_headers.clone());
                headers.push(("Accept".to_string(), "text/event-stream".to_string()));
                event_source_get(url, headers).await
            })
        }
    }

    /// Maps to: CC `client.ts:679-697`, the SSE-IDE transport's event
    /// stream: with a `getProxyFetchOptions()` dispatcher, a fetch that sends
    /// the user agent (and, as above, none of the SDK's headers); without
    /// one, the SDK's default fetch with its own headers. The dispatcher is
    /// Node's (`proxy.ts:310-318`, `mtls.ts:117-151`) — a proxy URL, or mTLS
    /// or CA certificates — as the port takes the proxy and TLS branches
    /// (ENV_REDESIGN §runtime semantics).
    struct SseIdeEventSourceFetch;

    impl EventSourceFetch for SseIdeEventSourceFetch {
        fn fetch(
            &self,
            url: reqwest::Url,
            headers: Vec<(String, String)>,
        ) -> futures::future::BoxFuture<'_, anyhow::Result<reqwest::Response>> {
            Box::pin(async move {
                let dispatcher =
                    crate::utils::proxy::get_proxy_url(&crate::utils::process_env::snapshot())
                        .is_some()
                        || crate::utils::mtls::get_mtls_config().is_some()
                        || crate::utils::ca_certs::get_ca_certificates().is_some();
                let headers = if dispatcher {
                    vec![(
                        "User-Agent".to_string(),
                        crate::utils::http::get_mcp_user_agent(),
                    )]
                } else {
                    headers
                };
                event_source_get(url, headers).await
            })
        }
    }

    /// The event stream's GET with `headers` — a later header replacing an
    /// earlier one of the same name, as the object literal spreads them —
    /// following redirects, as `EventSource` asks `fetch` to. Representation
    /// deviation: names merge case-insensitively, where the spread keeps two
    /// spellings apart and `fetch` then joins their values.
    async fn event_source_get(
        url: reqwest::Url,
        headers: Vec<(String, String)>,
    ) -> anyhow::Result<reqwest::Response> {
        let client = crate::utils::proxy::get_proxy_fetch_options(false)?.build()?;
        let mut merged: Vec<(String, String)> = Vec::new();
        for (name, value) in headers {
            merged.retain(|(existing, _)| !existing.eq_ignore_ascii_case(&name));
            merged.push((name, value));
        }
        let mut request = client.get(url);
        for (name, value) in merged {
            request = request.header(name, value);
        }
        Ok(request.send().await?)
    }

    /// Maps to: CC `services/mcp/client.ts:456-458` `getConnectionTimeoutMs`:
    /// `parseInt(process.env.MCP_TIMEOUT || '', 10) || 30000`. A negative
    /// value, or one above 2^31-1, would make CC's `setTimeout` fail the
    /// connection after 1 ms; those take the default here (deviation,
    /// `ENV_REDESIGN` D9).
    fn connection_timeout_ms() -> u64 {
        let parsed = crate::utils::string_utils::js_parse_int(
            &crate::utils::process_env::var("MCP_TIMEOUT").unwrap_or_default(),
            Some(10),
        );
        if (1.0..=f64::from(i32::MAX)).contains(&parsed) {
            parsed as u64
        } else {
            DEFAULT_MCP_CONNECTION_TIMEOUT_MS
        }
    }

    /// Maps to: CC `services/mcp/client.ts:552-554`
    /// `getMcpServerConnectionBatchSize`: `parseInt(… || '', 10) || 3`. The
    /// size goes to `pMap`'s `concurrency` (`client.ts:2218-2224`), which
    /// throws for anything but an integer from 1 to `Number.MAX_SAFE_INTEGER`
    /// or `Infinity`, failing the whole batch's connections; a negative or
    /// unsafe value takes the default here (deviation, `ENV_REDESIGN` D9).
    /// `Infinity` (a 309-digit value) is unbounded, as in CC.
    pub(crate) fn get_mcp_server_connection_batch_size() -> usize {
        let parsed = crate::utils::string_utils::js_parse_int(
            &crate::utils::process_env::var("MCP_SERVER_CONNECTION_BATCH_SIZE").unwrap_or_default(),
            Some(10),
        );
        if (1.0..=9_007_199_254_740_991.0).contains(&parsed) || parsed == f64::INFINITY {
            parsed as usize
        } else {
            3
        }
    }

    /// Maps to: CC `services/mcp/client.ts:556-561`
    /// `getRemoteMcpServerConnectionBatchSize`: `parseInt(… || '', 10) || 20`,
    /// with the `pMap` deviation of the local batch size above.
    pub(super) fn get_remote_mcp_server_connection_batch_size() -> usize {
        let parsed = crate::utils::string_utils::js_parse_int(
            &crate::utils::process_env::var("MCP_REMOTE_SERVER_CONNECTION_BATCH_SIZE")
                .unwrap_or_default(),
            Some(10),
        );
        if (1.0..=9_007_199_254_740_991.0).contains(&parsed) || parsed == f64::INFINITY {
            parsed as usize
        } else {
            20
        }
    }

    fn is_local_mcp_server(config: &ScopedMcpServerConfig) -> bool {
        // Maps to: CC `services/mcp/client.ts#isLocalMcpServer`.
        matches!(config.transport, Transport::Stdio | Transport::Sdk)
    }

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or_default()
    }

    fn mcp_auth_cache_path() -> PathBuf {
        // Maps to: CC `getMcpAuthCachePath()`.
        crate::utils::env_utils::get_claude_config_home_dir().join("mcp-needs-auth-cache.json")
    }

    fn remote_transport_uses_auth_cache(transport: Transport) -> bool {
        matches!(
            transport,
            Transport::Sse | Transport::Http | Transport::ClaudeAiProxy
        )
    }

    fn read_mcp_auth_cache() -> McpAuthCacheData {
        std::fs::read_to_string(mcp_auth_cache_path())
            .ok()
            .and_then(|content| serde_json::from_str::<McpAuthCacheData>(&content).ok())
            .unwrap_or_default()
    }

    pub(super) fn is_mcp_auth_cached(server_id: &str) -> bool {
        // Maps to: CC `isMcpAuthCached(serverId)` 15-minute TTL.
        let cache = read_mcp_auth_cache();
        let Some(entry) = cache.get(server_id) else {
            return false;
        };
        now_ms().saturating_sub(entry.timestamp) < MCP_AUTH_CACHE_TTL_MS
    }

    fn set_mcp_auth_cache_entry(server_id: &str) {
        // Maps to: CC `setMcpAuthCacheEntry(serverId)`.
        let mut cache = read_mcp_auth_cache();
        cache.insert(
            server_id.to_string(),
            McpAuthCacheEntry {
                timestamp: now_ms(),
            },
        );
        let path = mcp_auth_cache_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match serde_json::to_string_pretty(&cache) {
            Ok(content) => {
                if let Err(error) = std::fs::write(&path, content) {
                    tracing::warn!(path = %path.display(), error = %error, "failed to write MCP auth cache");
                }
            }
            Err(error) => tracing::warn!(error = %error, "failed to serialize MCP auth cache"),
        }
    }

    pub fn clear_mcp_auth_cache() {
        // Maps to: CC `clearMcpAuthCache()`.
        let _ = std::fs::remove_file(mcp_auth_cache_path());
    }

    fn stdio_command(config: &ScopedMcpServerConfig) -> anyhow::Result<Command> {
        use crate::utils::process_env::JsTruthy as _;
        let command = config
            .command
            .as_deref()
            .filter(|command| !command.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("stdio MCP server is missing command"))?;
        // CC client.ts:945-949: a shell prefix gets the whole command line as
        // its one argument.
        let mut cmd = match crate::utils::process_env::var("CLAUDE_CODE_SHELL_PREFIX").truthy() {
            Some(prefix) => {
                let mut line = command.to_string();
                for arg in &config.args {
                    line.push(' ');
                    line.push_str(arg);
                }
                let mut cmd = Command::new(prefix);
                cmd.arg(line);
                cmd
            }
            None => {
                let mut cmd = Command::new(command);
                cmd.args(&config.args);
                cmd
            }
        };
        // CC client.ts:953-956: `{ ...subprocessEnv(), ...serverRef.env }`.
        crate::utils::subprocess_env::apply_subprocess_env(&mut cmd);
        cmd.envs(config.env.iter().flatten());
        cmd.stderr(Stdio::piped());
        Ok(cmd)
    }

    /// Maps to: CC `connectToServer`'s race of `client.connect(transport)`
    /// against the connection timeout, with what it logs of a failure
    /// (`client.ts:1020-1132`). `connect` also starts the transport, as the
    /// SDK's `connect` does.
    async fn connect_within_timeout(
        name: &str,
        transport: Transport,
        url: Option<&str>,
        connect: impl Future<
            Output = anyhow::Result<RunningService<RoleClient, CometixMcpClientHandler>>,
        >,
    ) -> anyhow::Result<RunningService<RoleClient, CometixMcpClientHandler>> {
        let timeout_ms = connection_timeout_ms();
        crate::utils::log::log_mcp_debug(
            name,
            &format!("Starting connection with timeout of {timeout_ms}ms"),
        );
        let started = std::time::Instant::now();
        // Boxed for the reason `serve_client` boxes its own.
        let connect = Box::pin(connect);
        let connected = match tokio::time::timeout(Duration::from_millis(timeout_ms), connect).await
        {
            Ok(connected) => connected,
            Err(_) => {
                crate::utils::log::log_mcp_debug(
                    name,
                    &format!(
                        "Connection timeout triggered after {}ms (limit: {timeout_ms}ms)",
                        started.elapsed().as_millis()
                    ),
                );
                Err(crate::utils::errors::TelemetrySafeError {
                    message: format!(
                        "MCP server \"{name}\" connection timed out after {timeout_ms}ms"
                    ),
                    telemetry_message: "MCP connection timeout".to_string(),
                }
                .into())
            }
        };
        if let Err(error) = &connected {
            log_transport_failure(name, transport, url, error, started.elapsed());
        }
        connected
    }

    /// What CC logs of a remote server's failed connect (`client.ts:1092-1132`),
    /// without the error's stack.
    fn log_transport_failure(
        name: &str,
        transport: Transport,
        url: Option<&str>,
        error: &anyhow::Error,
        elapsed: Duration,
    ) {
        let (error_name, message) = crate::utils::errors::js_error_name_and_message(error);
        // `error.constructor.name`, which the SDK's own classes do not repeat
        // in `name`; its `SseError` is known by its message.
        let class = match error.downcast_ref::<crate::utils::errors::McpSdkError>() {
            Some(error) => error.class,
            None if error.is::<UnauthorizedError>() => "UnauthorizedError",
            None if message.starts_with("SSE error: ") => "SseError",
            None => error_name,
        };
        let elapsed_ms = elapsed.as_millis();
        let line = match transport {
            Transport::Sse => format!(
                "SSE Connection failed after {elapsed_ms}ms: {}",
                serde_json::json!({ "url": url, "error": message, "errorType": class })
            ),
            Transport::Http => {
                // A `StreamableHTTPError` without a status has the code -1
                // (`client/streamableHttp.js:404`).
                let code = error_code(error).or((class == "StreamableHTTPError").then_some(-1));
                format!(
                    "HTTP Connection failed after {elapsed_ms}ms: {message} (code: {}, errno: none)",
                    code.map_or_else(|| "none".to_string(), |code| code.to_string())
                )
            }
            Transport::ClaudeAiProxy => {
                format!("claude.ai proxy connection failed after {elapsed_ms}ms: {message}")
            }
            _ => return,
        };
        crate::utils::log::log_mcp_debug(name, &line);
        // Rust's own stack would only cost the time to resolve it.
        crate::utils::log::log_mcp_error(
            name,
            crate::utils::log::LogError {
                name: error_name.to_string(),
                stack: Some(format!("{error_name}: {message}")),
                message,
                axios: None,
            },
        );
    }

    /// A stdio server's stderr, read for as long as the server runs: it would
    /// block on a full pipe, and one whose reader is gone kills it. What comes
    /// while it connects is kept for the log (CC `client.ts:963-983`); CC
    /// keeps on collecting after that, for nobody.
    struct ServerStderr {
        output: Arc<std::sync::Mutex<Option<Vec<u8>>>>,
        reader: tokio::task::JoinHandle<()>,
    }

    impl ServerStderr {
        /// CC's cap on what it accumulates (`:973`).
        const MAX_LENGTH: usize = 64 * 1024 * 1024;

        fn read(mut stderr: tokio::process::ChildStderr) -> Self {
            use tokio::io::AsyncReadExt as _;
            let output = Arc::new(std::sync::Mutex::new(Some(Vec::new())));
            let reader = tokio::spawn({
                let output = Arc::clone(&output);
                async move {
                    let mut chunk = vec![0; 8192];
                    while let Ok(read @ 1..) = stderr.read(&mut chunk).await {
                        let mut output = output
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if let Some(output) = output.as_mut()
                            && output.len() < Self::MAX_LENGTH
                        {
                            output.extend_from_slice(&chunk[..read]);
                        }
                    }
                }
            });
            Self { output, reader }
        }

        /// Logs what the server wrote while it connected (`:1081-1084`,
        /// `:1151-1153`), and keeps nothing after it. For a connection that
        /// `failed`, the last of it is waited for a moment: Node reports a
        /// child's end only once its output has been read.
        async fn log(mut self, name: &str, failed: bool) {
            if failed {
                let _ = tokio::time::timeout(Duration::from_millis(100), &mut self.reader).await;
            }
            let output = self
                .output
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .unwrap_or_default();
            if !output.is_empty() {
                crate::utils::log::log_mcp_error(
                    name,
                    Value::String(format!(
                        "Server stderr: {}",
                        String::from_utf8_lossy(&output)
                    )),
                );
            }
        }
    }

    /// Maps to: CC `client.ts:905-924`: a stdio Claude in Chrome server runs
    /// in-process, to avoid spawning a ~325 MB subprocess. The server serves
    /// its end of a linked transport pair on the process runtime, set up
    /// before the connection timeout starts, as CC sets it up before
    /// `client.connect`; closing or giving up the connection closes both
    /// ends, and the server with them, as CC's `inProcessServer.close()`
    /// does. (CC's next branch, the Computer Use server under `CHICAGO_MCP`,
    /// `:925-943`, is not ported.)
    async fn serve_in_process_chrome(
        name: &str,
        config: &ScopedMcpServerConfig,
    ) -> anyhow::Result<RunningService<RoleClient, CometixMcpClientHandler>> {
        use crate::services::mcp::in_process_transport::{
            InProcessRmcpTransport, create_linked_transport_pair,
        };
        let context =
            crate::utils::claude_in_chrome::mcp_server::create_chrome_context(config.env.as_ref());
        let in_process_server =
            crate::utils::claude_for_chrome_mcp::create_claude_for_chrome_mcp_server(context, None);
        let (client_transport, server_transport) = create_linked_transport_pair();
        // `await inProcessServer.connect(serverTransport)`: the server
        // answers what arrives from here on.
        let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work()
        else {
            anyhow::bail!("no process runtime for the in-process Chrome MCP server");
        };
        let server_transport = InProcessRmcpTransport::<rmcp::RoleServer>::new(server_transport);
        runtime.spawn(
            crate::utils::process_runtime::AsyncContextSnapshot::capture().scope(async move {
                if let Ok(service) =
                    rmcp::ServiceExt::serve(in_process_server, server_transport).await
                {
                    let _ = service.waiting().await;
                }
            }),
        );
        crate::utils::log::log_mcp_debug(name, "In-process Chrome MCP server started");
        let client_transport = InProcessRmcpTransport::<RoleClient>::new(client_transport);
        connect_within_timeout(name, Transport::Stdio, None, async {
            let handler = CometixMcpClientHandler::new(name);
            serve_client(handler, client_transport).await
        })
        .await
    }

    async fn serve_stdio(
        name: &str,
        config: &ScopedMcpServerConfig,
    ) -> anyhow::Result<RunningService<RoleClient, CometixMcpClientHandler>> {
        let command = stdio_command(config)?;
        let program = command
            .as_std()
            .get_program()
            .to_string_lossy()
            .into_owned();
        let mut stderr = None;
        let connected = connect_within_timeout(name, Transport::Stdio, None, async {
            let (transport, piped) = TokioChildProcess::builder(command)
                .stderr(Stdio::piped())
                .spawn()
                // Node's spawn error, `spawn <file> <code>`; Bun words each
                // one differently.
                .map_err(|error| match crate::utils::errors::io_errno_code(&error) {
                    Some(code) => anyhow::anyhow!("spawn {program} {code}"),
                    None => anyhow::anyhow!("spawn {program}: {error}"),
                })?;
            stderr = piped.map(ServerStderr::read);
            let mut handler = CometixMcpClientHandler::new(name);
            handler.stdio_pid = transport.id();
            serve_client(handler, transport).await
        })
        .await;
        if let Some(stderr) = stderr {
            stderr.log(name, connected.is_err()).await;
        }
        connected
    }

    fn session_ingress_auth() -> (Option<String>, BTreeMap<String, String>) {
        // Maps to: CC `utils/sessionIngressAuth.ts#getSessionIngressAuthToken`
        // and `getSessionIngressAuthHeaders`.
        let Some(token) = crate::utils::session_ingress_auth::get_session_ingress_auth_token()
        else {
            return (None, BTreeMap::new());
        };
        if token.starts_with("sk-ant-sid") {
            (
                None,
                crate::utils::session_ingress_auth::get_session_ingress_auth_headers(),
            )
        } else {
            (Some(token), BTreeMap::new())
        }
    }

    /// Maps to: CC `services/mcp/client.ts:463` `MCP_REQUEST_TIMEOUT_MS`.
    const MCP_REQUEST_TIMEOUT_MS: u64 = 60_000;

    /// Maps to: CC `services/mcp/client.ts:471` `MCP_STREAMABLE_HTTP_ACCEPT`.
    const MCP_STREAMABLE_HTTP_ACCEPT: &str = "application/json, text/event-stream";

    /// Maps to: CC `services/mcp/client.ts:492-550` `wrapFetchWithTimeout`: a
    /// GET as it is — for MCP transports a long-lived SSE stream — anything
    /// else with the Accept value the Streamable HTTP spec requires and a
    /// fresh 60 s timeout, which ends with the response headers (`cleanup()`
    /// once `baseFetch` resolves): the body is the caller's to read, the SSE
    /// transport's POSTs dropping theirs unread.
    fn wrap_fetch_with_timeout(base_fetch: Arc<dyn FetchLike>) -> Arc<dyn FetchLike> {
        Arc::new(TimeoutFetch { base_fetch })
    }

    struct TimeoutFetch {
        base_fetch: Arc<dyn FetchLike>,
    }

    impl FetchLike for TimeoutFetch {
        fn fetch(
            &self,
            mut request: FetchRequest,
        ) -> futures::future::BoxFuture<'_, Result<FetchResponse, FetchError>> {
            Box::pin(async move {
                // Skip timeout for GET requests - in MCP transports, these are long-lived SSE streams.
                if request.method == reqwest::Method::GET {
                    return self.base_fetch.fetch(request).await;
                }
                if !request
                    .headers
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("accept"))
                {
                    request
                        .headers
                        .push(("accept".to_string(), MCP_STREAMABLE_HTTP_ACCEPT.to_string()));
                }
                tokio::time::timeout(
                    Duration::from_millis(MCP_REQUEST_TIMEOUT_MS),
                    self.base_fetch.fetch(request),
                )
                .await
                .map_err(|_| FetchError::Other(anyhow::anyhow!("The operation timed out.")))?
            })
        }
    }

    fn header_map_from_strings(
        headers: BTreeMap<String, String>,
    ) -> anyhow::Result<HashMap<HeaderName, HeaderValue>> {
        let mut result = HashMap::new();
        for (key, value) in headers {
            let name = HeaderName::from_str(&key)
                .map_err(|error| anyhow::anyhow!("invalid MCP header name '{key}': {error}"))?;
            let value = HeaderValue::from_str(&value).map_err(|error| {
                anyhow::anyhow!("invalid MCP header value for '{key}': {error}")
            })?;
            result.insert(name, value);
        }
        Ok(result)
    }

    fn claude_ai_proxy_http_config(
        url: &str,
    ) -> anyhow::Result<StreamableHttpClientTransportConfig> {
        // Maps to: CC `claudeai-proxy` StreamableHTTP options; the bearer
        // token is the fetch's ([`ClaudeAiProxyHttpClient`]).
        let headers = BTreeMap::from([
            (
                "User-Agent".to_string(),
                crate::utils::http::get_mcp_user_agent(),
            ),
            (
                "X-Mcp-Client-Session-Id".to_string(),
                crate::bootstrap::state::get_session_id(),
            ),
        ]);
        // No session re-initialization in the transport, and no timer on
        // its replies and cancellations, as in `serve_streamable_http`.
        Ok(
            StreamableHttpClientTransportConfig::with_uri(url.to_string())
                .custom_headers(header_map_from_strings(headers)?)
                .reinit_on_expired_session(false)
                .control_request_timeout(Duration::MAX),
        )
    }

    /// Where [`ClaudeAiProxyHttpClient`] gets its bearer token.
    #[derive(Clone)]
    enum ClaudeAiProxyToken {
        /// The claude.ai OAuth token, refreshed before each request.
        ClaudeAi,
        /// A fixed token, sent without refresh or retry.
        #[cfg(test)]
        Fixed(String),
    }

    /// Maps to: CC `services/mcp/client.ts:363-422` `createClaudeAiProxyFetch`,
    /// the claude.ai proxy transport's fetch, as an rmcp client over the
    /// transport's own ([`FetchHttpClient`], `wrapFetchWithTimeout` over the
    /// global fetch): each request refreshes the OAuth token if needed and
    /// sends the current one; a 401 is retried once when
    /// `handleOAuth401Error` changed the token, or the token changed under
    /// the request (another connector refreshed). The retry's answer is the
    /// request's; only a retry that throws gives back the first 401.
    ///
    /// A credential store refusal (Rust's guard on credential outlets, which
    /// CC has not) is thrown wherever it comes from, the 401 handling and the
    /// retry's refresh included: a closed outlet never passes for a refresh
    /// that merely failed.
    ///
    /// Deviations: CC's 60 s timer wraps the whole fetch, refresh and retry
    /// included; here each HTTP request has its own. rmcp's closing DELETE,
    /// which CC never sends, carries the current token without a refresh.
    #[derive(Clone)]
    struct ClaudeAiProxyHttpClient {
        inner: FetchHttpClient,
        token: ClaudeAiProxyToken,
    }

    type ProxyHttpResult<T> = Result<T, StreamableHttpError<FetchHttpError>>;

    fn proxy_fetch_threw(error: anyhow::Error) -> StreamableHttpError<FetchHttpError> {
        StreamableHttpError::Client(FetchHttpError::Thrown(error))
    }

    /// Whether the inner fetch rejected — no response came back — rather
    /// than answering, as `await innerFetch(...)` throwing in `doRequest`. A
    /// body that cannot be read or decoded came with a response: the SDK
    /// reads it after the fetch resolved.
    fn inner_fetch_threw(error: &StreamableHttpError<FetchHttpError>) -> bool {
        match error {
            StreamableHttpError::Io(_) => true,
            StreamableHttpError::Client(FetchHttpError::Fetch(error)) => {
                error.status().is_none() && !error.is_body() && !error.is_decode()
            }
            StreamableHttpError::Client(FetchHttpError::Thrown(_)) => true,
            _ => false,
        }
    }

    /// A credential store refusal the proxy fetch threw.
    fn is_credential_store_refusal(error: &StreamableHttpError<FetchHttpError>) -> bool {
        matches!(
            error,
            StreamableHttpError::Client(FetchHttpError::Thrown(error))
                if crate::utils::auth::is_credential_store_refusal(error)
        )
    }

    impl ClaudeAiProxyHttpClient {
        /// `doRequest`: `checkAndRefreshOAuthTokenIfNeeded()`, the current
        /// token (none throws), the request with it. `Err` is what throws;
        /// `Ok` holds the answer and the token sent.
        async fn do_request<T, F, Fut>(
            &self,
            send: &F,
        ) -> ProxyHttpResult<(ProxyHttpResult<T>, String)>
        where
            F: Fn(String) -> Fut,
            Fut: Future<Output = ProxyHttpResult<T>>,
        {
            let token = match &self.token {
                ClaudeAiProxyToken::ClaudeAi => {
                    crate::utils::auth::check_and_refresh_oauth_token_if_needed(false)
                        .await
                        .map_err(proxy_fetch_threw)?;
                    crate::utils::auth::get_claude_ai_oauth_tokens()
                        .ok_or_else(|| {
                            proxy_fetch_threw(anyhow::anyhow!("No claude.ai OAuth token available"))
                        })?
                        .access_token
                }
                #[cfg(test)]
                ClaudeAiProxyToken::Fixed(token) => token.clone(),
            };
            match send(token.clone()).await {
                Err(error) if inner_fetch_threw(&error) => Err(error),
                answer => Ok((answer, token)),
            }
        }

        /// The fetch around one request; `send` makes it with a token.
        async fn fetch<T, F, Fut>(&self, send: F) -> ProxyHttpResult<T>
        where
            F: Fn(String) -> Fut,
            Fut: Future<Output = ProxyHttpResult<T>>,
        {
            let (answer, sent_token) = self.do_request(&send).await?;
            let unauthorized = match &answer {
                Err(error) => unauthorized_challenge(error).is_some(),
                Ok(_) => false,
            };
            if !unauthorized || !matches!(self.token, ClaudeAiProxyToken::ClaudeAi) {
                return answer;
            }
            // `handleOAuth401Error(sentToken).catch(() => false)`: true only
            // when the token changed.
            let token_changed = match crate::utils::auth::handle_oauth_401_error(&sent_token).await
            {
                Ok(changed) => changed,
                Err(refusal) if crate::utils::auth::is_credential_store_refusal(&refusal) => {
                    return Err(proxy_fetch_threw(refusal));
                }
                Err(_) => false,
            };
            crate::services::analytics::log_event(
                "tengu_mcp_claudeai_proxy_401",
                serde_json::json!({ "tokenChanged": token_changed }),
            );
            if !token_changed {
                // ELOCKED contention: another connector may have won the
                // lockfile and refreshed — check if token changed underneath us
                let now = crate::utils::auth::get_claude_ai_oauth_tokens()
                    .map(|tokens| tokens.access_token);
                if now.is_none_or(|now| now == sent_token) {
                    return answer;
                }
            }
            match self.do_request(&send).await {
                Ok((retry_answer, _)) => retry_answer,
                Err(refusal) if is_credential_store_refusal(&refusal) => Err(refusal),
                // Retry itself failed (network error). Return the original
                // 401 so the outer handler can classify it.
                Err(_) => answer,
            }
        }
    }

    impl StreamableHttpClient for ClaudeAiProxyHttpClient {
        type Error = FetchHttpError;

        async fn post_message(
            &self,
            uri: Arc<str>,
            message: ClientJsonRpcMessage,
            session_id: Option<Arc<str>>,
            auth_header: Option<String>,
            custom_headers: HashMap<HeaderName, HeaderValue>,
        ) -> ProxyHttpResult<StreamableHttpPostResponse> {
            self.post_message_with_max_sse_event_size(
                uri,
                message,
                session_id,
                auth_header,
                custom_headers,
                usize::MAX,
            )
            .await
        }

        async fn post_message_with_max_sse_event_size(
            &self,
            uri: Arc<str>,
            message: ClientJsonRpcMessage,
            session_id: Option<Arc<str>>,
            _auth_header: Option<String>,
            custom_headers: HashMap<HeaderName, HeaderValue>,
            max_sse_event_size: usize,
        ) -> ProxyHttpResult<StreamableHttpPostResponse> {
            self.fetch(|token| {
                let inner = self.inner.clone();
                let (uri, message, session_id, custom_headers) = (
                    Arc::clone(&uri),
                    message.clone(),
                    session_id.clone(),
                    custom_headers.clone(),
                );
                async move {
                    inner
                        .post_message_with_max_sse_event_size(
                            uri,
                            message,
                            session_id,
                            Some(token),
                            custom_headers,
                            max_sse_event_size,
                        )
                        .await
                }
            })
            .await
        }

        async fn delete_session(
            &self,
            uri: Arc<str>,
            session_id: Arc<str>,
            _auth_header: Option<String>,
            custom_headers: HashMap<HeaderName, HeaderValue>,
        ) -> ProxyHttpResult<()> {
            if *session_id == *crate::utils::mcp_sdk::client::streamable_http::NO_SESSION_ID {
                return Ok(());
            }
            let token = match &self.token {
                ClaudeAiProxyToken::ClaudeAi => crate::utils::auth::get_claude_ai_oauth_tokens()
                    .map(|tokens| tokens.access_token),
                #[cfg(test)]
                ClaudeAiProxyToken::Fixed(token) => Some(token.clone()),
            };
            self.inner
                .delete_session(uri, session_id, token, custom_headers)
                .await
        }

        async fn get_stream(
            &self,
            uri: Arc<str>,
            session_id: Option<Arc<str>>,
            last_event_id: Option<String>,
            auth_header: Option<String>,
            custom_headers: HashMap<HeaderName, HeaderValue>,
        ) -> ProxyHttpResult<BoxStream<'static, Result<Sse, SseError>>> {
            self.get_stream_with_max_sse_event_size(
                uri,
                session_id,
                last_event_id,
                auth_header,
                custom_headers,
                usize::MAX,
            )
            .await
        }

        async fn get_stream_with_max_sse_event_size(
            &self,
            uri: Arc<str>,
            session_id: Option<Arc<str>>,
            last_event_id: Option<String>,
            _auth_header: Option<String>,
            custom_headers: HashMap<HeaderName, HeaderValue>,
            max_sse_event_size: usize,
        ) -> ProxyHttpResult<BoxStream<'static, Result<Sse, SseError>>> {
            self.fetch(|token| {
                let inner = self.inner.clone();
                let (uri, session_id, last_event_id, custom_headers) = (
                    Arc::clone(&uri),
                    session_id.clone(),
                    last_event_id.clone(),
                    custom_headers.clone(),
                );
                async move {
                    inner
                        .get_stream_with_max_sse_event_size(
                            uri,
                            session_id,
                            last_event_id,
                            Some(token),
                            custom_headers,
                            max_sse_event_size,
                        )
                        .await
                }
            })
            .await
        }
    }

    /// Maps to: CC `services/mcp/client.ts:800-865`, `connectToServer`'s
    /// `http` transport: a `ClaudeAuthProvider` authorizing each request,
    /// the fetch CC wraps for it, and `requestInit` headers — the user agent,
    /// the session ingress token when the server has no OAuth tokens, then
    /// the server's own headers, which override both and the provider's.
    async fn serve_streamable_http(
        name: &str,
        config: &ScopedMcpServerConfig,
        url: &str,
    ) -> anyhow::Result<RunningService<RoleClient, CometixMcpClientHandler>> {
        let session_ingress_token =
            crate::utils::session_ingress_auth::get_session_ingress_auth_token();
        // Create an auth provider for this server
        let auth_provider = crate::services::mcp::auth::ClaudeAuthProvider::new(name, config);
        // Get combined headers (static + dynamic)
        let combined_headers =
            crate::services::mcp::headers_helper::get_mcp_server_headers(name, config).await;
        // Check if this server has stored OAuth tokens. If so, the SDK's
        // authProvider will set Authorization — don't override with the
        // session ingress token (SDK merges requestInit AFTER authProvider).
        let has_oauth_tokens = auth_provider.tokens().await?.is_some();

        let mut headers = BTreeMap::from([(
            "User-Agent".to_string(),
            crate::utils::http::get_mcp_user_agent(),
        )]);
        if let Some(token) = session_ingress_token.filter(|_| !has_oauth_tokens) {
            headers.insert("Authorization".to_string(), format!("Bearer {token}"));
        }
        headers.extend(combined_headers);

        // Use fresh timeout per request to avoid stale AbortSignal bug.
        // Step-up detection wraps innermost so the 403 is seen before the
        // SDK's handler calls auth() → tokens().
        let fetch = wrap_fetch_with_timeout(
            crate::services::mcp::auth::wrap_fetch_with_step_up_detection(
                Arc::new(GlobalFetch),
                Arc::clone(&auth_provider),
            ),
        );
        let step_up_provider = Arc::clone(&auth_provider);
        let client = AuthorizedHttpClient::new(
            streamable_http_fetch()?,
            auth_provider,
            reqwest::Url::parse(url)?,
            fetch,
            Some(headers.clone().into_iter().collect()),
            Arc::new(move |www_authenticate: &str| {
                crate::services::mcp::auth::detect_step_up(
                    &step_up_provider,
                    Some(www_authenticate),
                );
            }),
        );
        // rmcp re-initializes an expired session in the transport by default.
        // The SDK transport CC uses throws instead, and the tool call clears
        // the connection and retries on a fresh one (`client.ts:3210-3231`,
        // `:1912-1922`). rmcp also gives a reply to the server, or a
        // cancellation, 5 s in all; the SDK sends those as any other POST,
        // timed only by the fetch's 60 s until the response headers.
        let transport_config = StreamableHttpClientTransportConfig::with_uri(url.to_string())
            .custom_headers(header_map_from_strings(headers)?)
            .reinit_on_expired_session(false)
            .control_request_timeout(Duration::MAX);
        let handler = CometixMcpClientHandler::new(name);
        let client = ReportingHttpClient::new(client, event_stream_onerror(&handler));
        let transport = StreamableHttpClientTransport::with_client(client, transport_config);
        let connect = serve_client(handler, transport);
        connect_within_timeout(name, Transport::Http, Some(url), connect).await
    }

    /// The reqwest client under [`streamable_http_fetch`]. CC spreads
    /// `getProxyFetchOptions()` into the transport's `requestInit`
    /// (`client.ts:815-831`, `:887`). rmcp's own default has no idle pool and
    /// follows no redirect (`default_http_client`); both are kept, though
    /// CC's fetch follows redirects.
    pub(super) fn streamable_http_client() -> anyhow::Result<reqwest::Client> {
        Ok(crate::utils::proxy::get_proxy_fetch_options(false)?
            .pool_max_idle_per_host(0)
            .redirect(reqwest::redirect::Policy::none())
            .build()?)
    }

    /// The client rmcp's Streamable HTTP transport sends with, for the
    /// `http` and `claudeai-proxy` transports, with the fetch CC gives them,
    /// `wrapFetchWithTimeout` (`client.ts:826`, `:890`): each POST times out
    /// after 60 s without response headers.
    fn streamable_http_fetch() -> anyhow::Result<FetchHttpClient> {
        Ok(FetchHttpClient::new(
            streamable_http_client()?,
            Duration::from_millis(MCP_REQUEST_TIMEOUT_MS),
        ))
    }

    /// What the proxy transport fails with when its fetch sends `token`
    /// unrefreshed and never retries, for the tests.
    #[cfg(test)]
    pub(super) async fn claude_ai_proxy_http_error(
        name: &str,
        proxy_url: &str,
        token: String,
    ) -> Option<anyhow::Error> {
        serve_claude_ai_proxy_http(name, proxy_url, ClaudeAiProxyToken::Fixed(token))
            .await
            .err()
    }

    /// What the proxy transport fails with when its fetch sends the claude.ai
    /// token, refreshed before each request and a 401 retried, for the tests.
    #[cfg(test)]
    pub(super) async fn claude_ai_proxy_http_connect_error(
        name: &str,
        proxy_url: &str,
    ) -> Option<anyhow::Error> {
        serve_claude_ai_proxy_http(name, proxy_url, ClaudeAiProxyToken::ClaudeAi)
            .await
            .err()
    }

    /// Maps to: CC `services/mcp/client.ts:884-904`, the claude.ai proxy's
    /// Streamable HTTP transport, sending through [`ClaudeAiProxyHttpClient`],
    /// then its connection.
    async fn serve_claude_ai_proxy_http(
        name: &str,
        proxy_url: &str,
        token: ClaudeAiProxyToken,
    ) -> anyhow::Result<RunningService<RoleClient, CometixMcpClientHandler>> {
        let transport_config = claude_ai_proxy_http_config(proxy_url)?;
        let client = ClaudeAiProxyHttpClient {
            inner: streamable_http_fetch()?,
            token,
        };
        let handler = CometixMcpClientHandler::new(name);
        let client = ReportingHttpClient::new(client, event_stream_onerror(&handler));
        let transport = StreamableHttpClientTransport::with_client(client, transport_config);
        crate::utils::log::log_mcp_debug(name, "claude.ai proxy transport created successfully");
        let connect = serve_client(handler, transport);
        connect_within_timeout(name, Transport::ClaudeAiProxy, Some(proxy_url), connect).await
    }

    /// Maps to: CC `services/mcp/client.ts:619-675`, `connectToServer`'s
    /// `sse` transport: the SDK's `SSEClientTransport` with a
    /// `ClaudeAuthProvider`, the fetch CC wraps for it, `requestInit` headers
    /// of the user agent and the server's own (no session ingress token),
    /// and CC's own event-stream fetch.
    async fn serve_legacy_sse(
        name: &str,
        config: &ScopedMcpServerConfig,
        url: &str,
    ) -> anyhow::Result<RunningService<RoleClient, CometixMcpClientHandler>> {
        // Create an auth provider for this server
        let auth_provider = crate::services::mcp::auth::ClaudeAuthProvider::new(name, config);
        // Get combined headers (static + dynamic)
        let combined_headers =
            crate::services::mcp::headers_helper::get_mcp_server_headers(name, config).await;
        // Use fresh timeout per request to avoid stale AbortSignal bug.
        // Step-up detection wraps innermost so the 403 is seen before the
        // SDK's handler calls auth() → tokens().
        let fetch = wrap_fetch_with_timeout(
            crate::services::mcp::auth::wrap_fetch_with_step_up_detection(
                Arc::new(GlobalFetch),
                Arc::clone(&auth_provider),
            ),
        );
        let mut request_init_headers = vec![(
            "User-Agent".to_string(),
            crate::utils::http::get_mcp_user_agent(),
        )];
        request_init_headers.extend(combined_headers.clone());
        // IMPORTANT: Always set eventSourceInit with a fetch that does NOT use the
        // timeout wrapper. The EventSource connection is long-lived.
        let event_source_fetch = Arc::new(SseEventSourceFetch {
            provider: Arc::clone(&auth_provider),
            combined_headers,
        });
        let endpoint = reqwest::Url::parse(url)?;
        connect_within_timeout(name, Transport::Sse, Some(url), async {
            let transport = SseClientTransport::start(
                endpoint,
                Some(auth_provider),
                Some(request_init_headers),
                fetch,
                event_source_fetch,
            )
            .await?;
            let handler = CometixMcpClientHandler::new(name);
            serve_client(handler, transport).await
        })
        .await
    }

    /// Maps to: CC `services/mcp/client.ts:676-700`, the `sse-ide`
    /// transport: no provider, no `fetch` (the global one), no `requestInit`.
    async fn serve_legacy_sse_ide(
        name: &str,
        url: &str,
    ) -> anyhow::Result<RunningService<RoleClient, CometixMcpClientHandler>> {
        let endpoint = reqwest::Url::parse(url)?;
        connect_within_timeout(name, Transport::SseIde, Some(url), async {
            let transport = SseClientTransport::start(
                endpoint,
                None,
                None,
                Arc::new(GlobalFetch),
                Arc::new(SseIdeEventSourceFetch),
            )
            .await?;
            let handler = CometixMcpClientHandler::new(name);
            serve_client(handler, transport).await
        })
        .await
    }

    async fn serve_websocket(
        name: &str,
        config: &ScopedMcpServerConfig,
        url: &str,
    ) -> anyhow::Result<RunningService<RoleClient, CometixMcpClientHandler>> {
        let mut headers = BTreeMap::from([(
            "User-Agent".to_string(),
            crate::utils::http::get_mcp_user_agent(),
        )]);
        let (session_bearer, _) = session_ingress_auth();
        if let Some(token) = session_bearer {
            headers.insert("Authorization".to_string(), format!("Bearer {token}"));
        }
        headers.extend(
            crate::services::mcp::headers_helper::get_mcp_server_headers(name, config).await,
        );
        connect_within_timeout(name, Transport::Ws, Some(url), async {
            let transport = crate::utils::mcp_websocket_transport::connect_mcp_websocket_transport(
                name, url, headers,
            )
            .await?;
            let handler = CometixMcpClientHandler::new(name);
            serve_client(handler, transport).await
        })
        .await
    }

    async fn serve_websocket_ide(
        name: &str,
        config: &ScopedMcpServerConfig,
        url: &str,
    ) -> anyhow::Result<RunningService<RoleClient, CometixMcpClientHandler>> {
        let mut headers = BTreeMap::from([(
            "User-Agent".to_string(),
            crate::utils::http::get_mcp_user_agent(),
        )]);
        // CC `...(serverRef.authToken && { ... })` (`client.ts:712-714`):
        // any non-empty token, whitespace too.
        if let Some(auth_token) = config
            .auth_token
            .as_deref()
            .filter(|token| !token.is_empty())
        {
            headers.insert(
                "X-Claude-Code-Ide-Authorization".to_string(),
                auth_token.to_string(),
            );
        }
        connect_within_timeout(name, Transport::WsIde, Some(url), async {
            let transport = crate::utils::mcp_websocket_transport::connect_mcp_websocket_transport(
                name, url, headers,
            )
            .await?;
            let handler = CometixMcpClientHandler::new(name);
            serve_client(handler, transport).await
        })
        .await
    }

    async fn serve_transport(
        name: &str,
        config: &ScopedMcpServerConfig,
    ) -> anyhow::Result<RunningService<RoleClient, CometixMcpClientHandler>> {
        match config.transport {
            Transport::Stdio
                if crate::utils::claude_in_chrome::common::is_claude_in_chrome_mcp_server(name) =>
            {
                serve_in_process_chrome(name, config).await
            }
            Transport::Stdio => serve_stdio(name, config).await,
            Transport::Sse => {
                let url = config
                    .url
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("SSE MCP server is missing URL"))?;
                serve_legacy_sse(name, config, url).await
            }
            Transport::SseIde => {
                let url = config
                    .url
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("SSE IDE MCP server is missing URL"))?;
                serve_legacy_sse_ide(name, url).await
            }
            Transport::Http => {
                let url = config
                    .url
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("HTTP MCP server is missing URL"))?;
                serve_streamable_http(name, config, url).await
            }
            Transport::Ws => {
                let url = config
                    .url
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("WebSocket MCP server is missing URL"))?;
                serve_websocket(name, config, url).await
            }
            Transport::WsIde => {
                let url = config
                    .url
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("WebSocket IDE MCP server is missing URL"))?;
                serve_websocket_ide(name, config, url).await
            }
            Transport::ClaudeAiProxy => {
                // Maps to: CC `services/mcp/client.ts:868-904`, the
                // claude.ai-proxy branch: a claude.ai OAuth token must exist
                // (read, not refreshed), then `getOauthConfig().MCP_PROXY_*`.
                crate::utils::log::log_mcp_debug(
                    name,
                    &format!(
                        "Initializing claude.ai proxy transport for server {}",
                        config.id.as_deref().unwrap_or("undefined")
                    ),
                );
                if crate::utils::auth::get_claude_ai_oauth_tokens().is_none() {
                    anyhow::bail!("No claude.ai OAuth token found");
                }
                let oauth = crate::constants::oauth::get_oauth_config()?;
                let id = config
                    .id
                    .as_deref()
                    .filter(|id| !id.trim().is_empty())
                    .ok_or_else(|| {
                        anyhow::anyhow!("claude.ai MCP proxy server is missing connector id")
                    })?;
                let proxy_url = format!(
                    "{}{}",
                    oauth.mcp_proxy_url,
                    // CC `client.ts:880` `.replace('{server_id}', serverRef.id)`:
                    // the first occurrence, the id as a string replaceValue.
                    crate::utils::string_utils::js_replace(
                        &oauth.mcp_proxy_path,
                        "{server_id}",
                        id
                    )
                );
                crate::utils::log::log_mcp_debug(
                    name,
                    &format!("Using claude.ai proxy at {proxy_url}"),
                );
                serve_claude_ai_proxy_http(name, &proxy_url, ClaudeAiProxyToken::ClaudeAi).await
            }
            Transport::Sdk => Err(anyhow::anyhow!(
                "SDK MCP servers are owned by the SDK boundary"
            )),
        }
    }

    /// Maps to: CC `services/mcp/client.ts:335-361` `handleRemoteAuthFailure`:
    /// the `tengu_mcp_server_needs_auth` event, the server's needs-auth cache
    /// entry, and the needs-auth connection.
    fn handle_remote_auth_failure(
        name: String,
        config: ScopedMcpServerConfig,
        transport_type: &'static str,
    ) -> McpServerConnection {
        let mut metadata = Map::new();
        metadata.insert("transportType".to_string(), transport_type.into());
        // CC `mcpBaseUrlAnalytics` (`:323-333`).
        if let Some(url) = crate::services::mcp::utils::get_logging_safe_mcp_base_url(&config) {
            metadata.insert("mcpServerBaseUrl".to_string(), url.into());
        }
        crate::services::analytics::log_event(
            "tengu_mcp_server_needs_auth",
            Value::Object(metadata),
        );
        let label = match transport_type {
            "sse" => "SSE",
            "http" => "HTTP",
            _ => "claude.ai proxy",
        };
        crate::utils::log::log_mcp_debug(
            &name,
            &format!("Authentication required for {label} server"),
        );
        set_mcp_auth_cache_entry(&name);
        McpServerConnection::needs_auth(name, config)
    }

    /// The transport's own error in `error`, as rmcp carries it out of a
    /// transport — inside the initialize failure or a failed send.
    fn transport_error(error: &anyhow::Error) -> Option<&DynamicTransportError> {
        error.chain().find_map(|cause| {
            match (
                cause.downcast_ref::<ClientInitializeError>(),
                cause.downcast_ref::<ServiceError>(),
            ) {
                (Some(ClientInitializeError::TransportError { error, .. }), _) => Some(error),
                (_, Some(ServiceError::TransportSend(error))) => Some(error),
                _ => None,
            }
        })
    }

    /// The authorized Streamable HTTP client's own error in `error`.
    fn authorized_http_error(error: &anyhow::Error) -> Option<&AuthorizedHttpError> {
        match transport_error(error)?
            .error
            .downcast_ref::<StreamableHttpError<AuthorizedHttpError>>()
        {
            Some(StreamableHttpError::Client(error)) => Some(error),
            _ => None,
        }
    }

    /// The Streamable HTTP client's own error in `error`, for a transport
    /// without an auth provider (`claudeai-proxy`).
    fn fetch_http_error(error: &anyhow::Error) -> Option<&FetchHttpError> {
        match transport_error(error)?
            .error
            .downcast_ref::<StreamableHttpError<FetchHttpError>>()
        {
            Some(StreamableHttpError::Client(error)) => Some(error),
            _ => None,
        }
    }

    /// The SSE transport's send failure in `error`: the SDK's thrown error.
    fn sse_transport_error(error: &anyhow::Error) -> Option<&anyhow::Error> {
        transport_error(error)?
            .error
            .downcast_ref::<SseTransportError>()
            .map(|error| &error.0)
    }

    /// CC `error instanceof UnauthorizedError` for an `http` or `sse`
    /// connection's error: thrown by the transport's start, or carried out
    /// of a send.
    fn is_unauthorized_error(error: &anyhow::Error) -> bool {
        let unauthorized = |error: &anyhow::Error| {
            error
                .chain()
                .any(|cause| cause.downcast_ref::<UnauthorizedError>().is_some())
        };
        unauthorized(error)
            || matches!(
                authorized_http_error(error),
                Some(AuthorizedHttpError::Unauthorized(_))
            )
            || sse_transport_error(error).is_some_and(unauthorized)
    }

    /// CC `'code' in e ? e.code : undefined` for the numeric codes an MCP
    /// request's error can carry: the `StreamableHTTPError`'s HTTP status
    /// (`streamableHttp.js:12-16`), and the `McpError`'s JSON-RPC code —
    /// a server's error response, the -32000 of a closed connection, the
    /// -32001 of a timed-out or an aborted request (`protocol.js:259`,
    /// `:705`, `:677`). Node's own errors carry string codes, which no
    /// numeric test matches.
    fn error_code(error: &anyhow::Error) -> Option<i64> {
        match (authorized_http_error(error), fetch_http_error(error)) {
            (Some(AuthorizedHttpError::Status { status, .. }), _)
            | (_, Some(FetchHttpError::Status { status, .. })) => return Some(i64::from(*status)),
            _ => {}
        }
        if let Some(error) = mcp_error_from_anyhow(error) {
            return Some(i64::from(error.code.0));
        }
        // The initialize request's own, at connect.
        match error.downcast_ref::<ClientInitializeError>() {
            Some(ClientInitializeError::JsonRpcError(error)) => {
                return Some(i64::from(error.code.0));
            }
            Some(ClientInitializeError::ConnectionClosed(_)) => return Some(-32000),
            _ => {}
        }
        match error.downcast_ref::<ServiceError>()? {
            ServiceError::TransportClosed => Some(-32000),
            ServiceError::Timeout { .. } | ServiceError::Cancelled { .. } => Some(-32001),
            _ => None,
        }
    }

    /// CC `callMCPTool`'s auth test (`client.ts:3195-3198`): `errorCode ===
    /// 401 || e instanceof UnauthorizedError` — a `StreamableHTTPError` of
    /// 401, a JSON-RPC error response of code 401, or the authorization a
    /// transport could not complete.
    pub(super) fn is_auth_error(error: &anyhow::Error) -> bool {
        error_code(error) == Some(401) || is_unauthorized_error(error)
    }

    /// Maps to: CC `client.ts:193-206` `isMcpSessionExpiredError`: a
    /// `StreamableHTTPError` of 404 whose message — the body's text — holds
    /// the JSON-RPC code -32001, over the authorized client of an `http`
    /// server or the plain one of a `claudeai-proxy` server.
    fn is_mcp_session_expired_error(error: &anyhow::Error) -> bool {
        let (status, message) = match (authorized_http_error(error), fetch_http_error(error)) {
            (Some(AuthorizedHttpError::Status { status, message }), _) => (*status, message),
            (_, Some(FetchHttpError::Status { status, text, .. })) => (*status, text),
            _ => return false,
        };
        if status != 404 {
            return false;
        }
        // The SDK embeds the response body text in the error message.
        message.contains(r#""code":-32001"#) || message.contains(r#""code": -32001"#)
    }

    /// Maps to: CC `callMCPTool`'s `isConnectionClosedOnHttp`
    /// (`client.ts:3218-3222`): an error of code -32000 whose message holds
    /// `Connection closed` — the SDK's own for a transport that closed under
    /// the call (rmcp's `ServiceError::TransportClosed`), or a server's
    /// JSON-RPC error saying so — on an `http` or `claudeai-proxy` server.
    /// The only errors of that code are `McpError`s, whose message is
    /// `MCP error <code>: <message>`.
    fn is_connection_closed_on_http(error: &anyhow::Error, config: &ScopedMcpServerConfig) -> bool {
        error_code(error) == Some(-32000)
            && crate::utils::errors::mcp_error_message(error)
                .is_some_and(|message| message.contains("Connection closed"))
            && matches!(config.transport, Transport::Http | Transport::ClaudeAiProxy)
    }

    /// The connection's `onerror` for a request or a notification that failed
    /// with `error`: what the SDK's transports report is what a send throws,
    /// not a JSON-RPC error or a timeout. Whether it closed the connection.
    fn on_connection_error(client: &McpClient, error: &anyhow::Error) -> bool {
        let Some(thrown) = transport_error(error) else {
            return false;
        };
        let pipe_error = thrown.error.downcast_ref::<std::io::Error>();
        let message = match pipe_error.and_then(crate::utils::errors::io_errno_code) {
            Some(code) => format!("write {code}"),
            None => send_rejection(error)
                .map(|(_, message)| message)
                .unwrap_or_default(),
        };
        report_connection_error(client, &message, is_mcp_session_expired_error(error))
    }

    /// Maps to: CC `connectToServer`'s `onerror` (`client.ts:1249-1371`) on an
    /// error of `message`. Whether it closed the connection.
    ///
    /// An expired session's close takes the connection from the memo and the
    /// fetch caches, whatever the request was, so the next
    /// `ensureConnectedClient` reconnects.
    fn report_connection_error(
        client: &McpClient,
        message: &str,
        is_session_expired: bool,
    ) -> bool {
        const MAX_ERRORS_BEFORE_RECONNECT: u32 = 3;
        let transport = client.config().transport;
        if transport == Transport::Sdk {
            return false;
        }
        // reqwest's errors name the URL, `fetch`'s do not; nothing in it is to
        // pass for one of the words looked for below.
        let message = &match message.split_once(" for url (") {
            Some((before, after)) => {
                let after = after.split_once(')').map_or("", |(_url, after)| after);
                format!("{before}{after}")
            }
            None => message.to_owned(),
        };
        let log = |line: &str| crate::utils::log::log_mcp_debug(client.name(), line);
        client.0.has_error_occurred.store(true, Ordering::Release);
        log(&format!(
            "{} connection dropped after {}s uptime",
            transport.as_str().to_uppercase(),
            client.0.connection_start_time.elapsed().as_secs()
        ));
        let known = [
            (
                "ECONNRESET",
                "Connection reset - server may have crashed or restarted",
            ),
            (
                "ETIMEDOUT",
                "Connection timeout - network issue or server unresponsive",
            ),
            ("ECONNREFUSED", "Connection refused - server may be down"),
            (
                "EPIPE",
                "Broken pipe - server closed connection unexpectedly",
            ),
            (
                "EHOSTUNREACH",
                "Host unreachable - network connectivity issue",
            ),
            (
                "ESRCH",
                "Process not found - stdio server process terminated",
            ),
            (
                "spawn",
                "Failed to spawn process - check command and permissions",
            ),
        ];
        match known.iter().find(|(part, _)| message.contains(part)) {
            Some((_, line)) => log(line),
            None if message.is_empty() => {}
            None => log(&format!("Connection error: {message}")),
        }

        if is_session_expired && matches!(transport, Transport::Http | Transport::ClaudeAiProxy) {
            log(
                "MCP session expired (server returned 404 with session-not-found), triggering reconnection",
            );
            close_transport_and_reconnect(client, Some("session expired"));
            return true;
        }
        if !matches!(
            transport,
            Transport::Sse | Transport::Http | Transport::ClaudeAiProxy
        ) {
            return false;
        }
        // The transport gave up on its event stream.
        if message.contains("Maximum reconnection attempts") {
            close_transport_and_reconnect(client, Some("SSE reconnection exhausted"));
            return true;
        }
        let errors = &client.0.consecutive_connection_errors;
        // `isTerminalConnectionError` (`:1249-1263`).
        let is_terminal = [
            "ECONNRESET",
            "ETIMEDOUT",
            "EPIPE",
            "EHOSTUNREACH",
            "ECONNREFUSED",
            "Body Timeout Error",
            "terminated",
            "SSE stream disconnected",
            "Failed to reconnect SSE stream",
        ]
        .iter()
        .any(|part| message.contains(part));
        if !is_terminal {
            errors.store(0, Ordering::Release);
            return false;
        }
        let count = errors.fetch_add(1, Ordering::AcqRel) + 1;
        log(&format!(
            "Terminal connection error {count}/{MAX_ERRORS_BEFORE_RECONNECT}"
        ));
        if count < MAX_ERRORS_BEFORE_RECONNECT {
            return false;
        }
        errors.store(0, Ordering::Release);
        close_transport_and_reconnect(client, Some("max consecutive terminal errors"));
        true
    }

    /// Maps to: CC `closeTransportAndRejectPending(reason)`
    /// (`client.ts:1230-1247`), and, without a `reason`, to the
    /// `clearServerCache` of a tool call that found the connection gone
    /// (`:3223-3231`): `close_connection`, and the `onclose` runs as for a
    /// connection that ended on its own, which in a session reconnects.
    fn close_transport_and_reconnect(client: &McpClient, reason: Option<&str>) {
        // Whoever closed it before did what follows.
        if !close_connection(client, reason) {
            return;
        }
        let client = client.clone();
        crate::utils::process_runtime::runtime_handle_for_detached_work()
            .unwrap_or_else(tokio::runtime::Handle::current)
            .spawn(async move { run_onclose(&client).await });
    }

    /// What `onerror` hears of the event stream of the connection `handler`
    /// is for. CC wraps `onerror` once connected; an earlier error reaches
    /// nothing.
    fn event_stream_onerror(
        handler: &CometixMcpClientHandler,
    ) -> impl Fn(&str) + Send + Sync + 'static + use<> {
        let client = Arc::clone(&handler.client);
        move |message| {
            let client = client.get().and_then(std::sync::Weak::upgrade);
            if let Some(client) = client.map(McpClient).filter(|client| !client.is_closed()) {
                report_connection_error(&client, message, false);
            }
        }
    }

    fn mcp_error_from_anyhow(error: &anyhow::Error) -> Option<&McpError> {
        error.downcast_ref::<McpError>().or_else(|| {
            error
                .downcast_ref::<ServiceError>()
                .and_then(|service_error| {
                    if let ServiceError::McpError(error) = service_error {
                        Some(error)
                    } else {
                        None
                    }
                })
        })
    }

    pub(super) fn is_url_elicitation_required_error(error: &anyhow::Error) -> bool {
        // Maps to: CC `error.code !== ErrorCode.UrlElicitationRequired`
        // check in `callMCPToolWithUrlElicitationRetry(...)`.
        mcp_error_from_anyhow(error).is_some_and(|error| error.code == URL_ELICITATION_REQUIRED)
    }

    pub(super) fn url_elicitations_from_error(
        error: &anyhow::Error,
    ) -> Vec<ElicitationRequestParams> {
        // Maps to: CC validation of `error.data.elicitations` elements in
        // `callMCPToolWithUrlElicitationRetry(...)`.
        let Some(error) = mcp_error_from_anyhow(error) else {
            return Vec::new();
        };
        let Some(elicitations) = error
            .data
            .as_ref()
            .and_then(|data| data.get("elicitations"))
            .and_then(Value::as_array)
        else {
            return Vec::new();
        };
        elicitations
            .iter()
            .filter_map(|entry| {
                let object = entry.as_object()?;
                if object.get("mode").and_then(Value::as_str) != Some("url") {
                    return None;
                }
                let url = object.get("url").and_then(Value::as_str)?.to_string();
                let elicitation_id = object
                    .get("elicitationId")
                    .and_then(Value::as_str)?
                    .to_string();
                let message = object.get("message").and_then(Value::as_str)?.to_string();
                Some(ElicitationRequestParams::Url {
                    message,
                    url,
                    elicitation_id: Some(elicitation_id),
                })
            })
            .collect()
    }

    /// `fetchCommandsForClient`'s map over one `prompts/list` entry; `argNames`
    /// is `Object.values(prompt.arguments ?? {}).map(k => k.name)`.
    fn prompt_command(
        client: &std::sync::Arc<ConnectedMcpServer>,
        prompt: rmcp::model::Prompt,
    ) -> crate::commands::Command {
        let arg_names = prompt
            .arguments
            .unwrap_or_default()
            .into_iter()
            .map(|argument| argument.name)
            .collect();
        crate::commands::Command::from_mcp_prompt(
            client,
            &prompt.name,
            prompt.description.as_deref(),
            arg_names,
        )
    }

    /// Maps to: CC `client.ts:2017-2020` — the map inside
    /// `fetchResourcesForClient` that stamps the owning server onto every
    /// entry the moment it leaves the SDK:
    /// `result.resources.map(resource => ({ ...resource, server: client.name }))`.
    ///
    /// `rmcp::model::Resource` is the SDK shape (CC's `Resource`), which has no
    /// `server`; everything downstream of this function is `ServerResource`,
    /// exactly as in CC where `fetchResourcesForClient` is typed
    /// `Promise<ServerResource[]>` and `AppState.mcp.resources` is
    /// `Record<string, ServerResource[]>`.
    fn resource_snapshot(resource: rmcp::model::Resource, server: &str) -> ServerResource {
        ServerResource {
            server: server.to_string(),
            uri: resource.uri,
            name: resource.name,
            description: resource.description,
            mime_type: resource.mime_type,
        }
    }

    /// Maps to: CC `services/mcp/client.ts:1726` `MCP_FETCH_CACHE_SIZE`.
    const MCP_FETCH_CACHE_SIZE: usize = 20;

    /// Maps to: MCP SDK `shared/protocol.js:8` `DEFAULT_REQUEST_TIMEOUT_MSEC`,
    /// the timeout `client.request` applies to the `fetch*ForClient` list
    /// requests, which pass none of their own.
    const MCP_REQUEST_TIMEOUT: Duration = Duration::from_millis(60_000);

    /// A memoized fetch: the connection it fetches from, and the fetch, made
    /// or being made, shared by every caller that asks for it — CC's cached
    /// promise.
    type MemoizedFetch<T> = (
        u64,
        futures::future::Shared<futures::future::BoxFuture<'static, Vec<T>>>,
    );

    /// Keyed by the client's name, as CC's `client => client.name`.
    type FetchForClient<T> =
        crate::utils::memoize::LruMemoizedFunction<McpClient, MemoizedFetch<T>>;

    /// The connection a `fetch*ForClient` call fetches from: `client`'s,
    /// while it is open. `None` when it is not connected (CC's `client.type
    /// !== 'connected'` early return), or its connection has closed — CC
    /// would request on the closed client and cache the failure as `[]`.
    fn connected_client_for_fetch(client: &McpServerConnection) -> Option<McpClient> {
        let client = &client.as_connected()?.client;
        (!client.is_closed()).then(|| client.clone())
    }

    /// Maps to: CC `memoizeWithLRU(fetch, client => client.name,
    /// MCP_FETCH_CACHE_SIZE)` around each `fetch*ForClient`. The cached value
    /// is the fetch itself, run on the process runtime, so it proceeds and
    /// completes like a JS promise whether or not the caller that started it
    /// is still waiting.
    fn memoize_fetch<T, Fut>(
        fetch: impl Fn(McpClient) -> Fut + Send + Sync + 'static,
    ) -> FetchForClient<T>
    where
        T: Clone + Send + Sync + 'static,
        Fut: Future<Output = Vec<T>> + Send + 'static,
    {
        crate::utils::memoize::memoize_with_lru(
            move |client: &McpClient| {
                use futures::FutureExt as _;
                let fetch = fetch(client.clone());
                let fetch = match crate::utils::process_runtime::runtime_handle_for_detached_work()
                {
                    Some(handle) => {
                        let task = handle.spawn(fetch);
                        async move { task.await.unwrap_or_default() }
                            .boxed()
                            .shared()
                    }
                    None => fetch.boxed().shared(),
                };
                (client.connection_id(), fetch)
            },
            |client| client.name().to_owned(),
            Some(MCP_FETCH_CACHE_SIZE),
        )
    }

    /// Maps to: CC `client.ts:1743` `fetchToolsForClient`.
    static FETCH_TOOLS_FOR_CLIENT: LazyLock<FetchForClient<crate::types::tools::Tool>> =
        LazyLock::new(|| memoize_fetch(fetch_tools));

    /// Maps to: CC `client.ts:2033` `fetchCommandsForClient`.
    static FETCH_COMMANDS_FOR_CLIENT: LazyLock<FetchForClient<crate::commands::Command>> =
        LazyLock::new(|| memoize_fetch(fetch_commands));

    /// Maps to: CC `client.ts:2000` `fetchResourcesForClient`.
    static FETCH_RESOURCES_FOR_CLIENT: LazyLock<FetchForClient<ServerResource>> =
        LazyLock::new(|| memoize_fetch(fetch_resources));

    /// `memoized(client)`. A cached fetch from another connection under the
    /// name is a miss: CC's entries never outlive their connection's
    /// `onclose`, and two connections under one name with different configs
    /// each fetch their own, where CC's name-only key would hand one the
    /// other's tools, bound to the other's client.
    ///
    /// Without a process runtime the fetch runs for this caller alone,
    /// uncached: a cached fetch would live on the caller's runtime, which may
    /// end with the turn.
    async fn fetch_through_cache<T, Fut>(
        memoized: &FetchForClient<T>,
        client: McpClient,
        fetch: impl FnOnce(McpClient) -> Fut,
    ) -> Vec<T>
    where
        T: Clone,
        Fut: Future<Output = Vec<T>>,
    {
        if crate::utils::process_runtime::runtime_handle_for_detached_work().is_none() {
            return fetch(client).await;
        }
        let (connection_id, cached) = memoized.call(&client);
        if connection_id == client.connection_id() {
            return cached.await;
        }
        memoized.cache.delete(client.name());
        memoized.call(&client).1.await
    }

    /// The name's entries in all three fetch caches: CC deletes them together
    /// when a connection closes (`client.ts:1389-1391`) or is cleared
    /// (`:1667-1669`).
    fn delete_fetch_caches(name: &str) {
        FETCH_TOOLS_FOR_CLIENT.cache.delete(name);
        FETCH_RESOURCES_FOR_CLIENT.cache.delete(name);
        FETCH_COMMANDS_FOR_CLIENT.cache.delete(name);
    }

    /// What a plain `abort()` leaves as the signal's reason: the message of
    /// the `AbortError` Node makes for it.
    const ABORT_ERROR_MESSAGE: &str = "This operation was aborted";

    /// The string an aborted `signal` was given as its reason, `None` for a
    /// plain `abort()`: [`crate::tool::AbortController`] keeps that one as
    /// `"abort"`, a string CC passes nowhere.
    fn string_abort_reason(signal: &crate::tool::AbortController) -> Option<String> {
        signal.reason().filter(|reason| reason != "abort")
    }

    /// A string CC passed to `abort(reason)`, thrown as it is: no `Error`, so
    /// none of the checks on one apply to it.
    #[derive(Debug)]
    struct ThrownAbortReason(String);

    impl fmt::Display for ThrownAbortReason {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.0)
        }
    }

    impl std::error::Error for ThrownAbortReason {}

    /// What `signal.throwIfAborted()` throws once `signal` is aborted: the
    /// string it was aborted with, or an `AbortError`.
    fn abort_reason_error(signal: &crate::tool::AbortController) -> anyhow::Error {
        match string_abort_reason(signal) {
            Some(reason) => ThrownAbortReason(reason).into(),
            None => crate::utils::errors::AbortError::new(ABORT_ERROR_MESSAGE).into(),
        }
    }

    /// Maps to: MCP SDK `Protocol.request` with a `signal` and a `timeout`
    /// (`shared/protocol.js:604-741`), past its `signal.throwIfAborted()`,
    /// which is the caller's. An abort or the timeout rejects at once and
    /// tells the server with `notifications/cancelled`, whose sending nothing
    /// waits for (`cancel`, `:662-679`); a response that still comes is
    /// dropped (the SDK also hands `onerror` one, a debug line in CC).
    ///
    /// `on_progress` hears the request's progress until it settles. rmcp picks
    /// the progress token as it queues the request, so the handler goes in
    /// just after: a notification that beat it there would be lost, but the
    /// server's round trip takes far longer.
    async fn request_with_options(
        client: &McpClient,
        peer: &Peer<RoleClient>,
        request: rmcp::model::ClientRequest,
        timeout: Duration,
        signal: Option<&crate::tool::AbortController>,
        on_progress: Option<ProgressHandler>,
    ) -> Result<rmcp::model::ServerResult, ServiceError> {
        let options = rmcp::service::PeerRequestOptions::no_options();
        let mut handle = peer.send_request_with_option(request, options).await?;
        let _progress = on_progress.and_then(|on_progress| {
            client.register_progress_handler(&handle.progress_token, on_progress)
        });
        let mut abort_signal = signal.map(crate::tool::AbortController::signal);
        let aborted = async {
            match abort_signal.as_mut() {
                Some(abort_signal) => abort_signal.aborted().await,
                None => std::future::pending().await,
            }
        };
        // `String(reason)`, and what the request rejects with.
        let (reason, error) = tokio::select! {
            // A response the abort came before has no handler any more
            // (`:663`, `:456-459`).
            biased;
            () = aborted => {
                let reason = signal
                    .and_then(string_abort_reason)
                    .unwrap_or_else(|| format!("AbortError: {ABORT_ERROR_MESSAGE}"));
                (reason.clone(), ServiceError::Cancelled { reason: Some(reason) })
            }
            response = &mut handle.rx => {
                return response.unwrap_or(Err(ServiceError::TransportClosed));
            }
            () = tokio::time::sleep(timeout) => (
                "McpError: MCP error -32001: Request timed out".to_string(),
                ServiceError::Timeout { timeout },
            ),
        };
        let client = client.clone();
        crate::utils::process_runtime::runtime_handle_for_detached_work()
            .unwrap_or_else(tokio::runtime::Handle::current)
            .spawn(async move {
                // A failed send reaches the connection's `onerror`.
                if let Err(error) = handle.cancel(Some(reason)).await {
                    on_connection_error(&client, &anyhow::Error::new(error));
                }
            });
        Err(error)
    }

    /// [`request_with_options`] without any, as the `fetch*ForClient` calls
    /// make it: `DEFAULT_REQUEST_TIMEOUT_MSEC` applies.
    async fn request_with_default_timeout(
        client: &McpClient,
        peer: &Peer<RoleClient>,
        request: rmcp::model::ClientRequest,
    ) -> Result<rmcp::model::ServerResult, ServiceError> {
        request_with_options(client, peer, request, MCP_REQUEST_TIMEOUT, None, None).await
    }

    /// CC `recursivelySanitizeUnicode(result.tools)` and `(result.prompts)`
    /// (`client.ts:1758`, `:2051`): the list a server sent, without the
    /// characters that hide instructions from the user, over the SDK's types.
    fn sanitize_server_list<T>(list: Vec<T>) -> anyhow::Result<Vec<T>>
    where
        T: serde::Serialize + serde::de::DeserializeOwned,
    {
        let sanitized =
            crate::utils::sanitization::recursively_sanitize_unicode(serde_json::to_value(list)?)
                .map_err(anyhow::Error::msg)?;
        Ok(serde_json::from_value(sanitized)?)
    }

    /// Maps to: CC `client.ts:1743-1998` `fetchToolsForClient`'s request: one
    /// `tools/list`, no cursor; a failure is logged and yields `[]`.
    async fn fetch_tools(client: McpClient) -> Vec<crate::types::tools::Tool> {
        // The record every tool of this fetch closes over.
        let connected = std::sync::Arc::new(connected_mcp_server(client.clone()));
        if connected.capabilities.tools.is_none() {
            return Vec::new();
        }
        let Ok(peer) = client.peer() else {
            return Vec::new();
        };
        let request = rmcp::model::ClientRequest::ListToolsRequest(rmcp::model::ListToolsRequest {
            method: Default::default(),
            params: None,
            extensions: Default::default(),
        });
        let tools = match request_with_default_timeout(&client, peer, request).await {
            Ok(rmcp::model::ServerResult::ListToolsResult(result)) => {
                sanitize_server_list(result.tools)
            }
            Ok(_) => Err(sdk_error(ServiceError::UnexpectedResponse.into())),
            Err(error) => Err(request_failed(&client, error.into())),
        };
        match tools {
            Ok(tools) => mcp_tools_from_server_tools(&connected, tools),
            Err(error) => {
                crate::utils::log::log_mcp_error(
                    client.name(),
                    Value::String(format!("Failed to fetch tools: {error}")),
                );
                Vec::new()
            }
        }
    }

    /// Maps to: CC `client.ts:2000-2031` `fetchResourcesForClient`'s request:
    /// one `resources/list`, each entry stamped with its server.
    async fn fetch_resources(client: McpClient) -> Vec<ServerResource> {
        let Ok(peer) = client.peer() else {
            return Vec::new();
        };
        if !peer
            .peer_info()
            .is_some_and(|info| info.capabilities.resources.is_some())
        {
            return Vec::new();
        }
        let request =
            rmcp::model::ClientRequest::ListResourcesRequest(rmcp::model::ListResourcesRequest {
                method: Default::default(),
                params: None,
                extensions: Default::default(),
            });
        let error = match request_with_default_timeout(&client, peer, request).await {
            Ok(rmcp::model::ServerResult::ListResourcesResult(result)) => {
                return result
                    .resources
                    .into_iter()
                    .map(|resource| resource_snapshot(resource, client.name()))
                    .collect();
            }
            Ok(_) => sdk_error(ServiceError::UnexpectedResponse.into()),
            Err(error) => request_failed(&client, error.into()),
        };
        crate::utils::log::log_mcp_error(
            client.name(),
            Value::String(format!("Failed to fetch resources: {error}")),
        );
        Vec::new()
    }

    /// Maps to: CC `client.ts:2033-2107` `fetchCommandsForClient`'s request:
    /// one `prompts/list`.
    async fn fetch_commands(client: McpClient) -> Vec<crate::commands::Command> {
        // The record every command of this fetch closes over.
        let connected = std::sync::Arc::new(connected_mcp_server(client.clone()));
        if connected.capabilities.prompts.is_none() {
            return Vec::new();
        }
        let Ok(peer) = client.peer() else {
            return Vec::new();
        };
        let request =
            rmcp::model::ClientRequest::ListPromptsRequest(rmcp::model::ListPromptsRequest {
                method: Default::default(),
                params: None,
                extensions: Default::default(),
            });
        let prompts = match request_with_default_timeout(&client, peer, request).await {
            Ok(rmcp::model::ServerResult::ListPromptsResult(result)) => {
                sanitize_server_list(result.prompts)
            }
            Ok(_) => Err(sdk_error(ServiceError::UnexpectedResponse.into())),
            Err(error) => Err(request_failed(&client, error.into())),
        };
        match prompts {
            Ok(prompts) => prompts
                .into_iter()
                .map(|prompt| prompt_command(&connected, prompt))
                .collect(),
            Err(error) => {
                crate::utils::log::log_mcp_error(
                    client.name(),
                    Value::String(format!("Failed to fetch commands: {error}")),
                );
                Vec::new()
            }
        }
    }

    /// Maps to: CC `client.ts:1743` `fetchToolsForClient(client)`.
    pub async fn fetch_tools_for_client(
        client: &McpServerConnection,
    ) -> Vec<crate::types::tools::Tool> {
        let Some(client) = connected_client_for_fetch(client) else {
            return Vec::new();
        };
        fetch_through_cache(&FETCH_TOOLS_FOR_CLIENT, client, fetch_tools).await
    }

    /// Maps to: CC `client.ts:2033` `fetchCommandsForClient(client)`.
    pub async fn fetch_commands_for_client(
        client: &McpServerConnection,
    ) -> Vec<crate::commands::Command> {
        let Some(client) = connected_client_for_fetch(client) else {
            return Vec::new();
        };
        fetch_through_cache(&FETCH_COMMANDS_FOR_CLIENT, client, fetch_commands).await
    }

    /// Maps to: CC `client.ts:2000` `fetchResourcesForClient(client)`.
    pub async fn fetch_resources_for_client(client: &McpServerConnection) -> Vec<ServerResource> {
        let Some(client) = connected_client_for_fetch(client) else {
            return Vec::new();
        };
        fetch_through_cache(&FETCH_RESOURCES_FOR_CLIENT, client, fetch_resources).await
    }

    /// Maps to: CC `fetchToolsForClient.cache.delete(client.name);
    /// fetchToolsForClient(client)` in the `tools/list_changed` handler
    /// (`useManageMCPConnections.ts:631-632`), `client` being the connection
    /// the notification came from.
    pub async fn refresh_mcp_tools_for_client(
        client: &McpServerConnection,
    ) -> Vec<crate::types::tools::Tool> {
        FETCH_TOOLS_FOR_CLIENT.cache.delete(client.name());
        fetch_tools_for_client(client).await
    }

    /// Maps to: CC `fetchCommandsForClient.cache.delete(client.name)` then
    /// `fetchCommandsForClient(client)` in the `prompts/list_changed` handler
    /// (`useManageMCPConnections.ts:681-683`).
    pub async fn refresh_mcp_prompts_for_client(
        client: &McpServerConnection,
    ) -> Vec<crate::commands::Command> {
        FETCH_COMMANDS_FOR_CLIENT.cache.delete(client.name());
        fetch_commands_for_client(client).await
    }

    /// Maps to: CC `fetchResourcesForClient.cache.delete(client.name)` then
    /// `fetchResourcesForClient(client)` in the `resources/list_changed`
    /// handler (`useManageMCPConnections.ts:717`, `:727-741`).
    pub async fn refresh_mcp_resources_for_client(
        client: &McpServerConnection,
    ) -> Vec<ServerResource> {
        FETCH_RESOURCES_FOR_CLIENT.cache.delete(client.name());
        fetch_resources_for_client(client).await
    }

    /// Maps to: CC the REPL branch of `callMCPToolWithUrlElicitationRetry`
    /// (`client.ts:2948-2997`) for a -32042 error: a tool call whose signal
    /// has already aborted cancels at once (`:2958-2961`), an abort while
    /// waiting cancels (`:2962`), and the request joins the elicitation queue
    /// through the caller's `setAppState` (`:2964-2995`) with the tool call's
    /// signal and `waitingState: { actionLabel: 'Retry now', showCancel:
    /// true }` (`:2950-2953`). The queue item stays after an abort; the dialog
    /// cancels it out. `set_app_state` writes through the context's
    /// `shareSetAppState` gate, so an async subagent's push is a no-op, as
    /// its `setAppState` is in CC (`forkedAgent.ts:410`).
    async fn wait_for_url_elicitation_retry(
        server_name: &str,
        request: &ElicitationRequestParams,
        signal: &crate::tool::AbortController,
        set_app_state: &crate::tool::AppStoreRef,
    ) -> ElicitationResult {
        let ElicitationRequestParams::Url {
            elicitation_id: Some(elicitation_id),
            ..
        } = request
        else {
            return ElicitationResult::new(ElicitationAction::Cancel);
        };
        if signal.is_aborted() {
            return ElicitationResult::new(ElicitationAction::Cancel);
        }
        let (aborted, on_abort) = oneshot::channel::<()>();
        let aborted = std::sync::Mutex::new(Some(aborted));
        let _abort_listener = signal.add_abort_listener(move |_| {
            if let Some(aborted) = aborted.lock().unwrap().take() {
                let _ = aborted.send(());
            }
        });
        // `:2954` `new Promise(resolve => …)`: the event's callbacks resolve
        // it; once settled, later calls do nothing.
        let (resolve, receiver) = oneshot::channel::<ElicitationResult>();
        let resolve = std::sync::Arc::new(std::sync::Mutex::new(Some(resolve)));
        let settle = move |result: ElicitationResult| {
            let resolve = resolve
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            if let Some(resolve) = resolve {
                let _ = resolve.send(result);
            }
        };
        // `:2974-2983`: phase 1's accept does not resolve; decline and
        // cancel do.
        let respond = {
            let settle = settle.clone();
            std::sync::Arc::new(move |result: ElicitationResult| {
                if result.action != ElicitationAction::Accept {
                    settle(result);
                }
            })
        };
        // `:2984-2991`: retry accepts, dismiss and cancel cancel.
        let on_waiting_dismiss = std::sync::Arc::new(move |action| {
            settle(ElicitationResult::new(
                if action == ElicitationWaitingDismissAction::Retry {
                    ElicitationAction::Accept
                } else {
                    ElicitationAction::Cancel
                },
            ));
        });
        let mut event = ElicitationRequestEvent::new(
            server_name.to_string(),
            format!("error-elicit-{elicitation_id}"),
            request.clone(),
            signal.clone(),
            respond,
        );
        event.waiting_state = Some(ElicitationWaitingState {
            action_label: "Retry now".to_string(),
            show_cancel: true,
        });
        event.on_waiting_dismiss = Some(on_waiting_dismiss);
        set_app_state.set_app_state(move |app| {
            let mut queue = app.elicitation.queue.clone();
            queue.push(event);
            app.elicitation =
                std::sync::Arc::new(crate::state::app_state_store::ElicitationState { queue });
        });
        tokio::select! {
            response = receiver => {
                response.unwrap_or_else(|_| ElicitationResult::new(ElicitationAction::Cancel))
            }
            _ = on_abort => ElicitationResult::new(ElicitationAction::Cancel),
        }
    }

    /// CC `action === 'decline' ? 'declined' : action + 'ed'`.
    fn url_elicitation_verb(action: ElicitationAction) -> &'static str {
        match action {
            ElicitationAction::Decline => "declined",
            ElicitationAction::Cancel => "canceled",
            ElicitationAction::Accept => "accepted",
        }
    }

    /// What `callMCPToolWithUrlElicitationRetry` returns when a hook or the
    /// user does not accept (`client.ts:2935-2937`, `:3013-3015`).
    fn url_elicitation_refused_result(
        action: ElicitationAction,
        source: &str,
        tool: &str,
    ) -> McpToolCallResult {
        McpToolCallResult {
            content: Some(Value::String(format!(
                "URL elicitation was {} by {source}. The tool \"{tool}\" could not complete because it requires the user to open a URL.",
                url_elicitation_verb(action)
            ))),
            ..Default::default()
        }
    }

    /// Maps to: CC the loop over a -32042 error's elicitations
    /// (`client.ts:2917-3022`): `None` once all are accepted, for the retry.
    pub(super) async fn process_url_elicitation_required(
        server_name: &str,
        tool: &str,
        elicitations: Vec<ElicitationRequestParams>,
        signal: &crate::tool::AbortController,
        set_app_state: &crate::tool::AppStoreRef,
        handle_elicitation: crate::tool::HandleElicitationCallback,
    ) -> Option<McpToolCallResult> {
        for elicitation in elicitations {
            let elicitation_id = match &elicitation {
                ElicitationRequestParams::Url { elicitation_id, .. } => {
                    elicitation_id.as_deref().unwrap_or_default()
                }
                ElicitationRequestParams::Form { .. } => "",
            };
            // `client.ts:2924-2928`: the hooks run under the tool call's signal.
            if let Some(hook_response) =
                run_elicitation_hooks(server_name, &elicitation, signal).await
            {
                crate::utils::log::log_mcp_debug(
                    server_name,
                    &format!(
                        "URL elicitation {elicitation_id} resolved by hook: {}",
                        elicitation_result_json(&hook_response)
                    ),
                );
                if hook_response.action != ElicitationAction::Accept {
                    return Some(url_elicitation_refused_result(
                        hook_response.action,
                        "a hook",
                        tool,
                    ));
                }
                continue;
            }

            // Resolve via callback (print/SDK mode) or queue (REPL mode) —
            // CC client.ts:2944-2947, the callback taking the tool call's
            // signal.
            let user_result = if let Some(handler) = handle_elicitation.get() {
                handler(server_name.to_string(), elicitation.clone(), signal.clone()).await
            } else {
                wait_for_url_elicitation_retry(server_name, &elicitation, signal, set_app_state)
                    .await
            };
            // `client.ts:3000-3006`: `runElicitationResultHooks(serverName,
            // userResult, signal, 'url', elicitationId)`.
            let final_result = run_elicitation_result_hooks(
                server_name,
                user_result,
                signal,
                Some(ElicitationMode::Url),
                Some(elicitation_id),
            )
            .await;
            if final_result.action != ElicitationAction::Accept {
                crate::utils::log::log_mcp_debug(
                    server_name,
                    &format!(
                        "User {} URL elicitation {elicitation_id}",
                        url_elicitation_verb(final_result.action)
                    ),
                );
                return Some(url_elicitation_refused_result(
                    final_result.action,
                    "the user",
                    tool,
                ));
            }
            crate::utils::log::log_mcp_debug(
                server_name,
                &format!("Elicitation {elicitation_id} completed, retrying tool call"),
            );
        }
        None
    }

    /// Maps to: CC `cleanup()`'s termination of a stdio server
    /// (`client.ts:1426-1562`), "many MCP servers (especially Docker
    /// containers)" needing a signal to shut down: SIGINT, SIGTERM if it is
    /// still there 100 ms on, SIGKILL 400 ms after that. It blocks until the
    /// server is gone or has had them all.
    #[cfg(unix)]
    fn terminate_stdio_server(name: &str, pid: u32) {
        let log = |line: &str| crate::utils::log::log_mcp_debug(name, line);
        let send = |signal: libc::c_int, signal_name: &str| {
            // SAFETY: `kill` only sends a signal.
            let sent = unsafe { libc::kill(pid as libc::pid_t, signal) } == 0;
            if !sent {
                let error = std::io::Error::last_os_error();
                // `ESRCH`, the only other way it fails, has no code there.
                let code = crate::utils::errors::io_errno_code(&error).unwrap_or("ESRCH");
                log(&format!("Error sending {signal_name}: Error: kill {code}"));
            }
            sent
        };
        // A server that has ended already has no `pid` in the SDK; its number
        // may be another process's by now.
        if child_exits_within(pid, Duration::ZERO) {
            return;
        }
        log("Sending SIGINT to MCP server process");
        if !send(libc::SIGINT, "SIGINT") {
            return;
        }
        if child_exits_within(pid, Duration::from_millis(100)) {
            log("MCP server process exited cleanly");
            return;
        }
        log("SIGINT failed, sending SIGTERM to MCP server process");
        if !send(libc::SIGTERM, "SIGTERM") {
            return;
        }
        if child_exits_within(pid, Duration::from_millis(400)) {
            log("MCP server process exited cleanly");
            return;
        }
        log("SIGTERM failed, sending SIGKILL to MCP server process");
        send(libc::SIGKILL, "SIGKILL");
    }

    /// Node's `process.kill(pid, 'SIGINT')` ends the process outright on
    /// Windows, and only it. Deviation: `taskkill` takes what it started
    /// along, such as the node a `.cmd` wrapper runs, and is not waited for.
    #[cfg(not(unix))]
    fn terminate_stdio_server(name: &str, pid: u32) {
        crate::utils::log::log_mcp_debug(name, "Sending SIGINT to MCP server process");
        crate::utils::tree_kill::tree_kill(pid, 0);
    }

    /// Whether `pid`, a child of this process, ends within `limit`.
    #[cfg(unix)]
    fn child_exits_within(pid: u32, limit: Duration) -> bool {
        let deadline = std::time::Instant::now() + limit;
        loop {
            // Node reaps a child as it ends, so its `kill(pid, 0)` tells; here
            // it stays a zombie until rmcp waits for it, which `kill` takes
            // for alive. `WNOWAIT` leaves it for rmcp.
            // SAFETY: `siginfo_t` is plain data, which `waitid` fills in.
            let (result, info) = unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
                let result = libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, options);
                (result, info)
            };
            // It fails once the child has been waited for. macOS reports a
            // stopped child too, asked for or not.
            let ended = info.si_signo == libc::SIGCHLD && info.si_code != libc::CLD_STOPPED;
            if result != 0 || ended {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Watches `client`'s connection until it ends, then runs the `onclose`
    /// assigned to it, if any.
    ///
    /// CC's `onclose` fires on every close, `cleanup()` and an expired
    /// session's close included. Here it fires only for a connection that
    /// ended on its own, whose transport gave up or whose session expired
    /// ([`close_transport_and_reconnect`]): one closed on purpose (`cleanup`,
    /// `clearServerCache`) does not, so a manual reconnect does not also
    /// start an automatic one.
    fn spawn_service_close_watcher(
        client: McpClient,
        service: RunningService<RoleClient, CometixMcpClientHandler>,
    ) {
        tokio::spawn(async move {
            let _ = service.waiting().await;
            // Whoever closed it on purpose took the token first and did the
            // rest already.
            if client.take_cancellation_token().is_none() {
                return;
            }
            client.unregister_exit_cleanup();
            // Maps to: CC `connectToServer`'s `onclose` wrapper
            // (`client.ts:1374-1402`): the connection takes the name's fetch
            // caches with it and leaves the memo.
            delete_fetch_caches(client.name());
            delete_memoized_connection(client.name(), client.connection_id());
            client.log_closed();
            run_onclose(&client).await;
        });
    }

    /// Runs the `onclose` assigned to `client`, if any.
    async fn run_onclose(client: &McpClient) {
        // `onConnectionAttempt` queues the result and assigns `onclose` in
        // one store turn, as CC does both in one JS turn (`:322` through
        // `:333`); reading it in a turn too means a close cannot fall between
        // them and leave the connected record behind.
        let onclose = {
            let _turn = crate::state::store::enter_store_turn_segment();
            client.onclose()
        };
        if let Some(onclose) = onclose {
            onclose().await;
        }
    }

    /// Watches a connection just made for its close — the rest of CC's
    /// `connectToServer` once `client.connect` resolves, which wraps the
    /// client's `onerror` and `onclose` (`client.ts:1216-1402`).
    ///
    /// A memoized connection whose memo entry a `clearServerCache` took while
    /// it was being made is closed at once instead, and `false` returned: CC's
    /// clear awaits the connect and then `cleanup()`s it. Closing it here,
    /// before the clear gets to it, hands its waiters a connection already
    /// closed.
    fn watch_connection(
        client: &McpClient,
        service: RunningService<RoleClient, CometixMcpClientHandler>,
        memoized: bool,
    ) -> bool {
        client.register_exit_cleanup();
        if memoized
            && !connect_to_server_cache()
                .get(client.name())
                .is_some_and(|entries| {
                    entries
                        .iter()
                        .any(|entry| entry.connection_id == client.connection_id())
                })
        {
            // The watcher holds the service, whose drop would close the
            // connection before the server is told to go.
            spawn_service_close_watcher(client.clone(), service);
            drop(client.cancel());
            return false;
        }
        spawn_service_close_watcher(client.clone(), service);
        true
    }

    /// Maps to: CC a connected client's `cleanup()` (`client.ts:1404-1580`):
    /// closes that one connection. Its `onclose` wrapper drops it from the
    /// memo and the name's fetch caches; that happens here at once, as CC's
    /// close has run it by the time `cleanup()` resolves.
    pub fn cleanup_connection(client: &McpClient) {
        close_connection(client, None);
    }

    /// Closes `client`'s connection and does at once what its `onclose`
    /// wrapper would: drop it from the memo, and the name's fetch caches with
    /// it. A connection that had ended already is left alone; whoever ended
    /// it did both.
    ///
    /// The memo entry goes before the connection does, so no caller is handed
    /// the connection as it closes.
    ///
    /// `reason` is `closeTransportAndRejectPending`'s, whose line it is
    /// logged in. Whether this closed it.
    fn close_connection(client: &McpClient, reason: Option<&str>) -> bool {
        let Some(token) = client.take_cancellation_token() else {
            return false;
        };
        if let Some(reason) = reason {
            let line = format!("Closing transport ({reason})");
            crate::utils::log::log_mcp_debug(client.name(), &line);
        }
        delete_memoized_connection(client.name(), client.connection_id());
        delete_fetch_caches(client.name());
        drop(client.end(token));
        true
    }

    /// `cleanup()`s the connection `connect_to_server(name, config)` is
    /// making, once it is made — CC's `runAgent` `finally` awaits the connect
    /// before its cleanup runs. Never connects anew: with no memo entry there
    /// is nothing to close.
    pub fn cleanup_memoized_connection(name: &str, config: &ScopedMcpServerConfig) {
        let connection = connect_to_server_cache().get(name).and_then(|entries| {
            entries
                .iter()
                .find(|entry| &entry.config == config)
                .map(|entry| entry.connection.clone())
        });
        let (Some(connection), Some(handle)) = (
            connection,
            crate::utils::process_runtime::runtime_handle_for_detached_work(),
        ) else {
            return;
        };
        handle.spawn(async move {
            if let McpServerConnection::Connected(connected) = connection.await {
                cleanup_connection(&connected.client);
            }
        });
    }

    /// Maps to: CC `client.ts:1648-1673` `clearServerCache`.
    ///
    /// Everything it clears is captured at invocation, before the returned
    /// future is polled — CC's memo lookup runs before its first await. The
    /// memo entries leave the cache then; each connection is awaited and
    /// closed, as CC awaits `connectToServer(name, serverRef)` before
    /// `cleanup()`. One still being made finds its entry gone and closes
    /// itself. The rest runs on the process runtime, so it completes like a
    /// JS promise whether or not the caller is still waiting: a dropped clear
    /// would leave the connections it took open, out of every memo.
    ///
    /// On a memo miss CC connects just to close the result again
    /// (`useManageMCPConnections.ts:798-801`); here there is nothing to close.
    /// Nor does it reach a connection made outside the memo: an SDK server's,
    /// which CC's `connectToServer` rejects (`client.ts:866-867`), so its
    /// `clearServerCache` never reaches their `cleanup()` either; and, with
    /// no process runtime, one made for its caller alone.
    ///
    /// `server_ref` is CC's; `None` clears every config under `name`.
    pub fn clear_server_cache(
        name: &str,
        server_ref: Option<&ScopedMcpServerConfig>,
    ) -> impl Future<Output = ()> + Send + 'static {
        use futures::FutureExt as _;
        let name = name.to_owned();
        let memoized = take_memoized_connections(&name, server_ref);
        let clear = async move {
            for connection in memoized {
                if let McpServerConnection::Connected(connected) = connection.await {
                    connected.client.cancel().await;
                }
            }
            delete_fetch_caches(&name);
        };
        match crate::utils::process_runtime::runtime_handle_for_detached_work() {
            Some(handle) => {
                let task = handle.spawn(clear);
                async move {
                    let _ = task.await;
                }
                .boxed()
            }
            None => clear.boxed(),
        }
    }

    /// The connection ids memoized under `name`.
    #[cfg(test)]
    pub(crate) fn memoized_connection_ids(name: &str) -> Vec<u64> {
        connect_to_server_cache()
            .get(name)
            .map(|entries| entries.iter().map(|entry| entry.connection_id).collect())
            .unwrap_or_default()
    }

    /// Maps to: CC `client.ts:595` `connectToServer`, memoized by
    /// `getServerCacheKey`: a call for a name and config already asked for
    /// gets the same connection, while it is being made and after — a failed
    /// one too — until `clearServerCache` or the connection's `onclose`
    /// deletes the entry. A subagent that references a server by name thus
    /// gets the parent's connection. The result is the connection alone;
    /// callers fetch its tools, prompts and resources through the
    /// `fetch*_for_client` caches, as CC's do.
    ///
    /// The connection is made on the process runtime, so a memoized
    /// connection outlives the turn that first asked for it, as it does in
    /// CC's single event loop. Without a process runtime it would live on the
    /// caller's runtime, which may end with the turn; it is then made for
    /// this caller alone, outside the memo.
    pub async fn connect_to_server(
        name: &str,
        config: &ScopedMcpServerConfig,
    ) -> McpServerConnection {
        use futures::FutureExt as _;
        let Some(handle) = crate::utils::process_runtime::runtime_handle_for_detached_work() else {
            let connection_id = NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed);
            return establish_connection(name.to_owned(), config.clone(), connection_id, false)
                .await;
        };
        let connection = {
            let mut cache = connect_to_server_cache();
            let entries = cache.entry(name.to_owned()).or_default();
            match entries.iter().find(|entry| &entry.config == config) {
                Some(entry) => entry.connection.clone(),
                None => {
                    let connection_id = NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed);
                    let task = handle.spawn(establish_connection(
                        name.to_owned(),
                        config.clone(),
                        connection_id,
                        true,
                    ));
                    let (failed_name, failed_config) = (name.to_owned(), config.clone());
                    let connection = async move {
                        task.await.unwrap_or_else(|error| {
                            McpConnectionDiscovery::failed(
                                failed_name,
                                &failed_config,
                                format!("MCP connection did not finish: {error}"),
                            )
                            .server
                        })
                    }
                    .boxed()
                    .shared();
                    entries.push(MemoizedConnection {
                        config: config.clone(),
                        connection_id,
                        connection: connection.clone(),
                    });
                    connection
                }
            }
        };
        connection.await
    }

    /// The body CC's `connectToServer` memoizes: connect, and keep the
    /// connection under `connection_id`.
    async fn establish_connection(
        name: String,
        config: ScopedMcpServerConfig,
        connection_id: u64,
        memoized: bool,
    ) -> McpServerConnection {
        // CC `connectStartTime` (`client.ts:608`), taken before the transport
        // is made.
        let connect_start = std::time::Instant::now();
        let connected = serve_transport(&name, &config).await;
        let connect_ms = connect_start.elapsed().as_millis();
        if connected.is_ok() {
            // `:1085-1089`.
            crate::utils::log::log_mcp_debug(
                &name,
                &format!(
                    "Successfully connected (transport: {}) in {connect_ms}ms",
                    config.transport.as_str()
                ),
            );
        }
        let service = match connected {
            Ok(service) => service,
            // CC `client.ts:1094-1123`: an SSE or HTTP server needs
            // authentication only when the SDK's `auth()` cannot authorize
            // without the user.
            Err(error)
                if matches!(config.transport, Transport::Sse | Transport::Http)
                    && is_unauthorized_error(&error) =>
            {
                let transport_type = if config.transport == Transport::Sse {
                    "sse"
                } else {
                    "http"
                };
                return handle_remote_auth_failure(name, config, transport_type);
            }
            // `:1124-1138`: a claude.ai proxy server by its error's `code`.
            Err(error)
                if config.transport == Transport::ClaudeAiProxy
                    && error_code(&error) == Some(401) =>
            {
                return handle_remote_auth_failure(name, config, "claudeai-proxy");
            }
            Err(error) => {
                // CC `client.ts:1139-1146`: an IDE server's failure counted.
                if matches!(config.transport, Transport::SseIde | Transport::WsIde) {
                    crate::services::analytics::log_event(
                        "tengu_mcp_ide_server_connection_failed",
                        serde_json::json!({ "connectionDurationMs": connect_ms as u64 }),
                    );
                }
                // `:1623-1627`.
                crate::utils::log::log_mcp_debug(
                    &name,
                    &format!(
                        "Connection failed after {}ms: {error}",
                        connect_start.elapsed().as_millis()
                    ),
                );
                crate::utils::log::log_mcp_error(
                    &name,
                    Value::String(format!("Connection failed: {error}")),
                );
                return McpConnectionDiscovery::failed(name, &config, error.to_string()).server;
            }
        };

        let client = McpClient::new(connection_id, name.clone(), config, &service);
        let connected = connected_mcp_server(client.clone());
        if let Some(length) = service
            .peer()
            .peer_info()
            .and_then(|info| {
                info.instructions
                    .as_ref()
                    .map(|raw| raw.encode_utf16().count())
            })
            .filter(|length| *length > MAX_MCP_DESCRIPTION_LENGTH)
        {
            crate::utils::log::log_mcp_debug(
                &name,
                &format!(
                    "Server instructions truncated from {length} to {MAX_MCP_DESCRIPTION_LENGTH} chars"
                ),
            );
        }

        // One whose memo entry a `clearServerCache` took while it was being
        // made is closed at once. Its waiters still get it as connected, as
        // CC's do: CC's clear awaits the connect and then `cleanup()`s the
        // client they hold. Fetches through it come back empty, and an
        // automatic reconnect that made it stops, as in CC.
        if watch_connection(&client, service, memoized) {
            // `:1173-1186`.
            let capabilities = &connected.capabilities;
            let subscribe = capabilities
                .resources
                .as_ref()
                .is_some_and(|resources| resources.subscribe == Some(true));
            crate::utils::log::log_mcp_debug(
                &name,
                &format!(
                    "Connection established with capabilities: {}",
                    serde_json::json!({
                        "hasTools": capabilities.tools.is_some(),
                        "hasPrompts": capabilities.prompts.is_some(),
                        "hasResources": capabilities.resources.is_some(),
                        "hasResourceSubscribe": subscribe,
                        "serverVersion": connected
                            .server_info
                            .as_ref()
                            .and_then(|info| serde_json::to_value(info).ok())
                            .unwrap_or_else(|| "unknown".into()),
                    })
                ),
            );
            crate::utils::debug::log_for_debugging(&format!(
                "[MCP] Server \"{name}\" connected with subscribe={subscribe}"
            ));
            // `:1199-1214`.
            if matches!(
                client.config().transport,
                Transport::SseIde | Transport::WsIde
            ) {
                crate::services::analytics::log_event(
                    "tengu_mcp_ide_server_connection_succeeded",
                    serde_json::json!({
                        "connectionDurationMs": connect_start.elapsed().as_millis() as u64,
                        "serverVersion": connected.server_info,
                    }),
                );
                // `void maybeNotifyIDEConnected(client)`.
                let client = client.clone();
                tokio::spawn(async move {
                    let _ = crate::utils::ide::maybe_notify_ide_connected(&client).await;
                });
            }
        }

        McpServerConnection::Connected(connected)
    }

    /// Maps to: CC `client.ts:1688-1704` `ensureConnectedClient`: the
    /// memoized connection for `client`'s name and config — the same one
    /// while it is healthy, a fresh one once its close or a clear deleted the
    /// memo entry. SDK servers run in-process and are returned as they are.
    pub async fn ensure_connected_client(
        client: &ConnectedMcpServer,
    ) -> anyhow::Result<ConnectedMcpServer> {
        if client.config.transport == Transport::Sdk {
            return Ok(client.clone());
        }
        match connect_to_server(&client.name, &client.config).await {
            McpServerConnection::Connected(connected) => Ok(connected),
            // CC `client.ts:1697-1701`.
            _ => Err(crate::utils::errors::TelemetrySafeError::new(format!(
                "MCP server \"{}\" is not connected",
                client.name
            ))
            .into()),
        }
    }

    pub async fn setup_sdk_mcp_clients(
        sdk_mcp_configs: &indexmap::IndexMap<String, ScopedMcpServerConfig>,
        send_mcp_message: SendMcpMessageCallback,
    ) -> SdkMcpClientsSetup {
        // Maps to: CC `services/mcp/client.ts#setupSdkMcpClients`: create an
        // SDK control transport per configured server, connect an MCP client,
        // fetch tools if the server advertises them, and return failed rows for
        // per-server connection failures.
        let clients = futures::future::join_all(
            crate::utils::process_env::ecmascript_object_entries(sdk_mcp_configs)
                .into_iter()
                .map(|(name, config)| {
                    let name = name.to_owned();
                    let config = config.clone();
                    let send_mcp_message = send_mcp_message.clone();
                    async move {
                        let mut connected_config = config.clone();
                        connected_config.scope = crate::services::mcp::types::ConfigScope::Dynamic;
                        let transport =
                            SdkControlClientTransport::new(name.clone(), send_mcp_message);
                        let mut handler = CometixMcpClientHandler::new(&name);
                        handler.is_sdk = true;
                        match serve_client(handler, transport).await {
                            Ok(service) => {
                                let connection_id =
                                    NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed);
                                let client = McpClient::new(
                                    connection_id,
                                    name.clone(),
                                    connected_config,
                                    &service,
                                );
                                // `client.ts:3296-3310`: capabilities only.
                                let connected = connected_mcp_server(client.clone());
                                let has_tools = connected.capabilities.tools.is_some();
                                watch_connection(&client, service, false);
                                let server = McpServerConnection::Connected(connected);
                                // CC `fetchToolsForClient(connectedClient)` when the
                                // server has tools (`client.ts:3312-3317`).
                                let tools = if has_tools {
                                    fetch_tools_for_client(&server).await
                                } else {
                                    Vec::new()
                                };
                                (server, tools)
                            }
                            Err(error) => {
                                // `${error}`.
                                crate::utils::log::log_mcp_error(
                                    &name,
                                    Value::String(format!(
                                        "Failed to connect SDK MCP server: {}",
                                        crate::utils::errors::js_error_string(&error)
                                    )),
                                );
                                let mut failed_config = config.clone();
                                failed_config.scope =
                                    crate::services::mcp::types::ConfigScope::User;
                                // CC `:3328-3333`: a failed SDK record carries no error.
                                let server = McpServerConnection::failed(name, failed_config, None);
                                (server, Vec::new())
                            }
                        }
                    }
                }),
        )
        .await;
        // CC `:3338-3343`: every client, and every client's tools.
        let (clients, tools): (Vec<_>, Vec<_>) = clients.into_iter().unzip();
        SdkMcpClientsSetup {
            clients,
            tools: tools.into_iter().flatten().collect(),
        }
    }

    /// Maps to: CC `client.ts:2137-2210` `reconnectMcpServerImpl`: clear the
    /// server's caches, connect, then fetch through the caches.
    pub async fn reconnect_mcp_server_impl(
        name: &str,
        config: &ScopedMcpServerConfig,
    ) -> McpConnectionDiscovery {
        clear_server_cache(name, Some(config)).await;
        reconnect_closed_mcp_server(name, config).await
    }

    /// [`reconnect_mcp_server_impl`] for a server whose connection has just
    /// closed, past the clearing: whoever ran its `onclose` has cleared it.
    /// CC's first automatic attempt clears again, in the turn of the close,
    /// so what it finds is still the closed connection; here a tool call that
    /// is retried may have made the next one by now, which this is to share
    /// and not to close.
    pub(crate) async fn reconnect_closed_mcp_server(
        name: &str,
        config: &ScopedMcpServerConfig,
    ) -> McpConnectionDiscovery {
        // Re-read credentials another process may have changed.
        crate::utils::secure_storage::mac_os_keychain_helpers::clear_keychain_cache();
        let client = connect_to_server(name, config).await;
        let mut result = if client.connection_type() == McpServerConnectionType::Connected {
            if config.transport == Transport::ClaudeAiProxy {
                mark_claude_ai_mcp_connected(name);
            }
            fetch_connected_capabilities(client).await
        } else {
            McpConnectionDiscovery::from(client)
        };
        result.add_reconnect_resource_tools();
        result
    }

    /// The fetches CC's `processServer` (`client.ts:2344-2355`) and
    /// `reconnectMcpServerImpl` (`:2171-2178`) both make for a connected
    /// client: tools and prompts, and resources when it supports them.
    async fn fetch_connected_capabilities(client: McpServerConnection) -> McpConnectionDiscovery {
        let (tools, commands, resources) = tokio::join!(
            fetch_tools_for_client(&client),
            fetch_commands_for_client(&client),
            async {
                if supports_resources(&client) {
                    fetch_resources_for_client(&client).await
                } else {
                    Vec::new()
                }
            },
        );
        McpConnectionDiscovery {
            server: client,
            tools,
            commands,
            // `resources.length > 0 ? resources : undefined` (`:2197`, `:2370`).
            resources: (!resources.is_empty()).then_some(resources),
        }
    }

    /// Maps to: CC `markClaudeAiMcpConnected(name)`; a failed config write is
    /// logged, as CC's `saveGlobalConfig` does.
    fn mark_claude_ai_mcp_connected(name: &str) {
        if let Err(error) = crate::services::mcp::claudeai::mark_claude_ai_mcp_connected(name) {
            tracing::debug!(server = name, error = %error, "failed to record claude.ai MCP connection");
        }
    }

    /// Maps to: CC `client.ts:2286-2357`, `processServer` from the needs-auth
    /// gate through the fetches.
    async fn discover_mcp_connection_entry(
        name: String,
        config: ScopedMcpServerConfig,
    ) -> McpConnectionDiscovery {
        let missing_oauth_token =
            crate::services::mcp::auth::has_mcp_discovery_but_no_token(&name, &config);
        if (remote_transport_uses_auth_cache(config.transport) && is_mcp_auth_cached(&name))
            || missing_oauth_token
        {
            return McpConnectionDiscovery::needs_auth(name, &config);
        }
        let client = connect_to_server(&name, &config).await;
        match client.connection_type() {
            McpServerConnectionType::Connected => {
                if config.transport == Transport::ClaudeAiProxy {
                    mark_claude_ai_mcp_connected(&name);
                }
                fetch_connected_capabilities(client).await
            }
            McpServerConnectionType::NeedsAuth => McpConnectionDiscovery::needs_auth(name, &config),
            _ => McpConnectionDiscovery::from(client),
        }
    }

    /// Maps to: CC `client.ts#getMcpToolsCommandsAndResources`.
    pub async fn get_mcp_tools_commands_and_resources(
        on_connection_attempt: impl Fn(McpConnectionDiscovery) + Sync,
        configs: &indexmap::IndexMap<String, ScopedMcpServerConfig>,
    ) {
        let resource_tools_added = std::sync::atomic::AtomicBool::new(false);
        let mut local_servers = Vec::new();
        let mut remote_servers = Vec::new();
        for (name, config) in crate::utils::process_env::ecmascript_object_entries(configs) {
            // Source publishes disabled rows before either connection pool starts.
            if super::super::config::is_mcp_server_disabled(name) {
                on_connection_attempt(McpConnectionDiscovery::disabled(name, config));
            } else if is_local_mcp_server(config) {
                local_servers.push((name.to_owned(), config.clone()));
            } else {
                remote_servers.push((name.to_owned(), config.clone()));
            }
        }
        let process_server = |(name, config): (String, ScopedMcpServerConfig)| {
            let on_connection_attempt = &on_connection_attempt;
            let resource_tools_added = &resource_tools_added;
            async move {
                // The source repeats the disabled check when a queued slot starts.
                let mut discovery = if super::super::config::is_mcp_server_disabled(&name) {
                    McpConnectionDiscovery::disabled(name, &config)
                } else {
                    discover_mcp_connection_entry(name, config).await
                };
                discovery.add_discovery_resource_tools(resource_tools_added);
                on_connection_attempt(discovery);
            }
        };
        tokio::join!(
            process_batched(
                local_servers,
                get_mcp_server_connection_batch_size(),
                &process_server
            ),
            process_batched(
                remote_servers,
                get_remote_mcp_server_connection_batch_size(),
                &process_server
            ),
        );
    }

    /// Maps to CC `callMCPTool(...)` request payload `{ name, arguments,
    /// _meta }`, including the `claudecode/toolUseId` metadata forwarded by
    /// dynamic MCP tool calls.
    pub(super) fn call_tool_request_params(
        tool_name: &str,
        args: Map<String, Value>,
        meta: Option<Map<String, Value>>,
    ) -> CallToolRequestParams {
        let mut params = CallToolRequestParams::new(tool_name.to_string()).with_arguments(args);
        params.meta = meta.map(RequestMetaObject::from);
        params
    }

    /// A request on `client` failed (a notification is `McpClient::notification`'s
    /// own): the connection's `onerror` sees the error first.
    fn request_failed(client: &McpClient, error: anyhow::Error) -> anyhow::Error {
        // The close rejects every pending request with the connection's
        // `Connection closed` (`protocol.js:259-263`) before the send's own
        // rejection lands, so the request sees that, not the 404.
        let error = if on_connection_error(client, &error) {
            anyhow::Error::new(ServiceError::TransportClosed)
        } else {
            error
        };
        sdk_error(error)
    }

    /// What the SDK rejects a request with, `initialize` included, for rmcp's
    /// `error`. It reports a JSON-RPC error, a closed connection and a
    /// timed-out or an aborted request as `McpError`s, `MCP error <code>:
    /// <message>` (`types.js:2016-2022`, `protocol.js:259`, `:705`, `:677`),
    /// which CC's tools throw with that message; a failed send rejects with
    /// what the transport threw ([`send_rejection`]), a result the schema
    /// refuses with a `$ZodError`: here one rmcp does not take for the
    /// request's, and the message is rmcp's ([`McpClient::call_tool`] has the
    /// schema's own). rmcp's own error is put behind it, still there to
    /// downcast.
    fn sdk_error(error: anyhow::Error) -> anyhow::Error {
        // The SDK's stdio `send` does not reject for a pipe the server has left
        // (`client/stdio.js:173-186`): it shows as the connection's close.
        let error =
            if transport_error(&error).is_some_and(|error| error.error.is::<std::io::Error>()) {
                anyhow::Error::new(ServiceError::TransportClosed)
            } else {
                error
            };
        if let Some(message) = crate::utils::errors::mcp_error_message(&error) {
            return error.context(message);
        }
        let (class, message) = match error.downcast_ref::<ServiceError>() {
            Some(ServiceError::UnexpectedResponse) => ("$ZodError", error.to_string()),
            _ => match send_rejection(&error) {
                Some(rejection) => rejection,
                None => return error,
            },
        };
        error.context(crate::utils::errors::McpSdkError { class, message })
    }

    /// What a send that failed rejects its request with: the class of the
    /// error the SDK's transport throws (`constructor.name`) and its message,
    /// without rmcp's words around it. A failure of rmcp's own passes for a
    /// plain `Error`, and so does a `fetch` that failed under the SSE
    /// transport, which does not keep its `TypeError`.
    fn send_rejection(error: &anyhow::Error) -> Option<(&'static str, String)> {
        let thrown = &transport_error(error)?.error;
        let fetch_class = |error: &reqwest::Error| {
            if error.is_timeout() {
                "TimeoutError"
            } else {
                "TypeError"
            }
        };
        if let Some(error) = authorized_http_error(error) {
            let class = match error {
                AuthorizedHttpError::Http(error) => fetch_class(error),
                AuthorizedHttpError::Unauthorized(_) => "UnauthorizedError",
                AuthorizedHttpError::Auth(_) => "Error",
                AuthorizedHttpError::Status { .. } => "StreamableHTTPError",
            };
            return Some((class, error.to_string()));
        }
        if let Some(error) = fetch_http_error(error) {
            let class = match error {
                FetchHttpError::Fetch(error) => fetch_class(error),
                FetchHttpError::Status { .. } => "StreamableHTTPError",
                FetchHttpError::Thrown(_) => "Error",
            };
            return Some((class, error.to_string()));
        }
        Some(
            streamable_http_rejection::<AuthorizedHttpError>(thrown.as_ref())
                .or_else(|| streamable_http_rejection::<FetchHttpError>(thrown.as_ref()))
                .unwrap_or_else(|| ("Error", thrown.to_string())),
        )
    }

    /// [`send_rejection`] of what a Streamable HTTP client reports as one of
    /// rmcp's own errors: `wrapFetchWithTimeout`'s `DOMException`
    /// (`client.ts:519`), and an answer of a content type the SDK does not
    /// read (`client/streamableHttp.js`, `send`).
    fn streamable_http_rejection<E: std::error::Error + Send + Sync + 'static>(
        thrown: &(dyn std::error::Error + Send + Sync + 'static),
    ) -> Option<(&'static str, String)> {
        match thrown.downcast_ref::<StreamableHttpError<E>>()? {
            StreamableHttpError::Io(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                Some(("TimeoutError", error.to_string()))
            }
            StreamableHttpError::UnexpectedContentType(content_type) => Some((
                "StreamableHTTPError",
                format!(
                    "Streamable HTTP error: Unexpected content type: {}",
                    content_type.as_deref().unwrap_or("null")
                ),
            )),
            _ => None,
        }
    }

    /// The try of CC `callMCPTool` (`client.ts:3051-3178`): the request on
    /// the client it is given, then `processMCPResult` on its result, or the
    /// `McpToolCallError` of one that says `isError`. The code-indexing event
    /// (`:3160-3169`) is not ported.
    async fn call_mcp_tool_once(
        client: &McpClient,
        tool_name: &str,
        args: Map<String, Value>,
        meta: Option<Map<String, Value>>,
        signal: &crate::tool::AbortController,
        on_progress: Option<McpProgressCallback>,
        tool_start_time: std::time::Instant,
    ) -> anyhow::Result<McpToolCallResult> {
        let name = client.name();
        crate::utils::log::log_mcp_debug(name, &format!("Calling MCP tool: {tool_name}"));
        let timeout_ms = super::get_mcp_tool_timeout_ms();
        let timeout = Duration::from_millis(timeout_ms);
        let params = call_tool_request_params(tool_name, args, meta);
        let on_progress = on_progress.map(|on_progress| {
            let (server_name, tool_name) = (name.to_owned(), tool_name.to_owned());
            Arc::new(move |sdk_progress: ProgressNotificationParam| {
                on_progress(crate::types::tools::McpProgress {
                    status: "progress",
                    server_name: server_name.clone(),
                    tool_name: tool_name.clone(),
                    elapsed_time_ms: None,
                    progress: Some(sdk_progress.progress),
                    total: sdk_progress.total,
                    progress_message: sdk_progress.message,
                });
            }) as ProgressHandler
        });
        let called = client
            .call_tool(params, timeout, Some(signal), on_progress)
            .await;
        let result = match called {
            Ok(result) => result,
            // `:3074-3081` races the call with a timeout of its own, as long
            // as the SDK's and started before it: that one's error is what is
            // thrown, and the SDK's still cancels the request.
            Err(error)
                if matches!(
                    error.downcast_ref::<ServiceError>(),
                    Some(ServiceError::Timeout { .. })
                ) =>
            {
                return Err(crate::utils::errors::TelemetrySafeError {
                    message: format!(
                        "MCP server \"{name}\" tool \"{tool_name}\" timed out after {}s",
                        timeout_ms / 1000
                    ),
                    telemetry_message: "MCP tool timeout".to_string(),
                }
                .into());
            }
            Err(error) => return Err(error),
        };

        let result_meta = result.get("_meta").cloned();
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            // `:3125-3142`: a non-empty `content` decides, even when its
            // first block has no text; only without one does the legacy
            // `error` field count.
            // That branch reads nothing here (`McpClient::call_tool`) and
            // gives `Unknown error`.
            let error_details = match result
                .get("content")
                .and_then(Value::as_array)
                .and_then(|content| content.first())
            {
                Some(first_content) => first_content.get("text").map(js_string),
                None => result.get("error").map(js_string),
            }
            .unwrap_or_else(|| "Unknown error".to_owned());
            crate::utils::log::log_mcp_error(name, Value::String(error_details.clone()));
            return Err(super::McpToolCallError {
                message: error_details,
                telemetry_message: "MCP tool returned error".to_string(),
                mcp_meta: result_meta.map(|meta| serde_json::json!({ "_meta": meta })),
            }
            .into());
        }
        let elapsed = tool_start_time.elapsed().as_millis();
        let duration = if elapsed < 1000 {
            format!("{elapsed}ms")
        } else if elapsed < 60_000 {
            format!("{}s", elapsed / 1000)
        } else {
            format!("{}m {}s", elapsed / 60_000, elapsed % 60_000 / 1000)
        };
        crate::utils::log::log_mcp_debug(
            name,
            &format!("Tool '{tool_name}' completed successfully in {duration}"),
        );

        let processed = super::process_mcp_result(&result, tool_name, name).await?;
        Ok(McpToolCallResult {
            content: Some(processed.content),
            meta: result_meta,
            structured_content: result.get("structuredContent").cloned(),
        })
    }

    /// Maps to: CC `client.ts:3223-3231`: the expired session's connection
    /// goes, so the next tool call creates a fresh session, then
    /// `McpSessionExpiredError`. CC clears by key — `clearServerCache(name,
    /// config)` — which also takes a connection another failed call has just
    /// made under that key through `ensureConnectedClient`, and, when the
    /// close has already dropped the memo, connects anew only to clean that
    /// connection up (`:1648-1673`); here only the failed call's own
    /// connection is closed, and its `onclose` runs.
    fn session_expired(
        client: &McpClient,
        is_session_expired: bool,
    ) -> super::McpSessionExpiredError {
        crate::utils::log::log_mcp_debug(
            client.name(),
            &format!(
                "MCP session expired during tool call ({}), clearing connection cache for re-initialization",
                if is_session_expired {
                    "404/-32001"
                } else {
                    "connection closed"
                }
            ),
        );
        crate::services::analytics::log_event("tengu_mcp_session_expired", serde_json::json!({}));
        close_transport_and_reconnect(client, None);
        super::McpSessionExpiredError::new(client.name())
    }

    /// Maps to: CC `callMCPTool` (`client.ts:3029-3245`) on `client`: the
    /// call ([`call_mcp_tool_once`]), with a line in the debug log every 30
    /// seconds it is out, then its catch (`:3179-3237`) — a 401 throws
    /// `McpAuthError`, which the tool execution's catch answers by turning the
    /// AppState client needs-auth; an expired session clears the connection
    /// and throws `McpSessionExpiredError`. A 401 the transport can authorize
    /// itself it does, as the SDK's do. A plain `abort()` before the request
    /// went out answers with no content (`:3234-3238`); a string reason is
    /// thrown.
    pub async fn call_mcp_tool(
        client: &McpClient,
        tool_name: &str,
        args: Map<String, Value>,
        meta: Option<Map<String, Value>>,
        signal: &crate::tool::AbortController,
        on_progress: Option<McpProgressCallback>,
    ) -> anyhow::Result<McpToolCallResult> {
        const PROGRESS_LOG_INTERVAL: Duration = Duration::from_secs(30);
        let server_name = client.name();
        let config = client.config();
        let tool_start_time = std::time::Instant::now();
        let mut progress_interval = tokio::time::interval_at(
            tokio::time::Instant::now() + PROGRESS_LOG_INTERVAL,
            PROGRESS_LOG_INTERVAL,
        );
        // As `setInterval`: ticks missed while the thread was busy are not
        // made up for.
        progress_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let call = call_mcp_tool_once(
            client,
            tool_name,
            args,
            meta,
            signal,
            on_progress,
            tool_start_time,
        );
        tokio::pin!(call);
        let error = loop {
            tokio::select! {
                biased;
                result = &mut call => match result {
                    Ok(result) => return Ok(result),
                    Err(error) => break error,
                },
                _ = progress_interval.tick() => crate::utils::log::log_mcp_debug(
                    server_name,
                    &format!(
                        "Tool '{tool_name}' still running ({}s elapsed)",
                        tool_start_time.elapsed().as_secs()
                    ),
                ),
            }
        };
        if error.is::<crate::utils::errors::AbortError>() {
            return Ok(McpToolCallResult::default());
        }
        // No `Error`, so none of what follows applies to it.
        if error.is::<ThrownAbortReason>() {
            return Err(error);
        }
        crate::utils::log::log_mcp_debug(
            server_name,
            &format!(
                "Tool '{tool_name}' failed after {}s: {error}",
                tool_start_time.elapsed().as_secs()
            ),
        );
        if is_auth_error(&error) {
            crate::utils::log::log_mcp_debug(
                server_name,
                "Tool call returned 401 Unauthorized - token may have expired",
            );
            crate::services::analytics::log_event(
                "tengu_mcp_tool_call_auth_error",
                serde_json::json!({}),
            );
            return Err(super::McpAuthError::new(
                server_name,
                format!("MCP server \"{server_name}\" requires re-authorization (token expired)"),
            )
            .into());
        }
        let is_session_expired = is_mcp_session_expired_error(&error);
        if is_session_expired || is_connection_closed_on_http(&error, config) {
            return Err(session_expired(client, is_session_expired).into());
        }
        Err(error)
    }

    /// Maps to: CC `callMCPToolWithUrlElicitationRetry` (`client.ts:2813`)
    /// around [`call_mcp_tool`] on `client`. For an MCP tool's `call` that is
    /// the connection `ensureConnectedClient` returned (`:1862-1881`);
    /// `signal` and `set_app_state` are the call's context's
    /// (`context.abortController.signal`, `context.setAppState`, `:1869-1870`),
    /// and `handle_elicitation` is the print/SDK leg it passes from
    /// `context.handleElicitation`.
    #[allow(clippy::too_many_arguments)]
    pub async fn call_mcp_tool_with_elicitation(
        client: &McpClient,
        tool_name: &str,
        args: Map<String, Value>,
        meta: Option<Map<String, Value>>,
        signal: &crate::tool::AbortController,
        set_app_state: &crate::tool::AppStoreRef,
        on_progress: Option<McpProgressCallback>,
        handle_elicitation: crate::tool::HandleElicitationCallback,
    ) -> anyhow::Result<McpToolCallResult> {
        let mut url_elicitation_attempt = 0usize;
        loop {
            let call = call_mcp_tool(
                client,
                tool_name,
                args.clone(),
                meta.clone(),
                signal,
                on_progress.clone(),
            );
            let error = match call.await {
                Ok(result) => return Ok(result),
                Err(error) => error,
            };
            if !is_url_elicitation_required_error(&error)
                || url_elicitation_attempt >= MAX_URL_ELICITATION_RETRIES
            {
                return Err(error);
            }
            let elicitations = url_elicitations_from_error(&error);
            if elicitations.is_empty() {
                crate::utils::log::log_mcp_debug(
                    client.name(),
                    &format!(
                        "Tool '{tool_name}' returned -32042 but no valid elicitations in error data"
                    ),
                );
                return Err(error);
            }
            crate::utils::log::log_mcp_debug(
                client.name(),
                &format!(
                    "Tool '{tool_name}' requires URL elicitation (error -32042, attempt {}), processing {} elicitation(s)",
                    url_elicitation_attempt + 1,
                    elicitations.len()
                ),
            );
            if let Some(result) = process_url_elicitation_required(
                client.name(),
                tool_name,
                elicitations,
                signal,
                set_app_state,
                handle_elicitation.clone(),
            )
            .await
            {
                return Ok(result);
            }
            url_elicitation_attempt += 1;
        }
    }

    /// Maps to: CC the catch of a fetched tool's `call` (`client.ts:1937-1968`):
    /// a plain `Error`'s and an `McpError`'s message goes on in a
    /// `TelemetrySafeError`; an error of any other class goes on as it is.
    pub fn wrap_mcp_tool_error(error: anyhow::Error) -> anyhow::Error {
        // A string passed to `abort` is no `Error`; a class that sets no
        // `name` is no plain one.
        let is_plain = !error.is::<ThrownAbortReason>()
            && error
                .downcast_ref::<crate::utils::errors::McpSdkError>()
                .is_none_or(|error| error.class == "Error");
        let (name, message) = crate::utils::errors::js_error_name_and_message(&error);
        let telemetry_message = match name {
            "Error" if is_plain => message.chars().take(200).collect(),
            "McpError" => format!("McpError {}", error_code(&error).unwrap_or_default()),
            _ => return error,
        };
        crate::utils::errors::TelemetrySafeError {
            message,
            telemetry_message,
        }
        .into()
    }

    /// Maps to: CC `callIdeRpc(toolName, args, client)` (`client.ts:2116-2128`):
    /// `callMCPTool` on the IDE record's client, returning its content.
    pub async fn call_ide_rpc(
        tool_name: &str,
        args: Map<String, Value>,
        client: &ConnectedMcpServer,
    ) -> anyhow::Result<Value> {
        // `createAbortController().signal` (`:2125`): nothing aborts it, so
        // the call always has a content or throws.
        let signal = crate::tool::AbortController::default();
        let result = call_mcp_tool(&client.client, tool_name, args, None, &signal, None).await?;
        Ok(result.content.unwrap_or_default())
    }

    async fn get_mcp_prompt_once(
        client: &McpClient,
        prompt_name: &str,
        arg_names: &[String],
        args: &str,
    ) -> anyhow::Result<Vec<Value>> {
        let params = GetPromptRequestParams::new(prompt_name.to_string())
            .with_arguments(super::mcp_prompt_arguments_from_args(arg_names, args));
        // SDK `Client.getPrompt` with no options: `Protocol.request`'s
        // default timeout applies.
        let request = rmcp::model::ClientRequest::GetPromptRequest(
            rmcp::model::GetPromptRequest::new(params),
        );
        let result = match request_with_default_timeout(client, client.peer()?, request).await {
            Ok(rmcp::model::ServerResult::GetPromptResult(result)) => result,
            Ok(_) => {
                return Err(request_failed(
                    client,
                    anyhow::Error::new(ServiceError::UnexpectedResponse),
                ));
            }
            Err(error) => return Err(request_failed(client, anyhow::Error::new(error))),
        };
        let mut blocks = Vec::new();
        for message in result.messages {
            let content = serde_json::to_value(message.content)?;
            blocks.extend(super::transform_result_content(&content, client.name())?);
        }
        Ok(blocks)
    }

    /// Maps to: CC MCP prompt command `getPromptForCommand(args)` from
    /// `fetchCommandsForClient(...)` (`client.ts:2073-2093`): the prompt is
    /// fetched over `ensureConnectedClient(client)`, `client` being the
    /// connection the command was fetched from; a failure is logged and
    /// rethrown.
    pub async fn get_mcp_prompt_for_command(
        client: &ConnectedMcpServer,
        prompt_name: &str,
        arg_names: &[String],
        args: &str,
    ) -> anyhow::Result<Vec<Value>> {
        let result = async {
            let connected = ensure_connected_client(client).await?;
            get_mcp_prompt_once(&connected.client, prompt_name, arg_names, args).await
        }
        .await;
        if let Err(error) = &result {
            crate::utils::log::log_mcp_error(
                &client.name,
                serde_json::Value::String(format!(
                    "Error running command '{prompt_name}': {error}"
                )),
            );
        }
        result
    }

    /// Maps to: CC `resources/read` on `client` — the connection
    /// `ensureConnectedClient` returned (`ReadMcpResourceTool.ts:94-101`), or
    /// the AppState record's own client (`client.client.readResource`,
    /// `attachments.ts:2032`).
    pub async fn read_mcp_resource(client: &McpClient, uri: &str) -> anyhow::Result<Value> {
        let peer = client.peer()?;
        // Maps to: CC `ReadMcpResourceTool.call(...)` `client.capabilities?.resources`
        // guard before sending `resources/read`.
        if !peer
            .peer_info()
            .is_some_and(|info| info.capabilities.resources.is_some())
        {
            anyhow::bail!("Server \"{}\" does not support resources", client.name());
        }
        let request = rmcp::model::ClientRequest::ReadResourceRequest(
            rmcp::model::ReadResourceRequest::new(ReadResourceRequestParams::new(uri.to_string())),
        );
        // Neither call passes options: the SDK's default timeout applies.
        let error = match request_with_default_timeout(client, peer, request).await {
            Ok(rmcp::model::ServerResult::ReadResourceResult(result)) => {
                return Ok(serde_json::to_value(result)?);
            }
            Ok(_) => ServiceError::UnexpectedResponse,
            Err(error) => error,
        };
        Err(request_failed(client, anyhow::Error::new(error)))
    }
}

pub(crate) use runtime::get_mcp_server_connection_batch_size;
pub(crate) use runtime::reconnect_closed_mcp_server;
pub use runtime::{
    McpClient, call_ide_rpc, call_mcp_tool, call_mcp_tool_with_elicitation, cleanup_connection,
    cleanup_memoized_connection, clear_mcp_auth_cache, clear_server_cache, connect_to_server,
    ensure_connected_client, fetch_resources_for_client, fetch_tools_for_client,
    get_mcp_prompt_for_command, get_mcp_tools_commands_and_resources, read_mcp_resource,
    reconnect_mcp_server_impl, refresh_mcp_prompts_for_client, refresh_mcp_resources_for_client,
    refresh_mcp_tools_for_client, setup_sdk_mcp_clients, wrap_mcp_tool_error,
};

/// A stdio MCP server for the connection and fetch caches. It appends each
/// `initialize` and `tools/list` it answers to the file named by its first
/// argument, followed for `initialize` by a `protocolVersion <requested>`
/// line, and answers the Nth `tools/list` it gets with one tool, `lookup_N`.
/// With `hold-first` as its second argument, the first `initialize` recorded
/// in that file is answered only once the file named by the first argument
/// plus `.release` exists (`CountingFixture::release_first`), polled for; the
/// process still ends with its input. With `exit-on-initialize`, it exits
/// instead of answering. Any tool call makes it exit, except one to
/// `complete`, which first sends `notifications/elicitation/complete` for
/// `elicit-1`. With `resources`, it declares resources and records each
/// `resources/read`: the first is answered with a one-minute `ttlMs` cache
/// hint, every later one with an error.
#[cfg(test)]
pub(crate) const COUNTING_STDIO_FIXTURE: &str = r#"
import fs from 'node:fs'
import readline from 'node:readline'
const counter = process.argv[2]
const holdFirst = process.argv[3] === 'hold-first'
const release = counter + '.release'
const exitOnInitialize = process.argv[3] === 'exit-on-initialize'
const resources = process.argv[3] === 'resources'
const rl = readline.createInterface({ input: process.stdin })
let listCalls = 0
let resourceReads = 0
function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n')
}
function recorded() {
  try { return fs.readFileSync(counter, 'utf8') } catch { return '' }
}
rl.on('line', line => {
  let message
  try { message = JSON.parse(line) } catch { return }
  if (message.id === undefined) return
  if (message.method === 'initialize') {
    const first = !recorded().includes('initialize')
    fs.appendFileSync(counter, `initialize\nprotocolVersion ${message.params?.protocolVersion}\n`)
    if (exitOnInitialize) process.exit(1)
    const reply = () => send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        protocolVersion: '2025-11-25',
        capabilities: resources ? { tools: {}, resources: {} } : { tools: {} },
        serverInfo: { name: 'memo-fixture', version: '1.0.0' }
      }
    })
    if (holdFirst && first) {
      const held = setInterval(() => {
        if (!fs.existsSync(release)) return
        clearInterval(held)
        reply()
      }, 10)
      rl.on('close', () => clearInterval(held))
    } else reply()
  } else if (message.method === 'tools/list') {
    listCalls += 1
    fs.appendFileSync(counter, 'tools/list\n')
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        tools: [{
          name: `lookup_${listCalls}`,
          description: 'Look something up',
          inputSchema: { type: 'object', properties: {}, additionalProperties: false }
        }]
      }
    })
  } else if (message.method === 'tools/call' && message.params?.name === 'complete') {
    send({
      jsonrpc: '2.0',
      method: 'notifications/elicitation/complete',
      params: { elicitationId: 'elicit-1' }
    })
    send({ jsonrpc: '2.0', id: message.id, result: { content: [] } })
  } else if (message.method === 'tools/call') {
    send({ jsonrpc: '2.0', id: message.id, result: { content: [] } })
    setTimeout(() => process.exit(0), 10)
  } else if (message.method === 'resources/read') {
    resourceReads += 1
    fs.appendFileSync(counter, 'resources/read\n')
    if (resourceReads === 1) {
      send({
        jsonrpc: '2.0',
        id: message.id,
        result: {
          contents: [{ uri: message.params.uri, text: 'fresh' }],
          ttlMs: 60000,
          cacheScope: 'public'
        }
      })
    } else {
      send({ jsonrpc: '2.0', id: message.id, error: { code: -32603, message: 'read failed' } })
    }
  } else {
    send({ jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'method not found' } })
  }
})
"#;

#[cfg(test)]
pub(crate) use runtime::memoized_connection_ids;

/// The content of [`call_mcp_tool`] under a controller nothing aborts, so the
/// call has one or throws.
#[cfg(test)]
async fn call_mcp_tool_unaborted(
    client: &McpClient,
    tool_name: &str,
    args: Map<String, Value>,
) -> anyhow::Result<Value> {
    let signal = crate::tool::AbortController::default();
    let result = runtime::call_mcp_tool(client, tool_name, args, None, &signal, None).await?;
    Ok(result.content.expect("nothing aborted the call"))
}

/// A streamable HTTP MCP server that gives every `initialize` a new session
/// (`s1`, `s2`, ...) and answers 404 to the requests `expires` picks.
#[cfg(test)]
pub(crate) mod session_http_fixture {
    use std::sync::{Arc, Mutex};

    pub(crate) struct SessionHttpFixture {
        pub(crate) url: String,
        /// `initialize s1`, `tools/call s1`, `prompts/get s2`, ...
        pub(crate) log: Arc<Mutex<Vec<String>>>,
        /// The `params` of each `tools/call` answered.
        pub(crate) tool_calls: Arc<Mutex<Vec<serde_json::Value>>>,
        /// `tools/call` results by tool name; any other tool answers
        /// `ok:<session>`.
        pub(crate) tool_results: Arc<Mutex<std::collections::HashMap<String, serde_json::Value>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for SessionHttpFixture {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl SessionHttpFixture {
        /// `expires(method, session)` picks the requests answered with a 404
        /// whose body is `not_found_body`. Serves on the current runtime.
        pub(crate) async fn spawn(
            expires: impl Fn(&str, &str) -> bool + Send + 'static,
            not_found_body: &'static str,
        ) -> Self {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind HTTP MCP fixture");
            let url = format!("http://{}/mcp", listener.local_addr().unwrap());
            let log = Arc::new(Mutex::new(Vec::new()));
            let tool_calls = Arc::new(Mutex::new(Vec::new()));
            let tool_results = Arc::new(Mutex::new(std::collections::HashMap::new()));
            let task = tokio::spawn({
                let log = log.clone();
                let tool_calls = tool_calls.clone();
                let tool_results = tool_results.clone();
                async move {
                    let mut sessions = 0;
                    loop {
                        let Ok((mut socket, _)) = listener.accept().await else {
                            return;
                        };
                        let mut buffer = Vec::new();
                        let mut chunk = [0_u8; 4096];
                        let request = loop {
                            let read = socket.read(&mut chunk).await.unwrap_or(0);
                            buffer.extend_from_slice(&chunk[..read]);
                            let raw = String::from_utf8_lossy(&buffer).to_string();
                            let Some(header_end) = raw.find("\r\n\r\n") else {
                                if read == 0 {
                                    break raw;
                                }
                                continue;
                            };
                            let length = raw[..header_end]
                                .lines()
                                .find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    name.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            if read == 0 || buffer.len() >= header_end + 4 + length {
                                break raw;
                            }
                        };
                        let (head, body) = request.split_once("\r\n\r\n").unwrap_or((&request, ""));
                        let verb = head.split(' ').next().unwrap_or_default();
                        let session = head
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("mcp-session-id")
                                    .then(|| value.trim().to_string())
                            })
                            .unwrap_or_default();
                        let message: serde_json::Value =
                            serde_json::from_str(body).unwrap_or_default();
                        let method = message["method"].as_str().unwrap_or_default();
                        let id = message.get("id").cloned().unwrap_or_default();
                        let respond = |status: &str, extra: &str, body: String| {
                            format!(
                                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        };
                        let result = |result: serde_json::Value| {
                            respond(
                                "200 OK",
                                "",
                                serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result })
                                    .to_string(),
                            )
                        };
                        let call = verb == "POST" && matches!(method, "tools/call" | "prompts/get");
                        if call {
                            log.lock().unwrap().push(format!("{method} {session}"));
                        }
                        let wire = match (verb, method) {
                            _ if call && expires(method, &session) => {
                                respond("404 Not Found", "", not_found_body.to_string())
                            }
                            ("POST", "initialize") => {
                                sessions += 1;
                                log.lock().unwrap().push(format!("initialize s{sessions}"));
                                respond(
                                    "200 OK",
                                    &format!("Mcp-Session-Id: s{sessions}\r\n"),
                                    serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": {
                                            "protocolVersion": "2025-11-25",
                                            "capabilities": { "tools": {}, "prompts": {} },
                                            "serverInfo": { "name": "session-fixture", "version": "1.0.0" }
                                        }
                                    })
                                    .to_string(),
                                )
                            }
                            ("POST", "tools/list") => result(serde_json::json!({ "tools": [{
                                "name": "lookup",
                                "inputSchema": { "type": "object", "properties": {} }
                            }] })),
                            ("POST", "prompts/list") => result(serde_json::json!({ "prompts": [{
                                "name": "daily"
                            }] })),
                            ("POST", "tools/call") => {
                                let params = message["params"].clone();
                                tool_calls.lock().unwrap().push(params.clone());
                                let preset = params["name"]
                                    .as_str()
                                    .and_then(|name| tool_results.lock().unwrap().get(name).cloned());
                                result(preset.unwrap_or_else(|| {
                                    serde_json::json!({
                                        "content": [{ "type": "text", "text": format!("ok:{session}") }]
                                    })
                                }))
                            }
                            ("POST", "prompts/get") => result(serde_json::json!({
                                "messages": [{
                                    "role": "user",
                                    "content": { "type": "text", "text": format!("prompt:{session}") }
                                }]
                            })),
                            ("POST", _) => "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                            ("DELETE", _) => "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                            _ => "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                        };
                        let _ = socket.write_all(wire.as_bytes()).await;
                    }
                }
            });
            Self {
                url,
                log,
                tool_calls,
                tool_results,
                task,
            }
        }

        pub(crate) fn config(&self) -> super::ScopedMcpServerConfig {
            super::ScopedMcpServerConfig {
                name: None,
                scope: crate::services::mcp::types::ConfigScope::User,
                transport: super::Transport::Http,
                command: None,
                args: Vec::new(),
                env: None,
                url: Some(self.url.clone()),
                headers: None,
                headers_helper: None,
                oauth: None,
                ide_running_in_windows: None,
                ide_name: None,
                auth_token: None,
                id: None,
                plugin_source: None,
            }
        }

        pub(crate) fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }

        /// Answers `tools/call` for `tool` with `result` from now on.
        pub(crate) fn reply(&self, tool: &str, result: serde_json::Value) {
            self.tool_results
                .lock()
                .unwrap()
                .insert(tool.to_string(), result);
        }

        pub(crate) fn tool_calls(&self) -> Vec<serde_json::Value> {
            self.tool_calls.lock().unwrap().clone()
        }
    }

    /// The body MCP servers send with a session-not-found 404.
    pub(crate) const SESSION_NOT_FOUND: &str =
        r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32001,"message":"Session not found"}}"#;
}

/// Test helpers for [`COUNTING_STDIO_FIXTURE`].
#[cfg(test)]
pub(crate) mod counting_fixture {
    use super::*;

    /// A fixture under a fresh temp directory; removed on drop.
    pub(crate) struct CountingFixture {
        pub(crate) dir: std::path::PathBuf,
        pub(crate) script: std::path::PathBuf,
        pub(crate) log: std::path::PathBuf,
    }

    impl CountingFixture {
        pub(crate) fn new() -> Self {
            let dir =
                std::env::temp_dir().join(format!("cometix-mcp-memo-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let script = dir.join("server.mjs");
            std::fs::write(&script, COUNTING_STDIO_FIXTURE).expect("write MCP fixture");
            let log = dir.join("requests");
            Self { dir, script, log }
        }

        /// A stdio config running this fixture with `extra` arguments.
        pub(crate) fn config(&self, extra: &[&str]) -> ScopedMcpServerConfig {
            let mut args = vec![
                self.script.to_string_lossy().to_string(),
                self.log.to_string_lossy().to_string(),
            ];
            args.extend(extra.iter().map(|arg| arg.to_string()));
            ScopedMcpServerConfig {
                name: None,
                scope: crate::services::mcp::types::ConfigScope::User,
                transport: Transport::Stdio,
                command: Some("node".to_string()),
                args,
                env: None,
                url: None,
                headers: None,
                headers_helper: None,
                oauth: None,
                ide_running_in_windows: None,
                ide_name: None,
                auth_token: None,
                id: None,
                plugin_source: None,
            }
        }

        /// How many `method` requests the fixture's processes have answered.
        pub(crate) fn count(&self, method: &str) -> usize {
            std::fs::read_to_string(&self.log)
                .unwrap_or_default()
                .lines()
                .filter(|line| *line == method)
                .count()
        }

        /// Waits until `condition` holds. What its callers read gives nothing
        /// to wait on (the log the fixture's processes write, the connection
        /// memo, a client's closed flag), so it polls; the interval decides
        /// nothing, and a condition that never holds leaves the test to the
        /// harness timeout. A condition on the store's state uses
        /// `until_state` instead.
        pub(crate) async fn until(&self, what: &str, mut condition: impl FnMut(&Self) -> bool) {
            eprintln!("MCP fixture: waiting for {what}");
            while !condition(self) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }

        /// Lets a process started with `hold-first` answer the first
        /// `initialize` it holds.
        pub(crate) fn release_first(&self) {
            std::fs::write(self.release_marker(), "").expect("write the release marker");
        }

        /// The file whose existence releases a held first `initialize`; the
        /// fixture script derives the same path from the log's.
        fn release_marker(&self) -> std::path::PathBuf {
            let mut marker = self.log.clone().into_os_string();
            marker.push(".release");
            marker.into()
        }
    }

    impl Drop for CountingFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::secure_storage::plain_text_storage::get_storage_file_name;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use image::GenericImageView;
    use std::collections::BTreeMap;

    /// The connection a record holds, if it is connected.
    fn connection_id(server: &McpServerConnection) -> Option<u64> {
        server
            .as_connected()
            .map(|connected| connected.client.connection_id())
    }

    /// CC `serverInfo.version`, which only a connected record carries.
    fn server_version(server: &McpServerConnection) -> Option<&str> {
        server
            .as_connected()
            .and_then(|connected| connected.server_info.as_ref())
            .map(|info| info.version.as_str())
    }

    /// CC `error`, which only a failed record carries.
    fn failed_error(server: &McpServerConnection) -> Option<&str> {
        match server {
            McpServerConnection::Failed(failed) => failed.error.as_deref(),
            _ => None,
        }
    }

    /// A connected record for `name` whose server declares resources.
    fn connected_with_resources(name: &str) -> McpServerConnection {
        let mut server = McpServerConnection::connected_for_test(
            name,
            ScopedMcpServerConfig::stdio_for_test(name),
        );
        if let McpServerConnection::Connected(connected) = &mut server {
            connected.capabilities.resources = Some(Default::default());
        }
        server
    }

    /// rmcp's Streamable HTTP default follows no redirect, so a server's
    /// custom headers never reach a redirect target; the proxy-aware client
    /// keeps that.
    #[tokio::test]
    async fn streamable_http_client_follows_no_redirect() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _env: Vec<_> = [
            "https_proxy",
            "HTTPS_PROXY",
            "http_proxy",
            "HTTP_PROXY",
            "no_proxy",
        ]
        .into_iter()
        .map(EnvVarGuard::unset)
        .chain([EnvVarGuard::set("NO_PROXY", "127.0.0.1")])
        .collect();
        let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_address = target.local_addr().unwrap();
        let target_hit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hit = target_hit.clone();
        let target_server = tokio::spawn(async move {
            let (mut stream, _) = target.accept().await.unwrap();
            hit.store(true, std::sync::atomic::Ordering::SeqCst);
            let mut buffer = [0; 4096];
            let _ = stream.read(&mut buffer).await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                .await;
        });
        let origin = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin_address = origin.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = origin.accept().await.unwrap();
            let mut buffer = [0; 4096];
            let _ = stream.read(&mut buffer).await;
            let reply = format!(
                "HTTP/1.1 302 Found\r\nlocation: http://{target_address}/leak\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
        });

        let response = super::runtime::streamable_http_client()
            .unwrap()
            .get(format!("http://{origin_address}/mcp"))
            .header("x-api-key", "secret")
            .send()
            .await
            .unwrap();
        server.await.unwrap();
        target_server.abort();
        assert_eq!(response.status(), 302);
        // A followed redirect reaches the target before `send` resolves.
        assert!(!target_hit.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn resource_helper_callback_scope_and_reconnect_match_actual_bun_oracle() {
        let oracle: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/oracles/mcp-contract-review-0915/oracle.json"
        ))
        .unwrap();
        let mut calls = Vec::new();
        for names in [vec!["a", "b"], vec!["c"]] {
            let added = std::sync::atomic::AtomicBool::new(false);
            let mut completions = Vec::new();
            for name in names {
                let mut discovery = McpConnectionDiscovery::from(connected_with_resources(name));
                let mut tool =
                    crate::tools::list_mcp_resources_tool::list_mcp_resources_tool_schema();
                tool.name = format!("mcp__{name}__tool");
                discovery.tools.push(tool);
                discovery.add_discovery_resource_tools(&added);
                completions.push(serde_json::json!({"name": name, "tools": discovery.tools.iter().map(|tool| &tool.name).collect::<Vec<_>>(), "resourcesUndefined": discovery.resources.is_none()}));
            }
            calls.push(completions);
        }
        assert_eq!(serde_json::json!(calls), oracle["helperCalls"]);
        let mut reconnects = Vec::new();
        for supplied in [
            vec![],
            vec![crate::tools::list_mcp_resources_tool::list_mcp_resources_tool_schema()],
            vec![crate::tools::read_mcp_resource_tool::read_mcp_resource_tool_schema()],
        ] {
            let mut discovery = McpConnectionDiscovery::from(connected_with_resources("reconnect"));
            let names = supplied
                .iter()
                .map(|tool| tool.name.clone())
                .collect::<Vec<_>>();
            discovery.tools = supplied;
            discovery.add_reconnect_resource_tools();
            reconnects.push(serde_json::json!({"supplied": names, "returned": discovery.tools.iter().map(|tool| &tool.name).collect::<Vec<_>>(), "resourcesUndefined": discovery.resources.is_none()}));
        }
        assert_eq!(serde_json::json!(reconnects), oracle["reconnectCases"]);
        let mut auth = McpConnectionDiscovery::from(McpServerConnection::needs_auth(
            "auth",
            ScopedMcpServerConfig::stdio_for_test("auth"),
        ));
        auth.append_resource_tools();
        auth.add_reconnect_resource_tools();
        assert!(
            auth.tools.is_empty(),
            "reconnect non-connected callback supplies no tools"
        );
    }

    #[tokio::test]
    async fn process_batched_matches_official_immediate_completion_and_slot_release() {
        let (events, observed) = async_channel::unbounded();
        let (slow_tx, slow_rx) = tokio::sync::oneshot::channel();
        let (fast_tx, fast_rx) = tokio::sync::oneshot::channel();
        let (next_tx, next_rx) = tokio::sync::oneshot::channel();
        let (remote_tx, remote_rx) = tokio::sync::oneshot::channel();
        let processor = |(name, gate): (&'static str, tokio::sync::oneshot::Receiver<()>)| {
            let events = events.clone();
            async move {
                events.send(("started", name)).await.unwrap();
                gate.await.unwrap();
                // Source processServer calls onConnectionAttempt here, before
                // processBatched (and its sibling pool) finishes.
                events.send(("completed", name)).await.unwrap();
            }
        };
        let scheduler = async {
            tokio::join!(
                process_batched(
                    vec![
                        ("z-slow", slow_rx),
                        ("a-fast", fast_rx),
                        ("b-next", next_rx)
                    ],
                    2,
                    &processor
                ),
                process_batched(vec![("y-remote", remote_rx)], 1, &processor),
            );
        };
        let observer = async {
            let mut started = Vec::new();
            for _ in 0..3 {
                let (kind, name) = observed.recv().await.unwrap();
                assert_eq!(kind, "started");
                started.push(name);
            }
            started.sort();
            assert_eq!(started, ["a-fast", "y-remote", "z-slow"]);
            remote_tx.send(()).unwrap();
            assert_eq!(observed.recv().await.unwrap(), ("completed", "y-remote"));
            fast_tx.send(()).unwrap();
            assert_eq!(observed.recv().await.unwrap(), ("completed", "a-fast"));
            // The third local item starts while the first one remains blocked.
            assert_eq!(observed.recv().await.unwrap(), ("started", "b-next"));
            next_tx.send(()).unwrap();
            assert_eq!(observed.recv().await.unwrap(), ("completed", "b-next"));
            slow_tx.send(()).unwrap();
            assert_eq!(observed.recv().await.unwrap(), ("completed", "z-slow"));
        };
        // A completion that awaited a blocked peer never reaches the observer,
        // which leaves the test to the harness timeout.
        eprintln!("process_batched: waiting for each completion in release order");
        tokio::join!(scheduler, observer);
    }

    /// CC `useIdeSelection` (`useIdeSelection.ts:59-150`): the IDE client
    /// appearing resets the selection and gets a `selection_changed` handler
    /// that delivers to `onSelect`; a handler whose client is no longer the
    /// current one is ignored, and every change of client resets again.
    #[test]
    fn ide_selection_handler_follows_the_current_ide_client() {
        use crate::hooks::use_ide_selection::{
            IdeSelection, SELECTION_CHANGED_METHOD, ide_selection_reset, run_ide_selection_effect,
        };
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let script_path = std::env::temp_dir().join(format!(
            "cometix-mcp-ide-selection-{}.mjs",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(
            &script_path,
            r#"
import readline from 'node:readline'
const rl = readline.createInterface({ input: process.stdin })
function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n')
}
rl.on('line', line => {
  let message
  try { message = JSON.parse(line) } catch { return }
  if (message.method === 'fixture/emit') {
    send({
      jsonrpc: '2.0',
      method: 'selection_changed',
      params: {
        selection: { start: { line: 1, character: 0 }, end: { line: 2, character: 3 } },
        text: 'ab',
        filePath: '/repo/a.rs'
      }
    })
    return
  }
  if (message.id === undefined) return
  if (message.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        protocolVersion: '2025-11-25',
        capabilities: {},
        serverInfo: { name: 'ide-fixture', version: '1.0.0' }
      }
    })
  } else {
    send({ jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'method not found' } })
  }
})
"#,
        )
        .expect("write MCP fixture");

        block_on_with_process_runtime(async {
            let mut config = ScopedMcpServerConfig::stdio_for_test("node");
            config.args = vec![script_path.to_string_lossy().to_string()];
            let ide = runtime::connect_to_server("ide", &config).await;
            let ide = ide.as_connected().expect("a connected IDE").client.clone();
            let selection = IdeSelection {
                file_path: Some("/repo/a.rs".to_string()),
                text: Some("ab".to_string()),
                line_count: 2,
                line_start: Some(1),
            };
            let params = serde_json::json!({
                "selection": { "start": { "line": 1, "character": 0 }, "end": { "line": 2, "character": 3 } },
                "text": "ab",
                "filePath": "/repo/a.rs"
            });
            let current = Default::default();
            let (on_select, selected) = async_channel::unbounded();

            // No IDE, then none again: no change.
            run_ide_selection_effect(&current, None, &on_select);
            assert!(selected.try_recv().is_err());

            // The IDE appears: reset, and its handler delivers.
            run_ide_selection_effect(&current, Some(ide.clone()), &on_select);
            assert_eq!(selected.try_recv().unwrap(), ide_selection_reset());
            ide.notification("fixture/emit", serde_json::json!({}))
                .await
                .expect("the fixture is told to notify");
            eprintln!("IDE selection: waiting for the fixture's selection");
            let delivered = selected.recv().await.expect("the selection is delivered");
            assert_eq!(delivered, selection);

            // The IDE leaves: reset, and its handler is ignored from now on.
            run_ide_selection_effect(&current, None, &on_select);
            assert_eq!(selected.try_recv().unwrap(), ide_selection_reset());
            let first_handler = ide
                .notification_handler(SELECTION_CHANGED_METHOD)
                .expect("the handler stays registered");
            first_handler(Some(params.clone())).await;
            assert!(selected.try_recv().is_err());

            // Another IDE: reset; its handler delivers, the first's does not.
            let other = McpClient::detached_for_test("ide", &config);
            run_ide_selection_effect(&current, Some(other.clone()), &on_select);
            assert_eq!(selected.try_recv().unwrap(), ide_selection_reset());
            first_handler(Some(params.clone())).await;
            assert!(selected.try_recv().is_err());
            other
                .notification_handler(SELECTION_CHANGED_METHOD)
                .expect("the new IDE's handler")(Some(params))
            .await;
            assert_eq!(selected.try_recv().unwrap(), selection);

            runtime::clear_server_cache("ide", None).await;
        });
        let _ = std::fs::remove_file(script_path);
    }

    /// SDK `setNotificationHandler` (`shared/protocol.js:913-919`) keeps one
    /// handler per method, the later replacing the earlier: a remounted
    /// REPL's effect registers on the same IDE client, and only its channel
    /// receives the selections.
    #[test]
    fn a_later_notification_handler_replaces_the_earlier() {
        use crate::hooks::use_ide_selection::{
            SELECTION_CHANGED_METHOD, ide_selection_reset, run_ide_selection_effect,
        };
        let ide =
            McpClient::detached_for_test("ide", &ScopedMcpServerConfig::stdio_for_test("ide"));
        let params = serde_json::json!({
            "selection": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 2 } },
            "text": "ab"
        });

        let (first_select, first_selected) = async_channel::unbounded();
        run_ide_selection_effect(&Default::default(), Some(ide.clone()), &first_select);
        let (second_select, second_selected) = async_channel::unbounded();
        run_ide_selection_effect(&Default::default(), Some(ide.clone()), &second_select);
        assert_eq!(first_selected.try_recv().unwrap(), ide_selection_reset());
        assert_eq!(second_selected.try_recv().unwrap(), ide_selection_reset());

        let handler = ide
            .notification_handler(SELECTION_CHANGED_METHOD)
            .expect("a handler");
        futures::executor::block_on(handler(Some(params)));
        assert!(first_selected.try_recv().is_err());
        assert_eq!(second_selected.try_recv().unwrap().line_count, 1);
    }

    /// `AppState.mcp` after each update went through the connection flush.
    fn state_with_clients<T>(updates: Vec<T>) -> McpState
    where
        T: Into<crate::services::mcp::use_manage_mcp_connections::McpPendingUpdate>,
    {
        let mut state = McpState::default();
        for update in updates {
            crate::services::mcp::use_manage_mcp_connections::apply_mcp_server_update(
                &mut state, update,
            );
        }
        state
    }

    /// A connected server's connection attempt with what was fetched from it.
    fn connected_attempt(
        name: &str,
        tools: Vec<crate::types::tools::Tool>,
        commands: Vec<crate::commands::Command>,
    ) -> McpConnectionDiscovery {
        let mut attempt = McpConnectionDiscovery::from(McpServerConnection::connected_for_test(
            name,
            ScopedMcpServerConfig::stdio_for_test(name),
        ));
        attempt.tools = tools;
        attempt.commands = commands;
        attempt
    }

    /// Where the `mcp.tools` entry named `full_tool_name` sends its call: the
    /// server of the client it closes over and the server's own tool name
    /// (`mcpInfo.toolName`).
    fn mcp_tool_call_target(full_tool_name: &str, state: &McpState) -> Option<(String, String)> {
        let tool = state
            .tools
            .iter()
            .find(|tool| tool.is_mcp && tool.name == full_tool_name)?;
        let Some(crate::types::tools::McpToolConnection::Connected(client)) = &tool.mcp_connection
        else {
            return None;
        };
        Some((
            client.name.clone(),
            tool.mcp_info.as_ref()?.tool_name.clone(),
        ))
    }

    /// The client a fetched MCP tool's call closes over.
    fn bound_client(tool: &crate::types::tools::Tool) -> std::sync::Arc<ConnectedMcpServer> {
        match &tool.mcp_connection {
            Some(crate::types::tools::McpToolConnection::Connected(client)) => client.clone(),
            other => panic!("a fetched tool carries its client: {other:?}"),
        }
    }

    #[test]
    fn mcp_tool_input_classifier_encoding_matches_official_shape() {
        let mut input = Map::new();
        input.insert("issue".to_string(), Value::String("123".to_string()));
        input.insert("dryRun".to_string(), Value::Bool(true));
        assert_eq!(
            mcp_tool_input_to_auto_classifier_input(&input, "create_issue"),
            "issue=123 dryRun=true"
        );
        assert_eq!(
            mcp_tool_input_to_auto_classifier_input(&Map::new(), "create_issue"),
            "create_issue"
        );
        // `Object.keys` order and `String(input[k])`, as Node 24 and Bun print
        // them for the same `JSON.parse` input.
        let input: Map<String, Value> = serde_json::from_str(
            r#"{"b":1.0,"2":[1,null,[2,3]],"a":{"x":1},"1":null,"n":1e21,"f":false,"s":"t","z":-0,"e":[],"q":"a b"}"#,
        )
        .unwrap();
        assert_eq!(
            mcp_tool_input_to_auto_classifier_input(&input, "create_issue"),
            "1=null 2=1,,2,3 b=1 a=[object Object] n=1e+21 f=false s=t z=0 e= q=a b"
        );
    }

    #[test]
    fn mcp_connection_batch_size_env_matches_official_defaults() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _local = EnvVarGuard::unset("MCP_SERVER_CONNECTION_BATCH_SIZE");
        let _remote = EnvVarGuard::unset("MCP_REMOTE_SERVER_CONNECTION_BATCH_SIZE");

        assert_eq!(runtime::get_mcp_server_connection_batch_size(), 3);
        assert_eq!(runtime::get_remote_mcp_server_connection_batch_size(), 20);

        crate::utils::process_env::set("MCP_SERVER_CONNECTION_BATCH_SIZE", "5");
        crate::utils::process_env::set("MCP_REMOTE_SERVER_CONNECTION_BATCH_SIZE", "42");
        assert_eq!(runtime::get_mcp_server_connection_batch_size(), 5);
        assert_eq!(runtime::get_remote_mcp_server_connection_batch_size(), 42);

        crate::utils::process_env::set("MCP_SERVER_CONNECTION_BATCH_SIZE", "0");
        crate::utils::process_env::set("MCP_REMOTE_SERVER_CONNECTION_BATCH_SIZE", "bad");
        assert_eq!(runtime::get_mcp_server_connection_batch_size(), 3);
        assert_eq!(runtime::get_remote_mcp_server_connection_batch_size(), 20);

        // `parseInt` takes the prefix; `pMap` would throw on a negative size.
        crate::utils::process_env::set("MCP_SERVER_CONNECTION_BATCH_SIZE", " 7 servers");
        crate::utils::process_env::set("MCP_REMOTE_SERVER_CONNECTION_BATCH_SIZE", "-2");
        assert_eq!(runtime::get_mcp_server_connection_batch_size(), 7);
        assert_eq!(runtime::get_remote_mcp_server_connection_batch_size(), 20);

        // `pMap` takes `Infinity` but throws on an unsafe finite size.
        crate::utils::process_env::set("MCP_SERVER_CONNECTION_BATCH_SIZE", "9".repeat(400));
        crate::utils::process_env::set("MCP_REMOTE_SERVER_CONNECTION_BATCH_SIZE", "1e20");
        assert_eq!(runtime::get_mcp_server_connection_batch_size(), usize::MAX);
        assert_eq!(runtime::get_remote_mcp_server_connection_batch_size(), 1);
        crate::utils::process_env::set(
            "MCP_REMOTE_SERVER_CONNECTION_BATCH_SIZE",
            "100000000000000000000",
        );
        assert_eq!(runtime::get_remote_mcp_server_connection_batch_size(), 20);
    }

    #[test]
    fn mcp_tool_timeout_env_falls_back_to_official_default() {
        let _env = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _unset = EnvVarGuard::unset("MCP_TOOL_TIMEOUT");
        assert_eq!(get_mcp_tool_timeout_ms(), DEFAULT_MCP_TOOL_TIMEOUT_MS);
        for (value, expected) in [
            ("42", 42),
            ("0", DEFAULT_MCP_TOOL_TIMEOUT_MS),
            ("\u{feff}42ms", 42),
            ("-42", DEFAULT_MCP_TOOL_TIMEOUT_MS),
            ("2147483648", DEFAULT_MCP_TOOL_TIMEOUT_MS),
        ] {
            let _timeout = EnvVarGuard::set("MCP_TOOL_TIMEOUT", value);
            assert_eq!(get_mcp_tool_timeout_ms(), expected, "{value:?}");
        }
    }

    fn test_png_base64(width: u32, height: u32) -> String {
        use base64::Engine as _;
        use image::ImageEncoder;

        let rgba = image::RgbaImage::from_pixel(width, height, image::Rgba([64, 80, 96, 255]));
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(
                rgba.as_raw(),
                width,
                height,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    #[test]
    fn transform_result_content_resizes_mcp_images_like_official() {
        let transformed = transform_result_content(
            &serde_json::json!({
                "type": "image",
                "data": test_png_base64(2500, 500),
                "mimeType": "image/png"
            }),
            "docs",
        )
        .expect("image transform");

        assert_eq!(transformed.len(), 1);
        assert_eq!(transformed[0]["type"], Value::String("image".to_string()));
        assert_eq!(
            transformed[0]["source"]["media_type"],
            Value::String("image/png".to_string())
        );
        let data = transformed[0]["source"]["data"].as_str().unwrap();
        let bytes = decode_mcp_base64(data).expect("resized image base64");
        let image = image::load_from_memory(&bytes).expect("resized image decodes");
        assert_eq!(image.dimensions(), (2000, 400));
    }

    #[tokio::test]
    async fn truncate_mcp_content_compresses_image_blocks_to_remaining_budget_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _max = EnvVarGuard::set("MAX_MCP_OUTPUT_TOKENS", "100");
        let content = serde_json::json!([
            {
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": "image/png",
                    "data": test_png_base64(1, 1)
                }
            }
        ]);

        let truncated = crate::utils::mcp_validation::truncate_mcp_content(&content).await;
        let blocks = truncated.as_array().expect("truncated content array");

        assert_eq!(blocks[0]["type"], Value::String("image".to_string()));
        assert_eq!(
            blocks[0]["source"]["media_type"],
            Value::String("image/png".to_string())
        );
        assert!(blocks[0]["source"]["data"].as_str().unwrap().len() <= 400);
        assert!(
            blocks
                .last()
                .and_then(|block| block.get("text"))
                .and_then(Value::as_str)
                .unwrap()
                .contains("[OUTPUT TRUNCATED - exceeded 100 token limit]")
        );
    }

    #[test]
    fn mcp_prompt_command_projection_matches_official_command_shape() {
        let arg_names = vec!["channel".to_string(), "topic".to_string()];
        assert_eq!(
            mcp_prompt_command_name("My Server", "daily-report"),
            "mcp__My_Server__daily-report"
        );
        assert_eq!(
            mcp_prompt_user_facing_name("My Server", "daily-report"),
            "My Server:daily-report (MCP)"
        );
        assert_eq!(
            mcp_prompt_arguments_from_args(&arg_names, "eng roadmap")
                .into_iter()
                .collect::<Vec<_>>(),
            vec![
                ("channel".to_string(), Value::String("eng".to_string())),
                ("topic".to_string(), Value::String("roadmap".to_string()))
            ]
        );
        // `zipObject(argNames, args.split(' '))`: a name without a word gets
        // `undefined`, which the request's JSON leaves out. `''.split(' ')`
        // is `['']`, so the first name still gets an empty word.
        assert_eq!(
            mcp_prompt_arguments_from_args(&arg_names, "")
                .into_iter()
                .collect::<Vec<_>>(),
            vec![("channel".to_string(), Value::String(String::new()))]
        );
        assert_eq!(
            mcp_prompt_arguments_from_args(&arg_names, "eng")
                .into_iter()
                .collect::<Vec<_>>(),
            vec![("channel".to_string(), Value::String("eng".to_string()))]
        );
    }

    #[test]
    fn connection_update_writes_flat_mcp_commands_for_connected_clients() {
        let state = state_with_clients(vec![
            connected_attempt(
                "docs",
                Vec::new(),
                vec![mcp_command_for_test(
                    "docs",
                    "summarize",
                    Some("Summarize docs"),
                    &["path"],
                )],
            ),
            McpConnectionDiscovery::pending(
                "pending",
                &ScopedMcpServerConfig::stdio_for_test("pending"),
            ),
        ]);

        assert_eq!(state.commands.len(), 1);
        assert_eq!(state.commands[0].name, "mcp__docs__summarize");
        assert_eq!(state.commands[0].description, "Summarize docs");
        assert!(state.commands[0].has_user_specified_description);
        assert_eq!(
            state.commands[0].user_facing_name.as_deref(),
            Some("docs:summarize (MCP)")
        );
        assert_eq!(state.commands[0].arg_names, vec!["path"]);
        assert_eq!(
            state.commands[0].source,
            crate::commands::CommandSource::Mcp
        );
        let command =
            crate::utils::process_user_input::process_slash_command::find_awaited_prompt_command(
                "mcp__docs__summarize",
                &state.commands,
            )
            .expect("the prompt is found");
        // CC `findCommand` also matches `getCommandName`, the user-facing
        // `server:prompt (MCP)`.
        assert_eq!(
            crate::utils::process_user_input::process_slash_command::find_awaited_prompt_command(
                "docs:summarize (MCP)",
                &state.commands
            ),
            Some(command)
        );
        let binding = command
            .mcp_prompt
            .clone()
            .expect("the prompt carries its client");
        assert_eq!(binding.connection.name, "docs");
        assert_eq!(binding.prompt_name, "summarize");
        assert_eq!(command.arg_names, vec!["path"]);
        assert_eq!(
            crate::commands::get_command_name(command),
            "docs:summarize (MCP)"
        );

        // A reconnecting server keeps its commands (CC's flush only replaces
        // a dimension the update supplies), and the command still carries the
        // client it was fetched from, though the server's record is now
        // pending.
        let mut state = state;
        crate::services::mcp::use_manage_mcp_connections::apply_mcp_client_update(
            &mut state,
            McpConnectionDiscovery::pending("docs", &ScopedMcpServerConfig::stdio_for_test("docs"))
                .server,
        );
        assert_eq!(state.commands.len(), 1);
        assert_eq!(
            state
                .clients
                .iter()
                .find(|server| server.name() == "docs")
                .map(McpServerConnection::connection_type),
            Some(McpServerConnectionType::Pending)
        );
        let command =
            crate::utils::process_user_input::process_slash_command::find_awaited_prompt_command(
                "mcp__docs__summarize",
                &state.commands,
            )
            .expect("the prompt is still found while the server reconnects");
        assert_eq!(command.mcp_prompt.as_ref(), Some(&binding));
    }

    #[test]
    fn prompt_commands_resolve_through_their_binding_not_their_name() {
        // CC's prompt command closes over its client and `prompt.name`, so
        // nothing is parsed back out of `mcp__<server>__<prompt>`: a server
        // name containing `__` or one that normalization rewrites still
        // resolves to its own server and prompt.
        let state = state_with_clients(vec![
            connected_attempt(
                "a__b",
                Vec::new(),
                vec![mcp_command_for_test("a__b", "x__y", None, &[])],
            ),
            connected_attempt(
                "My Server",
                Vec::new(),
                vec![mcp_command_for_test("My Server", "report", None, &[])],
            ),
        ]);

        let binding =
            crate::utils::process_user_input::process_slash_command::find_awaited_prompt_command(
                "mcp__a__b__x__y",
                &state.commands,
            )
            .and_then(|command| command.mcp_prompt.as_ref())
            .expect("server a__b's prompt is found");
        assert_eq!(binding.connection.name, "a__b");
        assert_eq!(binding.prompt_name, "x__y");
        let binding =
            crate::utils::process_user_input::process_slash_command::find_awaited_prompt_command(
                "mcp__My_Server__report",
                &state.commands,
            )
            .and_then(|command| command.mcp_prompt.as_ref())
            .expect("the normalized server's prompt is found");
        assert_eq!(binding.connection.name, "My Server");
        assert_eq!(binding.prompt_name, "report");
    }

    /// The bindings are the closed-over objects: equal only when they are
    /// the same capture, as JS compares objects by reference.
    #[test]
    fn mcp_bindings_compare_by_identity() {
        let first = connected_record_for_test("docs");
        let same_contents = std::sync::Arc::new((*first).clone());
        assert_eq!(*first, *same_contents, "the records themselves are equal");

        let tool = |client: &std::sync::Arc<ConnectedMcpServer>| {
            mcp_tool_from_server_tool(
                client,
                false,
                serde_json::from_value(serde_json::json!({
                    "name": "search",
                    "inputSchema": {"type": "object"}
                }))
                .unwrap(),
            )
        };
        assert_eq!(tool(&first).mcp_connection, tool(&first).mcp_connection);
        assert_ne!(
            tool(&first).mcp_connection,
            tool(&same_contents).mcp_connection
        );

        let command =
            |client| crate::commands::Command::from_mcp_prompt(client, "p", None, Vec::new());
        assert_eq!(command(&first).mcp_prompt, command(&first).mcp_prompt);
        assert_ne!(
            command(&first).mcp_prompt,
            command(&same_contents).mcp_prompt
        );
    }

    #[test]
    fn runtime_mcp_state_projects_model_tools_and_resolves_raw_invocation() {
        let state = state_with_clients(vec![
            connected_attempt(
                "GitHub Server",
                vec![mcp_tool_for_test(
                    "GitHub Server",
                    serde_json::json!({
                        "name": "Create Issue",
                        "description": "Create a GitHub issue",
                        "inputSchema": {"type": "object"},
                        "annotations": {"title": "Create Issue", "openWorldHint": true}
                    }),
                )],
                Vec::new(),
            ),
            McpConnectionDiscovery::pending(
                "pending",
                &ScopedMcpServerConfig::stdio_for_test("pending"),
            ),
        ]);

        let tools = &state.tools;
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "mcp__GitHub_Server__Create_Issue");
        assert!(tools[0].is_mcp);
        assert_eq!(tools[0].description, "Create a GitHub issue");
        assert!(has_pending_mcp_servers(&state));
        assert_eq!(
            mcp_tool_call_target("mcp__GitHub_Server__Create_Issue", &state),
            Some(("GitHub Server".to_string(), "Create Issue".to_string()))
        );
    }

    #[tokio::test]
    async fn setup_sdk_mcp_clients_emits_control_messages_and_reports_failures() {
        let mut configs = indexmap::IndexMap::new();
        configs.insert(
            "sdk-server".to_string(),
            ScopedMcpServerConfig {
                name: Some("sdk-server".to_string()),
                scope: crate::services::mcp::types::ConfigScope::User,
                transport: Transport::Sdk,
                command: None,
                args: Vec::new(),
                env: None,
                url: None,
                headers: None,
                headers_helper: None,
                oauth: None,
                ide_running_in_windows: None,
                ide_name: None,
                auth_token: None,
                id: None,
                plugin_source: None,
            },
        );
        let seen_servers = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_for_callback = std::sync::Arc::clone(&seen_servers);
        let callback: crate::services::mcp::sdk_control_transport::SendMcpMessageCallback =
            std::sync::Arc::new(move |server_name, message| {
                let seen_for_callback = std::sync::Arc::clone(&seen_for_callback);
                Box::pin(async move {
                    seen_for_callback.lock().unwrap().push(server_name);
                    let id = message.get("id").cloned().unwrap_or(Value::Null);
                    Ok(serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32603, "message": "sdk failed" }
                    }))
                })
            });

        let setup = setup_sdk_mcp_clients(&configs, callback).await;

        assert_eq!(setup.clients.len(), 1);
        assert_eq!(setup.clients[0].name(), "sdk-server");
        assert_eq!(
            setup.clients[0].connection_type(),
            McpServerConnectionType::Failed
        );
        // CC `client.ts:3328-3333`: the failed SDK record is `{ type:
        // 'failed', name, config }` — the error is only logged, never stored.
        assert!(matches!(
            &setup.clients[0],
            McpServerConnection::Failed(failed) if failed.error.is_none()
        ));
        assert_eq!(
            setup.clients[0].config().scope,
            crate::services::mcp::types::ConfigScope::User
        );
        assert!(setup.tools.is_empty());
        assert_eq!(seen_servers.lock().unwrap().as_slice(), &["sdk-server"]);
    }

    #[tokio::test]
    async fn setup_sdk_mcp_clients_connects_via_control_transport_and_fetches_tools() {
        let mut configs = indexmap::IndexMap::new();
        configs.insert(
            "sdk-connected".to_string(),
            ScopedMcpServerConfig {
                name: Some("sdk-connected".to_string()),
                scope: crate::services::mcp::types::ConfigScope::User,
                transport: Transport::Sdk,
                command: None,
                args: Vec::new(),
                env: None,
                url: None,
                headers: None,
                headers_helper: None,
                oauth: None,
                ide_running_in_windows: None,
                ide_name: None,
                auth_token: None,
                id: None,
                plugin_source: None,
            },
        );
        let methods = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let methods_for_callback = std::sync::Arc::clone(&methods);
        let callback: crate::services::mcp::sdk_control_transport::SendMcpMessageCallback =
            std::sync::Arc::new(move |server_name, message| {
                let methods_for_callback = std::sync::Arc::clone(&methods_for_callback);
                Box::pin(async move {
                    assert_eq!(server_name, "sdk-connected");
                    let method = message
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    methods_for_callback.lock().unwrap().push(method.clone());
                    let id = message.get("id").cloned().unwrap_or(Value::Null);
                    match method.as_str() {
                        "initialize" => Ok(serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-11-25",
                                "capabilities": { "tools": {}, "resources": {}, "prompts": {} },
                                "serverInfo": { "name": "sdk-connected", "version": "1.2.3" },
                                "instructions": "Use the echo tool."
                            }
                        })),
                        "tools/list" => Ok(serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [{
                                    "name": "echo",
                                    "description": "Echo input",
                                    "inputSchema": {
                                        "type": "object",
                                        "properties": {
                                            "text": { "type": "string" }
                                        }
                                    }
                                }]
                            }
                        })),
                        _ if id.is_null() => Ok(serde_json::json!({
                            "jsonrpc": "2.0",
                            "method": "notifications/ack"
                        })),
                        _ => Ok(serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32601, "message": "unknown method" }
                        })),
                    }
                })
            });

        let setup = setup_sdk_mcp_clients(&configs, callback.clone()).await;

        assert_eq!(setup.clients.len(), 1);
        let client = &setup.clients[0];
        assert_eq!(client.name(), "sdk-connected");
        assert_eq!(client.connection_type(), McpServerConnectionType::Connected);
        let connected = client.as_connected().expect("a connected SDK client");
        // CC's SDK record (`client.ts:3301-3310`) sets neither `serverInfo`
        // nor `instructions`, though the server sent both during `initialize`.
        assert_eq!(connected.server_info, None);
        assert_eq!(connected.instructions, None);
        assert_eq!(
            client.config().scope,
            crate::services::mcp::types::ConfigScope::Dynamic
        );
        // CC `ensureConnectedClient` returns an SDK client as it is
        // (`client.ts:1692-1694`).
        assert_eq!(
            Some(
                ensure_connected_client(connected)
                    .await
                    .expect("an SDK client")
                    .client
                    .connection_id()
            ),
            connection_id(client)
        );
        assert_eq!(setup.tools.len(), 1);
        assert_eq!(setup.tools[0].name, "mcp__sdk-connected__echo");
        let methods = methods.lock().unwrap().clone();
        assert!(methods.contains(&"initialize".to_string()));
        assert!(methods.contains(&"tools/list".to_string()));
        // CC setupSdkMcpClients only discovers tools, even if resources exist.
        assert!(connected.capabilities.resources.is_some());
        assert!(
            !methods
                .iter()
                .any(|method| method == "prompts/list" || method == "resources/list")
        );
        // CC keeps every client it makes: setting the server up again makes
        // another beside it.
        let replacement = setup_sdk_mcp_clients(&configs, callback.clone()).await;
        let replacement_client = &replacement.clients[0]
            .as_connected()
            .expect("the replacement SDK client is connected")
            .client;
        assert_ne!(&connected.client, replacement_client);
        // `clearServerCache` never reaches an SDK server's `cleanup()`: CC's
        // `connectToServer` rejects SDK configs (`client.ts:866-867`).
        clear_server_cache("sdk-connected", Some(replacement.clients[0].config())).await;
        clear_server_cache("sdk-connected", None).await;
        assert!(!connected.client.is_closed());
        assert!(!replacement_client.is_closed());
        cleanup_connection(&connected.client);
        cleanup_connection(replacement_client);
        assert!(connected.client.is_closed());
        assert!(replacement_client.is_closed());
    }

    #[test]
    fn url_elicitation_required_error_parsing_matches_official_validation() {
        let error = anyhow::Error::new(rmcp::ErrorData::new(
            runtime::URL_ELICITATION_REQUIRED,
            "open url",
            Some(serde_json::json!({
                "elicitations": [
                    {
                        "mode": "url",
                        "url": "https://example.com/auth",
                        "elicitationId": "elicit-1",
                        "message": "Authorize"
                    },
                    { "mode": "url", "url": 42, "elicitationId": "bad", "message": "bad" },
                    { "mode": "form", "message": "ignored" }
                ]
            })),
        ));

        assert!(runtime::is_url_elicitation_required_error(&error));
        let elicitations = runtime::url_elicitations_from_error(&error);
        assert_eq!(elicitations.len(), 1);
        match &elicitations[0] {
            ElicitationRequestParams::Url {
                message,
                url,
                elicitation_id,
            } => {
                assert_eq!(message, "Authorize");
                assert_eq!(url, "https://example.com/auth");
                assert_eq!(elicitation_id.as_deref(), Some("elicit-1"));
            }
            ElicitationRequestParams::Form { .. } => panic!("expected URL elicitation"),
        }
    }

    /// The text a call whose URL elicitation was not accepted answers with.
    fn refused_text(result: &McpToolCallResult) -> &str {
        result
            .content
            .as_ref()
            .and_then(Value::as_str)
            .expect("a string content")
    }

    /// Maps to: CC `callMCPToolWithUrlElicitationRetry` client.ts:2944-2947 —
    /// with a handleElicitation leg (print/SDK mode) the resolution delegates
    /// to it instead of queuing an ElicitationRequestEvent for the dialog.
    #[test]
    fn url_elicitation_prefers_the_sdk_handler_over_the_queue() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        // Elicitation notification hooks are detached onto it.
        crate::utils::process_runtime::initialize_test_process_runtime();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let elicitation = |id: &str| ElicitationRequestParams::Url {
                    message: "Authorize".to_string(),
                    url: "https://example.com/auth".to_string(),
                    elicitation_id: Some(id.to_string()),
                };

                let store = crate::state::store::AppStore::new(
                    crate::state::app_state_store::AppState::default(),
                    None,
                );
                let signal = crate::tool::AbortController::default();
                // Accepting handler: retry proceeds (None) without any queued
                // dialog event. It gets the tool call's signal (`:2947`).
                let received = std::sync::Arc::new(std::sync::Mutex::new(None));
                let accept_handler = crate::tool::HandleElicitationCallback::new({
                    let received = std::sync::Arc::clone(&received);
                    move |_, _, handler_signal| {
                        *received.lock().unwrap() = Some(handler_signal);
                        Box::pin(async { ElicitationResult::new(ElicitationAction::Accept) })
                    }
                });
                let result = runtime::process_url_elicitation_required(
                    "sdk-elicit-server",
                    "login",
                    vec![elicitation("sdk-accept")],
                    &signal,
                    &crate::tool::AppStoreRef::new(store.clone()),
                    accept_handler,
                )
                .await;
                assert!(result.is_none(), "accept lets the retry proceed");
                assert!(
                    store.get().elicitation.queue.is_empty(),
                    "the SDK handler bypasses the dialog queue"
                );
                assert!(
                    received
                        .lock()
                        .unwrap()
                        .as_ref()
                        .is_some_and(|handler_signal| handler_signal.same_identity(&signal)),
                    "the handler gets the tool call's signal"
                );

                // Declining handler: the tool result carries CC's copy.
                let decline_handler = crate::tool::HandleElicitationCallback::new(|_, _, _| {
                    Box::pin(async { ElicitationResult::new(ElicitationAction::Decline) })
                });
                let result = runtime::process_url_elicitation_required(
                    "sdk-elicit-server",
                    "login",
                    vec![elicitation("sdk-decline")],
                    &signal,
                    &crate::tool::AppStoreRef::new(store.clone()),
                    decline_handler,
                )
                .await
                .expect("decline resolves the tool call");
                let text = refused_text(&result);
                assert!(
                    text.contains("URL elicitation was declined by the user"),
                    "official decline copy, got: {text}"
                );
            });
    }

    #[test]
    fn url_elicitation_required_retry_queue_accept_and_decline_paths() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        // Elicitation notification hooks are detached onto it.
        crate::utils::process_runtime::initialize_test_process_runtime();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                // The tool call's context: `client.ts:1869-1870`.
                let store = crate::state::store::AppStore::new(
                    crate::state::app_state_store::AppState::default(),
                    None,
                );
                let signal = crate::tool::AbortController::default();
                let call = |server: &'static str, request: ElicitationRequestParams| {
                    let (signal, store) =
                        (signal.clone(), crate::tool::AppStoreRef::new(store.clone()));
                    tokio::spawn(async move {
                        runtime::process_url_elicitation_required(
                            server,
                            "login",
                            vec![request],
                            &signal,
                            &store,
                            crate::tool::HandleElicitationCallback::default(),
                        )
                        .await
                    })
                };

                const SERVER_ACCEPT: &str = "docs-url-elicit-accept";
                let accept = ElicitationRequestParams::Url {
                    message: "Authorize".to_string(),
                    url: "https://example.com/auth".to_string(),
                    elicitation_id: Some("elicit-accept".to_string()),
                };
                let accept_handle = call(SERVER_ACCEPT, accept);
                until_state(&store, "the accept request's queued event", |state| {
                    state.elicitation.queue.len() == 1
                })
                .await;
                let event = store.get().elicitation.queue[0].clone();
                assert_eq!(event.server_name, SERVER_ACCEPT);
                assert_eq!(event.request_id, "error-elicit-elicit-accept");
                assert!(event.waiting_state.is_some());
                assert!(event.signal.same_identity(&signal), "the tool call's signal");
                // `:2984-2991`: "Retry now" accepts.
                (event.respond)(ElicitationResult::new(ElicitationAction::Accept));
                (event
                    .on_waiting_dismiss
                    .as_ref()
                    .expect("the retry's onWaitingDismiss"))(
                    ElicitationWaitingDismissAction::Retry,
                );
                assert!(accept_handle.await.unwrap().is_none());

                // `:2977-2979`: phase 1's accept does not resolve the retry,
                // so the waiting phase's cancel is what the call returns;
                // `:2988-2990` dismissing it cancels too.
                for (server, action) in [
                    (
                        "docs-url-elicit-wait-cancel",
                        ElicitationWaitingDismissAction::Cancel,
                    ),
                    (
                        "docs-url-elicit-wait-dismiss",
                        ElicitationWaitingDismissAction::Dismiss,
                    ),
                ] {
                    let request = ElicitationRequestParams::Url {
                        message: "Authorize".to_string(),
                        url: "https://example.com/auth".to_string(),
                        elicitation_id: Some(server.to_string()),
                    };
                    store.replace_with(|app| app.elicitation = Default::default());
                    let handle = call(server, request);
                    until_state(&store, "the waiting request's queued event", |state| {
                        state.elicitation.queue.len() == 1
                    })
                    .await;
                    let event = store.get().elicitation.queue[0].clone();
                    (event.respond)(ElicitationResult::new(ElicitationAction::Accept));
                    (event
                        .on_waiting_dismiss
                        .as_ref()
                        .expect("the retry's onWaitingDismiss"))(action);
                    let result = handle.await.unwrap().expect("a cancel resolves the call");
                    assert!(
                        refused_text(&result).contains("was canceled by the user"),
                        "{action:?}: {result:?}"
                    );
                }
                store.replace_with(|app| app.elicitation = Default::default());

                // `:2977-2983`: a decline in phase 1 resolves the retry.
                const SERVER_DECLINE: &str = "docs-url-elicit-decline";
                let decline = ElicitationRequestParams::Url {
                    message: "Authorize".to_string(),
                    url: "https://example.com/auth".to_string(),
                    elicitation_id: Some("elicit-decline".to_string()),
                };
                let decline_handle = call(SERVER_DECLINE, decline);
                until_state(&store, "the decline request's queued event", |state| {
                    state.elicitation.queue.len() == 1
                })
                .await;
                let event = store.get().elicitation.queue[0].clone();
                (event.respond)(ElicitationResult::new(ElicitationAction::Decline));
                let result = decline_handle.await.unwrap().expect("decline result");
                assert_eq!(
                    refused_text(&result),
                    "URL elicitation was declined by the user. The tool \"login\" could not complete because it requires the user to open a URL."
                );
            });
    }

    /// CC `client.ts:2924-2928`, `:3000-3006`: the retry's Elicitation and
    /// ElicitationResult hooks run under the tool call's signal. With it
    /// live both run; with it aborted neither does.
    #[cfg(unix)]
    #[test]
    fn url_elicitation_hooks_run_under_the_tool_calls_signal() {
        use crate::services::mcp::elicitation_handler::test_support::{
            marker_hooks, with_elicitation_hooks,
        };
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "cometix-url-elicitation-hooks-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (elicitation, result) = marker_hooks(&dir);
        let ran = |dir: &std::path::Path| {
            (
                dir.join("elicitation-ran").exists(),
                dir.join("result-ran").exists(),
            )
        };
        with_elicitation_hooks(&elicitation, &result, || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let retry = |signal: crate::tool::AbortController| {
                runtime.block_on(async move {
                    let store = crate::state::store::AppStore::new(
                        crate::state::app_state_store::AppState::default(),
                        None,
                    );
                    runtime::process_url_elicitation_required(
                        "docs",
                        "login",
                        vec![ElicitationRequestParams::Url {
                            message: "Authorize".to_string(),
                            url: "https://example.com/auth".to_string(),
                            elicitation_id: Some("e1".to_string()),
                        }],
                        &signal,
                        &crate::tool::AppStoreRef::new(store),
                        // The user answers at once, so nothing is queued.
                        crate::tool::HandleElicitationCallback::new(|_, _, _| {
                            Box::pin(async { ElicitationResult::new(ElicitationAction::Accept) })
                        }),
                    )
                    .await
                })
            };

            retry(crate::tool::AbortController::default());
            assert_eq!(ran(&dir), (true, true), "the hooks run under a live signal");
            std::fs::remove_file(dir.join("elicitation-ran")).unwrap();
            std::fs::remove_file(dir.join("result-ran")).unwrap();

            let aborted = crate::tool::AbortController::default();
            aborted.abort();
            retry(aborted);
            assert_eq!(ran(&dir), (false, false), "an aborted signal runs no hook");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CC `client.ts:2955-2962`: a tool call whose signal has already aborted
    /// cancels without queuing; one aborted while queued cancels and leaves
    /// its queue item, carrying the aborted signal, for the dialog to cancel
    /// out (`ElicitationDialog.tsx:1323-1337`).
    #[test]
    fn url_elicitation_follows_the_tool_calls_signal() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_runtime::initialize_test_process_runtime();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let store = crate::state::store::AppStore::new(
                    crate::state::app_state_store::AppState::default(),
                    None,
                );
                let request = |id: &str| ElicitationRequestParams::Url {
                    message: "Authorize".to_string(),
                    url: "https://example.com/auth".to_string(),
                    elicitation_id: Some(id.to_string()),
                };
                let canceled = |result: Option<McpToolCallResult>| {
                    refused_text(&result.expect("a cancel resolves the tool call")).to_string()
                };

                let aborted = crate::tool::AbortController::default();
                aborted.abort();
                let result = runtime::process_url_elicitation_required(
                    "docs",
                    "login",
                    vec![request("already-aborted")],
                    &aborted,
                    &crate::tool::AppStoreRef::new(store.clone()),
                    crate::tool::HandleElicitationCallback::default(),
                )
                .await;
                assert!(canceled(result).contains("was canceled by the user"));
                assert!(store.get().elicitation.queue.is_empty(), "nothing queued");

                let signal = crate::tool::AbortController::default();
                let call = tokio::spawn({
                    let (signal, store) =
                        (signal.clone(), crate::tool::AppStoreRef::new(store.clone()));
                    async move {
                        runtime::process_url_elicitation_required(
                            "docs",
                            "login",
                            vec![request("aborted-while-queued")],
                            &signal,
                            &store,
                            crate::tool::HandleElicitationCallback::default(),
                        )
                        .await
                    }
                });
                until_state(&store, "the queued request", |state| {
                    state.elicitation.queue.len() == 1
                })
                .await;
                signal.abort();
                assert!(canceled(call.await.unwrap()).contains("was canceled by the user"));
                let queue = store.get().elicitation.queue.clone();
                assert_eq!(queue.len(), 1, "the dialog, not the call, takes it out");
                assert!(queue[0].signal.is_aborted());
            });
    }

    #[test]
    fn stdio_url_elicitation_required_retries_after_user_accepts() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        // Elicitation notification hooks are detached onto it.
        crate::utils::process_runtime::initialize_test_process_runtime();
        let script_path = std::env::temp_dir().join(format!(
            "cometix-mcp-url-elicit-{}.mjs",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(
            &script_path,
            r#"
import readline from 'node:readline'
const rl = readline.createInterface({ input: process.stdin })
let callCount = 0
function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n')
}
rl.on('line', line => {
  let message
  try { message = JSON.parse(line) } catch { return }
  if (message.id === undefined) return
  if (message.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        protocolVersion: '2025-11-25',
        capabilities: { tools: {} },
        serverInfo: { name: 'url-elicit-fixture', version: '1.0.0' }
      }
    })
  } else if (message.method === 'tools/list') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        tools: [{
          name: 'login',
          description: 'Login after opening a URL',
          inputSchema: { type: 'object', properties: {}, additionalProperties: false }
        }]
      }
    })
  } else if (message.method === 'tools/call') {
    callCount += 1
    if (callCount === 1) {
      send({
        jsonrpc: '2.0',
        id: message.id,
        error: {
          code: -32042,
          message: 'URL elicitation required: Unauthorized',
          data: {
            elicitations: [{
              mode: 'url',
              url: 'https://example.com/auth?state=401',
              elicitationId: 'fixture-elicit',
              message: 'Authorize this MCP tool'
            }]
          }
        }
      })
    } else {
      send({
        jsonrpc: '2.0',
        id: message.id,
        result: { content: [{ type: 'text', text: 'retried after url' }] }
      })
    }
  } else {
    send({ jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'method not found' } })
  }
})
"#,
        )
        .expect("write MCP fixture");

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                runtime::clear_mcp_auth_cache();
                const SERVER: &str = "url-elicit-stdio-fixture";
                let config = ScopedMcpServerConfig {
                    name: None,
                    scope: crate::services::mcp::types::ConfigScope::User,
                    transport: Transport::Stdio,
                    command: Some("node".to_string()),
                    args: vec![script_path.to_string_lossy().to_string()],
                    env: None,
                    url: None,
                    headers: None,
                    headers_helper: None,
                    oauth: None,
                    ide_running_in_windows: None,
                    ide_name: None,
                    auth_token: None,
                    id: None,
                    plugin_source: None,
                };
                let discovery = runtime::reconnect_mcp_server_impl(SERVER, &config).await;
                assert_eq!(
                    discovery.server.connection_type(),
                    McpServerConnectionType::Connected
                );
                assert_eq!(tool_names(&discovery.tools), vec!["login"]);

                let client = discovery
                    .server
                    .as_connected()
                    .expect("a connected record")
                    .client
                    .clone();
                let store = crate::state::store::AppStore::new(
                    crate::state::app_state_store::AppState::default(),
                    None,
                );
                let call = tokio::spawn({
                    let store = crate::tool::AppStoreRef::new(store.clone());
                    async move {
                        runtime::call_mcp_tool_with_elicitation(
                            &client,
                            "login",
                            Map::new(),
                            None,
                            &crate::tool::AbortController::default(),
                            &store,
                            None,
                            crate::tool::HandleElicitationCallback::default(),
                        )
                        .await
                    }
                });
                until_state(&store, "the queued elicitation event", |state| {
                    !state.elicitation.queue.is_empty()
                })
                .await;
                // Exactly one request: a duplicate must fail here.
                let queue = store.get().elicitation.queue.clone();
                let [event] = queue.as_slice() else {
                    panic!("expected exactly one elicitation request, got {queue:?}");
                };
                assert_eq!(event.server_name, SERVER);
                assert_eq!(event.request_id, "error-elicit-fixture-elicit");
                assert!(event.waiting_state.is_some());

                // The dialog's two phases, as the REPL drives them: accept
                // (`respond`, which does not resolve the retry), then "Retry
                // now" (`onWaitingDismiss('retry')`).
                (event.respond)(ElicitationResult::new(ElicitationAction::Accept));
                (event
                    .on_waiting_dismiss
                    .as_ref()
                    .expect("the retry's onWaitingDismiss"))(
                    ElicitationWaitingDismissAction::Retry,
                );
                // CC judges auth by the error's code 401 or `UnauthorizedError`
                // (`client.ts:3195-3198`); the elicitation's "401" and
                // "Unauthorized" text is no auth failure, which would have
                // thrown `McpAuthError` instead of reaching the retry.
                let content = call
                    .await
                    .unwrap()
                    .expect("tool call should retry")
                    .content
                    .expect("nothing aborted the call");
                assert_eq!(content[0]["text"].as_str(), Some("retried after url"));
                runtime::clear_server_cache(SERVER, None).await;
            });
        let _ = std::fs::remove_file(script_path);
    }

    /// A turn-scoped runtime driving the test, with the process runtime the
    /// memoized connections and fetches run on published.
    fn block_on_with_process_runtime(test: impl std::future::Future<Output = ()>) {
        crate::utils::process_runtime::initialize_test_process_runtime();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(test);
    }

    /// The server's own names of fetched MCP tools (`mcpInfo.toolName`).
    fn tool_names(tools: &[crate::types::tools::Tool]) -> Vec<&str> {
        tools
            .iter()
            .map(|tool| {
                tool.mcp_info
                    .as_ref()
                    .map_or(tool.name.as_str(), |info| info.tool_name.as_str())
            })
            .collect()
    }

    /// CC `connectToServer` is memoized by `getServerCacheKey(name,
    /// serverRef)`: concurrent and later calls for the same name and config
    /// share one connection, which carries no tools — callers fetch those —
    /// and `clearServerCache` makes the next call connect again.
    #[test]
    fn connect_to_server_is_memoized_by_name_and_config() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = counting_fixture::CountingFixture::new();
        block_on_with_process_runtime(async {
            const SERVER: &str = "memo-stdio-fixture";
            let config = fixture.config(&[]);
            let (first, second) = tokio::join!(
                runtime::connect_to_server(SERVER, &config),
                runtime::connect_to_server(SERVER, &config)
            );
            assert_eq!(
                first.connection_type(),
                McpServerConnectionType::Connected,
                "{first:?}"
            );
            assert_eq!(connection_id(&first), connection_id(&second));
            let third = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(connection_id(&third), connection_id(&first));
            let first_client = &first.as_connected().expect("connected").client;
            assert!(!first_client.is_closed());
            assert_eq!(fixture.count("initialize"), 1);
            assert_eq!(fixture.count("tools/list"), 0);

            runtime::clear_server_cache(SERVER, Some(&config)).await;
            assert!(first_client.is_closed());
            assert!(memoized_connection_ids(SERVER).is_empty());
            let fresh = runtime::connect_to_server(SERVER, &config).await;
            assert_ne!(connection_id(&fresh), connection_id(&first));
            assert_eq!(fixture.count("initialize"), 2);

            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// CC `client.ts:1159-1171`: `rawInstructions.length` counts UTF-16 code
    /// units, and longer instructions are cut at 2048 of them and marked.
    #[test]
    fn server_instructions_are_cut_at_2048_utf16_code_units() {
        let short = "x".repeat(MAX_MCP_DESCRIPTION_LENGTH);
        assert_eq!(runtime::truncate_mcp_instructions(&short), short);

        let long = "x".repeat(3000);
        assert_eq!(
            runtime::truncate_mcp_instructions(&long),
            format!("{}… [truncated]", "x".repeat(MAX_MCP_DESCRIPTION_LENGTH))
        );

        // 1500 characters but 3000 code units: over the limit as CC counts.
        let astral = "😀".repeat(1500);
        assert_eq!(
            runtime::truncate_mcp_instructions(&astral),
            format!("{}… [truncated]", "😀".repeat(1024))
        );
    }

    /// CC's `Client.connect` sends `initialize` at the SDK's
    /// `LATEST_PROTOCOL_VERSION`, 2025-11-25. rmcp's own default is the
    /// 2026-07-28 draft, which has no `initialize` handshake.
    #[test]
    fn initialize_requests_the_sdk_latest_protocol_version() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = counting_fixture::CountingFixture::new();
        block_on_with_process_runtime(async {
            const SERVER: &str = "protocol-version-fixture";
            let config = fixture.config(&[]);
            let connected = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(
                connected.connection_type(),
                McpServerConnectionType::Connected,
                "{connected:?}"
            );
            assert_eq!(fixture.count("protocolVersion 2025-11-25"), 1);

            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// CC's SDK keeps no response cache: the second `resources/read` goes to
    /// the server although the first answer carried a one-minute `ttlMs`, and
    /// its error reaches the caller instead of the earlier contents.
    #[test]
    fn resource_reads_go_to_the_server_every_time() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = counting_fixture::CountingFixture::new();
        block_on_with_process_runtime(async {
            const SERVER: &str = "resource-cache-fixture";
            let config = fixture.config(&["resources"]);
            let connected = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(
                connected.connection_type(),
                McpServerConnectionType::Connected,
                "{connected:?}"
            );

            let client = &connected.as_connected().expect("connected").client;
            let first = runtime::read_mcp_resource(client, "memo://doc")
                .await
                .expect("first read");
            assert_eq!(first["contents"][0]["text"], "fresh");
            let second = runtime::read_mcp_resource(client, "memo://doc").await;
            assert!(
                second
                    .as_ref()
                    .is_err_and(|error| error.to_string().contains("read failed")),
                "{second:?}"
            );
            assert_eq!(fixture.count("resources/read"), 2);

            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// `notifications/elicitation/complete` reaches the completion handler
    /// `onConnectionAttempt` registers (`elicitationHandler.ts:175-207`),
    /// although rmcp no longer types it: the queued request it names is
    /// marked complete.
    #[test]
    fn elicitation_complete_notification_reaches_the_completion_handler() {
        use crate::services::mcp::elicitation_handler::{
            ElicitationRequestEvent, ElicitationRequestParams,
        };
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = counting_fixture::CountingFixture::new();
        block_on_with_process_runtime(async {
            const SERVER: &str = "elicitation-complete-fixture";
            let config = fixture.config(&[]);
            let connected = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(
                connected.connection_type(),
                McpServerConnectionType::Connected,
                "{connected:?}"
            );
            let store = crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            );
            let event = ElicitationRequestEvent::new(
                SERVER,
                "1",
                ElicitationRequestParams::Url {
                    message: "Authorize".to_string(),
                    url: "https://example.com/auth".to_string(),
                    elicitation_id: Some("elicit-1".to_string()),
                },
                crate::tool::AbortController::default(),
                std::sync::Arc::new(|_| {}),
            );
            store.replace_with(move |app| {
                app.elicitation =
                    std::sync::Arc::new(crate::state::app_state_store::ElicitationState {
                        queue: vec![event],
                    });
            });
            crate::services::mcp::use_manage_mcp_connections::on_connection_attempt(
                McpConnectionDiscovery::from(connected.clone()),
                &crate::services::mcp::use_manage_mcp_connections::McpPendingUpdates::new(
                    store.clone(),
                ),
            );

            // The fixture answers a `complete` call with the notification.
            let client = &connected.as_connected().expect("a connected record").client;
            call_mcp_tool_unaborted(client, "complete", Map::new())
                .await
                .expect("tool call");
            until_state(&store, "the queued elicitation to complete", |state| {
                state
                    .elicitation
                    .queue
                    .first()
                    .is_some_and(|event| event.completed)
            })
            .await;

            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// CC `elicitationHandler.ts:188-205`: a completion notification naming
    /// an id that is not queued returns `prev`, so the store does not move;
    /// one naming a queued request marks it.
    #[test]
    fn an_unknown_elicitation_completion_leaves_the_store_alone() {
        use crate::services::mcp::elicitation_handler::{
            ElicitationRequestEvent, ElicitationRequestParams,
        };
        // The completion notification hooks are detached onto it.
        crate::utils::process_runtime::initialize_test_process_runtime();
        let config = ScopedMcpServerConfig::stdio_for_test("docs");
        let client = McpClient::detached_for_test("docs", &config);
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let event = ElicitationRequestEvent::new(
            "docs",
            "1",
            ElicitationRequestParams::Url {
                message: "Authorize".to_string(),
                url: "https://example.com/auth".to_string(),
                elicitation_id: Some("elicit-1".to_string()),
            },
            crate::tool::AbortController::default(),
            std::sync::Arc::new(|_| {}),
        );
        store.replace_with(move |app| {
            app.elicitation =
                std::sync::Arc::new(crate::state::app_state_store::ElicitationState {
                    queue: vec![event],
                });
        });
        crate::services::mcp::elicitation_handler::register_elicitation_handler(
            &client, "docs", &store,
        );
        let complete = client
            .notification_handler("notifications/elicitation/complete")
            .expect("the completion handler");

        let before = store.get();
        futures::executor::block_on(complete(Some(
            serde_json::json!({"elicitationId": "unknown"}),
        )));
        assert!(
            std::sync::Arc::ptr_eq(&before, &store.get()),
            "an unknown id leaves the root as it was"
        );

        futures::executor::block_on(complete(Some(
            serde_json::json!({"elicitationId": "elicit-1"}),
        )));
        assert!(store.get().elicitation.queue[0].completed);
    }

    /// An `elicitation/create` from the server: before `onConnectionAttempt`
    /// the default handler `connectToServer` registered cancels it
    /// (`client.ts:1188-1197`); after, `registerElicitationHandler`'s handler
    /// queues it for the dialog and answers with the dialog's result
    /// (`elicitationHandler.ts:77-171`), and a request the server cancels is
    /// answered with a cancel, its signal aborted and the request left in
    /// the queue for the dialog. A URL-mode request is refused either way: the
    /// client declares form mode only (SDK `client/index.js:191-207`).
    #[test]
    fn server_elicitations_are_cancelled_until_the_session_registers_its_handler() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let script_path =
            std::env::temp_dir().join(format!("cometix-mcp-elicit-{}.mjs", uuid::Uuid::new_v4()));
        std::fs::write(
            &script_path,
            r#"
import readline from 'node:readline'
const rl = readline.createInterface({ input: process.stdin })
function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n')
}
function reply(id, text) {
  send({ jsonrpc: '2.0', id, result: { content: [{ type: 'text', text }] } })
}
let pendingCall
let heldAnswer
let awaitingHeld
rl.on('line', line => {
  let message
  try { message = JSON.parse(line) } catch { return }
  if (message.method === undefined) {
    // The client's answer to an `elicitation/create`.
    if (message.id === 'srv-1') {
      reply(pendingCall, message.error ? `error:${message.error.code}` : message.result.action)
    } else if (message.id === 'srv-2') {
      const answer = message.error ? `error:${message.error.code}` : message.result.action
      if (awaitingHeld !== undefined) {
        reply(awaitingHeld, answer)
        awaitingHeld = undefined
      } else {
        heldAnswer = answer
      }
    }
    return
  }
  if (message.id === undefined) return
  if (message.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        protocolVersion: '2025-11-25',
        capabilities: { tools: {} },
        serverInfo: { name: 'elicit-fixture', version: '1.0.0' }
      }
    })
  } else if (message.method === 'tools/call') {
    const name = message.params.name
    if (name === 'ask' || name === 'ask-url') {
      pendingCall = message.id
      send({
        jsonrpc: '2.0',
        id: 'srv-1',
        method: 'elicitation/create',
        params: name === 'ask'
          ? {
              message: 'Pick one',
              requestedSchema: { type: 'object', properties: { choice: { type: 'string' } } }
            }
          : { mode: 'url', message: 'Open', url: 'https://example.com/auth', elicitationId: 'url-1' }
      })
    } else if (name === 'hold') {
      send({
        jsonrpc: '2.0',
        id: 'srv-2',
        method: 'elicitation/create',
        params: { message: 'Hold', requestedSchema: { type: 'object', properties: {} } }
      })
      reply(message.id, 'held')
    } else if (name === 'cancel') {
      send({ jsonrpc: '2.0', method: 'notifications/cancelled', params: { requestId: 'srv-2' } })
      reply(message.id, 'cancelled')
    } else if (name === 'held-answer') {
      // The client's answer to `srv-2`, once it has one.
      if (heldAnswer !== undefined) {
        reply(message.id, heldAnswer)
      } else {
        awaitingHeld = message.id
      }
    }
  } else {
    send({ jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'method not found' } })
  }
})
"#,
        )
        .expect("write MCP fixture");

        block_on_with_process_runtime(async {
            const SERVER: &str = "elicit-stdio-fixture";
            let mut config = ScopedMcpServerConfig::stdio_for_test("node");
            config.args = vec![script_path.to_string_lossy().to_string()];
            let connected = runtime::connect_to_server(SERVER, &config).await;
            let client = connected
                .as_connected()
                .expect("a connected record")
                .client
                .clone();
            // What the fixture answers a tool call with: the action of the
            // client's answer, or `error:<code>`.
            async fn call(client: &McpClient, tool: &str) -> Option<String> {
                eprintln!("elicitation fixture: waiting for the {tool} call");
                let content = call_mcp_tool_unaborted(client, tool, Map::new())
                    .await
                    .expect("tool call");
                content[0]["text"].as_str().map(str::to_owned)
            }

            assert_eq!(call(&client, "ask").await.as_deref(), Some("cancel"));
            assert_eq!(
                call(&client, "ask-url").await.as_deref(),
                Some("error:-32602")
            );

            let store = crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            );
            crate::services::mcp::use_manage_mcp_connections::on_connection_attempt(
                McpConnectionDiscovery::from(connected.clone()),
                &crate::services::mcp::use_manage_mcp_connections::McpPendingUpdates::new(
                    store.clone(),
                ),
            );
            assert_eq!(
                call(&client, "ask-url").await.as_deref(),
                Some("error:-32602")
            );
            assert!(store.get().elicitation.queue.is_empty());

            let asking = tokio::spawn({
                let client = client.clone();
                async move { call(&client, "ask").await }
            });
            until_state(&store, "the queued elicitation", |state| {
                !state.elicitation.queue.is_empty()
            })
            .await;
            let event = store.get().elicitation.queue[0].clone();
            assert_eq!(event.server_name, SERVER);
            assert_eq!(event.request_id, "srv-1");
            assert!(matches!(
                &event.params,
                crate::services::mcp::elicitation_handler::ElicitationRequestParams::Form {
                    message,
                    ..
                } if message == "Pick one"
            ));
            assert_eq!(event.waiting_state, None);
            (event.respond)(ElicitationResult::new(ElicitationAction::Accept));
            assert_eq!(asking.await.unwrap().as_deref(), Some("accept"));

            // The server cancels a request still in the dialog's queue: the
            // request is answered, its signal aborts, and it stays queued for
            // the dialog to cancel out (`elicitationHandler.ts:113-117`).
            let held = |state: &crate::state::app_state_store::AppState| {
                state
                    .elicitation
                    .queue
                    .iter()
                    .any(|event| event.request_id == "srv-2")
            };
            assert_eq!(call(&client, "hold").await.as_deref(), Some("held"));
            until_state(&store, "the held elicitation", held).await;
            let held_signal = store
                .get()
                .elicitation
                .queue
                .iter()
                .find(|event| event.request_id == "srv-2")
                .expect("the held elicitation")
                .signal
                .clone();
            assert!(!held_signal.is_aborted());
            let (aborted, on_abort) = tokio::sync::oneshot::channel::<()>();
            let aborted = std::sync::Mutex::new(Some(aborted));
            let _listener = held_signal.add_abort_listener(move |_| {
                if let Some(aborted) = aborted.lock().unwrap().take() {
                    let _ = aborted.send(());
                }
            });
            assert_eq!(call(&client, "cancel").await.as_deref(), Some("cancelled"));
            eprintln!("elicitation fixture: waiting for the held request's signal to abort");
            on_abort.await.expect("the held request's signal aborts");
            assert!(held(&store.get()), "the cancelled request stays queued");

            // The server's next connection numbers its requests afresh and
            // sends `srv-2` again. Answering the stale request, as its dialog
            // does once it sees the abort, must not answer the new one: each
            // event carries its own `respond`, as CC's does.
            runtime::clear_server_cache(SERVER, None).await;
            let reconnected = runtime::connect_to_server(SERVER, &config).await;
            let reconnected_client = reconnected
                .as_connected()
                .expect("a connected record")
                .client
                .clone();
            crate::services::mcp::use_manage_mcp_connections::on_connection_attempt(
                McpConnectionDiscovery::from(reconnected.clone()),
                &crate::services::mcp::use_manage_mcp_connections::McpPendingUpdates::new(
                    store.clone(),
                ),
            );
            assert_eq!(
                call(&reconnected_client, "hold").await.as_deref(),
                Some("held")
            );
            let reused = |state: &crate::state::app_state_store::AppState| {
                state
                    .elicitation
                    .queue
                    .iter()
                    .filter(|event| event.request_id == "srv-2")
                    .count()
                    == 2
            };
            until_state(&store, "the reused request id", reused).await;
            let queue = store.get().elicitation.queue.clone();
            let same_id = queue
                .iter()
                .filter(|event| event.request_id == "srv-2")
                .collect::<Vec<_>>();
            let [stale, fresh] = same_id[..] else {
                panic!("expected two srv-2 requests, got {queue:?}");
            };
            assert!(stale.signal.is_aborted());
            assert!(!fresh.signal.is_aborted());
            (stale.respond)(ElicitationResult::new(ElicitationAction::Cancel));
            (fresh.respond)(ElicitationResult::new(ElicitationAction::Accept));
            assert_eq!(
                call(&reconnected_client, "held-answer").await.as_deref(),
                Some("accept")
            );

            runtime::clear_server_cache(SERVER, None).await;
        });
        let _ = std::fs::remove_file(script_path);
    }

    /// SDK `client/index.js:191-240`, per the SDK's own run
    /// (`tests/fixtures/oracles/generators/r10b_elicit_result_oracle.mjs`):
    /// whatever the elicitation handler answers is checked against
    /// `ElicitResultSchema` before it is sent. A content that is not a record
    /// of strings, numbers, booleans and string arrays is answered with
    /// `MCP error -32602: Invalid elicitation result: <the issues>`, whatever
    /// the action; a `null` content is sent as none; a URL-mode request is
    /// refused with `MCP error -32602: …`. The server sees each answer as
    /// the SDK sends it.
    #[test]
    fn server_elicitation_answers_follow_the_sdk_result_schema() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let records =
            include_str!("../../../tests/fixtures/oracles/elicit-result-2.1.88/cases.jsonl")
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .filter(|record| record.get("sdk").is_some())
                .collect::<Vec<_>>();
        assert_eq!(records.len(), 16);
        let script_path = std::env::temp_dir().join(format!(
            "cometix-mcp-elicit-answer-{}.mjs",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(
            &script_path,
            r#"
import readline from 'node:readline'
const rl = readline.createInterface({ input: process.stdin })
function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n')
}
let pendingCall
let next = 0
rl.on('line', line => {
  let message
  try { message = JSON.parse(line) } catch { return }
  if (message.method === undefined) {
    // The client's answer to an `elicitation/create`, as it came.
    const { jsonrpc, id, ...answer } = message
    send({ jsonrpc: '2.0', id: pendingCall, result: { content: [{ type: 'text', text: JSON.stringify(answer) }] } })
    return
  }
  if (message.id === undefined) return
  if (message.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        protocolVersion: '2025-11-25',
        capabilities: { tools: {} },
        serverInfo: { name: 'elicit-answer-fixture', version: '1.0.0' }
      }
    })
  } else if (message.method === 'tools/call') {
    pendingCall = message.id
    next += 1
    send({ jsonrpc: '2.0', id: `srv-${next}`, method: 'elicitation/create', params: message.params.arguments })
  } else {
    send({ jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'method not found' } })
  }
})
"#,
        )
        .expect("write MCP fixture");

        block_on_with_process_runtime(async {
            const SERVER: &str = "elicit-answer-fixture";
            let mut config = ScopedMcpServerConfig::stdio_for_test("node");
            config.args = vec![script_path.to_string_lossy().to_string()];
            let connected = runtime::connect_to_server(SERVER, &config).await;
            let client = connected
                .as_connected()
                .expect("a connected record")
                .client
                .clone();
            // The handler answers each request with the next record's result;
            // a URL-mode request never reaches it. Were it reached, the empty
            // queue's cancel would show in the answer the server reports.
            let answers = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::<
                ElicitationResult,
            >::new()));
            client.set_elicitation_handler({
                let answers = answers.clone();
                move |_request, _request_id, _signal| {
                    use futures::FutureExt as _;
                    let answer = answers
                        .lock()
                        .unwrap()
                        .pop_front()
                        .unwrap_or_else(|| ElicitationResult::new(ElicitationAction::Cancel));
                    async move { answer }.boxed()
                }
            });
            for record in &records {
                let result = &record["result"];
                let url_mode = record["params"]["mode"] == "url";
                if !url_mode {
                    answers.lock().unwrap().push_back(ElicitationResult {
                        action: ElicitationAction::from(result["action"].as_str().unwrap()),
                        content: result.get("content").cloned(),
                    });
                }
                let content = call_mcp_tool_unaborted(
                    &client,
                    "ask",
                    record["params"].as_object().unwrap().clone(),
                )
                .await
                .expect("tool call");
                let text = content[0]["text"].as_str().expect("the answer");
                assert_eq!(
                    serde_json::from_str::<Value>(text).unwrap(),
                    record["answer"],
                    "{record}"
                );
                assert!(answers.lock().unwrap().is_empty(), "{record}");
            }

            runtime::clear_server_cache(SERVER, None).await;
        });
        let _ = std::fs::remove_file(script_path);
    }

    /// Without a process runtime a memoized connection would live on the
    /// caller's runtime, which may end with the turn, so each call connects
    /// for itself.
    #[test]
    fn connect_to_server_without_a_process_runtime_is_not_memoized() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = counting_fixture::CountingFixture::new();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                const SERVER: &str = "unmemoized-stdio-fixture";
                let config = fixture.config(&[]);
                let first = runtime::connect_to_server(SERVER, &config).await;
                let second = runtime::connect_to_server(SERVER, &config).await;
                assert_eq!(second.connection_type(), McpServerConnectionType::Connected);
                assert_ne!(connection_id(&first), connection_id(&second));
                assert_eq!(fixture.count("initialize"), 2);
                // Each is its caller's alone: a clear does not reach it.
                runtime::clear_server_cache(SERVER, None).await;
                for record in [&first, &second] {
                    let client = &record.as_connected().expect("connected").client;
                    assert!(!client.is_closed());
                    runtime::cleanup_connection(client);
                    assert!(client.is_closed());
                }
            });
    }

    /// CC's `onclose` wrapper (`client.ts:1374-1402`): a connection that
    /// ends leaves the memo and takes the name's fetch caches with it, so the
    /// next call connects and fetches again.
    #[test]
    fn a_closed_connection_leaves_the_memo_and_the_fetch_caches() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = counting_fixture::CountingFixture::new();
        block_on_with_process_runtime(async {
            const SERVER: &str = "closing-stdio-fixture";
            let config = fixture.config(&[]);
            let first = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(
                tool_names(&runtime::fetch_tools_for_client(&first).await),
                ["lookup_1"]
            );

            // Any tool call makes the fixture exit.
            let client = &first.as_connected().expect("a connected record").client;
            let _ = call_mcp_tool_unaborted(client, "lookup_1", Map::new()).await;
            fixture
                .until("the closed connection to leave the memo", |_| {
                    memoized_connection_ids(SERVER).is_empty()
                })
                .await;
            assert!(client.is_closed());

            let second = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(second.connection_type(), McpServerConnectionType::Connected);
            assert_ne!(connection_id(&second), connection_id(&first));
            assert_eq!(fixture.count("initialize"), 2);
            assert_eq!(
                tool_names(&runtime::fetch_tools_for_client(&second).await),
                ["lookup_1"]
            );
            assert_eq!(fixture.count("tools/list"), 2);

            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// CC's `onclose` (`useManageMCPConnections.ts:333-468`) learns of a
    /// connection that ends. Here it runs only for one that ends on its own:
    /// one closed on purpose — `cleanup()` or `clearServerCache` — does not
    /// run it, and neither does one whose `onclose` was cleared (`:809`).
    /// One that ends on its own takes the name's fetch caches with it
    /// (`client.ts:1389-1391`), so another connection under the name fetches
    /// again.
    #[test]
    fn only_a_connection_that_ends_on_its_own_runs_its_onclose() {
        use futures::FutureExt as _;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = counting_fixture::CountingFixture::new();
        block_on_with_process_runtime(async {
            const SERVER: &str = "onclose-stdio-fixture";
            let (closed, closes) = async_channel::unbounded::<&'static str>();
            // CC `client.client.onclose = () => { ... }`, here recording
            // which connection's ran.
            let assign_onclose = |client: &McpClient, label: &'static str| {
                let closed = closed.clone();
                client.set_onclose(move || {
                    let closed = closed.clone();
                    async move {
                        let _ = closed.send(label).await;
                    }
                    .boxed()
                });
            };

            // Any tool call makes the fixture exit.
            let cleaned = runtime::connect_to_server(SERVER, &fixture.config(&["cleaned"])).await;
            let cleaned = &cleaned.as_connected().expect("connected").client;
            assign_onclose(cleaned, "cleaned");
            runtime::cleanup_connection(cleaned);
            assert!(cleaned.is_closed());

            let cleared_config = fixture.config(&["cleared"]);
            let cleared = runtime::connect_to_server(SERVER, &cleared_config).await;
            let cleared = &cleared.as_connected().expect("connected").client;
            assign_onclose(cleared, "cleared");
            runtime::clear_server_cache(SERVER, Some(&cleared_config)).await;
            assert!(cleared.is_closed());

            let silenced_config = fixture.config(&["silenced"]);
            let silenced = runtime::connect_to_server(SERVER, &silenced_config).await;
            let silenced = &silenced.as_connected().expect("connected").client;
            assign_onclose(silenced, "silenced");
            silenced.clear_onclose();
            let _ = call_mcp_tool_unaborted(silenced, "lookup", Map::new()).await;
            fixture
                .until("the silenced connection to leave the memo", |_| {
                    !memoized_connection_ids(SERVER).contains(&silenced.connection_id())
                })
                .await;

            // Another connection under the name, its tools fetched once and
            // then cached.
            let bystander =
                runtime::connect_to_server(SERVER, &fixture.config(&["bystander"])).await;
            for _ in 0..2 {
                assert_eq!(
                    tool_names(&runtime::fetch_tools_for_client(&bystander).await),
                    ["lookup_1"]
                );
            }
            let lists = fixture.count("tools/list");

            let exiting = runtime::connect_to_server(SERVER, &fixture.config(&["exiting"])).await;
            let exiting = &exiting.as_connected().expect("connected").client;
            assign_onclose(exiting, "exiting");
            let _ = call_mcp_tool_unaborted(exiting, "lookup", Map::new()).await;
            // The first `onclose` to run is the exited connection's. Any
            // other would have run when its own connection ended, which was
            // well before; `try_recv` then only sees nothing has run since.
            eprintln!("MCP onclose: waiting for the exited connection's onclose");
            let first = closes
                .recv()
                .await
                .expect("the exited connection runs its onclose");
            assert_eq!(first, "exiting");
            assert!(closes.try_recv().is_err());
            assert!(exiting.is_closed());

            // The exited connection took the name's fetch caches.
            assert_eq!(
                tool_names(&runtime::fetch_tools_for_client(&bystander).await),
                ["lookup_2"]
            );
            assert_eq!(fixture.count("tools/list"), lists + 1);

            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// CC `onConnectionAttempt` assigns a connected client's `onclose`
    /// (`useManageMCPConnections.ts:333-468`): when a stdio server the
    /// session connected exits, its record is marked failed (`:466`). A
    /// connection of the same name made outside it, as an agent's inline
    /// server is (`runAgent.ts:173`), has no `onclose`.
    #[test]
    fn the_session_marks_its_server_failed_through_the_onclose_it_assigned() {
        use crate::services::mcp::types::ConfigScope;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = counting_fixture::CountingFixture::new();
        block_on_with_process_runtime(async {
            const SERVER: &str = "session-onclose-stdio-fixture";
            let store = crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            );
            let pending = crate::services::mcp::use_manage_mcp_connections::McpPendingUpdates::new(
                store.clone(),
            );
            let record_type = |state: &crate::state::app_state_store::AppState| {
                state
                    .mcp
                    .clients
                    .iter()
                    .find(|server| server.name() == SERVER)
                    .map(McpServerConnection::connection_type)
            };

            let session = runtime::connect_to_server(SERVER, &fixture.config(&["session"])).await;
            crate::services::mcp::use_manage_mcp_connections::on_connection_attempt(
                McpConnectionDiscovery::from(session.clone()),
                &pending,
            );
            let session = &session.as_connected().expect("connected").client;
            assert!(session.onclose().is_some());

            let inline_config = ScopedMcpServerConfig {
                scope: ConfigScope::Dynamic,
                ..fixture.config(&["inline"])
            };
            let inline = runtime::connect_to_server(SERVER, &inline_config).await;
            let inline = &inline.as_connected().expect("connected").client;
            assert_ne!(inline, session);
            assert!(inline.onclose().is_none());

            // Any tool call makes the fixture exit.
            let _ = call_mcp_tool_unaborted(session, "lookup", Map::new()).await;
            until_state(
                &store,
                "the session's record to be marked failed",
                |state| record_type(state) == Some(McpServerConnectionType::Failed),
            )
            .await;

            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// CC's `clearServerCache` is a promise: it closes the connections it
    /// took whether or not anyone awaits it. A dropped clear still closes
    /// them, so none is left open outside the memo.
    #[test]
    fn a_dropped_clear_still_closes_what_it_took() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = counting_fixture::CountingFixture::new();
        block_on_with_process_runtime(async {
            const SERVER: &str = "dropped-clear-stdio-fixture";
            let config = fixture.config(&[]);
            let record = runtime::connect_to_server(SERVER, &config).await;
            let client = &record.as_connected().expect("connected").client;

            drop(runtime::clear_server_cache(SERVER, Some(&config)));
            assert!(memoized_connection_ids(SERVER).is_empty());
            fixture
                .until("the dropped clear to close the connection", |_| {
                    client.is_closed()
                })
                .await;
        });
    }

    /// A connection still being made when `clearServerCache` takes its memo
    /// entry is closed once made, as CC's clear awaits the connect and then
    /// `cleanup()`s it — here even when the clear's future is dropped: a JS
    /// promise runs on unawaited. Its waiters get it as connected; fetches
    /// through it come back empty. A connection made after the clear stays
    /// open and memoized. The fixture holds the first `initialize` until the
    /// second connection is made.
    #[test]
    fn a_connection_cleared_while_connecting_is_closed_once_made() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = counting_fixture::CountingFixture::new();
        block_on_with_process_runtime(async {
            const SERVER: &str = "slow-stdio-fixture";
            let config = fixture.config(&["hold-first"]);
            let first = tokio::spawn({
                let config = config.clone();
                async move { runtime::connect_to_server(SERVER, &config).await }
            });
            fixture
                .until("the first initialize", |fixture| {
                    fixture.count("initialize") == 1
                })
                .await;

            drop(runtime::clear_server_cache(SERVER, Some(&config)));
            eprintln!("MCP cleared connection: waiting for the second connection");
            let second = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(second.connection_type(), McpServerConnectionType::Connected);
            // The fixture still holds the first `initialize`: the clear and
            // the second connection happened while the first was being made.
            assert!(
                !first.is_finished(),
                "the first connection is still being made"
            );
            fixture.release_first();
            eprintln!("MCP cleared connection: waiting for the released first connection");
            let first = first.await.unwrap();

            assert_eq!(first.connection_type(), McpServerConnectionType::Connected);
            assert_ne!(connection_id(&first), connection_id(&second));
            assert!(first.as_connected().expect("connected").client.is_closed());
            assert!(!second.as_connected().expect("connected").client.is_closed());
            assert!(runtime::fetch_tools_for_client(&first).await.is_empty());
            assert_eq!(fixture.count("initialize"), 2);
            assert_eq!(
                memoized_connection_ids(SERVER),
                Vec::from_iter(connection_id(&second))
            );
            assert_eq!(
                connection_id(&runtime::connect_to_server(SERVER, &config).await),
                connection_id(&second)
            );

            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// lodash `memoize` caches the promise whatever it settles to, so CC's
    /// failed connection is the answer until `clearServerCache` —
    /// `reconnectMcpServerImpl` — deletes it.
    #[test]
    fn a_failed_connection_stays_memoized_until_cleared() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = counting_fixture::CountingFixture::new();
        block_on_with_process_runtime(async {
            const SERVER: &str = "failing-stdio-fixture";
            let config = fixture.config(&["exit-on-initialize"]);
            let first = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(first.connection_type(), McpServerConnectionType::Failed);
            let again = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(again.connection_type(), McpServerConnectionType::Failed);
            assert_eq!(fixture.count("initialize"), 1);

            let reconnected = runtime::reconnect_mcp_server_impl(SERVER, &config).await;
            assert_eq!(
                reconnected.server.connection_type(),
                McpServerConnectionType::Failed
            );
            assert_eq!(fixture.count("initialize"), 2);

            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// CC `ensureConnectedClient` (`client.ts:1688-1704`): the memoized
    /// connection while it is healthy, a fresh one after a clear, and "not
    /// connected" when the memoized result is not a connection.
    #[test]
    fn ensure_connected_client_reuses_reconnects_or_reports_not_connected() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = counting_fixture::CountingFixture::new();
        block_on_with_process_runtime(async {
            const SERVER: &str = "ensure-stdio-fixture";
            let config = fixture.config(&[]);
            let client = runtime::connect_to_server(SERVER, &config).await;
            let client = client.as_connected().expect("a healthy connection");
            let same = runtime::ensure_connected_client(client)
                .await
                .expect("a healthy connection");
            assert_eq!(same.client.connection_id(), client.client.connection_id());
            assert_eq!(fixture.count("initialize"), 1);

            runtime::clear_server_cache(SERVER, Some(&config)).await;
            let fresh = runtime::ensure_connected_client(client)
                .await
                .expect("a fresh connection");
            assert_ne!(fresh.client.connection_id(), client.client.connection_id());
            assert_eq!(fixture.count("initialize"), 2);
            runtime::clear_server_cache(SERVER, None).await;

            const FAILING: &str = "ensure-failing-stdio-fixture";
            let mut failing = client.clone();
            failing.name = FAILING.to_string();
            failing.config = fixture.config(&["exit-on-initialize"]);
            let error = runtime::ensure_connected_client(&failing)
                .await
                .expect_err("the server exits during initialize");
            assert_eq!(
                error.to_string(),
                format!("MCP server \"{FAILING}\" is not connected")
            );
            runtime::clear_server_cache(FAILING, None).await;
        });
    }

    /// CC's `onerror` closes the transport of an expired session whatever the
    /// request was (`client.ts:1313-1327`): the prompt that hit it fails, and
    /// the next one reconnects through `ensureConnectedClient`.
    #[test]
    fn an_expired_session_on_a_prompt_closes_its_connection() {
        use session_http_fixture::{SESSION_NOT_FOUND, SessionHttpFixture};
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        block_on_with_process_runtime(async {
            let fixture = SessionHttpFixture::spawn(
                |method, session| method == "prompts/get" && session == "s1",
                SESSION_NOT_FOUND,
            )
            .await;
            const SERVER: &str = "prompt-session-http-fixture";
            let config = fixture.config();
            let discovery = runtime::reconnect_mcp_server_impl(SERVER, &config).await;
            let client = discovery.server.as_connected().expect("connected");

            runtime::get_mcp_prompt_for_command(client, "daily", &[], "")
                .await
                .expect_err("the session expired");
            let blocks = runtime::get_mcp_prompt_for_command(client, "daily", &[], "")
                .await
                .expect("a fresh session");
            assert_eq!(blocks[0]["text"].as_str(), Some("prompt:s2"));
            assert_eq!(
                fixture.log(),
                [
                    "initialize s1",
                    "prompts/get s1",
                    "initialize s2",
                    "prompts/get s2"
                ]
            );

            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// CC's MCP tool closes over the `client` it was fetched from and calls
    /// over `ensureConnectedClient(client)` (`client.ts:1858-1862`). After a
    /// reconnect, the `tools/list_changed` refetch's tools carry the new
    /// connection and their calls go out on it. A tool still bound to the
    /// closed connection reaches whatever connection is memoized for its
    /// name and config now, not the closed one.
    #[test]
    fn tools_refetched_after_a_reconnect_call_the_new_connection() {
        use session_http_fixture::{SESSION_NOT_FOUND, SessionHttpFixture};
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        block_on_with_process_runtime(async {
            // No request expires: each connection keeps its session.
            let fixture = SessionHttpFixture::spawn(|_, _| false, SESSION_NOT_FOUND).await;
            const SERVER: &str = "list-changed-session-http-fixture";
            let config = fixture.config();

            // Connection A (session s1) and the tools fetched from it.
            let first_record = runtime::connect_to_server(SERVER, &config).await;
            let first = first_record.as_connected().expect("connection A");
            let first_tools = runtime::fetch_tools_for_client(&first_record).await;
            assert_eq!(tool_names(&first_tools), ["lookup"]);
            let first_binding = bound_client(&first_tools[0]);
            assert_eq!(first_binding.client, first.client);

            // A reconnect (`reconnectMcpServerImpl`'s clear, then connect)
            // makes connection B (session s2); B's `tools/list_changed`
            // handler then refetches the tools on B.
            runtime::clear_server_cache(SERVER, Some(&config)).await;
            let second_record = runtime::connect_to_server(SERVER, &config).await;
            let second = second_record.as_connected().expect("connection B");
            assert_ne!(second.client, first.client);
            let second_tools = runtime::refresh_mcp_tools_for_client(&second_record).await;
            assert_eq!(tool_names(&second_tools), ["lookup"]);
            let second_binding = bound_client(&second_tools[0]);
            // Two fetches, two captures: the bindings are different objects,
            // and the new one is the record `connectToServer` returned.
            assert!(!std::sync::Arc::ptr_eq(&first_binding, &second_binding));
            assert_eq!(&*second_binding, second);

            // The tool's `call`: `ensureConnectedClient(client)`, then the
            // request on the connection it returns.
            async fn call_lookup(binding: &ConnectedMcpServer) -> (McpClient, Value) {
                let connected = runtime::ensure_connected_client(binding)
                    .await
                    .expect("a connection");
                let content = runtime::call_mcp_tool_with_elicitation(
                    &connected.client,
                    "lookup",
                    Map::new(),
                    None,
                    &crate::tool::AbortController::default(),
                    &crate::tool::AppStoreRef::default(),
                    None,
                    crate::tool::HandleElicitationCallback::default(),
                )
                .await
                .expect("the call succeeds")
                .content
                .expect("nothing aborted the call");
                (connected.client, content)
            }

            let (client, content) = call_lookup(&second_binding).await;
            assert_eq!(client, second.client);
            assert_eq!(content[0]["text"].as_str(), Some("ok:s2"));

            // A tool still bound to A gets the connection memoized for its
            // name and config now, B, not the closed A.
            let (client, content) = call_lookup(&first_binding).await;
            assert_eq!(client, second.client);
            assert_eq!(content[0]["text"].as_str(), Some("ok:s2"));

            // A request on A itself, which is closed, fails at the transport;
            // on http that is an expired session (CC `client.ts:3210-3231`
            // treats -32000 "Connection closed" so). Only A is closed: B,
            // under the same name and config, stays open and memoized, where
            // CC's `clearServerCache(name, config)` would take it too.
            let error = runtime::call_mcp_tool_with_elicitation(
                &first.client,
                "lookup",
                Map::new(),
                None,
                &crate::tool::AbortController::default(),
                &crate::tool::AppStoreRef::default(),
                None,
                crate::tool::HandleElicitationCallback::default(),
            )
            .await
            .expect_err("A is closed");
            assert!(error.is::<McpSessionExpiredError>(), "{error:#}");
            assert!(!second.client.is_closed());
            assert_eq!(
                memoized_connection_ids(SERVER),
                [second.client.connection_id()]
            );

            assert_eq!(
                fixture.log(),
                [
                    "initialize s1",
                    "initialize s2",
                    "tools/call s2",
                    "tools/call s2"
                ]
            );

            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// CC's memo is keyed by name and config (`client.ts:581-595`): another
    /// config's connection under a taken name is a second connection beside
    /// the first, and each fetches its own tools. Closing one leaves the
    /// other open and memoized.
    #[test]
    fn connections_under_one_name_with_different_configs_coexist() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = counting_fixture::CountingFixture::new();
        block_on_with_process_runtime(async {
            const SERVER: &str = "coexisting-stdio-fixture";
            let first_config = fixture.config(&[]);
            let second_config = fixture.config(&["another-config"]);
            let first = runtime::connect_to_server(SERVER, &first_config).await;
            assert_eq!(
                tool_names(&runtime::fetch_tools_for_client(&first).await),
                ["lookup_1"]
            );

            let second = runtime::connect_to_server(SERVER, &second_config).await;
            assert_eq!(second.connection_type(), McpServerConnectionType::Connected);
            assert_ne!(connection_id(&second), connection_id(&first));
            let first_client = &first.as_connected().expect("connected").client;
            let second_client = &second.as_connected().expect("connected").client;
            assert!(!first_client.is_closed());
            assert!(!second_client.is_closed());
            assert_eq!(
                memoized_connection_ids(SERVER),
                [first_client.connection_id(), second_client.connection_id()]
            );
            assert_eq!(
                tool_names(&runtime::fetch_tools_for_client(&second).await),
                ["lookup_1"]
            );
            assert_eq!(fixture.count("tools/list"), 2);

            runtime::cleanup_connection(second_client);
            assert!(second_client.is_closed());
            assert!(!first_client.is_closed());
            assert_eq!(
                memoized_connection_ids(SERVER),
                [first_client.connection_id()]
            );
            assert_eq!(
                connection_id(&runtime::connect_to_server(SERVER, &first_config).await),
                connection_id(&first)
            );
            assert_eq!(fixture.count("initialize"), 2);

            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// CC `fetchToolsForClient` is `memoizeWithLRU`'d by `client.name`:
    /// concurrent and later fetches share one `tools/list`, the
    /// `tools/list_changed` refresh deletes the entry and fetches again, and
    /// `clearServerCache` deletes it with the connection.
    #[test]
    fn tool_fetches_are_memoized_by_name_until_refreshed_or_cleared() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let fixture = counting_fixture::CountingFixture::new();
        block_on_with_process_runtime(async {
            const SERVER: &str = "fetch-stdio-fixture";
            let config = fixture.config(&[]);
            let client = runtime::connect_to_server(SERVER, &config).await;
            let (first, second) = tokio::join!(
                runtime::fetch_tools_for_client(&client),
                runtime::fetch_tools_for_client(&client)
            );
            assert_eq!(tool_names(&first), ["lookup_1"]);
            assert_eq!(first, second);
            assert_eq!(fixture.count("tools/list"), 1);

            let refreshed = runtime::refresh_mcp_tools_for_client(&client).await;
            assert_eq!(tool_names(&refreshed), ["lookup_2"]);
            assert_eq!(
                tool_names(&runtime::fetch_tools_for_client(&client).await),
                ["lookup_2"]
            );
            assert_eq!(fixture.count("tools/list"), 2);

            runtime::clear_server_cache(SERVER, Some(&config)).await;
            let fresh = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(
                tool_names(&runtime::fetch_tools_for_client(&fresh).await),
                ["lookup_1"]
            );
            assert_eq!(fixture.count("tools/list"), 3);
            // The old record's connection is closed.
            assert!(runtime::fetch_tools_for_client(&client).await.is_empty());
            assert_eq!(fixture.count("tools/list"), 3);

            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// Waits on the store's change notifications until `condition` holds of
    /// its state; a state that never comes leaves the test to the harness
    /// timeout.
    async fn until_state(
        store: &crate::state::store::AppStore,
        what: &str,
        condition: impl Fn(&crate::state::app_state_store::AppState) -> bool,
    ) {
        let (changed, changes) = async_channel::unbounded::<()>();
        // Subscribed before the first check, so no change is missed.
        let _listener = store.subscribe(std::sync::Arc::new(move || {
            let _ = changed.try_send(());
        }));
        eprintln!("MCP store: waiting for {what}");
        while !condition(&store.get()) {
            changes.recv().await.expect("the store subscription ended");
        }
    }

    /// CC registers a list_changed handler only for a list the server
    /// declared can change (`useManageMCPConnections.ts:618`, `:667`,
    /// `:705`), and only through `onConnectionAttempt`.
    #[test]
    fn list_changed_handlers_follow_the_declared_capabilities() {
        use rmcp::model::{
            ConstString as _, PromptListChangedNotificationMethod,
            ResourceListChangedNotificationMethod, ToolListChangedNotificationMethod,
        };
        // `updateServer` arms its flush timer on the process runtime.
        crate::utils::process_runtime::initialize_test_process_runtime();
        let mut server = McpServerConnection::connected_for_test(
            "docs",
            ScopedMcpServerConfig::stdio_for_test("docs"),
        );
        if let McpServerConnection::Connected(connected) = &mut server {
            let mut tools = rmcp::model::ToolsCapability::default();
            tools.list_changed = Some(true);
            connected.capabilities.tools = Some(tools);
            connected.capabilities.prompts = Some(Default::default());
        }
        let client = server.as_connected().expect("connected").client.clone();
        assert!(
            client
                .notification_handler(ToolListChangedNotificationMethod::VALUE)
                .is_none()
        );

        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        crate::services::mcp::use_manage_mcp_connections::on_connection_attempt(
            McpConnectionDiscovery::from(server),
            &crate::services::mcp::use_manage_mcp_connections::McpPendingUpdates::new(store),
        );
        assert!(
            client
                .notification_handler(ToolListChangedNotificationMethod::VALUE)
                .is_some()
        );
        assert!(
            client
                .notification_handler(PromptListChangedNotificationMethod::VALUE)
                .is_none()
        );
        assert!(
            client
                .notification_handler(ResourceListChangedNotificationMethod::VALUE)
                .is_none()
        );
    }

    /// A list_changed handler lives on the connection it refreshes and holds
    /// it weakly: once the state moves on from its record, nothing keeps the
    /// connection's handle alive.
    #[test]
    fn list_changed_handlers_do_not_keep_their_connection_alive() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let mut server = McpServerConnection::connected_for_test(
            "docs",
            ScopedMcpServerConfig::stdio_for_test("docs"),
        );
        if let McpServerConnection::Connected(connected) = &mut server {
            let mut tools = rmcp::model::ToolsCapability::default();
            tools.list_changed = Some(true);
            connected.capabilities.tools = Some(tools);
        }
        let weak = server.as_connected().expect("connected").client.downgrade();
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let pending =
            crate::services::mcp::use_manage_mcp_connections::McpPendingUpdates::new(store);
        crate::services::mcp::use_manage_mcp_connections::on_connection_attempt(
            McpConnectionDiscovery::from(server),
            &pending,
        );
        // Flush now, as the hook's unmount does, so the record is in the state.
        pending.cleanup();
        {
            use rmcp::model::ConstString as _;
            let record = weak.connected_record().expect("the record is in the state");
            assert!(
                record
                    .as_connected()
                    .expect("connected")
                    .client
                    .notification_handler(rmcp::model::ToolListChangedNotificationMethod::VALUE)
                    .is_some()
            );
        }

        let config = ScopedMcpServerConfig::stdio_for_test("docs");
        pending.update_server(McpConnectionDiscovery::disabled("docs", &config).server);
        pending.cleanup();
        assert!(weak.connected_record().is_none());
    }

    /// CC's `onConnectionAttempt` registers a `tools/list_changed` handler on
    /// a client whose server declares `tools.listChanged`
    /// (`useManageMCPConnections.ts:618-665`): the notification refetches
    /// the tools on that client and writes them with its record. A
    /// connection made outside `onConnectionAttempt` has no handler.
    #[test]
    fn stdio_tools_list_changed_notification_refreshes_live_tools() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        // `updateServer` arms its flush timer on the process runtime.
        crate::utils::process_runtime::initialize_test_process_runtime();
        let script_path = std::env::temp_dir().join(format!(
            "cometix-mcp-tools-list-changed-{}.mjs",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(
            &script_path,
            r#"
import readline from 'node:readline'
const rl = readline.createInterface({ input: process.stdin })
let listCount = 0
function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n')
}
function tool(name) {
  return {
    name,
    description: `Tool ${name}`,
    inputSchema: { type: 'object', properties: {}, additionalProperties: false }
  }
}
rl.on('line', line => {
  let message
  try { message = JSON.parse(line) } catch { return }
  if (message.id === undefined) return
  if (message.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        protocolVersion: '2025-11-25',
        capabilities: { tools: { listChanged: true } },
        serverInfo: { name: 'tools-list-changed-fixture', version: '1.0.0' }
      }
    })
  } else if (message.method === 'tools/list') {
    listCount += 1
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: { tools: [tool(listCount === 1 ? 'first' : 'second')] }
    })
  } else if (message.method === 'tools/call') {
    send({ jsonrpc: '2.0', id: message.id, result: { content: [{ type: 'text', text: 'ok' }] } })
    send({ jsonrpc: '2.0', method: 'notifications/tools/list_changed' })
  } else {
    send({ jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'method not found' } })
  }
})
"#,
        )
        .expect("write MCP fixture");

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                const SERVER: &str = "tools-list-changed-stdio-fixture";
                let config = ScopedMcpServerConfig {
                    name: None,
                    scope: crate::services::mcp::types::ConfigScope::User,
                    transport: Transport::Stdio,
                    command: Some("node".to_string()),
                    args: vec![script_path.to_string_lossy().to_string()],
                    env: None,
                    url: None,
                    headers: None,
                    headers_helper: None,
                    oauth: None,
                    ide_running_in_windows: None,
                    ide_name: None,
                    auth_token: None,
                    id: None,
                    plugin_source: None,
                };
                let store = crate::state::store::AppStore::new(
                    crate::state::app_state_store::AppState::default(),
                    None,
                );
                let pending =
                    crate::services::mcp::use_manage_mcp_connections::McpPendingUpdates::new(
                        store.clone(),
                    );
                let discovery = runtime::reconnect_mcp_server_impl(SERVER, &config).await;
                assert_eq!(
                    discovery.server.connection_type(),
                    McpServerConnectionType::Connected
                );
                assert_eq!(tool_names(&discovery.tools), vec!["first"]);
                let client = discovery
                    .server
                    .as_connected()
                    .expect("connected")
                    .client
                    .clone();
                {
                    use rmcp::model::ConstString as _;
                    assert!(
                        client
                            .notification_handler(
                                rmcp::model::ToolListChangedNotificationMethod::VALUE
                            )
                            .is_none()
                    );
                }
                crate::services::mcp::use_manage_mcp_connections::on_connection_attempt(
                    discovery, &pending,
                );
                // `updateServer` queues; the flush lands the first tools.
                until_state(&store, "the connected tools", |state| {
                    tool_names(&state.mcp.tools) == ["first"]
                })
                .await;

                // Any tool call makes the fixture announce a changed list.
                call_mcp_tool_unaborted(&client, "first", Map::new())
                    .await
                    .expect("the tool call");
                until_state(&store, "the refetched tools", |state| {
                    tool_names(&state.mcp.tools) == ["second"]
                })
                .await;
                // Still this connection's record; which record a handler
                // writes is told apart by the same-name test.
                assert_eq!(
                    store.get().mcp.clients[0]
                        .as_connected()
                        .map(|record| &record.client),
                    Some(&client)
                );
                runtime::clear_server_cache(SERVER, None).await;
            });
        let _ = std::fs::remove_file(script_path);
    }

    /// CC's list_changed handlers close over the `client` they were
    /// registered on (`useManageMCPConnections.ts:616-751`): a list_changed
    /// refetches on that connection and writes `updateServer({ ...client,
    /// .. })`. With another connection open under the same name, each
    /// notification acts for the connection that sent it.
    #[test]
    fn notifications_carry_the_connection_that_sent_them() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let script_path = std::env::temp_dir().join(format!(
            "cometix-mcp-notifying-{}.mjs",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(
            &script_path,
            r#"
import readline from 'node:readline'
const rl = readline.createInterface({ input: process.stdin })
function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n')
}
rl.on('line', line => {
  let message
  try { message = JSON.parse(line) } catch { return }
  if (message.method === 'fixture/emit') {
    send({ jsonrpc: '2.0', method: 'notifications/tools/list_changed' })
    return
  }
  if (message.method === 'fixture/emit-resources') {
    send({ jsonrpc: '2.0', method: 'notifications/resources/list_changed' })
    return
  }
  if (message.id === undefined) return
  if (message.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        protocolVersion: '2025-11-25',
        capabilities: {
          tools: { listChanged: true },
          prompts: {},
          resources: { listChanged: true }
        },
        serverInfo: { name: 'notifying-fixture', version: '1.0.0' }
      }
    })
  } else if (message.method === 'tools/list') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: { tools: [{ name: 'lookup', inputSchema: { type: 'object', properties: {} } }] }
    })
  } else if (message.method === 'prompts/list') {
    send({ jsonrpc: '2.0', id: message.id, result: { prompts: [{ name: 'daily' }] } })
  } else if (message.method === 'resources/list') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: { resources: [{ uri: 'file:///tmp/notes.txt', name: 'notes' }] }
    })
  } else {
    send({ jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'method not found' } })
  }
})
"#,
        )
        .expect("write MCP fixture");

        block_on_with_process_runtime(async {
            const SERVER: &str = "notifying-stdio-fixture";
            let mut config = ScopedMcpServerConfig::stdio_for_test("node");
            config.args = vec![script_path.to_string_lossy().to_string()];
            let record = runtime::connect_to_server(SERVER, &config).await;
            let sender = record
                .as_connected()
                .expect("a connected record")
                .client
                .clone();

            // Another config's connection under the same name, open beside
            // the sender; any config difference makes a second memo entry.
            let mut other_config = config.clone();
            other_config.plugin_source = Some("other@elsewhere".to_string());
            let other_record = runtime::connect_to_server(SERVER, &other_config).await;
            let other = other_record
                .as_connected()
                .expect("another connection")
                .client
                .clone();
            assert_ne!(other, sender);
            assert!(!sender.is_closed());

            // Both go through the session's `onConnectionAttempt`, the sender
            // last, so the state holds the sender's record.
            let store = crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            );
            let pending = crate::services::mcp::use_manage_mcp_connections::McpPendingUpdates::new(
                store.clone(),
            );
            for server in [&other_record, &record] {
                crate::services::mcp::use_manage_mcp_connections::on_connection_attempt(
                    McpConnectionDiscovery::from(server.clone()),
                    &pending,
                );
            }
            let record_client = |state: &crate::state::app_state_store::AppState| {
                state
                    .mcp
                    .clients
                    .first()
                    .and_then(|record| record.as_connected())
                    .map(|record| record.client.clone())
            };
            // Both updates join one queue; the flush leaves the sender's.
            until_state(&store, "the sender's record", |state| {
                record_client(state).as_ref() == Some(&sender)
            })
            .await;

            // Tells `emitter` to notify, then waits until its
            // `tools/list_changed` has written its record.
            async fn notify_through(
                emitter: &McpClient,
                store: &crate::state::store::AppStore,
                record_client: impl Fn(&crate::state::app_state_store::AppState) -> Option<McpClient>,
            ) {
                emitter
                    .notification("fixture/emit", serde_json::json!({}))
                    .await
                    .expect("the fixture is told to notify");
                until_state(store, "the emitter's record", |state| {
                    record_client(state).as_ref() == Some(emitter)
                })
                .await;
            }

            // Each connection under the name in turn: whichever one a lookup
            // by name would find, one of the two turns tells it apart.
            notify_through(&other, &store, record_client).await;
            notify_through(&sender, &store, record_client).await;
            assert_eq!(tool_names(&store.get().mcp.tools), ["lookup"]);

            // The resources handler writes its own record too: in the
            // production build (MCP_SKILLS off, SrcRef `scripts/build.ts:61`)
            // the resources only (`useManageMCPConnections.ts:739-741`).
            other
                .notification("fixture/emit-resources", serde_json::json!({}))
                .await
                .expect("the fixture is told to notify");
            until_state(&store, "the other's refetched resources", |state| {
                record_client(state).as_ref() == Some(&other)
                    && state.mcp.resources.contains_key(SERVER)
            })
            .await;
            let state = store.get();
            assert_eq!(state.mcp.clients.len(), 1);
            assert!(state.mcp.commands.is_empty());
            assert_eq!(state.mcp.resources[SERVER][0].uri, "file:///tmp/notes.txt");

            // With MCP_SKILLS on, the prompts are refetched and written
            // alongside the resources (`:718-738`).
            let _feature = crate::utils::test_env::FeatureOverrideGuard::set(
                crate::utils::feature_flags::FeatureFlag::McpSkills,
                true,
            );
            other
                .notification("fixture/emit-resources", serde_json::json!({}))
                .await
                .expect("the fixture is told to notify");
            until_state(&store, "the prompts written with the resources", |state| {
                !state.mcp.commands.is_empty()
            })
            .await;
            assert_eq!(
                store
                    .get()
                    .mcp
                    .commands
                    .iter()
                    .map(|command| command.name.to_string())
                    .collect::<Vec<_>>(),
                [mcp_prompt_command_name(SERVER, "daily")]
            );

            runtime::clear_server_cache(SERVER, None).await;
        });
        let _ = std::fs::remove_file(script_path);
    }

    #[test]
    fn stdio_prompts_and_resources_list_changed_refresh_live_state() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        // `updateServer` arms its flush timer on the process runtime.
        crate::utils::process_runtime::initialize_test_process_runtime();
        let script_path = std::env::temp_dir().join(format!(
            "cometix-mcp-prompts-resources-list-changed-{}.mjs",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(
            &script_path,
            r#"
import readline from 'node:readline'
const rl = readline.createInterface({ input: process.stdin })
let promptListCount = 0
let resourceListCount = 0
function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n')
}
function prompt(name) {
  return {
    name,
    description: `Prompt ${name}`,
    arguments: [{ name: 'topic', description: 'Topic', required: false }]
  }
}
function resource(name) {
  return {
    uri: `file:///tmp/${name}.txt`,
    name,
    description: `Resource ${name}`,
    mimeType: 'text/plain'
  }
}
rl.on('line', line => {
  let message
  try { message = JSON.parse(line) } catch { return }
  if (message.id === undefined) return
  if (message.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        protocolVersion: '2025-11-25',
        capabilities: {
          tools: {},
          prompts: { listChanged: true },
          resources: { listChanged: true }
        },
        serverInfo: { name: 'prompts-resources-list-changed-fixture', version: '1.0.0' }
      }
    })
  } else if (message.method === 'tools/list') {
    send({ jsonrpc: '2.0', id: message.id, result: { tools: [] } })
  } else if (message.method === 'prompts/list') {
    promptListCount += 1
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: { prompts: [prompt(promptListCount === 1 ? 'first_prompt' : 'second_prompt')] }
    })
  } else if (message.method === 'resources/list') {
    resourceListCount += 1
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: { resources: [resource(resourceListCount === 1 ? 'first_resource' : 'second_resource')] }
    })
  } else if (message.method === 'tools/call') {
    send({ jsonrpc: '2.0', id: message.id, result: { content: [] } })
    send({ jsonrpc: '2.0', method: `notifications/${message.params.name}/list_changed` })
  } else {
    send({ jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'method not found' } })
  }
})
"#,
        )
        .expect("write MCP fixture");

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                const SERVER: &str = "prompts-resources-list-changed-stdio-fixture";
                let config = ScopedMcpServerConfig {
                    name: None,
                    scope: crate::services::mcp::types::ConfigScope::User,
                    transport: Transport::Stdio,
                    command: Some("node".to_string()),
                    args: vec![script_path.to_string_lossy().to_string()],
                    env: None,
                    url: None,
                    headers: None,
                    headers_helper: None,
                    oauth: None,
                    ide_running_in_windows: None,
                    ide_name: None,
                    auth_token: None,
                    id: None,
                    plugin_source: None,
                };
                let discovery = runtime::reconnect_mcp_server_impl(SERVER, &config).await;
                assert_eq!(
                    discovery.server.connection_type(),
                    McpServerConnectionType::Connected
                );
                assert_eq!(
                    discovery.commands[0].name,
                    mcp_prompt_command_name(SERVER, "first_prompt")
                );
                assert_eq!(
                    discovery.resources.as_ref().expect("resources")[0].name,
                    "first_resource"
                );

                let client = discovery
                    .server
                    .as_connected()
                    .expect("connected")
                    .client
                    .clone();
                let store = crate::state::store::AppStore::new(
                    crate::state::app_state_store::AppState::default(),
                    None,
                );
                crate::services::mcp::use_manage_mcp_connections::on_connection_attempt(
                    discovery,
                    &crate::services::mcp::use_manage_mcp_connections::McpPendingUpdates::new(
                        store.clone(),
                    ),
                );

                // The fixture announces a changed list named by the tool
                // called.
                call_mcp_tool_unaborted(&client, "prompts", Map::new())
                    .await
                    .expect("the tool call");
                let second_prompt = mcp_prompt_command_name(SERVER, "second_prompt");
                until_state(&store, "the refetched prompts", |state| {
                    state
                        .mcp
                        .commands
                        .iter()
                        .any(|command| command.name == second_prompt)
                })
                .await;
                let commands = store.get().mcp.commands.clone();
                assert_eq!(commands.len(), 1);
                assert_eq!(commands[0].arg_names, vec!["topic"]);

                call_mcp_tool_unaborted(&client, "resources", Map::new())
                    .await
                    .expect("the tool call");
                until_state(&store, "the refetched resources", |state| {
                    state
                        .mcp
                        .resources
                        .get(SERVER)
                        .and_then(|resources| resources.first())
                        .is_some_and(|resource| resource.name == "second_resource")
                })
                .await;
                let state = store.get();
                let resources = &state.mcp.resources[SERVER];
                assert_eq!(resources.len(), 1);
                assert_eq!(resources[0].uri, "file:///tmp/second_resource.txt");
                assert_eq!(resources[0].mime_type.as_deref(), Some("text/plain"));
                // Still this connection's record; which record a handler
                // writes is told apart by the same-name test.
                assert_eq!(
                    state.mcp.clients[0]
                        .as_connected()
                        .map(|record| &record.client),
                    Some(&client)
                );

                runtime::clear_server_cache(SERVER, None).await;
            });
        let _ = std::fs::remove_file(script_path);
    }

    #[test]
    fn stdio_read_mcp_resource_reads_text_content_from_live_server() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let script_path = std::env::temp_dir().join(format!(
            "cometix-mcp-read-resource-{}.mjs",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(
            &script_path,
            r#"
import readline from 'node:readline'
const rl = readline.createInterface({ input: process.stdin })
function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n')
}
rl.on('line', line => {
  let message
  try { message = JSON.parse(line) } catch { return }
  if (message.id === undefined) return
  if (message.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        protocolVersion: '2025-11-25',
        capabilities: { resources: {} },
        serverInfo: { name: 'read-resource-fixture', version: '1.0.0' }
      }
    })
  } else if (message.method === 'resources/list') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        resources: [{
          uri: 'file:///tmp/cometix-resource.txt',
          name: 'cometix-resource',
          description: 'A text resource',
          mimeType: 'text/plain'
        }]
      }
    })
  } else if (message.method === 'resources/read') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        contents: [{
          uri: message.params.uri,
          mimeType: 'text/plain',
          text: 'hello from read_resource'
        }]
      }
    })
  } else {
    send({ jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'method not found' } })
  }
})
"#,
        )
        .expect("write MCP fixture");

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                const SERVER: &str = "read-resource-stdio-fixture";
                let uri = "file:///tmp/cometix-resource.txt";
                let config = ScopedMcpServerConfig {
                    name: None,
                    scope: crate::services::mcp::types::ConfigScope::User,
                    transport: Transport::Stdio,
                    command: Some("node".to_string()),
                    args: vec![script_path.to_string_lossy().to_string()],
                    env: None,
                    url: None,
                    headers: None,
                    headers_helper: None,
                    oauth: None,
                    ide_running_in_windows: None,
                    ide_name: None,
                    auth_token: None,
                    id: None,
                    plugin_source: None,
                };
                let discovery = runtime::reconnect_mcp_server_impl(SERVER, &config).await;
                assert_eq!(
                    discovery.server.connection_type(),
                    McpServerConnectionType::Connected
                );
                let resources = discovery.resources.as_ref().expect("resources");
                assert_eq!(resources.len(), 1);
                assert_eq!(resources[0].uri, uri);

                let client = &discovery.server.as_connected().expect("connected").client;
                let value = runtime::read_mcp_resource(client, uri)
                    .await
                    .expect("resource read should succeed");
                assert_eq!(value["contents"][0]["uri"].as_str(), Some(uri));
                assert_eq!(
                    value["contents"][0]["mimeType"].as_str(),
                    Some("text/plain")
                );
                assert_eq!(
                    value["contents"][0]["text"].as_str(),
                    Some("hello from read_resource")
                );
                runtime::clear_server_cache(SERVER, None).await;
            });
        let _ = std::fs::remove_file(script_path);
    }

    #[test]
    fn stdio_get_mcp_prompt_for_command_fetches_live_prompt_content() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let script_path = std::env::temp_dir().join(format!(
            "cometix-mcp-get-prompt-{}.mjs",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(
            &script_path,
            r#"
import readline from 'node:readline'
const rl = readline.createInterface({ input: process.stdin })
function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n')
}
rl.on('line', line => {
  let message
  try { message = JSON.parse(line) } catch { return }
  if (message.id === undefined) return
  if (message.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        protocolVersion: '2025-11-25',
        capabilities: { prompts: {} },
        serverInfo: { name: 'get-prompt-fixture', version: '1.0.0' }
      }
    })
  } else if (message.method === 'prompts/list') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        prompts: [{
          name: 'daily',
          description: 'Build a daily summary prompt',
          arguments: [{ name: 'topic', description: 'Topic', required: false }]
        }]
      }
    })
  } else if (message.method === 'prompts/get') {
    const topic = message.params.arguments?.topic ?? ''
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        description: 'Daily summary',
        messages: [{
          role: 'user',
          content: { type: 'text', text: `summarize:${topic}` }
        }]
      }
    })
  } else {
    send({ jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'method not found' } })
  }
})
"#,
        )
        .expect("write MCP fixture");

        block_on_with_process_runtime(async {
            const SERVER: &str = "get-prompt-stdio-fixture";
            let config = ScopedMcpServerConfig {
                name: None,
                scope: crate::services::mcp::types::ConfigScope::User,
                transport: Transport::Stdio,
                command: Some("node".to_string()),
                args: vec![script_path.to_string_lossy().to_string()],
                env: None,
                url: None,
                headers: None,
                headers_helper: None,
                oauth: None,
                ide_running_in_windows: None,
                ide_name: None,
                auth_token: None,
                id: None,
                plugin_source: None,
            };
            let discovery = runtime::reconnect_mcp_server_impl(SERVER, &config).await;
            assert_eq!(
                discovery.server.connection_type(),
                McpServerConnectionType::Connected
            );
            assert_eq!(discovery.commands.len(), 1);
            assert_eq!(
                discovery.commands[0].name,
                mcp_prompt_command_name(SERVER, "daily")
            );
            assert_eq!(discovery.commands[0].arg_names, vec!["topic"]);
            // The command carries the client it was fetched from.
            let binding = discovery.commands[0]
                .mcp_prompt
                .as_ref()
                .expect("the prompt carries its client");
            assert_eq!(
                Some(&*binding.connection),
                discovery.server.as_connected(),
                "the fetched record"
            );

            let blocks = runtime::get_mcp_prompt_for_command(
                &binding.connection,
                &binding.prompt_name,
                &["topic".to_string()],
                "roadmap",
            )
            .await
            .expect("prompt get should succeed");
            assert_eq!(blocks.len(), 1);
            assert_eq!(blocks[0]["type"].as_str(), Some("text"));
            assert_eq!(blocks[0]["text"].as_str(), Some("summarize:roadmap"));
            runtime::clear_server_cache(SERVER, None).await;
        });
        let _ = std::fs::remove_file(script_path);
    }

    #[test]
    fn streamable_http_connects_and_discovers_tools_from_live_server() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                use tokio::net::TcpListener;
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind streamable HTTP fixture");
                let addr = listener.local_addr().expect("fixture address");
                let server = tokio::spawn(async move {
                    let mut tools_list_seen = false;
                    let mut requests = Vec::<String>::new();
                    for _ in 0..6 {
                        let (mut socket, _) = listener.accept().await.expect("accept fixture");
                        let mut buffer = Vec::new();
                        let mut temp = [0_u8; 1024];
                        let mut content_length = None::<usize>;
                        loop {
                            let read = socket.read(&mut temp).await.expect("read request");
                            if read == 0 {
                                break;
                            }
                            buffer.extend_from_slice(&temp[..read]);
                            let raw = String::from_utf8_lossy(&buffer);
                            if let Some(header_end) = raw.find("\r\n\r\n") {
                                if content_length.is_none() {
                                    content_length = raw[..header_end].lines().find_map(|line| {
                                        let (name, value) = line.split_once(':')?;
                                        name.eq_ignore_ascii_case("content-length")
                                            .then(|| value.trim().parse::<usize>().ok())
                                            .flatten()
                                    });
                                }
                                let needed = header_end + 4 + content_length.unwrap_or(0);
                                if buffer.len() >= needed {
                                    break;
                                }
                            }
                        }
                        let raw = String::from_utf8_lossy(&buffer).to_string();
                        if raw.starts_with("GET ") {
                            socket
                                .write_all(
                                    b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .await
                                .expect("refuse the event stream");
                            continue;
                        }
                        requests.push(raw.clone());
                        let body = raw
                            .split("\r\n\r\n")
                            .nth(1)
                            .unwrap_or_default()
                            .to_string();
                        let message: serde_json::Value =
                            serde_json::from_str(&body).unwrap_or_else(|_| serde_json::json!({}));
                        let method = message
                            .get("method")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default();
                        let id = message.get("id").cloned().unwrap_or(serde_json::Value::Null);
                        let response = match method {
                            "initialize" => serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "protocolVersion": "2025-11-25",
                                    "capabilities": { "tools": {} },
                                    "serverInfo": { "name": "streamable-http-fixture", "version": "1.0.0" }
                                }
                            }),
                            "notifications/initialized" => {
                                socket
                                    .write_all(
                                        b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                    )
                                    .await
                                    .expect("write initialized response");
                                continue;
                            }
                            "tools/list" => {
                                tools_list_seen = true;
                                serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "tools": [{
                                            "name": "lookup",
                                            "description": "Lookup docs over HTTP MCP",
                                            "inputSchema": {
                                                "type": "object",
                                                "properties": { "query": { "type": "string" } },
                                                "additionalProperties": false
                                            }
                                        }]
                                    }
                                })
                            }
                            other => serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": -32601, "message": format!("method not found: {other}") }
                            }),
                        };
                        let response_body = response.to_string();
                        let wire = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            response_body.len(),
                            response_body
                        );
                        socket
                            .write_all(wire.as_bytes())
                            .await
                            .expect("write response");
                        if tools_list_seen {
                            break;
                        }
                    }
                    assert!(tools_list_seen, "requests={requests:#?}");
                    requests
                });

                const SERVER: &str = "streamable-http-fixture";
                let config = ScopedMcpServerConfig {
                    name: None,
                    scope: crate::services::mcp::types::ConfigScope::User,
                    transport: Transport::Http,
                    command: None,
                    args: Vec::new(),
                    env: None,
                    url: Some(format!("http://{addr}/mcp")),
                    headers: None,
                    headers_helper: None,
                    oauth: None,
                    ide_running_in_windows: None,
                    ide_name: None,
                    auth_token: None,
                    id: None,
                    plugin_source: None,
                };
                let discovery = runtime::reconnect_mcp_server_impl(SERVER, &config).await;
                assert_eq!(
                    discovery.server.connection_type(),
                    McpServerConnectionType::Connected
                );
                assert_eq!(server_version(&discovery.server), Some("1.0.0"));
                assert_eq!(tool_names(&discovery.tools), vec!["lookup"]);
                assert_eq!(discovery.tools[0].mcp_description, "Lookup docs over HTTP MCP");
                assert_eq!(discovery.server.config().transport, Transport::Http);
                runtime::clear_server_cache(SERVER, None).await;
                let _requests = server.await.expect("fixture server task");
            });
    }

    #[test]
    fn legacy_sse_connects_and_discovers_tools_from_live_server() {
        legacy_sse_live_server(false);
    }

    /// The SDK's `send` (`sse.js:174-195`) reads a POST's body only when the
    /// status is not ok, and otherwise cancels it: a server that answers
    /// 202 and never ends the body still connects and lists its tools — no
    /// POST waits on its body, nor runs into the 60 s request timeout.
    #[test]
    fn legacy_sse_post_answers_need_not_end_like_official() {
        legacy_sse_live_server(true);
    }

    fn legacy_sse_live_server(hold_post_bodies: bool) {
        let _guard = TEST_ENV_LOCK.lock().unwrap();

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                use tokio::net::{TcpListener, TcpStream};
                use tokio::sync::mpsc;

                async fn read_http_request(socket: &mut TcpStream) -> String {
                    let mut buffer = Vec::new();
                    let mut temp = [0_u8; 1024];
                    let mut content_length = None::<usize>;
                    loop {
                        let read = socket.read(&mut temp).await.expect("read request");
                        if read == 0 {
                            break;
                        }
                        buffer.extend_from_slice(&temp[..read]);
                        let raw = String::from_utf8_lossy(&buffer);
                        if let Some(header_end) = raw.find("\r\n\r\n") {
                            if content_length.is_none() {
                                content_length = raw[..header_end].lines().find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    name.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse::<usize>().ok())
                                        .flatten()
                                });
                            }
                            let needed = header_end + 4 + content_length.unwrap_or(0);
                            if buffer.len() >= needed {
                                break;
                            }
                        }
                    }
                    String::from_utf8_lossy(&buffer).to_string()
                }
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind legacy SSE fixture");
                let addr = listener.local_addr().expect("fixture address");
                let server = tokio::spawn(async move {
                    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
                    let (mut sse_socket, _) = listener.accept().await.expect("accept SSE GET");
                    let get_request = read_http_request(&mut sse_socket).await;
                    assert!(get_request.starts_with("GET /sse HTTP/1.1"), "{get_request}");
                    assert!(
                        get_request.to_ascii_lowercase().contains("accept: text/event-stream"),
                        "{get_request}"
                    );
                    sse_socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\nevent: endpoint\ndata: /messages\r\n\r\n",
                        )
                        .await
                        .expect("write SSE endpoint event");

                    let writer = tokio::spawn(async move {
                        while let Some(payload) = rx.recv().await {
                            let event = format!("event: message\ndata: {payload}\r\n\r\n");
                            if sse_socket.write_all(event.as_bytes()).await.is_err() {
                                break;
                            }
                        }
                    });

                    let mut requests = Vec::<String>::new();
                    let mut tools_list_seen = false;
                    // POST connections whose answer's body is left open.
                    let mut held = Vec::new();
                    for _ in 0..4 {
                        let (mut socket, _) = listener.accept().await.expect("accept POST");
                        let raw = read_http_request(&mut socket).await;
                        assert!(raw.starts_with("POST /messages HTTP/1.1"), "{raw}");
                        let body = raw.split("\r\n\r\n").nth(1).unwrap_or_default();
                        let message: serde_json::Value =
                            serde_json::from_str(body).expect("MCP JSON-RPC POST body");
                        requests.push(raw);
                        let method = message
                            .get("method")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default();
                        let id = message.get("id").cloned().unwrap_or(serde_json::Value::Null);
                        match method {
                            "initialize" => {
                                tx.send(
                                    serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": {
                                            "protocolVersion": "2025-11-25",
                                            "capabilities": { "tools": {} },
                                            "serverInfo": { "name": "legacy-sse-fixture", "version": "1.0.0" }
                                        }
                                    })
                                    .to_string(),
                                )
                                .expect("queue initialize response");
                            }
                            "notifications/initialized" => {}
                            "tools/list" => {
                                tools_list_seen = true;
                                tx.send(
                                    serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": {
                                            "tools": [{
                                                "name": "search",
                                                "description": "Search docs over SSE MCP",
                                                "inputSchema": {
                                                    "type": "object",
                                                    "properties": { "query": { "type": "string" } },
                                                    "additionalProperties": false
                                                }
                                            }]
                                        }
                                    })
                                    .to_string(),
                                )
                                .expect("queue tools/list response");
                            }
                            other => {
                                tx.send(
                                    serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "error": { "code": -32601, "message": format!("method not found: {other}") }
                                    })
                                    .to_string(),
                                )
                                .expect("queue error response");
                            }
                        }
                        if hold_post_bodies {
                            socket
                                .write_all(b"HTTP/1.1 202 Accepted\r\nTransfer-Encoding: chunked\r\n\r\n8\r\nAccepted\r\n")
                                .await
                                .expect("write POST response head");
                            held.push(socket);
                        } else {
                            socket
                                .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await
                                .expect("write POST response");
                        }
                        if tools_list_seen {
                            break;
                        }
                    }
                    assert!(tools_list_seen, "requests={requests:#?}");
                    // `response.body?.cancel()`: the client closes each
                    // POST's connection once it has the headers, the body
                    // left unread.
                    for socket in &mut held {
                        let mut rest = [0_u8; 64];
                        let read = tokio::time::timeout(
                            std::time::Duration::from_secs(10),
                            socket.read(&mut rest),
                        )
                        .await
                        .expect("the client closed the POST connection");
                        assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
                    }
                    drop(held);
                    drop(tx);
                    let _ = writer.await;
                    requests
                });

                const SERVER: &str = "legacy-sse-fixture";
                let config = ScopedMcpServerConfig {
                    name: None,
                    scope: crate::services::mcp::types::ConfigScope::User,
                    transport: Transport::Sse,
                    command: None,
                    args: Vec::new(),
                    env: None,
                    url: Some(format!("http://{addr}/sse")),
                    headers: None,
                    headers_helper: None,
                    oauth: None,
                    ide_running_in_windows: None,
                    ide_name: None,
                    auth_token: None,
                    id: None,
                    plugin_source: None,
                };
                let discovery = runtime::reconnect_mcp_server_impl(SERVER, &config).await;
                assert_eq!(
                    discovery.server.connection_type(),
                    McpServerConnectionType::Connected
                );
                assert_eq!(server_version(&discovery.server), Some("1.0.0"));
                assert_eq!(tool_names(&discovery.tools), vec!["search"]);
                assert_eq!(discovery.tools[0].mcp_description, "Search docs over SSE MCP");
                assert_eq!(discovery.server.config().transport, Transport::Sse);
                runtime::clear_server_cache(SERVER, None).await;
                let requests = server.await.expect("fixture server task");
                // `_commonHeaders` (`sse.js:50-66`): the protocol version once
                // the initialize result set it; `wrapFetchWithTimeout` adds the
                // Streamable HTTP Accept value to a POST without one.
                let header = |raw: &str, name: &str| {
                    raw.split("\r\n\r\n").next().unwrap_or_default().lines().find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.eq_ignore_ascii_case(name).then(|| value.trim().to_string())
                    })
                };
                assert_eq!(header(&requests[0], "mcp-protocol-version"), None);
                assert_eq!(
                    header(&requests[1], "mcp-protocol-version").as_deref(),
                    Some("2025-11-25")
                );
                for request in &requests {
                    assert_eq!(
                        header(request, "content-type").as_deref(),
                        Some("application/json")
                    );
                    assert_eq!(
                        header(request, "accept").as_deref(),
                        Some("application/json, text/event-stream")
                    );
                }
            });
    }

    #[test]
    fn websocket_connects_and_discovers_tools_from_live_server() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                use futures::{SinkExt, StreamExt};
                use tokio::net::TcpListener;
                use tokio_tungstenite::accept_hdr_async;
                use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
                use tokio_tungstenite::tungstenite::protocol::Message;
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind WebSocket fixture");
                let addr = listener.local_addr().expect("fixture address");
                let server = tokio::spawn(async move {
                    let (stream, _) = listener.accept().await.expect("accept WebSocket");
                    let mut websocket = accept_hdr_async(
                        stream,
                        |request: &Request, mut response: Response| {
                            assert_eq!(request.uri().path(), "/mcp");
                            assert!(
                                request
                                    .headers()
                                    .get("sec-websocket-protocol")
                                    .and_then(|value| value.to_str().ok())
                                    .is_some_and(|value| value.split(',').any(|part| part.trim() == "mcp")),
                                "request={request:?}"
                            );
                            response.headers_mut().insert(
                                "Sec-WebSocket-Protocol",
                                http::HeaderValue::from_static("mcp"),
                            );
                            Ok(response)
                        },
                    )
                    .await
                    .expect("accept WebSocket handshake");

                    let mut initialized_seen = false;
                    let mut tools_list_seen = false;
                    while let Some(message) = websocket.next().await {
                        let message = message.expect("websocket message");
                        let Message::Text(payload) = message else {
                            continue;
                        };
                        let message: serde_json::Value =
                            serde_json::from_str(&payload).expect("MCP JSON-RPC websocket body");
                        let method = message
                            .get("method")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default();
                        let id = message.get("id").cloned().unwrap_or(serde_json::Value::Null);
                        match method {
                            "initialize" => {
                                websocket
                                    .send(Message::Text(
                                        serde_json::json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": {
                                                "protocolVersion": "2025-11-25",
                                                "capabilities": { "tools": {} },
                                                "serverInfo": { "name": "websocket-fixture", "version": "1.0.0" }
                                            }
                                        })
                                        .to_string()
                                        .into(),
                                    ))
                                    .await
                                    .expect("send initialize response");
                            }
                            "notifications/initialized" => {
                                initialized_seen = true;
                            }
                            "tools/list" => {
                                tools_list_seen = true;
                                websocket
                                    .send(Message::Text(
                                        serde_json::json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": {
                                                "tools": [{
                                                    "name": "inspect",
                                                    "description": "Inspect docs over WebSocket MCP",
                                                    "inputSchema": {
                                                        "type": "object",
                                                        "properties": { "query": { "type": "string" } },
                                                        "additionalProperties": false
                                                    }
                                                }]
                                            }
                                        })
                                        .to_string()
                                        .into(),
                                    ))
                                    .await
                                    .expect("send tools/list response");
                                break;
                            }
                            other => {
                                websocket
                                    .send(Message::Text(
                                        serde_json::json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "error": { "code": -32601, "message": format!("method not found: {other}") }
                                        })
                                        .to_string()
                                        .into(),
                                    ))
                                    .await
                                    .expect("send error response");
                            }
                        }
                    }
                    assert!(initialized_seen);
                    assert!(tools_list_seen);
                    let _ = websocket.close(None).await;
                });

                const SERVER: &str = "websocket-fixture";
                let config = ScopedMcpServerConfig {
                    name: None,
                    scope: crate::services::mcp::types::ConfigScope::User,
                    transport: Transport::Ws,
                    command: None,
                    args: Vec::new(),
                    env: None,
                    url: Some(format!("ws://{addr}/mcp")),
                    headers: None,
                    headers_helper: None,
                    oauth: None,
                    ide_running_in_windows: None,
                    ide_name: None,
                    auth_token: None,
                    id: None,
                    plugin_source: None,
                };
                let discovery = runtime::reconnect_mcp_server_impl(SERVER, &config).await;
                assert_eq!(
                    discovery.server.connection_type(),
                    McpServerConnectionType::Connected
                );
                assert_eq!(server_version(&discovery.server), Some("1.0.0"));
                assert_eq!(tool_names(&discovery.tools), vec!["inspect"]);
                assert_eq!(
                    discovery.tools[0].mcp_description,
                    "Inspect docs over WebSocket MCP"
                );
                assert_eq!(discovery.server.config().transport, Transport::Ws);
                runtime::clear_server_cache(SERVER, None).await;
                server.await.expect("fixture server task");
            });
    }

    #[test]
    fn streamable_http_401_challenge_returns_unavailable_without_credential_or_auth_cache_write() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let config_home =
            std::env::temp_dir().join(format!("cometix-mcp-http-401-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&config_home).expect("create config home");
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                use tokio::net::TcpListener;
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind streamable HTTP auth fixture");
                let addr = listener.local_addr().expect("fixture address");
                let server = tokio::spawn(async move {
                    let (mut socket, _) = listener.accept().await.expect("accept initialize POST");
                    let mut buffer = Vec::new();
                    let mut temp = [0_u8; 1024];
                    let mut content_length = None::<usize>;
                    loop {
                        let read = socket.read(&mut temp).await.expect("read request");
                        if read == 0 {
                            break;
                        }
                        buffer.extend_from_slice(&temp[..read]);
                        let raw = String::from_utf8_lossy(&buffer);
                        if let Some(header_end) = raw.find("\r\n\r\n") {
                            if content_length.is_none() {
                                content_length = raw[..header_end].lines().find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    name.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse::<usize>().ok())
                                        .flatten()
                                });
                            }
                            let needed = header_end + 4 + content_length.unwrap_or(0);
                            if buffer.len() >= needed {
                                break;
                            }
                        }
                    }
                    let raw = String::from_utf8_lossy(&buffer).to_string();
                    assert!(raw.starts_with("POST /mcp HTTP/1.1"), "{raw}");
                    assert!(raw.contains("initialize"), "{raw}");
                    socket
                        .write_all(
                            b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer error=\"insufficient_scope\", scope=\"admin write\", resource_metadata=\"/.well-known/oauth-protected-resource/mcp\"\r\nContent-Length: 12\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nunauthorized",
                        )
                        .await
                        .expect("write auth challenge");
                });

                const SERVER: &str = "http-auth-fixture";
                let server_url = format!("http://{addr}/mcp");
                let config = ScopedMcpServerConfig {
                    name: None,
                    scope: crate::services::mcp::types::ConfigScope::User,
                    transport: Transport::Http,
                    command: None,
                    args: Vec::new(),
                    env: None,
                    url: Some(server_url.clone()),
                    headers: None,
                    headers_helper: None,
                    oauth: Some(serde_json::json!({"clientId":"client"})),
                    ide_running_in_windows: None,
                    ide_name: None,
                    auth_token: None,
                    id: None,
                    plugin_source: None,
                };
                let client = runtime::connect_to_server(SERVER, &config).await;
                // The transport's `auth()` meets the closed gate at its first
                // discovery request; the connection fails with that refusal.
                assert_eq!(client.connection_type(), McpServerConnectionType::Failed);
                let error = failed_error(&client).unwrap_or_default();
                assert!(
                    error.contains(
                        crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_UNAVAILABLE_MESSAGE
                    ),
                    "{error}"
                );
                server.await.expect("fixture server task");
                assert!(!config_home.join(get_storage_file_name()).exists());
                assert!(!config_home.join("mcp-needs-auth-cache.json").exists());
            });

        let _ = std::fs::remove_dir_all(config_home);
    }

    #[test]
    fn streamable_http_call_mcp_tool_uses_live_peer_and_meta() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                use tokio::net::TcpListener;

                async fn read_http_request(socket: &mut tokio::net::TcpStream) -> String {
                    let mut buffer = Vec::new();
                    let mut temp = [0_u8; 1024];
                    let mut content_length = None::<usize>;
                    loop {
                        let read = socket.read(&mut temp).await.expect("read request");
                        if read == 0 {
                            break;
                        }
                        buffer.extend_from_slice(&temp[..read]);
                        let raw = String::from_utf8_lossy(&buffer);
                        if let Some(header_end) = raw.find("\r\n\r\n") {
                            if content_length.is_none() {
                                content_length = raw[..header_end].lines().find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    name.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse::<usize>().ok())
                                        .flatten()
                                });
                            }
                            let needed = header_end + 4 + content_length.unwrap_or(0);
                            if buffer.len() >= needed {
                                break;
                            }
                        }
                    }
                    String::from_utf8_lossy(&buffer).to_string()
                }
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind streamable HTTP call fixture");
                let addr = listener.local_addr().expect("fixture address");
                let server = tokio::spawn(async move {
                    let mut tool_call_seen = false;
                    for _ in 0..8 {
                        let (mut socket, _) = listener.accept().await.expect("accept request");
                        let raw = read_http_request(&mut socket).await;
                        if raw.starts_with("GET ") {
                            socket
                                .write_all(
                                    b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .await
                                .expect("refuse the event stream");
                            continue;
                        }
                        let body = raw.split("\r\n\r\n").nth(1).unwrap_or_default();
                        let message: serde_json::Value =
                            serde_json::from_str(body).unwrap_or_else(|_| serde_json::json!({}));
                        let method = message
                            .get("method")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default();
                        let id = message.get("id").cloned().unwrap_or(serde_json::Value::Null);
                        let response = match method {
                            "initialize" => serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "protocolVersion": "2025-11-25",
                                    "capabilities": { "tools": {} },
                                    "serverInfo": { "name": "streamable-http-call-fixture", "version": "1.0.0" }
                                }
                            }),
                            "notifications/initialized" => {
                                socket
                                    .write_all(
                                        b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                    )
                                    .await
                                    .expect("write initialized response");
                                continue;
                            }
                            "tools/list" => serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "tools": [{
                                        "name": "lookup",
                                        "description": "Lookup docs over HTTP MCP",
                                        "inputSchema": {
                                            "type": "object",
                                            "properties": { "query": { "type": "string" } },
                                            "additionalProperties": false
                                        }
                                    }]
                                }
                            }),
                            "tools/call" => {
                                tool_call_seen = true;
                                assert_eq!(
                                    message["params"]["name"].as_str(),
                                    Some("lookup")
                                );
                                assert_eq!(
                                    message["params"]["arguments"]["query"].as_str(),
                                    Some("manual")
                                );
                                assert_eq!(
                                    message["params"]["_meta"]["claudecode/toolUseId"].as_str(),
                                    Some("toolu_http")
                                );
                                serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "content": [{ "type": "text", "text": "lookup:manual:toolu_http" }]
                                    }
                                })
                            }
                            other => serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": -32601, "message": format!("method not found: {other}") }
                            }),
                        };
                        let response_body = response.to_string();
                        let wire = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            response_body.len(),
                            response_body
                        );
                        socket
                            .write_all(wire.as_bytes())
                            .await
                            .expect("write response");
                        if tool_call_seen {
                            break;
                        }
                    }
                    assert!(tool_call_seen);
                });

                const SERVER: &str = "streamable-http-call-fixture";
                let config = ScopedMcpServerConfig {
                    name: None,
                    scope: crate::services::mcp::types::ConfigScope::User,
                    transport: Transport::Http,
                    command: None,
                    args: Vec::new(),
                    env: None,
                    url: Some(format!("http://{addr}/mcp")),
                    headers: None,
                    headers_helper: None,
                    oauth: None,
                    ide_running_in_windows: None,
                    ide_name: None,
                    auth_token: None,
                    id: None,
                    plugin_source: None,
                };
                let discovery = runtime::reconnect_mcp_server_impl(SERVER, &config).await;
                assert_eq!(
                    discovery.server.connection_type(),
                    McpServerConnectionType::Connected
                );
                assert_eq!(discovery.tools.len(), 1);
                // The call goes out on the client the tool was fetched from.
                let content = runtime::call_mcp_tool_with_elicitation(
                    &bound_client(&discovery.tools[0]).client,
                    "lookup",
                    Map::from_iter([("query".to_string(), Value::String("manual".to_string()))]),
                    Some(mcp_tool_use_id_meta("toolu_http")),
                    &crate::tool::AbortController::default(),
                    &crate::tool::AppStoreRef::default(),
                    None,
                    crate::tool::HandleElicitationCallback::default(),
                )
                .await
                .expect("HTTP MCP tool call should succeed")
                .content
                .expect("nothing aborted the call");
                assert_eq!(
                    content[0]["text"].as_str(),
                    Some("lookup:manual:toolu_http")
                );
                runtime::clear_server_cache(SERVER, None).await;
                server.await.expect("fixture server task");
            });
    }

    /// An `http` MCP server at `/mcp` behind its own authorization server,
    /// both answered by one [`FakeOAuthServer`] with the gate open. The MCP
    /// server takes a request whose `Authorization` `accepts` lets through
    /// and answers `initialize`, `notifications/initialized` and
    /// `tools/list`; anything else gets `accepts`' refusal.
    mod http_auth_fixture {
        use super::*;
        use crate::utils::test_env::{FakeOAuthReply, FakeOAuthServer};

        pub(super) const SERVER: &str = "docs";

        pub(super) fn config(server: &FakeOAuthServer) -> ScopedMcpServerConfig {
            ScopedMcpServerConfig {
                name: None,
                scope: crate::services::mcp::types::ConfigScope::User,
                transport: Transport::Http,
                command: None,
                args: Vec::new(),
                env: None,
                url: Some(format!("{}/mcp", server.base_url())),
                headers: Some(indexmap::IndexMap::from([(
                    "X-Docs".to_string(),
                    "static".to_string(),
                )])),
                headers_helper: None,
                oauth: None,
                ide_running_in_windows: None,
                ide_name: None,
                auth_token: None,
                id: None,
                plugin_source: None,
            }
        }

        /// No session ingress token from the host: none in the environment,
        /// no file descriptor, and the well-known file somewhere empty.
        pub(super) fn without_session_ingress(server: &FakeOAuthServer) -> [EnvVarGuard; 3] {
            [
                EnvVarGuard::unset("CLAUDE_CODE_SESSION_ACCESS_TOKEN"),
                EnvVarGuard::unset("CLAUDE_CODE_WEBSOCKET_AUTH_FILE_DESCRIPTOR"),
                EnvVarGuard::set(
                    "CLAUDE_SESSION_INGRESS_TOKEN_FILE",
                    server.config_home().join("no-session-ingress-token"),
                ),
            ]
        }

        /// The same server over the legacy SSE transport, at `/sse`, with
        /// protected resource metadata of its own (the resource must match
        /// the URL, `selectResourceURL`).
        pub(super) fn sse_config(server: &FakeOAuthServer) -> ScopedMcpServerConfig {
            let base = server.base_url();
            server.respond(
                "GET /.well-known/oauth-protected-resource/sse",
                200,
                serde_json::json!({
                    "resource": format!("{base}/sse"),
                    "authorization_servers": [base],
                    "scopes_supported": ["mcp:read"],
                })
                .to_string(),
            );
            ScopedMcpServerConfig {
                transport: Transport::Sse,
                url: Some(format!("{base}/sse")),
                ..config(server)
            }
        }

        /// A 401 pointing at the SSE server's protected resource metadata.
        pub(super) fn sse_unauthorized(server: &FakeOAuthServer) -> FakeOAuthReply {
            FakeOAuthReply {
                status: 401,
                headers: vec![(
                    "WWW-Authenticate".to_string(),
                    format!(
                        r#"Bearer resource_metadata="{}/.well-known/oauth-protected-resource/sse""#,
                        server.base_url()
                    ),
                )],
                body: r#"{"error":"invalid_token"}"#.to_string(),
            }
        }

        /// An event stream that advertises `endpoint` and then ends.
        pub(super) fn sse_endpoint(endpoint: &str) -> FakeOAuthReply {
            FakeOAuthReply {
                status: 200,
                headers: vec![("content-type".to_string(), "text/event-stream".to_string())],
                body: format!("event: endpoint\ndata: {endpoint}\n\n"),
            }
        }

        pub(super) fn server_key(config: &ScopedMcpServerConfig) -> String {
            crate::services::mcp::auth::get_server_key(
                SERVER,
                if config.transport == Transport::Sse {
                    "sse"
                } else {
                    "http"
                },
                config.url.as_deref().unwrap(),
                config.headers.as_ref(),
            )
        }

        pub(super) fn resource_metadata_url(server: &FakeOAuthServer) -> String {
            format!(
                "{}/.well-known/oauth-protected-resource/mcp",
                server.base_url()
            )
        }

        /// A 401 pointing at the protected resource metadata.
        pub(super) fn unauthorized(server: &FakeOAuthServer) -> FakeOAuthReply {
            FakeOAuthReply {
                status: 401,
                headers: vec![(
                    "WWW-Authenticate".to_string(),
                    format!(
                        r#"Bearer resource_metadata="{}""#,
                        resource_metadata_url(server)
                    ),
                )],
                body: r#"{"error":"invalid_token"}"#.to_string(),
            }
        }

        pub(super) fn serve_mcp(
            server: &FakeOAuthServer,
            accepts: impl Fn(Option<&str>) -> Result<(), FakeOAuthReply> + Send + Sync + 'static,
        ) {
            server.respond_with("POST /mcp", move |request| {
                if let Err(refusal) = accepts(request.header("authorization")) {
                    return refusal;
                }
                let message: serde_json::Value =
                    serde_json::from_str(&request.body).unwrap_or_default();
                let id = message.get("id").cloned().unwrap_or_default();
                let result = match message["method"].as_str().unwrap_or_default() {
                    "initialize" => serde_json::json!({
                        "protocolVersion": "2025-06-18",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "docs-fixture", "version": "1.0.0" },
                    }),
                    "tools/list" => serde_json::json!({ "tools": [] }),
                    _ => {
                        return FakeOAuthReply {
                            status: 202,
                            headers: Vec::new(),
                            body: String::new(),
                        };
                    }
                };
                FakeOAuthReply {
                    status: 200,
                    headers: Vec::new(),
                    body: serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result })
                        .to_string(),
                }
            });
            server.respond("GET /mcp", 405, "");
            server.respond("DELETE /mcp", 405, "");
        }

        /// RFC 9728 metadata naming the fake as the authorization server,
        /// its RFC 8414 metadata with registration, and a token endpoint
        /// that issues `mcp-new`.
        pub(super) fn serve_authorization_server(server: &FakeOAuthServer) {
            let base = server.base_url();
            server.respond(
                "GET /.well-known/oauth-protected-resource/mcp",
                200,
                serde_json::json!({
                    "resource": format!("{base}/mcp"),
                    "authorization_servers": [base],
                    "scopes_supported": ["mcp:read"],
                })
                .to_string(),
            );
            server.respond(
                "GET /.well-known/oauth-authorization-server",
                200,
                serde_json::json!({
                    "issuer": base,
                    "authorization_endpoint": format!("{base}/authorize"),
                    "token_endpoint": format!("{base}/token"),
                    "registration_endpoint": format!("{base}/register"),
                    "response_types_supported": ["code"],
                    "code_challenge_methods_supported": ["S256"],
                })
                .to_string(),
            );
            server.respond(
                "POST /register",
                201,
                serde_json::json!({
                    "client_id": "dcr-client",
                    "redirect_uris": ["http://localhost:3118/callback"],
                })
                .to_string(),
            );
            server.respond(
                "POST /token",
                200,
                serde_json::json!({
                    "access_token": "mcp-new",
                    "token_type": "Bearer",
                    "expires_in": 3600,
                    "refresh_token": "mcp-refresh-2",
                })
                .to_string(),
            );
        }

        /// The server's stored entry: a token good for an hour with its
        /// refresh token and scope, and the registered client.
        pub(super) fn store_tokens(server: &FakeOAuthServer, config: &ScopedMcpServerConfig) {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64;
            let store = serde_json::json!({
                "mcpOAuth": {
                    server_key(config): {
                        "serverName": SERVER,
                        "serverUrl": config.url,
                        "accessToken": "mcp-old",
                        "refreshToken": "mcp-refresh-1",
                        "expiresAt": now_ms + 3_600_000,
                        "scope": "mcp:read",
                        "clientId": "stored-client",
                    }
                }
            });
            std::fs::write(
                server.config_home().join(get_storage_file_name()),
                store.to_string(),
            )
            .unwrap();
        }

        pub(super) fn stored_entry(
            server: &FakeOAuthServer,
            config: &ScopedMcpServerConfig,
        ) -> serde_json::Value {
            let store: serde_json::Value = serde_json::from_str(
                &std::fs::read_to_string(server.config_home().join(get_storage_file_name()))
                    .unwrap(),
            )
            .unwrap();
            store["mcpOAuth"][server_key(config)].clone()
        }

        pub(super) fn routes(server: &FakeOAuthServer) -> Vec<String> {
            server
                .requests()
                .iter()
                .map(|request| format!("{} {}", request.method, request.path))
                .collect()
        }
    }

    /// The SDK's `send` on a 401 (`streamableHttp.js:314-335`): `auth()`
    /// with the challenge's resource metadata finds the authorization
    /// server, registers a client (RFC 7591) and, with no tokens to refresh,
    /// redirects — a transport's provider persisting the scope it would ask
    /// for and going no further — so the connection needs authentication
    /// (CC `client.ts:1110-1123`). Its requests go through `_fetchWithInit`,
    /// carrying the server's own headers.
    #[test]
    fn an_http_server_without_tokens_registers_a_client_then_needs_auth() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let _ingress = without_session_ingress(&server);
        let config = config(&server);
        let refusal = unauthorized(&server);
        serve_mcp(&server, move |_| Err(refusal.clone()));
        serve_authorization_server(&server);

        block_on_with_process_runtime(async {
            let client = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(
                client.connection_type(),
                McpServerConnectionType::NeedsAuth,
                "{:?}",
                failed_error(&client)
            );
            runtime::clear_server_cache(SERVER, None).await;
        });

        assert_eq!(
            routes(&server)[..4],
            [
                "POST /mcp",
                "GET /.well-known/oauth-protected-resource/mcp",
                "GET /.well-known/oauth-authorization-server",
                "POST /register",
            ]
        );
        assert!(!routes(&server).contains(&"POST /token".to_string()));
        let requests = server.requests();
        assert_eq!(requests[0].header("authorization"), None);
        for discovery in &requests[1..4] {
            assert_eq!(discovery.header("x-docs"), Some("static"), "{discovery:?}");
        }
        // `wrapFetchWithTimeout` gives a POST without one the Streamable HTTP
        // Accept value.
        assert_eq!(
            requests[3].header("accept"),
            Some("application/json, text/event-stream")
        );
        let registration: serde_json::Value = serde_json::from_str(&requests[3].body).unwrap();
        assert_eq!(
            registration,
            serde_json::json!({
                "client_name": "Claude Code (docs)",
                "redirect_uris": ["http://localhost:3118/callback"],
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none",
            })
        );
        let entry = stored_entry(&server, &config);
        assert_eq!(entry["clientId"], "dcr-client");
        assert_eq!(entry["accessToken"], "");
        assert_eq!(entry["expiresAt"], 0);
        assert_eq!(
            entry["discoveryState"],
            serde_json::json!({
                "authorizationServerUrl": server.base_url(),
                "resourceMetadataUrl": resource_metadata_url(&server),
            })
        );
        assert_eq!(entry["stepUpScope"], "mcp:read");
        assert!(runtime::is_mcp_auth_cached(SERVER));
        assert!(
            crate::services::analytics::queued_events_for_test()
                .iter()
                .any(|(name, metadata)| name == "tengu_mcp_server_needs_auth"
                    && metadata["transportType"] == "http")
        );
    }

    /// The SDK's `send` takes any 401 to `auth()`, a challenge or not
    /// (`streamableHttp.js:314-335`). Without a challenge or protected
    /// resource metadata, discovery falls back from the path-aware URL to
    /// the root one and then to the server's own origin as the authorization
    /// server (`auth.js:651-674`), which registers the client; the redirect
    /// has no scope to persist.
    #[test]
    fn an_http_401_without_a_challenge_still_authorizes_then_needs_auth() {
        a_bare_401_authorizes_then_needs_auth("unauthorized");
    }

    /// The same 401 whose body is a JSON-RPC error: still the
    /// authorization's, whatever its body says (`streamableHttp.js:312-335`)
    /// — rmcp's own client would hand the error back as the answer.
    #[test]
    fn an_http_401_with_a_json_rpc_error_body_still_authorizes_then_needs_auth() {
        a_bare_401_authorizes_then_needs_auth(
            r#"{"jsonrpc":"2.0","id":0,"error":{"code":-32001,"message":"Unauthorized"}}"#,
        );
    }

    /// A 401 from the claude.ai proxy whose body is a JSON-RPC error is a
    /// `StreamableHTTPError` of code 401: an auth error by CC's
    /// `errorCode === 401` (`client.ts:3195-3198`), though its message names
    /// nothing of auth, so only the status can say so.
    #[test]
    fn a_claude_ai_proxy_401_with_a_json_rpc_error_body_is_an_auth_error() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        server.respond(
            "POST /mcp",
            401,
            r#"{"jsonrpc":"2.0","id":0,"error":{"code":-32600,"message":"Rejected"}}"#,
        );

        block_on_with_process_runtime(async {
            let proxy_url = format!("{}/mcp", server.base_url());
            let error = runtime::claude_ai_proxy_http_error(SERVER, &proxy_url, "token".into())
                .await
                .expect("the proxy connected through a 401");
            assert!(runtime::is_auth_error(&error), "{error:#}");
        });

        assert_eq!(routes(&server), ["POST /mcp"]);
    }

    /// The proxy's transport has no auth provider, so the SDK reads no 403
    /// challenge (`send`, `:336`) and throws the status; CC's auth test is the
    /// 401 code (`client.ts:3195-3198`): a 403 asking for more scope is no
    /// auth error.
    #[test]
    fn a_claude_ai_proxy_403_with_a_scope_challenge_is_not_an_auth_error() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        server.respond_with("POST /mcp", |_| crate::utils::test_env::FakeOAuthReply {
            status: 403,
            headers: vec![(
                "www-authenticate".to_string(),
                r#"Bearer error="insufficient_scope", scope="admin""#.to_string(),
            )],
            body: "forbidden".to_string(),
        });

        block_on_with_process_runtime(async {
            let proxy_url = format!("{}/mcp", server.base_url());
            let error = runtime::claude_ai_proxy_http_error(SERVER, &proxy_url, "token".into())
                .await
                .expect("the proxy connected through a 403");
            assert!(!runtime::is_auth_error(&error), "{error:#}");
        });

        assert_eq!(routes(&server), ["POST /mcp"]);
    }

    /// CC `client.ts:363-422` `createClaudeAiProxyFetch`: a 401 is retried
    /// once when the token changed under the request. An environment token
    /// has nothing to refresh, so `handleOAuth401Error` reports no change
    /// (`tokenChanged: false`); the re-read then finds the token another
    /// writer set, and the retry with it connects.
    #[test]
    fn a_claude_ai_proxy_401_retries_with_the_token_set_meanwhile() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "token-a");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::clone(&sent);
        serve_mcp(&server, move |authorization| {
            seen.lock()
                .unwrap()
                .push(authorization.unwrap_or_default().to_string());
            if authorization == Some("Bearer token-a") {
                crate::utils::process_env::set("CLAUDE_CODE_OAUTH_TOKEN", "token-b");
                return Err(crate::utils::test_env::FakeOAuthReply {
                    status: 401,
                    headers: Vec::new(),
                    body: "unauthorized".to_string(),
                });
            }
            Ok(())
        });

        block_on_with_process_runtime(async {
            let proxy_url = format!("{}/mcp", server.base_url());
            let error = runtime::claude_ai_proxy_http_connect_error(SERVER, &proxy_url).await;
            assert!(error.is_none(), "{error:?}");
        });

        let sent = sent.lock().unwrap().clone();
        assert_eq!(sent[..2], ["Bearer token-a", "Bearer token-b"], "{sent:?}");
    }

    /// The same 401 with the token unchanged: one request, and its 401 is the
    /// connection's auth error (`client.ts:3195-3198`).
    #[test]
    fn a_claude_ai_proxy_401_with_the_same_token_is_not_retried() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "token-a");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_mcp(&server, |_| {
            Err(crate::utils::test_env::FakeOAuthReply {
                status: 401,
                headers: Vec::new(),
                body: "unauthorized".to_string(),
            })
        });

        block_on_with_process_runtime(async {
            let proxy_url = format!("{}/mcp", server.base_url());
            let error = runtime::claude_ai_proxy_http_connect_error(SERVER, &proxy_url)
                .await
                .expect("the proxy connected through a 401");
            assert!(runtime::is_auth_error(&error), "{error:#}");
        });

        assert_eq!(routes(&server), ["POST /mcp"]);
    }

    /// `doRequest` with no claude.ai token throws before any request
    /// (`client.ts:376-379`).
    #[test]
    fn a_claude_ai_proxy_request_without_a_token_sends_nothing() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _token = EnvVarGuard::unset("CLAUDE_CODE_OAUTH_TOKEN");
        let _descriptor = EnvVarGuard::unset("CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_mcp(&server, |_| Ok(()));

        block_on_with_process_runtime(async {
            let proxy_url = format!("{}/mcp", server.base_url());
            let error = runtime::claude_ai_proxy_http_connect_error(SERVER, &proxy_url)
                .await
                .expect("no token");
            assert!(
                format!("{error:#}").contains("No claude.ai OAuth token available"),
                "{error:#}"
            );
        });

        assert!(routes(&server).is_empty(), "{:?}", routes(&server));
    }

    /// A 401 without a challenge, with `body` as JSON, to the first POST.
    fn a_bare_401_authorizes_then_needs_auth(body: &'static str) {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let _ingress = without_session_ingress(&server);
        let config = config(&server);
        serve_mcp(&server, move |_| {
            Err(crate::utils::test_env::FakeOAuthReply {
                status: 401,
                headers: Vec::new(),
                body: body.to_string(),
            })
        });
        serve_authorization_server(&server);
        server.respond("GET /.well-known/oauth-protected-resource/mcp", 404, "");

        block_on_with_process_runtime(async {
            let client = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(
                client.connection_type(),
                McpServerConnectionType::NeedsAuth,
                "{:?}",
                failed_error(&client)
            );
            runtime::clear_server_cache(SERVER, None).await;
        });

        assert_eq!(
            routes(&server),
            [
                "POST /mcp",
                "GET /.well-known/oauth-protected-resource/mcp",
                "GET /.well-known/oauth-protected-resource",
                "GET /.well-known/oauth-authorization-server",
                "POST /register",
            ]
        );
        let entry = stored_entry(&server, &config);
        assert_eq!(entry["clientId"], "dcr-client");
        assert_eq!(
            entry["discoveryState"],
            serde_json::json!({ "authorizationServerUrl": format!("{}/", server.base_url()) })
        );
        assert_eq!(entry.get("stepUpScope"), None);
        assert!(runtime::is_mcp_auth_cached(SERVER));
    }

    /// Deviation (L2): with the gate closed, the protected resource discovery
    /// `authInternal` makes for a cached state without resource metadata
    /// refuses, and the refusal fails the connection — where the SDK's
    /// `catch {}` (`auth.js:180-186`) would go on to a redirect and
    /// needs-auth.
    #[test]
    fn a_closed_gate_refuses_the_cached_states_resource_discovery() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let _ingress = without_session_ingress(&server);
        let config = config(&server);
        let base = server.base_url();
        let store = serde_json::json!({
            "mcpOAuth": {
                server_key(&config): {
                    "serverName": SERVER,
                    "serverUrl": config.url,
                    "accessToken": "",
                    "expiresAt": 0,
                    "clientId": "stored-client",
                    "discoveryState": {
                        "authorizationServerUrl": base,
                        "authorizationServerMetadata": {
                            "issuer": base,
                            "authorization_endpoint": format!("{base}/authorize"),
                            "token_endpoint": format!("{base}/token"),
                            "response_types_supported": ["code"],
                        },
                    },
                }
            }
        });
        std::fs::write(
            server.config_home().join(get_storage_file_name()),
            store.to_string(),
        )
        .unwrap();
        let refusal = unauthorized(&server);
        serve_mcp(&server, move |_| Err(refusal.clone()));
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);

        block_on_with_process_runtime(async {
            let client = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(client.connection_type(), McpServerConnectionType::Failed);
            let error = failed_error(&client).unwrap_or_default();
            assert!(
                error.contains(
                    crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_UNAVAILABLE_MESSAGE
                ),
                "{error}"
            );
            runtime::clear_server_cache(SERVER, None).await;
        });

        assert_eq!(routes(&server), ["POST /mcp"]);
        assert!(!runtime::is_mcp_auth_cached(SERVER));
    }

    /// A 401 to a stored token that has not expired: the transport's
    /// `auth()` refreshes it (`auth.js` `authInternal`, `:274-296`) and the
    /// message goes again with the new token.
    #[test]
    fn an_http_401_refreshes_the_stored_token_and_sends_again() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let _ingress = without_session_ingress(&server);
        let config = config(&server);
        store_tokens(&server, &config);
        let refusal = unauthorized(&server);
        serve_mcp(&server, move |authorization| {
            if authorization == Some("Bearer mcp-new") {
                Ok(())
            } else {
                Err(refusal.clone())
            }
        });
        serve_authorization_server(&server);
        // `response.json()` decodes as UTF-8 and drops a BOM.
        server.respond(
            "POST /token",
            200,
            "\u{feff}{\"access_token\":\"mcp-new\",\"token_type\":\"Bearer\",\"expires_in\":3600,\"refresh_token\":\"mcp-refresh-2\"}",
        );

        block_on_with_process_runtime(async {
            let client = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(
                client.connection_type(),
                McpServerConnectionType::Connected,
                "{:?}",
                failed_error(&client)
            );
            runtime::clear_server_cache(SERVER, None).await;
        });

        let requests = server.requests();
        assert_eq!(requests[0].header("authorization"), Some("Bearer mcp-old"));
        let token = requests
            .iter()
            .find(|request| request.path == "/token")
            .expect("a refresh");
        let form = url::form_urlencoded::parse(token.body.as_bytes())
            .into_owned()
            .collect::<BTreeMap<_, _>>();
        assert_eq!(form["grant_type"], "refresh_token");
        assert_eq!(form["refresh_token"], "mcp-refresh-1");
        assert_eq!(form["client_id"], "stored-client");
        assert_eq!(form["resource"], format!("{}/mcp", server.base_url()));
        let resent = requests
            .iter()
            .filter(|request| request.path == "/mcp" && request.method == "POST")
            .nth(1)
            .expect("the message again");
        assert_eq!(resent.header("authorization"), Some("Bearer mcp-new"));
        let entry = stored_entry(&server, &config);
        assert_eq!(entry["accessToken"], "mcp-new");
        assert_eq!(entry["refreshToken"], "mcp-refresh-2");
        assert!(!runtime::is_mcp_auth_cached(SERVER));
    }

    /// A 403 `insufficient_scope` (`streamableHttp.js:336-362`): CC's
    /// step-up detection marks the scope pending before the SDK's handler
    /// runs `auth()` (`auth.ts:1344-1374`), so the token is not refreshed —
    /// a refresh cannot raise it — and the redirect persists the scope the
    /// challenge asked for. That `auth()` runs on `_fetch`, without the
    /// server's own headers.
    #[test]
    fn an_http_403_for_more_scope_holds_back_the_refresh_then_needs_auth() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let _ingress = without_session_ingress(&server);
        let config = config(&server);
        store_tokens(&server, &config);
        let challenge = format!(
            r#"Bearer error="insufficient_scope", scope="mcp:write", resource_metadata="{}""#,
            resource_metadata_url(&server)
        );
        serve_mcp(&server, move |_| {
            Err(crate::utils::test_env::FakeOAuthReply {
                status: 403,
                headers: vec![("WWW-Authenticate".to_string(), challenge.clone())],
                body: r#"{"error":"insufficient_scope"}"#.to_string(),
            })
        });
        serve_authorization_server(&server);

        block_on_with_process_runtime(async {
            let client = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(
                client.connection_type(),
                McpServerConnectionType::NeedsAuth,
                "{:?}",
                failed_error(&client)
            );
            runtime::clear_server_cache(SERVER, None).await;
        });

        assert!(!routes(&server).contains(&"POST /token".to_string()));
        let requests = server.requests();
        let discovery = requests
            .iter()
            .filter(|request| request.path.starts_with("/.well-known/"))
            .collect::<Vec<_>>();
        assert!(!discovery.is_empty(), "{:?}", routes(&server));
        for request in discovery {
            assert_eq!(request.header("x-docs"), None, "{request:?}");
        }
        assert_eq!(stored_entry(&server, &config)["stepUpScope"], "mcp:write");
    }

    /// CC `client.ts:829-838`: the server's own `Authorization` is spread
    /// after the provider's — and after the session ingress token, which only
    /// a server without OAuth tokens gets.
    #[test]
    fn an_http_servers_own_authorization_wins_and_ingress_needs_no_oauth_tokens() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _ingress = EnvVarGuard::set("CLAUDE_CODE_SESSION_ACCESS_TOKEN", "ingress-token");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_mcp(&server, |_| Ok(()));
        let connect = |config: ScopedMcpServerConfig| {
            block_on_with_process_runtime(async move {
                let client = runtime::connect_to_server(SERVER, &config).await;
                assert_eq!(
                    client.connection_type(),
                    McpServerConnectionType::Connected,
                    "{:?}",
                    failed_error(&client)
                );
                runtime::clear_server_cache(SERVER, None).await;
            });
        };
        // No OAuth tokens: the ingress token.
        connect(config(&server));
        assert_eq!(
            server.requests()[0].header("authorization"),
            Some("Bearer ingress-token")
        );

        // The first POST from `before` on: the last connection's GET stream
        // may still be on its way.
        let first_post = |before: usize| {
            let requests = server.requests();
            let post = requests[before..]
                .iter()
                .find(|request| request.method == "POST")
                .cloned();
            post.expect("a POST")
        };

        // Stored tokens: the provider's, not the ingress token.
        store_tokens(&server, &config(&server));
        let before = server.requests().len();
        connect(config(&server));
        assert_eq!(
            first_post(before).header("authorization"),
            Some("Bearer mcp-old")
        );

        // The server's own header over both — over stored tokens of its own
        // (the headers are part of the server key).
        let mut own = config(&server);
        own.headers
            .get_or_insert_default()
            .insert("Authorization".to_string(), "Bearer static".to_string());
        store_tokens(&server, &own);
        let before = server.requests().len();
        connect(own);
        let sent = first_post(before);
        assert_eq!(
            sent.headers
                .iter()
                .filter(|(name, _)| name == "authorization")
                .map(|(_, value)| value.as_str())
                .collect::<Vec<_>>(),
            ["Bearer static"]
        );
    }

    /// The SDK's SSE transport on a 401 to its event stream (`sse.js:79-92`):
    /// `auth()` registers a client and, with no tokens, redirects, so the
    /// connection needs authentication (CC `client.ts:1094-1108`). The event
    /// stream's request is CC's own (`client.ts:648-670`): the user agent,
    /// the server's headers and `Accept`, no token yet.
    #[test]
    fn an_sse_server_without_tokens_registers_a_client_then_needs_auth() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let _ingress = without_session_ingress(&server);
        let config = sse_config(&server);
        let refusal = sse_unauthorized(&server);
        server.respond_with("GET /sse", move |_| refusal.clone());
        serve_authorization_server(&server);

        block_on_with_process_runtime(async {
            let client = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(
                client.connection_type(),
                McpServerConnectionType::NeedsAuth,
                "{:?}",
                failed_error(&client)
            );
            runtime::clear_server_cache(SERVER, None).await;
        });

        assert_eq!(
            routes(&server),
            [
                "GET /sse",
                "GET /.well-known/oauth-protected-resource/sse",
                "GET /.well-known/oauth-authorization-server",
                "POST /register",
            ]
        );
        let stream = &server.requests()[0];
        assert_eq!(stream.header("authorization"), None);
        assert_eq!(stream.header("accept"), Some("text/event-stream"));
        assert_eq!(stream.header("x-docs"), Some("static"));
        assert!(stream.header("user-agent").is_some(), "{stream:?}");
        let entry = stored_entry(&server, &config);
        assert_eq!(entry["clientId"], "dcr-client");
        assert_eq!(entry["stepUpScope"], "mcp:read");
        assert!(runtime::is_mcp_auth_cached(SERVER));
        assert!(
            crate::services::analytics::queued_events_for_test()
                .iter()
                .any(|(name, metadata)| name == "tengu_mcp_server_needs_auth"
                    && metadata["transportType"] == "sse")
        );
    }

    /// A 401 to the event stream with a stored token: `auth()` refreshes it
    /// and the transport starts again, the stream's request and then the
    /// message POSTed to the advertised endpoint carrying the new token.
    /// The fake's stream ends after the endpoint, so the connection then
    /// fails waiting for the initialize result.
    #[test]
    fn an_sse_stream_401_refreshes_the_token_and_starts_again() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let _ingress = without_session_ingress(&server);
        let config = sse_config(&server);
        store_tokens(&server, &config);
        let refusal = sse_unauthorized(&server);
        server.respond_with("GET /sse", move |request| {
            if request.header("authorization") == Some("Bearer mcp-new") {
                sse_endpoint("/messages")
            } else {
                refusal.clone()
            }
        });
        server.respond("POST /messages", 202, "");
        serve_authorization_server(&server);

        block_on_with_process_runtime(async {
            runtime::connect_to_server(SERVER, &config).await;
            runtime::clear_server_cache(SERVER, None).await;
        });

        let requests = server.requests();
        let streams = requests
            .iter()
            .filter(|request| request.path == "/sse")
            .map(|request| request.header("authorization"))
            .collect::<Vec<_>>();
        assert_eq!(streams, [Some("Bearer mcp-old"), Some("Bearer mcp-new")]);
        let token = requests
            .iter()
            .find(|request| request.path == "/token")
            .expect("a refresh");
        assert!(
            token.body.contains("refresh_token=mcp-refresh-1"),
            "{token:?}"
        );
        let post = requests
            .iter()
            .find(|request| request.path == "/messages")
            .expect("the initialize POST");
        assert_eq!(post.header("authorization"), Some("Bearer mcp-new"));
        assert_eq!(post.header("content-type"), Some("application/json"));
        assert_eq!(
            post.header("accept"),
            Some("application/json, text/event-stream")
        );
        assert_eq!(post.header("x-docs"), Some("static"));
        assert!(post.body.contains("\"initialize\""), "{post:?}");
        assert_eq!(stored_entry(&server, &config)["accessToken"], "mcp-new");
    }

    /// The SDK's SSE `send` on a 401 (`sse.js:176-191`): `auth()` refreshes
    /// the token and the message is POSTed again with it.
    #[test]
    fn an_sse_post_401_refreshes_the_token_and_sends_again() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let _ingress = without_session_ingress(&server);
        let config = sse_config(&server);
        store_tokens(&server, &config);
        server.respond_with("GET /sse", |_| sse_endpoint("/messages"));
        let refusal = sse_unauthorized(&server);
        server.respond_with("POST /messages", move |request| {
            if request.header("authorization") == Some("Bearer mcp-new") {
                crate::utils::test_env::FakeOAuthReply {
                    status: 202,
                    headers: Vec::new(),
                    body: String::new(),
                }
            } else {
                refusal.clone()
            }
        });
        serve_authorization_server(&server);

        block_on_with_process_runtime(async {
            runtime::connect_to_server(SERVER, &config).await;
            runtime::clear_server_cache(SERVER, None).await;
        });

        let requests = server.requests();
        let posts = requests
            .iter()
            .filter(|request| request.path == "/messages")
            .collect::<Vec<_>>();
        assert_eq!(
            posts
                .iter()
                .map(|post| post.header("authorization"))
                .collect::<Vec<_>>(),
            [Some("Bearer mcp-old"), Some("Bearer mcp-new")]
        );
        assert_eq!(posts[0].body, posts[1].body);
        assert!(routes(&server).contains(&"POST /token".to_string()));
        assert_eq!(stored_entry(&server, &config)["accessToken"], "mcp-new");
    }

    /// An SSE-IDE server has no provider: its 401 is a failed connection
    /// (CC `client.ts:1139-1154`: the IDE failure counted, then thrown), not
    /// needs-auth. The recipe's fence sets a proxy, so `getProxyFetchOptions`
    /// has a dispatcher and CC's event-stream fetch sends the user agent
    /// alone — without the SDK's `Accept` (`client.ts:679-697`).
    #[test]
    fn an_sse_ide_server_401_fails_and_counts_the_ide_failure() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let _ingress = without_session_ingress(&server);
        let config = ScopedMcpServerConfig {
            transport: Transport::SseIde,
            ..sse_config(&server)
        };
        let refusal = sse_unauthorized(&server);
        server.respond_with("GET /sse", move |_| refusal.clone());

        block_on_with_process_runtime(async {
            let client = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(client.connection_type(), McpServerConnectionType::Failed);
            assert_eq!(
                failed_error(&client),
                Some("SSE error: Non-200 status code (401)")
            );
            runtime::clear_server_cache(SERVER, None).await;
        });

        assert_eq!(routes(&server), ["GET /sse"]);
        let stream = &server.requests()[0];
        assert!(stream.header("user-agent").is_some(), "{stream:?}");
        // The fetch's own default (undici's too), not `text/event-stream`.
        assert_eq!(stream.header("accept"), Some("*/*"));
        assert!(!runtime::is_mcp_auth_cached(SERVER));
        assert!(
            crate::services::analytics::queued_events_for_test()
                .iter()
                .any(
                    |(name, metadata)| name == "tengu_mcp_ide_server_connection_failed"
                        && metadata["connectionDurationMs"].is_u64()
                )
        );
    }

    /// A 401 to the initialize POST with no tokens to refresh: the send's
    /// `auth()` registers and redirects, its `UnauthorizedError` fails the
    /// connect from inside the send, and the connection needs
    /// authentication (CC `client.ts:1105-1107`).
    #[test]
    fn an_sse_post_401_without_tokens_needs_auth() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let _ingress = without_session_ingress(&server);
        let config = sse_config(&server);
        server.respond_with("GET /sse", |_| sse_endpoint("/messages"));
        let refusal = sse_unauthorized(&server);
        server.respond_with("POST /messages", move |_| refusal.clone());
        serve_authorization_server(&server);

        block_on_with_process_runtime(async {
            let client = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(
                client.connection_type(),
                McpServerConnectionType::NeedsAuth,
                "{:?}",
                failed_error(&client)
            );
            runtime::clear_server_cache(SERVER, None).await;
        });

        assert_eq!(
            routes(&server),
            [
                "GET /sse",
                "POST /messages",
                "GET /.well-known/oauth-protected-resource/sse",
                "GET /.well-known/oauth-authorization-server",
                "POST /register",
            ]
        );
        assert_eq!(stored_entry(&server, &config)["clientId"], "dcr-client");
        assert!(runtime::is_mcp_auth_cached(SERVER));
    }

    /// `sse.js:100-115`: an endpoint on another origin than the connection's
    /// fails the start, before anything is POSTed.
    #[test]
    fn an_sse_endpoint_on_another_origin_fails_the_connection() {
        use http_auth_fixture::*;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let _ingress = without_session_ingress(&server);
        let config = sse_config(&server);
        server.respond_with("GET /sse", |_| {
            sse_endpoint("http://elsewhere.example/messages")
        });

        block_on_with_process_runtime(async {
            let client = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(client.connection_type(), McpServerConnectionType::Failed);
            assert_eq!(
                failed_error(&client),
                Some("Endpoint origin does not match connection origin: http://elsewhere.example")
            );
            runtime::clear_server_cache(SERVER, None).await;
        });
        assert_eq!(routes(&server), ["GET /sse"]);
    }
}

#[cfg(test)]
mod phase_tp_e_tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type CallReply = dyn Fn(&Value) -> Option<(u16, String)> + Send + Sync;

    /// A streamable HTTP MCP server with one tool, `lookup`, that answers
    /// each `tools/call` with what `reply` makes of the request — an HTTP
    /// status and body — or, for `None`, holds it unanswered. Each
    /// connection is served on its own task; `initialize`s are counted.
    struct CallFixture {
        url: String,
        initializes: Arc<AtomicUsize>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for CallFixture {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl CallFixture {
        async fn spawn(
            reply: impl Fn(&Value) -> Option<(u16, String)> + Send + Sync + 'static,
        ) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind HTTP MCP fixture");
            let url = format!("http://{}/mcp", listener.local_addr().unwrap());
            let initializes = Arc::new(AtomicUsize::new(0));
            let reply: Arc<CallReply> = Arc::new(reply);
            let task = tokio::spawn({
                let initializes = initializes.clone();
                async move {
                    loop {
                        let Ok((socket, _)) = listener.accept().await else {
                            return;
                        };
                        tokio::spawn(Self::answer(socket, initializes.clone(), reply.clone()));
                    }
                }
            });
            Self {
                url,
                initializes,
                task,
            }
        }

        async fn answer(
            mut socket: tokio::net::TcpStream,
            initializes: Arc<AtomicUsize>,
            reply: Arc<CallReply>,
        ) {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut buffer = Vec::new();
            let mut chunk = [0_u8; 4096];
            let request = loop {
                let read = socket.read(&mut chunk).await.unwrap_or(0);
                buffer.extend_from_slice(&chunk[..read]);
                let raw = String::from_utf8_lossy(&buffer).to_string();
                let Some(header_end) = raw.find("\r\n\r\n") else {
                    if read == 0 {
                        break raw;
                    }
                    continue;
                };
                let length = raw[..header_end]
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if read == 0 || buffer.len() >= header_end + 4 + length {
                    break raw;
                }
            };
            let (head, body) = request.split_once("\r\n\r\n").unwrap_or((&request, ""));
            let verb = head.split(' ').next().unwrap_or_default();
            let message: Value = serde_json::from_str(body).unwrap_or_default();
            let method = message["method"].as_str().unwrap_or_default();
            let id = message.get("id").cloned().unwrap_or_default();
            let respond = |status: u16, extra: &str, body: String| {
                let reason = match status {
                    200 => "OK",
                    401 => "Unauthorized",
                    403 => "Forbidden",
                    404 => "Not Found",
                    _ => "Error",
                };
                format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            };
            let wire = match (verb, method) {
                ("POST", "initialize") => {
                    let session = initializes.fetch_add(1, Ordering::SeqCst) + 1;
                    respond(
                        200,
                        &format!("Mcp-Session-Id: s{session}\r\n"),
                        serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-11-25",
                                "capabilities": { "tools": {} },
                                "serverInfo": { "name": "call-fixture", "version": "1.0.0" }
                            }
                        })
                        .to_string(),
                    )
                }
                ("POST", "tools/list") => respond(
                    200,
                    "",
                    serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": [{
                        "name": "lookup",
                        "inputSchema": { "type": "object", "properties": {} }
                    }] } })
                    .to_string(),
                ),
                ("POST", "tools/call") => match reply(&message) {
                    Some((status, body)) => respond(status, "", body),
                    None => {
                        // Held until the client gives up and closes.
                        let _ = socket.read(&mut chunk).await;
                        return;
                    }
                },
                ("POST", _) => {
                    "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                }
                ("DELETE", _) => {
                    "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                }
                _ => "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string(),
            };
            let _ = socket.write_all(wire.as_bytes()).await;
        }

        fn config(&self) -> ScopedMcpServerConfig {
            ScopedMcpServerConfig {
                name: None,
                scope: crate::services::mcp::types::ConfigScope::User,
                transport: Transport::Http,
                command: None,
                args: Vec::new(),
                env: None,
                url: Some(self.url.clone()),
                headers: None,
                headers_helper: None,
                oauth: None,
                ide_running_in_windows: None,
                ide_name: None,
                auth_token: None,
                id: None,
                plugin_source: None,
            }
        }
    }

    fn block_on(test: impl std::future::Future<Output = ()>) {
        crate::utils::process_runtime::initialize_test_process_runtime();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(test);
    }

    fn json_rpc_error(request: &Value, code: i64, message: &str) -> Option<(u16, String)> {
        Some((
            200,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": request["id"],
                "error": { "code": code, "message": message }
            })
            .to_string(),
        ))
    }

    /// Connects `server` to `fixture` and calls its `lookup` once, as
    /// `callMCPTool` does (`client.ts:3029-3245`).
    async fn call_lookup(server: &str, fixture: &CallFixture) -> anyhow::Error {
        let discovery = runtime::reconnect_mcp_server_impl(server, &fixture.config()).await;
        let connected = discovery
            .server
            .as_connected()
            .unwrap_or_else(|| panic!("connected: {:?}", discovery.server));
        call_mcp_tool_unaborted(&connected.client, "lookup", Map::new())
            .await
            .expect_err("the call fails")
    }

    /// CC `callMCPTool` (`client.ts:3193-3211`): `errorCode === 401` — here
    /// a JSON-RPC error response of code 401 — throws `McpAuthError` naming
    /// the server, with CC's message.
    #[test]
    fn a_json_rpc_401_from_a_tool_call_throws_mcp_auth_error_like_official() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        block_on(async {
            const SERVER: &str = "auth-error-call-fixture";
            let fixture =
                CallFixture::spawn(|request| json_rpc_error(request, 401, "Unauthorized")).await;

            let error = call_lookup(SERVER, &fixture).await;

            let auth = error
                .downcast_ref::<McpAuthError>()
                .unwrap_or_else(|| panic!("an McpAuthError: {error:#}"));
            assert_eq!(auth.server_name, SERVER);
            assert_eq!(
                error.to_string(),
                format!("MCP server \"{SERVER}\" requires re-authorization (token expired)")
            );
            assert_eq!(
                crate::utils::errors::js_error_string(&error),
                format!(
                    "McpAuthError: MCP server \"{SERVER}\" requires re-authorization (token expired)"
                )
            );
            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// CC's auth test is the code alone (`client.ts:3195-3198`): an HTTP
    /// 403 is not one, and neither is a JSON-RPC error that only mentions
    /// 401 in its message. That one reaches the caller as the SDK's
    /// `McpError` text (`types.js:2016-2022`), the rmcp error still behind
    /// it.
    #[test]
    fn a_403_or_a_message_that_only_mentions_401_is_no_auth_error_like_official() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        block_on(async {
            const FORBIDDEN: &str = "forbidden-call-fixture";
            let fixture = CallFixture::spawn(|_| Some((403, "forbidden".to_string()))).await;
            let error = call_lookup(FORBIDDEN, &fixture).await;
            assert!(
                error.downcast_ref::<McpAuthError>().is_none(),
                "a 403 is no auth error: {error:#}"
            );
            runtime::clear_server_cache(FORBIDDEN, None).await;

            const MENTIONS: &str = "mentions-401-call-fixture";
            let fixture = CallFixture::spawn(|request| {
                json_rpc_error(request, -32603, "upstream returned 401 Unauthorized")
            })
            .await;
            let error = call_lookup(MENTIONS, &fixture).await;
            assert!(error.downcast_ref::<McpAuthError>().is_none(), "{error:#}");
            assert_eq!(
                error.to_string(),
                "MCP error -32603: upstream returned 401 Unauthorized"
            );
            assert!(
                error
                    .downcast_ref::<rmcp::service::ServiceError>()
                    .is_some(),
                "the rmcp error is still there: {error:?}"
            );
            runtime::clear_server_cache(MENTIONS, None).await;
        });
    }

    /// CC `callMCPTool` (`client.ts:3218-3231`): a JSON-RPC `-32000
    /// Connection closed` on an `http` server clears the connection and
    /// throws `McpSessionExpiredError`, so the next connect makes a new
    /// session.
    #[test]
    fn a_json_rpc_connection_closed_on_http_clears_the_connection_like_official() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        block_on(async {
            const SERVER: &str = "connection-closed-call-fixture";
            let fixture =
                CallFixture::spawn(|request| json_rpc_error(request, -32000, "Connection closed"))
                    .await;

            let error = call_lookup(SERVER, &fixture).await;

            assert!(
                error.downcast_ref::<McpSessionExpiredError>().is_some(),
                "{error:#}"
            );
            assert_eq!(
                crate::utils::errors::js_error_string(&error),
                format!("McpSessionExpiredError: MCP server \"{SERVER}\" session expired")
            );
            assert_eq!(fixture.initializes.load(Ordering::SeqCst), 1);
            let again = runtime::connect_to_server(SERVER, &fixture.config()).await;
            assert!(again.as_connected().is_some(), "{again:?}");
            assert_eq!(
                fixture.initializes.load(Ordering::SeqCst),
                2,
                "the closed connection is not memoized"
            );
            runtime::clear_server_cache(SERVER, None).await;
        });
    }

    /// CC `client.ts:3074-3081`: a tool call past `MCP_TOOL_TIMEOUT` fails
    /// with `MCP server "<server>" tool "<tool>" timed out after <N>s`.
    #[test]
    fn a_tool_call_past_its_timeout_names_the_server_and_tool_like_official() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _timeout = EnvVarGuard::set("MCP_TOOL_TIMEOUT", "1000");
        block_on(async {
            const SERVER: &str = "timeout-call-fixture";
            let fixture = CallFixture::spawn(|_| None).await;

            let error = call_lookup(SERVER, &fixture).await;

            assert_eq!(
                error.to_string(),
                format!("MCP server \"{SERVER}\" tool \"lookup\" timed out after 1s")
            );
            runtime::clear_server_cache(SERVER, None).await;
        });
    }
}

/// Phase validation PMR-5 and TPR-7: the claude.ai proxy's fetch around a 401
/// past what MCP-2 covered, and a tool call's failure lines and auth error
/// past MCP-1.
#[cfg(test)]
mod phase_rs_b_tests {
    use super::*;
    use crate::utils::test_env::{
        EnvVarGuard, FakeOAuthReply, FakeOAuthRequest, FakeOAuthServer, TEST_ENV_LOCK,
    };
    use std::sync::{Arc, Mutex};

    fn block_on(test: impl std::future::Future<Output = ()>) {
        crate::utils::process_runtime::initialize_test_process_runtime();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(test);
    }

    fn reply(status: u16, body: impl Into<String>) -> FakeOAuthReply {
        FakeOAuthReply {
            status,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    /// An MCP server's answer to `request`: `initialize`, `tools/list` and
    /// `tools/call` (text `ok`) with `session` as the session id if given,
    /// and 202 for a notification.
    fn answer(request: &FakeOAuthRequest, session: Option<&str>) -> FakeOAuthReply {
        let message: Value = serde_json::from_str(&request.body).unwrap_or_default();
        let id = message.get("id").cloned().unwrap_or_default();
        let result = match message["method"].as_str().unwrap_or_default() {
            "initialize" => serde_json::json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "phase-fixture", "version": "1.0.0" },
            }),
            "tools/list" => serde_json::json!({ "tools": [] }),
            "tools/call" => serde_json::json!({ "content": [{ "type": "text", "text": "ok" }] }),
            _ => return reply(202, ""),
        };
        FakeOAuthReply {
            status: 200,
            headers: session
                .map(|session| vec![("Mcp-Session-Id".to_string(), session.to_string())])
                .unwrap_or_default(),
            body: serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
        }
    }

    fn authorization(request: &FakeOAuthRequest) -> String {
        request
            .header("authorization")
            .unwrap_or_default()
            .to_string()
    }

    fn json_method(request: &FakeOAuthRequest) -> String {
        let message: Value = serde_json::from_str(&request.body).unwrap_or_default();
        message["method"].as_str().unwrap_or_default().to_string()
    }

    /// A claude.ai connector of id `id` and the path of its proxy, which
    /// the running [`FakeOAuthServer`]'s OAuth configuration puts on it
    /// (`getOauthConfig().MCP_PROXY_URL` + `MCP_PROXY_PATH`, `client.ts:880`).
    fn proxy_connector(id: &str) -> (ScopedMcpServerConfig, String) {
        let oauth = crate::constants::oauth::get_oauth_config().unwrap();
        let path = oauth.mcp_proxy_path.replacen("{server_id}", id, 1);
        let config = ScopedMcpServerConfig {
            name: None,
            scope: crate::services::mcp::types::ConfigScope::ClaudeAi,
            transport: Transport::ClaudeAiProxy,
            command: None,
            args: Vec::new(),
            env: None,
            url: None,
            headers: None,
            headers_helper: None,
            oauth: None,
            ide_running_in_windows: None,
            ide_name: None,
            auth_token: None,
            id: Some(id.to_string()),
            plugin_source: None,
        };
        (config, path)
    }

    /// The `Authorization` of each request `server` saw on `path`.
    fn sent_tokens(server: &FakeOAuthServer, method: &str, path: &str) -> Vec<String> {
        server
            .requests()
            .iter()
            .filter(|request| request.method == method && request.path == path)
            .map(authorization)
            .collect()
    }

    /// What the first request with `token-a` gets after the handler moved
    /// the environment's token on to `token-b`, as another writer would.
    fn refused_moving_the_token_on() -> FakeOAuthReply {
        crate::utils::process_env::set("CLAUDE_CODE_OAUTH_TOKEN", "token-b");
        reply(401, "unauthorized")
    }

    /// A retry the proxy fetch made for a 401 and that the server answered
    /// `status`: the retry's answer is the request's (`client.ts:415-417`),
    /// no 401, so the connect fails rather than needing auth
    /// (`:1124-1138` reads the code) and writes no needs-auth cache entry.
    fn a_proxy_retry_answered(status: u16, name: &str) {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "token-a");
        let server = FakeOAuthServer::start();
        let (config, path) = proxy_connector("retry");
        server.respond_with(&format!("POST {path}"), move |request| {
            if authorization(request) == "Bearer token-a" {
                return refused_moving_the_token_on();
            }
            reply(status, "upstream failure")
        });

        block_on(async {
            let client = runtime::connect_to_server(name, &config).await;
            assert_eq!(
                client.connection_type(),
                McpServerConnectionType::Failed,
                "{client:?}"
            );
            runtime::clear_server_cache(name, None).await;
        });

        assert_eq!(
            sent_tokens(&server, "POST", &path),
            ["Bearer token-a", "Bearer token-b"]
        );
        assert!(!runtime::is_mcp_auth_cached(name));
        // `handleOAuth401Error` changes no environment token
        // (`client.ts:399-403`); the re-read found the other one.
        assert!(
            crate::services::analytics::queued_events_for_test()
                .iter()
                .any(|(event, metadata)| event == "tengu_mcp_claudeai_proxy_401"
                    && metadata == &serde_json::json!({ "tokenChanged": false })),
            "{:?}",
            crate::services::analytics::queued_events_for_test()
        );
    }

    /// PMR-5: CC `createClaudeAiProxyFetch` — a retry answered 500.
    #[test]
    fn a_proxy_retry_answered_500_fails_the_connection_like_official() {
        a_proxy_retry_answered(500, "proxy-retry-500");
    }

    /// PMR-5: the same with a 403, which the proxy's transport, having no
    /// auth provider, reads as no challenge either.
    #[test]
    fn a_proxy_retry_answered_403_fails_the_connection_like_official() {
        a_proxy_retry_answered(403, "proxy-retry-403");
    }

    /// What [`RawServer`] does with a request.
    enum RawReply {
        /// A JSON response of this status and body.
        Whole(u16, String),
        /// A 200 whose body stops 64 bytes short of its `Content-Length`.
        Truncated(String),
        /// No response: the connection is closed.
        Close,
    }

    /// A loopback HTTP server, on the test's runtime, for the answers a
    /// [`FakeOAuthServer`] cannot give: each request gets what `reply` makes
    /// of its `Authorization`, and each `Authorization` is recorded.
    struct RawServer {
        url: String,
        seen: Arc<Mutex<Vec<String>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for RawServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    type RawReplyFn = dyn Fn(&str) -> RawReply + Send + Sync;

    impl RawServer {
        async fn spawn(reply: impl Fn(&str) -> RawReply + Send + Sync + 'static) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind the raw HTTP fixture");
            let url = format!("http://{}/mcp", listener.local_addr().unwrap());
            let seen = Arc::new(Mutex::new(Vec::new()));
            let reply: Arc<RawReplyFn> = Arc::new(reply);
            let task = tokio::spawn({
                let seen = Arc::clone(&seen);
                async move {
                    loop {
                        let Ok((socket, _)) = listener.accept().await else {
                            return;
                        };
                        tokio::spawn(Self::answer(socket, Arc::clone(&seen), Arc::clone(&reply)));
                    }
                }
            });
            Self { url, seen, task }
        }

        async fn answer(
            mut socket: tokio::net::TcpStream,
            seen: Arc<Mutex<Vec<String>>>,
            reply: Arc<RawReplyFn>,
        ) {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut buffer = Vec::new();
            let mut chunk = [0_u8; 4096];
            let head = loop {
                let read = socket.read(&mut chunk).await.unwrap_or(0);
                buffer.extend_from_slice(&chunk[..read]);
                let raw = String::from_utf8_lossy(&buffer).to_string();
                let Some(header_end) = raw.find("\r\n\r\n") else {
                    if read == 0 {
                        break raw;
                    }
                    continue;
                };
                let length = raw[..header_end]
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if read == 0 || buffer.len() >= header_end + 4 + length {
                    break raw[..header_end].to_string();
                }
            };
            let authorization = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("authorization")
                        .then(|| value.trim().to_string())
                })
                .unwrap_or_default();
            seen.lock().unwrap().push(authorization.clone());
            let (status, body, length) = match reply(&authorization) {
                RawReply::Whole(status, body) => {
                    let length = body.len();
                    (status, body, length)
                }
                RawReply::Truncated(body) => {
                    let length = body.len() + 64;
                    (200, body, length)
                }
                RawReply::Close => return,
            };
            let wire = format!(
                "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
            let _ = socket.write_all(wire.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    }

    /// PMR-5: CC `client.ts:418-421` — a retry that throws (no response:
    /// the connection closed) gives back the first 401, which the connect
    /// reads as an auth error.
    #[test]
    fn a_proxy_retry_without_a_response_falls_back_to_the_first_401_like_official() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "token-a");
        let _isolated = FakeOAuthServer::start();
        let mut seen = Vec::new();

        block_on(async {
            let server = RawServer::spawn(|authorization| {
                if authorization == "Bearer token-a" {
                    crate::utils::process_env::set("CLAUDE_CODE_OAUTH_TOKEN", "token-b");
                    return RawReply::Whole(401, "unauthorized".to_string());
                }
                RawReply::Close
            })
            .await;
            let error =
                runtime::claude_ai_proxy_http_connect_error("proxy-retry-close", &server.url)
                    .await
                    .expect("the connect fails");
            assert!(runtime::is_auth_error(&error), "the first 401: {error:#}");
            seen = server.seen.lock().unwrap().clone();
        });

        assert_eq!(seen, ["Bearer token-a", "Bearer token-b"]);
    }

    /// PMR-5: a retry answered 200 whose body ends early: the fetch
    /// resolved, so the retry's answer stands (`client.ts:415-417`) and the
    /// body's read fails the connect, no 401.
    #[test]
    fn a_proxy_retry_whose_body_ends_early_fails_on_the_body_like_official() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "token-a");
        let _isolated = FakeOAuthServer::start();
        let mut seen = Vec::new();

        block_on(async {
            let server = RawServer::spawn(|authorization| {
                if authorization == "Bearer token-a" {
                    crate::utils::process_env::set("CLAUDE_CODE_OAUTH_TOKEN", "token-b");
                    return RawReply::Whole(401, "unauthorized".to_string());
                }
                RawReply::Truncated(r#"{"jsonrpc":"2.0","id":0,"res"#.to_string())
            })
            .await;
            let error =
                runtime::claude_ai_proxy_http_connect_error("proxy-retry-truncated", &server.url)
                    .await
                    .expect("the connect fails");
            assert!(!runtime::is_auth_error(&error), "not the 401: {error:#}");
            seen = server.seen.lock().unwrap().clone();
        });

        assert_eq!(seen, ["Bearer token-a", "Bearer token-b"]);
    }

    /// PMR-5: the proxy fetch wraps every request of the transport
    /// (`client.ts:363-422`), a tool call after the connect included: its
    /// 401 is retried with the token that changed meanwhile, and the call
    /// goes through.
    #[test]
    fn a_proxy_tool_call_answered_401_is_sent_again_with_the_new_token_like_official() {
        const SERVER: &str = "proxy-call-401";
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "token-a");
        let server = FakeOAuthServer::start();
        let (config, path) = proxy_connector("call");
        server.respond_with(&format!("POST {path}"), |request| {
            if json_method(request) == "tools/call" && authorization(request) == "Bearer token-a" {
                return refused_moving_the_token_on();
            }
            answer(request, None)
        });
        server.respond(&format!("GET {path}"), 405, "");
        server.respond(&format!("DELETE {path}"), 405, "");

        block_on(async {
            let client = runtime::connect_to_server(SERVER, &config).await;
            let connected = client
                .as_connected()
                .unwrap_or_else(|| panic!("connected: {client:?}"));
            let content = call_mcp_tool_unaborted(&connected.client, "lookup", Map::new())
                .await
                .expect("the call goes through on the retry");
            assert_eq!(content[0]["text"], "ok", "{content}");
            runtime::clear_server_cache(SERVER, None).await;
        });

        let calls = server
            .requests()
            .iter()
            .filter(|request| request.path == path && json_method(request) == "tools/call")
            .map(authorization)
            .collect::<Vec<_>>();
        assert_eq!(calls, ["Bearer token-a", "Bearer token-b"]);
    }

    /// PMR-5: the transport's standing GET stream goes through the same
    /// fetch: its 401 is retried with the new token.
    #[test]
    fn a_proxy_get_stream_answered_401_is_opened_again_with_the_new_token_like_official() {
        const SERVER: &str = "proxy-get-401";
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "token-a");
        let server = FakeOAuthServer::start();
        let (config, path) = proxy_connector("stream");
        // The transport opens its GET stream after the handshake.
        server.respond_with(&format!("POST {path}"), |request| {
            answer(request, Some("phase-session"))
        });
        let (reopened, stream_reopened) = tokio::sync::oneshot::channel::<()>();
        let reopened = Mutex::new(Some(reopened));
        server.respond_with(&format!("GET {path}"), move |request| {
            if authorization(request) == "Bearer token-a" {
                return refused_moving_the_token_on();
            }
            if let Some(reopened) = reopened.lock().unwrap().take() {
                let _ = reopened.send(());
            }
            reply(405, "")
        });
        server.respond(&format!("DELETE {path}"), 405, "");

        block_on(async {
            let client = runtime::connect_to_server(SERVER, &config).await;
            assert!(client.as_connected().is_some(), "{client:?}");
            stream_reopened
                .await
                .expect("the stream is asked for again");
            runtime::clear_server_cache(SERVER, None).await;
        });

        assert_eq!(
            sent_tokens(&server, "GET", &path)[..2],
            ["Bearer token-a", "Bearer token-b"]
        );
    }

    /// TPR-7: CC `client.ts:1124-1138` — the proxy's `initialize` answered
    /// with a JSON-RPC error of code 401 (an HTTP 200, so the fetch does not
    /// retry) is an `McpError` whose `code` is 401: the server needs auth,
    /// through `handleRemoteAuthFailure` (`:335-361`), which writes the
    /// needs-auth cache and counts the event.
    #[test]
    fn a_proxy_initialize_answered_a_json_rpc_401_needs_auth_like_official() {
        const SERVER: &str = "proxy-json-rpc-401";
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "token-a");
        let server = FakeOAuthServer::start();
        let (config, path) = proxy_connector("rpc");
        server.respond_with(&format!("POST {path}"), |request| {
            let message: Value = serde_json::from_str(&request.body).unwrap_or_default();
            reply(
                200,
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": message.get("id").cloned().unwrap_or_default(),
                    "error": { "code": 401, "message": "Unauthorized" },
                })
                .to_string(),
            )
        });

        block_on(async {
            let client = runtime::connect_to_server(SERVER, &config).await;
            assert_eq!(
                client.connection_type(),
                McpServerConnectionType::NeedsAuth,
                "{client:?}"
            );
            runtime::clear_server_cache(SERVER, None).await;
        });

        assert_eq!(sent_tokens(&server, "POST", &path), ["Bearer token-a"]);
        assert!(runtime::is_mcp_auth_cached(SERVER));
        assert!(
            crate::services::analytics::queued_events_for_test()
                .iter()
                .any(|(event, metadata)| event == "tengu_mcp_server_needs_auth"
                    && metadata["transportType"] == "claudeai-proxy")
        );
    }

    /// The MCP debug lines logged from now on.
    fn capture_mcp_debug() -> Arc<Mutex<Vec<String>>> {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&lines);
        crate::utils::log::attach_error_log_sink(crate::utils::log::ErrorLogSink {
            log_error: Arc::new(|_| Ok(())),
            log_mcp_error: Arc::new(|_, _| Ok(())),
            log_mcp_debug: Arc::new(move |_, message| {
                recorded.lock().unwrap().push(message.to_string());
                Ok(())
            }),
            get_errors_path: Arc::new(|| Err(std::io::ErrorKind::Unsupported.into())),
            get_mcp_logs_path: Arc::new(|_| Err(std::io::ErrorKind::Unsupported.into())),
        })
        .unwrap();
        lines
    }

    /// No session ingress token from the host.
    fn without_session_ingress(server: &FakeOAuthServer) -> [EnvVarGuard; 3] {
        [
            EnvVarGuard::unset("CLAUDE_CODE_SESSION_ACCESS_TOKEN"),
            EnvVarGuard::unset("CLAUDE_CODE_WEBSOCKET_AUTH_FILE_DESCRIPTOR"),
            EnvVarGuard::set(
                "CLAUDE_SESSION_INGRESS_TOKEN_FILE",
                server.config_home().join("no-session-ingress-token"),
            ),
        ]
    }

    /// An `http` MCP server at `/mcp` on `server`.
    fn http_config(server: &FakeOAuthServer) -> ScopedMcpServerConfig {
        ScopedMcpServerConfig {
            name: None,
            scope: crate::services::mcp::types::ConfigScope::User,
            transport: Transport::Http,
            command: None,
            args: Vec::new(),
            env: None,
            url: Some(format!("{}/mcp", server.base_url())),
            headers: None,
            headers_helper: None,
            oauth: None,
            ide_running_in_windows: None,
            ide_name: None,
            auth_token: None,
            id: None,
            plugin_source: None,
        }
    }

    /// TPR-7: CC `callMCPTool`'s catch (`client.ts:3183-3191`) logs
    /// `Tool '<tool>' failed after <s>s: <message>` for a call that fails.
    #[test]
    fn a_failed_tool_call_logs_how_long_it_ran_like_official() {
        const SERVER: &str = "failed-call-log";
        let lines = capture_mcp_debug();
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = FakeOAuthServer::start();
        let _ingress = without_session_ingress(&server);
        let config = http_config(&server);
        server.respond_with("POST /mcp", |request| {
            if json_method(request) == "tools/call" {
                let message: Value = serde_json::from_str(&request.body).unwrap_or_default();
                return reply(
                    200,
                    serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": message["id"],
                        "error": { "code": -32603, "message": "boom" },
                    })
                    .to_string(),
                );
            }
            answer(request, None)
        });
        server.respond("GET /mcp", 405, "");
        server.respond("DELETE /mcp", 405, "");

        block_on(async {
            let client = runtime::connect_to_server(SERVER, &config).await;
            let connected = client
                .as_connected()
                .unwrap_or_else(|| panic!("connected: {client:?}"));
            call_mcp_tool_unaborted(&connected.client, "lookup", Map::new())
                .await
                .expect_err("the call fails");
            runtime::clear_server_cache(SERVER, None).await;
        });

        let lines = lines.lock().unwrap().clone();
        assert!(
            lines.iter().any(|line| {
                line.starts_with("Tool 'lookup' failed after ")
                    && line.ends_with("s: MCP error -32603: boom")
            }),
            "{lines:?}"
        );
    }

    /// TPR-7: CC `callMCPTool` (`client.ts:3193-3211`) — a tool call the
    /// `http` transport's `auth()` cannot get past (the stored token is
    /// refreshed, the call sent again and refused again) throws
    /// `McpAuthError`, logs its line and counts its event. The needs-auth
    /// cache, which CC writes at connect only (`handleRemoteAuthFailure`,
    /// `:335-361`), is not written.
    #[test]
    fn a_tool_call_refused_after_a_refresh_is_an_mcp_auth_error_like_official() {
        const SERVER: &str = "docs-call-auth";
        let lines = capture_mcp_debug();
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let server = FakeOAuthServer::start();
        let _ingress = without_session_ingress(&server);
        let config = http_config(&server);
        let base = server.base_url();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let server_key = crate::services::mcp::auth::get_server_key(
            SERVER,
            "http",
            config.url.as_deref().unwrap(),
            config.headers.as_ref(),
        );
        std::fs::write(
            server
                .config_home()
                .join(crate::utils::secure_storage::plain_text_storage::get_storage_file_name()),
            serde_json::json!({
                "mcpOAuth": {
                    server_key: {
                        "serverName": SERVER,
                        "serverUrl": config.url,
                        "accessToken": "mcp-old",
                        "refreshToken": "mcp-refresh-1",
                        "expiresAt": now_ms + 3_600_000,
                        "scope": "mcp:read",
                        "clientId": "stored-client",
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let refusal = FakeOAuthReply {
            status: 401,
            headers: vec![(
                "WWW-Authenticate".to_string(),
                format!(
                    r#"Bearer resource_metadata="{base}/.well-known/oauth-protected-resource/mcp""#
                ),
            )],
            body: r#"{"error":"invalid_token"}"#.to_string(),
        };
        server.respond_with("POST /mcp", move |request| {
            if json_method(request) == "tools/call" {
                return refusal.clone();
            }
            answer(request, None)
        });
        server.respond("GET /mcp", 405, "");
        server.respond("DELETE /mcp", 405, "");
        server.respond(
            "GET /.well-known/oauth-protected-resource/mcp",
            200,
            serde_json::json!({
                "resource": format!("{base}/mcp"),
                "authorization_servers": [base],
                "scopes_supported": ["mcp:read"],
            })
            .to_string(),
        );
        server.respond(
            "GET /.well-known/oauth-authorization-server",
            200,
            serde_json::json!({
                "issuer": base,
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": format!("{base}/token"),
                "registration_endpoint": format!("{base}/register"),
                "response_types_supported": ["code"],
                "code_challenge_methods_supported": ["S256"],
            })
            .to_string(),
        );
        server.respond(
            "POST /token",
            200,
            serde_json::json!({
                "access_token": "mcp-new",
                "token_type": "Bearer",
                "expires_in": 3600,
                "refresh_token": "mcp-refresh-2",
            })
            .to_string(),
        );

        block_on(async {
            let client = runtime::connect_to_server(SERVER, &config).await;
            let connected = client
                .as_connected()
                .unwrap_or_else(|| panic!("connected: {client:?}"));
            let error = call_mcp_tool_unaborted(&connected.client, "lookup", Map::new())
                .await
                .expect_err("the call is refused");
            let auth = error
                .downcast_ref::<McpAuthError>()
                .unwrap_or_else(|| panic!("an McpAuthError: {error:#}"));
            assert_eq!(auth.server_name, SERVER);
            runtime::clear_server_cache(SERVER, None).await;
        });

        let requests = server.requests();
        assert!(
            requests
                .iter()
                .any(|request| request.method == "POST" && request.path == "/token"),
            "the transport refreshed the token"
        );
        let calls = requests
            .iter()
            .filter(|request| request.path == "/mcp" && json_method(request) == "tools/call")
            .map(authorization)
            .collect::<Vec<_>>();
        assert_eq!(calls, ["Bearer mcp-old", "Bearer mcp-new"]);
        assert!(!runtime::is_mcp_auth_cached(SERVER));
        let lines = lines.lock().unwrap().clone();
        assert!(
            lines
                .iter()
                .any(|line| line == "Tool call returned 401 Unauthorized - token may have expired"),
            "{lines:?}"
        );
        assert!(
            crate::services::analytics::queued_events_for_test()
                .iter()
                .any(|(event, _)| event == "tengu_mcp_tool_call_auth_error")
        );
    }
}
