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

/// Maps to CC `createSyntheticOutputTool(jsonSchema)`: `Err` is the
/// `{ error }` arm, Ajv's diagnostic message. The validate function compiled
/// here is what the instance's `call()` runs
/// ([`validate_structured_output`]); the tool's `input_schema` is the schema
/// as `ajv.compile` left it (`inputJSONSchema` is that same object in CC, so
/// a `nullable` schema's `type` array carries the `"null"` Ajv pushed).
///
/// The `description` here carries CC's `prompt()` text (:50-52) — the Rust
/// `Tool.description` field is the API tools[].description payload, which CC
/// fills from `prompt()` (confirmed by `create_structured_output_tool`
/// overriding exactly this field ↔ hookHelpers.ts:60-63 overriding
/// `prompt()`). CC's short `description()` string ('Return structured output
/// in the requested format', :47-49) is a UI/telemetry-side label with no
/// Rust carrier yet.
///
/// Cometix-specific deviation: a schema that is neither an object nor an
/// array (the callers pass only truthy ones: `true`, a number, a string) is
/// no WeakMap key, so CC's `toolCache.set` (`:123`, outside the try) throws
/// a `TypeError` out of the factory; here it creates no tool.
pub fn create_synthetic_output_tool(
    json_schema: serde_json::Value,
) -> Result<crate::types::tools::Tool, String> {
    if !json_schema.is_object() && !json_schema.is_array() {
        return Err("Invalid value used as weak map key".to_string());
    }
    let built = synthetic_output_build(&json_schema)?;
    Ok(crate::types::tools::Tool {
        name: SYNTHETIC_OUTPUT_TOOL_NAME.to_string(),
        description: "Use this tool to return your final response in the requested structured format. You MUST call this tool exactly once at the end of your response to provide the structured output.".to_string(),
        input_schema: built.json_schema.clone(),
        ..Default::default()
    })
}

/// What `buildSyntheticOutputTool` produced: the compiled validate function
/// and the schema as compiling left it.
struct SyntheticOutputBuild {
    validator: crate::utils::ajv::SchemaValidator,
    json_schema: serde_json::Value,
}

type SyntheticOutputResult = Result<std::sync::Arc<SyntheticOutputBuild>, String>;

/// Maps to: CC `SyntheticOutputTool.ts:105-124` `toolCache`, the results of
/// `buildSyntheticOutputTool` memoized per schema. CC keys a WeakMap by the
/// schema object; Rust values have no identity, so the key is the schema's
/// JSON text — before compiling, and after when compiling changed it, which
/// is the text the created tool's `call` looks up — and a schema equal to one
/// built before reuses its result where CC would build it again (printing
/// Ajv's strict-mode warnings once more). The entries live for the process,
/// where a WeakMap's go with their schema. A tool whose schema did not come
/// through [`create_synthetic_output_tool`] is built on its first `call`.
fn synthetic_output_build(json_schema: &serde_json::Value) -> SyntheticOutputResult {
    static TOOL_CACHE: std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashMap<String, SyntheticOutputResult>>,
    > = std::sync::LazyLock::new(Default::default);
    let mut cache = TOOL_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let key = json_schema.to_string();
    if let Some(cached) = cache.get(&key) {
        return cached.clone();
    }
    let result = build_synthetic_output_tool(json_schema.clone());
    if let Ok(built) = &result {
        let compiled_key = built.json_schema.to_string();
        if compiled_key != key {
            cache.insert(compiled_key, result.clone());
        }
    }
    cache.insert(key, result.clone());
    result
}

/// Maps to: CC `SyntheticOutputTool.ts:127-136,160-162`
/// `buildSyntheticOutputTool`'s Ajv: `new Ajv({ allErrors: true })`, an
/// invalid schema's `errorsText`, then `compile`; a throw is caught as its
/// message.
fn build_synthetic_output_tool(mut json_schema: serde_json::Value) -> SyntheticOutputResult {
    let mut ajv = crate::utils::ajv::Ajv::new();
    let is_valid_schema = ajv.validate_schema(&json_schema)?;
    if !is_valid_schema {
        return Err(ajv.errors_text());
    }
    let validator = ajv.compile(&mut json_schema)?;
    Ok(std::sync::Arc::new(SyntheticOutputBuild {
        validator,
        json_schema,
    }))
}

