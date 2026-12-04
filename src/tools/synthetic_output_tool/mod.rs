//! Synthetic structured-output tool for non-interactive/SDK sessions.
//!
//! Maps to: CC `tools/SyntheticOutputTool/SyntheticOutputTool.ts`. The caller
//! supplies the JSON Schema as the active `Tool.input_schema`; `call` enforces
//! it, as the instance `createSyntheticOutputTool` builds does
//! (`:139-152`), before returning the captured JSON value. The execution
//! parse only asks for an object (`z.object({}).passthrough()`).
//!
//! Turn-stop enforcement ("You MUST call the StructuredOutput tool…") is CC's
//! Stop function hook (hookHelpers.ts:70-83, registered at
//! QueryEngine.ts:330-333): the Rust registration lives in
//! utils/hooks/hook_helpers.rs and Stop runs function hooks, but QueryEngine
//! does not register it yet, so the query_engine.rs nudge loop is the booked
//! L1 stand-in (see the note at its `structured_required` retry block). The
//! two must not both run: registering it there removes the stand-in.

/// Maps to CC `SYNTHETIC_OUTPUT_TOOL_NAME`.
pub const SYNTHETIC_OUTPUT_TOOL_NAME: &str = "StructuredOutput";

pub mod ui;

#[derive(Clone, Debug, PartialEq)]
pub struct SyntheticOutput {
    pub(crate) data: String,
    pub(crate) structured_output: serde_json::Value,
}

/// Maps to: CC `SyntheticOutputTool.ts:11` — the tool object's zod-facing
/// `inputSchema` is the static `z.object({}).passthrough()`; the caller's
/// JSON Schema (`create_synthetic_output_tool`) is enforced by `call`
/// ([`validate_structured_output`]). The render layer's safeParse gate reads
/// this one.
pub fn input_schema() -> &'static crate::utils::zod::Schema {
    static SCHEMA: std::sync::OnceLock<crate::utils::zod::Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| crate::utils::zod::passthrough_object(Vec::new()))
}

/// Maps to CC `isSyntheticOutputToolEnabled`.
pub fn is_synthetic_output_tool_enabled(is_non_interactive_session: bool) -> bool {
    is_non_interactive_session
}

/// Maps to CC `createSyntheticOutputTool(jsonSchema)` after AJV schema
/// validation. Runtime value validation is `call`'s
/// ([`validate_structured_output`]), as the instance's `call()` compiles and
/// runs the schema in CC (`:139-152`).
///
/// CC memoizes results in a WeakMap keyed by schema object identity
/// (SyntheticOutputTool.ts:105-124, an Ajv-JIT cost optimization for
/// workflow scripts) — Rust values have no object identity, so there is no
/// carrier for that cache and none is invented (pure performance surface).
///
/// The `description` here carries CC's `prompt()` text (:50-52) — the Rust
/// `Tool.description` field is the API tools[].description payload, which CC
/// fills from `prompt()` (confirmed by `create_structured_output_tool`
/// overriding exactly this field ↔ hookHelpers.ts:60-63 overriding
/// `prompt()`). CC's short `description()` string ('Return structured output
/// in the requested format', :47-49) is a UI/telemetry-side label with no
/// Rust carrier yet.
pub fn create_synthetic_output_tool(
    json_schema: serde_json::Value,
) -> Result<crate::types::tools::Tool, String> {
    validate_json_schema_definition(&json_schema)?;
    Ok(crate::types::tools::Tool {
        name: SYNTHETIC_OUTPUT_TOOL_NAME.to_string(),
        description: "Use this tool to return your final response in the requested structured format. You MUST call this tool exactly once at the end of your response to provide the structured output.".to_string(),
        input_schema: json_schema,
        ..Default::default()
    })
}

pub(crate) fn validate_json_schema_definition(schema: &serde_json::Value) -> Result<(), String> {
    // CC uses `new Ajv({ allErrors: true })`, whose default dialect is JSON
    // Schema Draft 7, and surfaces the validator's own text
    // (`ajv.errorsText(ajv.errors)` / the thrown `Error.message`) with no
    // wrapper of its own. Draft 7 also accepts a top-level boolean schema, so
    // the meta-validation pass is what rejects non-schema values. Compiling
    // here (without remote/file retrieval) keeps an accepted schema
    // enforceable locally at tool runtime.
    jsonschema::draft7::meta::validate(schema).map_err(|error| error.to_string())?;
    jsonschema::draft7::new(schema).map_err(|error| error.to_string())?;
    Ok(())
}

/// Maps to: CC `SyntheticOutputTool.ts:139-152` — the `call()` of the
/// instance `createSyntheticOutputTool` builds runs the compiled caller schema
/// over the input and throws `Output does not match required schema: …`, each
/// Ajv error as `${instancePath || 'root'}: ${message}` joined with `, `.
pub(crate) fn validate_structured_output(
    schema: &serde_json::Value,
    input: &serde_json::Value,
) -> Result<(), String> {
    let validator = jsonschema::draft7::new(schema)
        .map_err(|error| format!("invalid StructuredOutput schema: {error}"))?;
    let errors = validator
        .iter_errors(input)
        .map(|error| {
            let instance_path = error.instance_path().to_string();
            let instance_path = if instance_path.is_empty() {
                "root".to_string()
            } else {
                instance_path
            };
            format!("{instance_path}: {error}")
        })
        .collect::<Vec<_>>();
    if errors.is_empty() {
        return Ok(());
    }
    Err(format!(
        "Output does not match required schema: {}",
        errors.join(", ")
    ))
}

pub(crate) struct SyntheticOutputTool;