/// Maps to: CC `SyntheticOutputTool.ts:139-152` — the `call()` of the
/// instance `createSyntheticOutputTool` builds runs the compiled caller schema
/// over the input and throws `Output does not match required schema: …`, each
/// Ajv error as `${instancePath || 'root'}: ${message}` joined with `, `.
/// What the validate function itself throws (a `RangeError` for a `$ref`
/// cycle, a `TypeError`) leaves `call()` as it is.
pub(crate) fn validate_structured_output(
    schema: &serde_json::Value,
    input: &serde_json::Value,
) -> Result<(), String> {
    let built = synthetic_output_build(schema)
        .map_err(|error| format!("invalid StructuredOutput schema: {error}"))?;
    let Err(errors) = built.validator.validate(input)? else {
        return Ok(());
    };
    let errors = errors
        .iter()
        .map(|error| {
            let instance_path = if error.instance_path.is_empty() {
                "root"
            } else {
                &error.instance_path
            };
            format!("{instance_path}: {}", error.message)
        })
        .collect::<Vec<_>>();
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
                // message — the error result's content
                // (`toolExecution.ts:1691`), as the executor does with an
                // error row (`tool_call_threw_result`).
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

    /// CC `SyntheticOutputTool.ts:127-162` over npm `ajv` 8.18.0
    /// (`../SrcRef/node_modules/ajv`): each case's build (an invalid schema's
    /// `errorsText`, a compile throw), its strict-mode warnings, and each
    /// input's `call` outcome, as `tests/fixtures/ajv/gen.cjs` records them
    /// from `cases.json` under Node. Bun agrees on every case except the
    /// stack overflow's message, which JSC ends with a period.
    #[test]
    fn structured_output_matches_the_ajv_oracle() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../../tests/fixtures/ajv/structured_output_oracle.json"
        ))
        .expect("the oracle is JSON");
        let mut mismatches = Vec::new();
        for case in &cases {
            let name = case["name"].as_str().unwrap();
            crate::utils::ajv::COMPILE_WARNINGS.with(|warnings| warnings.borrow_mut().clear());
            let built = super::build_synthetic_output_tool(case["schema"].clone());
            let warnings = crate::utils::ajv::COMPILE_WARNINGS
                .with(|warnings| std::mem::take(&mut *warnings.borrow_mut()));
            let expected_warnings: Vec<String> =
                serde_json::from_value(case["warnings"].clone()).unwrap();
            if warnings != expected_warnings {
                mismatches.push(format!(
                    "{name}: warnings {warnings:?}, expected {expected_warnings:?}"
                ));
            }
            match (&built, &case["build"]) {
                (Ok(_), expected) if expected == "ok" => {}
                (Err(error), expected) if expected["error"].as_str() == Some(error.as_str()) => {}
                (got, expected) => {
                    mismatches.push(format!(
                        "{name}: build {:?}, expected {expected}",
                        got.as_ref().map(|_| "ok")
                    ));
                    continue;
                }
            }
            for input in case["inputs"].as_array().unwrap() {
                let got = super::validate_structured_output(&case["schema"], &input["data"]);
                let expected = &input["result"];
                let matches = match &got {
                    Ok(()) => expected == "ok",
                    Err(error) => [&expected["error"], &expected["throw"]]
                        .iter()
                        .any(|text| text.as_str() == Some(error.as_str())),
                };
                if !matches {
                    mismatches.push(format!(
                        "{name}: {} gave {got:?}, expected {expected}",
                        input["data"]
                    ));
                }
            }
        }
        assert!(mismatches.is_empty(), "\n{}", mismatches.join("\n"));
    }

    /// A truthy schema that is neither object nor array is no WeakMap key:
    /// CC's factory throws (`:123`), here it creates no tool (the documented
    /// deviation). An array is a key, and Ajv rejects it as a schema
    /// (`data must be object,boolean`, Node).
    #[test]
    fn primitive_and_array_schemas_create_no_tool() {
        for schema in [
            serde_json::json!(true),
            serde_json::json!(5),
            serde_json::json!("x"),
        ] {
            assert_eq!(
                super::create_synthetic_output_tool(schema.clone()).err(),
                Some("Invalid value used as weak map key".to_string()),
                "{schema}"
            );
        }
        assert_eq!(
            super::create_synthetic_output_tool(serde_json::json!([])).err(),
            Some("data must be object,boolean".to_string())
        );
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