impl crate::tool::ToolCall for SyntheticOutputTool {
    fn input_schema(&self) -> &'static crate::utils::zod::Schema {
        input_schema()
    }

    fn name(&self) -> &'static str {
        SYNTHETIC_OUTPUT_TOOL_NAME
    }

    /// Maps to: CC `SyntheticOutputTool.ts:50-52` `async prompt()` — but
    /// INSTANCE-BOUND: `createStructuredOutputTool()` spreads the base tool
    /// and replaces `prompt()` per instance (`utils/hooks/hookHelpers.ts:60-63`).
    /// The port stores each instance's prompt() output in `Tool.description`
    /// (see `create_synthetic_output_tool` doc above), so the instance field is
    /// the faithful read — returning the base literal here would clobber the
    /// hook override.
    fn prompt(
        &self,
        tool: &crate::types::tools::Tool,
        _options: &crate::tool::ToolPromptOptions<'_>,
    ) -> String {
        tool.description.clone()
    }

    fn is_concurrency_safe(&self, _args: &serde_json::Value) -> bool {
        true
    }

    fn is_read_only(&self, _args: &serde_json::Value) -> bool {
        true
    }

    fn search_hint(&self) -> Option<&'static str> {
        Some("return the final response as structured JSON")
    }

    fn max_result_size_chars(&self) -> usize {
        100_000
    }

    fn check_permissions(
        &self,
        args: &serde_json::Value,
        _context: &crate::tool::ToolUseContext,
    ) -> crate::utils::permissions::permission_result::PermissionResult {
        crate::utils::permissions::permission_result::PermissionResult::Allow {
            updated_input: Some(args.clone()),
            user_modified: None,
            decision_reason: None,
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        }
    }

    fn call<'a>(
        &'a self,
        args: &'a serde_json::Value,
        _request: &'a crate::types::permissions::PermissionRequest,
        context: &'a crate::tool::ToolUseContext,
        _can_use_tool: Option<crate::tool::CanUseToolFn<'a>>,
        _parent_message: Option<&'a crate::types::message::AssistantMessage>,
        _on_progress: Option<crate::tool::ToolCallProgressFn<'a>>,
    ) -> futures::future::BoxFuture<'a, crate::tool::ToolResult> {
        Box::pin(async move {
            // The instance in the pool decides which `call()` runs: the one
            // `createSyntheticOutputTool` builds validates against its caller
            // schema; the hook instance (`hookHelpers.ts:40-43`) keeps the
            // base `call()`, its own `inputSchema` already enforced by the
            // execution parse.
            let caller_schema =
                crate::types::tools::find_tool_by_name(&context.tools, SYNTHETIC_OUTPUT_TOOL_NAME)
                    .filter(|tool| tool.input_zod_schema.is_none())
                    .map(|tool| &tool.input_schema);
            if let Some(Err(error)) =
                caller_schema.map(|schema| validate_structured_output(schema, args))
            {
                // CC throws; the catch makes `formatError(error)` — the
                // message — the error result's content (`toolExecution.ts:1691`).
                return crate::tool::ToolResult {
                    data: crate::tool::ToolOutput::Composed {
                        content: error,
                        status: crate::types::message::ToolResultStatus::Error,
                    },
                    new_messages: Vec::new(),
                };
            }
            crate::tool::ToolResult {
                data: crate::tool::ToolOutput::SyntheticOutput(SyntheticOutput {
                    data: "Structured output provided successfully".to_string(),
                    structured_output: args.clone(),
                }),
                new_messages: Vec::new(),
            }
        })
    }

    fn map_tool_result_to_tool_result_block_param(
        &self,
        data: &crate::tool::ToolOutput,
        _tool_use_id: &str,
    ) -> (String, crate::types::message::ToolResultStatus) {
        match data {
            crate::tool::ToolOutput::SyntheticOutput(output) => (
                output.data.clone(),
                crate::types::message::ToolResultStatus::Success,
            ),
            crate::tool::ToolOutput::Composed {
                content, status, ..
            } => (content.clone(), *status),
            _ => (
                "<tool_use_error>StructuredOutput returned an unexpected output variant</tool_use_error>"
                    .to_string(),
                crate::types::message::ToolResultStatus::Error,
            ),
        }
    }

    /// Maps to: CC recording this tool's `Output` — the bare `data` string
    /// from `call()` (`SyntheticOutputTool.ts:59-65`) — as the message's
    /// `toolUseResult`. The `structured_output` sibling rides the ToolResult
    /// context channel, not the message.
    fn tool_use_result(&self, data: &crate::tool::ToolOutput) -> Option<serde_json::Value> {
        match data {
            crate::tool::ToolOutput::SyntheticOutput(output) => {
                Some(serde_json::Value::String(output.data.clone()))
            }
            // The thrown schema mismatch: CC's catch records `Error: ${content}`
            // (`toolExecution.ts:1726`).
            crate::tool::ToolOutput::Composed {
                content,
                status: crate::types::message::ToolResultStatus::Error,
                ..
            } => Some(serde_json::Value::String(format!("Error: {content}"))),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::tool::ToolCall;

    #[test]
    fn factory_rejects_invalid_schema_and_preserves_valid_dynamic_schema() {
        assert!(
            super::create_synthetic_output_tool(serde_json::json!({
                "type": "object",
                "properties": []
            }))
            .is_err()
        );
        let schema = serde_json::json!({
            "type": "object",
            "properties": {"ok": {"type": "boolean"}},
            "required": ["ok"],
            "additionalProperties": false
        });
        let tool = super::create_synthetic_output_tool(schema.clone()).unwrap();
        assert_eq!(tool.input_schema, schema);
    }

    #[test]
    fn factory_uses_draft7_meta_schema_and_compiles_local_references() {
        for invalid in [
            serde_json::json!({"type": "array", "minItems": "two"}),
            serde_json::json!({"type": "object", "required": ["id", "id"]}),
            serde_json::json!({"type": "object", "properties": {"id": {"$ref": "#/missing"}}}),
        ] {
            assert!(
                super::create_synthetic_output_tool(invalid).is_err(),
                "invalid Draft 7 schema should be rejected"
            );
        }

        let schema = serde_json::json!({
            "type": "object",
            "definitions": {"identifier": {"type": "string", "minLength": 1}},
            "properties": {
                "id": {"$ref": "#/definitions/identifier"},
                "disabled": false
            },
            "required": ["id"],
            "additionalProperties": false
        });
        assert!(super::create_synthetic_output_tool(schema).is_ok());
    }

    #[tokio::test]
    async fn behavior_captures_structured_value() {
        let args = serde_json::json!({"ok": true, "count": 2});
        let request = crate::utils::permissions::permissions::mock_permission_request_with_input(
            "perm-structured".to_string(),
            "toolu-structured".to_string(),
            super::SYNTHETIC_OUTPUT_TOOL_NAME.to_string(),
            args.to_string(),
            args.clone(),
            crate::types::permissions::PermissionMode::Default,
        );
        let result = super::SyntheticOutputTool
            .call(
                &args,
                &request,
                &crate::tool::ToolUseContext::default(),
                None,
                None,
                None,
            )
            .await;
        let crate::tool::ToolOutput::SyntheticOutput(output) = result.data else {
            panic!("expected structured output");
        };
        assert_eq!(output.structured_output, args);
    }

    async fn call_with_pool(
        pool: Vec<crate::types::tools::Tool>,
        args: serde_json::Value,
    ) -> crate::tool::ToolResult {
        let request = crate::utils::permissions::permissions::mock_permission_request_with_input(
            "perm-structured".to_string(),
            "toolu-structured".to_string(),
            super::SYNTHETIC_OUTPUT_TOOL_NAME.to_string(),
            args.to_string(),
            args.clone(),
            crate::types::permissions::PermissionMode::Default,
        );
        let mut context = crate::tool::ToolUseContext::default();
        context.tools = pool;
        super::SyntheticOutputTool
            .call(&args, &request, &context, None, None, None)
            .await
    }

    /// Maps to: CC `SyntheticOutputTool.ts:139-152` — the instance
    /// `createSyntheticOutputTool` builds runs the caller's schema in `call()`
    /// and throws on a mismatch; the catch makes the message the error
    /// result's content and records `Error: ${content}` (`toolExecution.ts:1691`,
    /// `:1726`). The execution parse only asks for an object, so this is the
    /// one place a `--json-schema` mismatch is caught.
    #[tokio::test]
    async fn a_created_instance_refuses_output_that_misses_the_caller_schema() {
        let schema = serde_json::json!({
            "type": "object",
            "definitions": {"positiveCount": {"type": "integer", "minimum": 1}},
            "properties": {
                "kind": {"enum": ["counted"]},
                "count": {"$ref": "#/definitions/positiveCount"}
            },
            "required": ["kind", "count"],
            "dependencies": {"kind": ["count"]},
            "additionalProperties": false
        });
        let pool = vec![super::create_synthetic_output_tool(schema).unwrap()];

        let result = call_with_pool(
            pool.clone(),
            serde_json::json!({"kind": "counted", "count": 0}),
        )
        .await;
        let crate::tool::ToolOutput::Composed { content, status } = &result.data else {
            panic!("a mismatch is a thrown call error");
        };
        assert_eq!(*status, crate::types::message::ToolResultStatus::Error);
        assert!(
            content.starts_with("Output does not match required schema: ")
                && content.contains("/count: "),
            "{content}"
        );
        assert_eq!(
            super::SyntheticOutputTool.tool_use_result(&result.data),
            Some(serde_json::Value::String(format!("Error: {content}")))
        );

        let result = call_with_pool(pool, serde_json::json!({"kind": "counted", "count": 2})).await;
        assert!(matches!(
            result.data,
            crate::tool::ToolOutput::SyntheticOutput(_)
        ));
    }

    /// Maps to: CC `hookHelpers.ts:40-43` — the hook instance spreads the base
    /// tool, so its `call()` is the base one with no Ajv; its own zod
    /// `inputSchema` was already enforced by the execution parse.
    #[tokio::test]
    async fn the_hook_instance_keeps_the_base_call() {
        let pool = vec![crate::utils::hooks::hook_helpers::create_structured_output_tool()];
        let result = call_with_pool(pool, serde_json::json!({"anything": 1})).await;
        assert!(matches!(
            result.data,
            crate::tool::ToolOutput::SyntheticOutput(_)
        ));
    }
}
