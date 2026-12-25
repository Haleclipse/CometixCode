//! Hook JSON output parsing.
//! Maps to: CC utils/hooks.ts lines 380-640 (validateHookJson, parseHookOutput,
//! parseHttpHookOutput, processHookJSONOutput).
//!
//! Hook commands write JSON to stdout and HTTP hooks answer it. This module
//! parses and validates that output into typed HookResult fields.

use super::{HookBlockingError, HookElicitationResponse, HookResult, PermissionBehavior};
// The decision union is types/hooks.ts material (#162); utils/hooks.ts imports
// it the same way (:66-75).
use crate::types::hooks::PermissionRequestResult;
use serde::Deserialize;

/// Raw JSON output from a hook command.
/// Maps to: CC `HookJSONOutput` (sync variant).
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct HookJsonOutput {
    /// false = stop the query loop after this hook.
    #[serde(rename = "continue")]
    pub should_continue: Option<bool>,
    /// Suppress stdout from being shown as a system message.
    pub suppress_output: Option<bool>,
    /// Reason for stopping.
    pub stop_reason: Option<String>,
    /// 'approve' or 'block' — top-level permission decision.
    pub decision: Option<String>,
    /// Reason for the decision.
    pub reason: Option<String>,
    /// System message to display.
    pub system_message: Option<String>,
    /// Async execution flag.
    #[serde(rename = "async")]
    pub is_async: Option<bool>,
    /// Async hook timeout in milliseconds.
    /// Maps to: CC `AsyncHookJSONOutput.asyncTimeout` consumed by
    /// `utils/hooks/AsyncHookRegistry.ts#registerPendingAsyncHook`.
    pub async_timeout: Option<u64>,
    /// Hook-event-specific output.
    pub hook_specific_output: Option<HookSpecificOutput>,
}

/// Event-specific output fields.
/// Maps to: CC `HookJSONOutput.hookSpecificOutput`.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct HookSpecificOutput {
    pub hook_event_name: Option<String>,
    pub permission_decision: Option<String>,
    pub permission_decision_reason: Option<String>,
    pub additional_context: Option<String>,
    pub initial_user_message: Option<String>,
    pub updated_input: Option<serde_json::Value>,
    /// CC's key keeps the acronym whole (`types/hooks.ts:103`), which
    /// `camelCase` would spell `updatedMcpToolOutput`.
    #[serde(rename = "updatedMCPToolOutput")]
    pub updated_mcp_tool_output: Option<serde_json::Value>,
    pub watch_paths: Option<Vec<String>>,
    /// Elicitation action (accept/decline/cancel).
    pub action: Option<String>,
    /// Elicitation response content.
    pub content: Option<serde_json::Value>,
    /// PermissionRequest hook allow/deny decision.
    pub decision: Option<serde_json::Value>,
    /// Updated permission rules from PermissionRequest hooks.
    pub updated_permissions: Option<serde_json::Value>,
    /// Whether the hook wants a retry.
    pub retry: Option<bool>,
    /// WorktreeCreate hook worktree path (callback hooks, hooks.ts:3117-3121).
    pub worktree_path: Option<String>,
}

/// Parse hook stdout into structured output.
/// Maps to: CC `parseHookOutput()` (hooks.ts:399-450).
///
/// If stdout doesn't start with '{', treat as plain text system message.
/// Otherwise parse as JSON and validate.
pub fn parse_hook_output(stdout: &str) -> ParsedHookOutput {
    use crate::utils::string_utils::JsTrim;
    // CC `stdout.trim()` (`:404`): JS whitespace, U+FEFF included, so output
    // that opens with a byte-order mark is still JSON.
    let trimmed = stdout.js_trim();
    if trimmed.is_empty() {
        return ParsedHookOutput::Empty;
    }
    if !trimmed.starts_with('{') {
        crate::utils::debug::log_for_debugging(
            "Hook output does not start with {, treating as plain text",
        );
        return ParsedHookOutput::PlainText(stdout.to_string());
    }

    // CC distinguishes JSON syntax failure from schema validation failure.
    // `jsonParse(...)` throwing falls back to ordinary plain text, so exit 2
    // still follows the non-JSON blocking convention. Only syntactically valid
    // JSON that fails the hook schema takes the non-blocking validation path.
    // `jsonParse` takes what serde refuses (a lone surrogate, `1e400`).
    let value = match crate::utils::json::parse_json_value(trimmed) {
        Ok(value) => value,
        Err(error) => {
            crate::utils::debug::log_for_debugging(&format!(
                "Failed to parse hook output as JSON: {error}"
            ));
            return ParsedHookOutput::PlainText(stdout.to_string());
        }
    };
    match validate_hook_json(&value) {
        Ok(json) => ParsedHookOutput::Json(json),
        Err(validation_error) => {
            // For command hooks CC adds the schema hint (`:413-446`).
            let error = format!(
                "{validation_error}\n\nExpected schema:\n{}",
                expected_schema_hint()
            );
            crate::utils::debug::log_for_debugging(&error);
            ParsedHookOutput::ValidationError {
                plain_text: stdout.to_string(),
                error,
            }
        }
    }
}

/// Maps to: CC `validateHookJson` (`hooks.ts:380-397`): the parsed output, or
/// why `hookJSONOutputSchema` refuses it. The serde struct projects from the
/// validated data.
fn validate_hook_json(value: &serde_json::Value) -> Result<HookJsonOutput, String> {
    let data = crate::utils::zod::safe_parse(crate::types::hooks::hook_json_output_schema(), value)
        .map_err(|zod_error| {
            let issues = zod_error
                .issues
                .iter()
                .map(|issue| {
                    let path = issue
                        .path
                        .iter()
                        .map(|segment| match segment {
                            crate::utils::zod::PathSegment::Key(key) => key.clone(),
                            crate::utils::zod::PathSegment::Index(index) => index.to_string(),
                        })
                        .collect::<Vec<_>>()
                        .join(".");
                    format!("  - {path}: {}", issue.message)
                })
                .collect::<Vec<_>>()
                .join("\n");
            let echoed = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
            format!(
                "Hook JSON output validation failed:\n{issues}\n\nThe hook's output was: {echoed}"
            )
        })?;
    crate::utils::debug::log_for_debugging("Successfully parsed and validated hook JSON output");
    // The projection lagging the schema is a porting bug, not a user error;
    // report it like a validation failure.
    serde_json::from_value::<HookJsonOutput>(data)
        .map_err(|error| format!("Invalid hook JSON: {error}"))
}

/// Maps to: CC `parseHttpHookOutput` (`hooks.ts:453-486`): an HTTP hook must
/// answer JSON; an empty body is `{}`.
pub fn parse_http_hook_output(body: &str) -> Result<HookJsonOutput, String> {
    use crate::utils::string_utils::JsTrim;
    let trimmed = body.js_trim();
    if trimmed.is_empty()
        && let Ok(json) = validate_hook_json(&serde_json::json!({}))
    {
        crate::utils::debug::log_for_debugging(
            "HTTP hook returned empty body, treating as empty JSON object",
        );
        return Ok(json);
    }
    if !trimmed.starts_with('{') {
        // `trimmed.slice(0, 200)` counts UTF-16 units.
        let units = trimmed.encode_utf16().collect::<Vec<_>>();
        let shown = if units.len() > 200 {
            format!("{}\u{2026}", String::from_utf16_lossy(&units[..200]))
        } else {
            trimmed.to_string()
        };
        let error = format!("HTTP hook must return JSON, but got non-JSON response body: {shown}");
        crate::utils::debug::log_for_debugging(&error);
        return Err(error);
    }
    let value = crate::utils::json::parse_json_value(trimmed).map_err(|error| {
        // CC interpolates the caught `SyntaxError`; the text after its name is
        // the JS engine's.
        let error =
            format!("HTTP hook must return valid JSON, but parsing failed: SyntaxError: {error}");
        crate::utils::debug::log_for_debugging(&error);
        error
    })?;
    validate_hook_json(&value).inspect_err(|error| crate::utils::debug::log_for_debugging(error))
}

/// Maps to: CC `parseHookOutput`'s schema hint (hooks.ts:414-446) — the fixed
/// object stringified with two-space indentation, verbatim.
fn expected_schema_hint() -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "continue": "boolean (optional)",
        "suppressOutput": "boolean (optional)",
        "stopReason": "string (optional)",
        "decision": "\"approve\" | \"block\" (optional)",
        "reason": "string (optional)",
        "systemMessage": "string (optional)",
        "permissionDecision": "\"allow\" | \"deny\" | \"ask\" (optional)",
        "hookSpecificOutput": {
            "for PreToolUse": {
                "hookEventName": "\"PreToolUse\"",
                "permissionDecision": "\"allow\" | \"deny\" | \"ask\" (optional)",
                "permissionDecisionReason": "string (optional)",
                "updatedInput": "object (optional) - Modified tool input to use",
            },
            "for UserPromptSubmit": {
                "hookEventName": "\"UserPromptSubmit\"",
                "additionalContext": "string (required)",
            },
            "for PostToolUse": {
                "hookEventName": "\"PostToolUse\"",
                "additionalContext": "string (optional)",
            },
        },
    }))
    .unwrap_or_default()
}

/// Parsed hook output variants.
pub enum ParsedHookOutput {
    Empty,
    PlainText(String),
    Json(HookJsonOutput),
    ValidationError { plain_text: String, error: String },
}

/// The error CC's `processHookJSONOutput` throws for a callback hook's
/// output, `None` when it accepts it.
///
/// Maps to: CC `hooks.ts:580-590` as a callback reaches it through
/// `executeHookCallback` (`:4871-4890`, `expectedHookEvent: hookEvent`; an
/// async answer returns before it, `types/hooks.ts:192`):
/// `hookSpecificOutput` names another event. `value` is the output as the
/// callback answered it, read as CC reads the object and printed in the
/// message (`jsonStringify(json, null, 2)`). The other two throws (`:539`,
/// `:571`, unknown `decision` and `permissionDecision` values) cannot fire
/// for a callback: its answer went through the SDK's schema first
/// (`structuredIO.ts:661-686`).
pub fn rejected_callback_output(
    value: &serde_json::Value,
    expected_hook_event: &str,
) -> Option<String> {
    if value.get("async") == Some(&serde_json::Value::Bool(true)) {
        return None;
    }
    let specific = value
        .get("hookSpecificOutput")
        .filter(|specific| !specific.is_null())?;
    let got = specific
        .get("hookEventName")
        .and_then(serde_json::Value::as_str);
    if got == Some(expected_hook_event) {
        return None;
    }
    Some(format!(
        "Hook returned incorrect event name: expected '{expected_hook_event}' but got '{}'. Full stdout: {}",
        got.unwrap_or("undefined"),
        crate::utils::slow_operations::json_stringify(value, 2)
    ))
}

/// Process validated JSON output into a HookResult.
/// Maps to: CC `utils/hooks.ts:489-742#processHookJSONOutput`.
/// JSON processing does not classify command completion: both command and
/// callback owners emit `outcome: success` for valid sync JSON (:2609, :4887).
pub fn process_hook_json_output(json: &HookJsonOutput, command: &str) -> HookResult {
    let mut result = HookResult::default();

    // continue === false → prevent continuation
    if json.should_continue == Some(false) {
        result.prevent_continuation = true;
        result.stop_reason = json.stop_reason.clone().filter(|reason| !reason.is_empty());
    }

    // Top-level decision
    match json.decision.as_deref() {
        Some("approve") => {
            result.permission_behavior = Some(PermissionBehavior::Allow);
        }
        Some("block") => {
            result.permission_behavior = Some(PermissionBehavior::Deny);
            result.blocking_error = Some(HookBlockingError {
                blocking_error: json
                    .reason
                    .clone()
                    .filter(|reason| !reason.is_empty())
                    .unwrap_or_else(|| "Blocked by hook".to_string()),
                command: command.to_string(),
            });
        }
        _ => {}
    }

    if result.permission_behavior.is_some() {
        result.hook_permission_decision_reason = json.reason.clone();
    }

    // CC tests systemMessage for JavaScript truthiness.
    if let Some(msg) = json
        .system_message
        .as_ref()
        .filter(|message| !message.is_empty())
    {
        result.system_message = Some(msg.clone());
    }

    // Hook-specific output
    if let Some(ref specific) = json.hook_specific_output {
        if let Some(ref ctx) = specific.additional_context {
            result.additional_context = Some(ctx.clone());
        }
        if let Some(ref msg) = specific.initial_user_message {
            result.initial_user_message = Some(msg.clone());
        }
        if let Some(ref input) = specific.updated_input {
            result.updated_input = Some(input.clone());
        }

        // PreToolUse permission decision override
        match specific.permission_decision.as_deref() {
            Some("allow") => {
                result.permission_behavior = Some(PermissionBehavior::Allow);
                result.hook_permission_decision_reason =
                    specific.permission_decision_reason.clone();
            }
            Some("deny") => {
                result.permission_behavior = Some(PermissionBehavior::Deny);
                result.blocking_error = Some(HookBlockingError {
                    blocking_error: specific
                        .permission_decision_reason
                        .clone()
                        .filter(|reason| !reason.is_empty())
                        .or_else(|| json.reason.clone().filter(|reason| !reason.is_empty()))
                        .unwrap_or_else(|| "Blocked by hook".to_string()),
                    command: command.to_string(),
                });
            }
            Some("ask") => {
                result.permission_behavior = Some(PermissionBehavior::Ask);
            }
            _ => {}
        }

        // CC :631-632 assigns this even when the specific reason is absent;
        // it replaces the top-level reason for every PreToolUse-specific output.
        if specific.hook_event_name.as_deref() == Some("PreToolUse") {
            result.hook_permission_decision_reason = specific.permission_decision_reason.clone();
        }

        // CC `hooks.ts:657-672` — the whole `decision` object is kept on the
        // result (it is the only carrier for the deny arm's `message` and
        // `interrupt`), `permissionBehavior` mirrors its `behavior`, and the
        // allow arm's `updatedInput` is flattened onto the result.
        if let Some(decision) = specific
            .decision
            .as_ref()
            .and_then(PermissionRequestResult::from_decision_json)
        {
            match &decision {
                PermissionRequestResult::Allow {
                    updated_input,
                    updated_permissions,
                } => {
                    result.permission_behavior = Some(PermissionBehavior::Allow);
                    if let Some(updated_input) = updated_input {
                        result.updated_input = Some(updated_input.clone());
                    }
                    result.permission_updates = updated_permissions.clone();
                }
                PermissionRequestResult::Deny { .. } => {
                    result.permission_behavior = Some(PermissionBehavior::Deny);
                }
            }
            result.permission_request_result = Some(decision);
        }

        // Additional event-specific fields
        if let Some(ref output) = specific.updated_mcp_tool_output {
            result.updated_mcp_tool_output = Some(output.clone());
        }
        if let Some(ref paths) = specific.watch_paths {
            result.watch_paths = Some(paths.clone());
        }
        if let Some(retry) = specific.retry {
            result.retry = Some(retry);
        }

        match specific.hook_event_name.as_deref() {
            Some("Elicitation") => {
                if let Some(action) = specific.action.clone() {
                    result.elicitation_response = Some(HookElicitationResponse {
                        action: action.clone(),
                        content: specific.content.clone(),
                    });
                    if action == "decline" {
                        result.blocking_error = Some(HookBlockingError {
                            blocking_error: json
                                .reason
                                .clone()
                                .filter(|reason| !reason.is_empty())
                                .unwrap_or_else(|| "Elicitation denied by hook".to_string()),
                            command: command.to_string(),
                        });
                    }
                }
            }
            Some("ElicitationResult") => {
                if let Some(action) = specific.action.clone() {
                    result.elicitation_result_response = Some(HookElicitationResponse {
                        action: action.clone(),
                        content: specific.content.clone(),
                    });
                    if action == "decline" {
                        result.blocking_error = Some(HookBlockingError {
                            blocking_error: json
                                .reason
                                .clone()
                                .filter(|reason| !reason.is_empty())
                                .unwrap_or_else(|| {
                                    "Elicitation result blocked by hook".to_string()
                                }),
                            command: command.to_string(),
                        });
                    }
                }
            }
            _ => {}
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Maps to: CC `validateHookJson` + `parseHookOutput` — schema-invalid
    /// output carries the three-part copy: the per-issue list, the echoed
    /// output, and the fixed schema hint.
    #[test]
    fn schema_invalid_output_reports_the_three_part_copy_like_official() {
        let ParsedHookOutput::ValidationError { plain_text, error } =
            parse_hook_output(r#"{"decision": "maybe"}"#)
        else {
            panic!("schema-invalid JSON must take the validation-error path");
        };
        assert_eq!(plain_text, r#"{"decision": "maybe"}"#);
        assert!(error.starts_with("Hook JSON output validation failed:\n  - "));
        assert!(error.contains("\n\nThe hook's output was: {\n  \"decision\": \"maybe\"\n}"));
        assert!(error.contains("\n\nExpected schema:\n{\n  \"continue\": \"boolean (optional)\""));
        assert!(error.contains("\"for UserPromptSubmit\""));

        // Valid sync and async shapes still validate through the carrier.
        assert!(matches!(
            parse_hook_output(r#"{"decision": "approve", "reason": "ok"}"#),
            ParsedHookOutput::Json(_)
        ));
        assert!(matches!(
            parse_hook_output(r#"{"async": true, "asyncTimeout": 5000}"#),
            ParsedHookOutput::Json(json) if json.is_async == Some(true)
        ));
        // A hookSpecificOutput arm projects through to the serde struct.
        let ParsedHookOutput::Json(json) = parse_hook_output(
            r#"{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "allow"}}"#,
        ) else {
            panic!("valid PreToolUse output parses");
        };
        assert_eq!(
            json.hook_specific_output
                .as_ref()
                .and_then(|output| output.permission_decision.as_deref()),
            Some("allow")
        );
    }

    /// Output that starts with `{` but is not JSON is plain text (CC
    /// `hooks.ts:385-416`), so exit code 2 still blocks with it; read as a
    /// validation error it would turn into a non-blocking error.
    #[test]
    fn malformed_json_falls_back_to_plain_text_like_official() {
        let ParsedHookOutput::PlainText(text) = parse_hook_output("{\n") else {
            panic!("syntax-invalid JSON must use the plain-text fallback");
        };
        assert_eq!(text, "{\n");
    }

    /// CC `jsonParse` (`hooks.ts:385`) takes what a strict parser refuses: a
    /// lone surrogate and `1e400` are JSON, so such output is read as hook
    /// JSON — valid or a validation error — and never as plain text, which
    /// exit code 2 would make a block.
    #[test]
    fn output_json_parse_takes_but_a_strict_parser_refuses_is_json_like_official() {
        let ParsedHookOutput::Json(json) = parse_hook_output(r#"{"systemMessage":"a\ud800"}"#)
        else {
            panic!("a lone surrogate is still JSON");
        };
        assert_eq!(json.system_message.as_deref(), Some("a\u{fffd}"));
        assert!(matches!(
            parse_hook_output(r#"{"decision":"\ud800"}"#),
            ParsedHookOutput::ValidationError { .. }
        ));
        assert!(matches!(
            parse_hook_output(r#"{"continue":1e400}"#),
            ParsedHookOutput::ValidationError { .. }
        ));
    }

    /// Maps to: CC `hooks.ts:582-590` — a callback answer whose
    /// `hookSpecificOutput` names another event throws, printing the answer
    /// as `jsonStringify(json, null, 2)`; `types/hooks.ts:192` returns an
    /// async answer before it, and a falsy `hookSpecificOutput` never
    /// reaches the check. The expected text is Node's: integer-like keys
    /// first, `1e+21`, `1.0` and `-0` as `1` and `0`.
    #[test]
    fn a_callback_naming_another_event_throws_with_its_output_like_official() {
        let answer: serde_json::Value = serde_json::from_str(
            r#"{"systemMessage":"s","hookSpecificOutput":{"hookEventName":"PostToolUse","additionalContext":"é <","updatedMCPToolOutput":{"b":[1.0,-0,0.1],"10":1e21}}}"#,
        )
        .unwrap();
        assert_eq!(
            rejected_callback_output(&answer, "PreToolUse").as_deref(),
            Some(
                "Hook returned incorrect event name: expected 'PreToolUse' but got 'PostToolUse'. Full stdout: {\n  \"systemMessage\": \"s\",\n  \"hookSpecificOutput\": {\n    \"hookEventName\": \"PostToolUse\",\n    \"additionalContext\": \"é <\",\n    \"updatedMCPToolOutput\": {\n      \"10\": 1e+21,\n      \"b\": [\n        1,\n        0,\n        0.1\n      ]\n    }\n  }\n}"
            )
        );
        // The event it is checked against is accepted.
        assert_eq!(rejected_callback_output(&answer, "PostToolUse"), None);

        // No `hookEventName`: the template prints `undefined`.
        assert_eq!(
            rejected_callback_output(&serde_json::json!({"hookSpecificOutput": {}}), "PreToolUse")
                .as_deref(),
            Some(
                "Hook returned incorrect event name: expected 'PreToolUse' but got 'undefined'. Full stdout: {\n  \"hookSpecificOutput\": {}\n}"
            )
        );

        // An async answer and one without (or with a null)
        // `hookSpecificOutput` do not throw.
        for answer in [
            serde_json::json!({"async": true, "hookSpecificOutput": {"hookEventName": "PostToolUse"}}),
            serde_json::json!({"systemMessage": "s"}),
            serde_json::json!({"hookSpecificOutput": null}),
            serde_json::json!({}),
        ] {
            assert_eq!(
                rejected_callback_output(&answer, "PreToolUse"),
                None,
                "{answer}"
            );
        }
    }

    /// Maps to: CC `hooks.ts:657-672` — a PermissionRequest hook's decision is
    /// kept WHOLE on `permissionRequestResult`, and `permissionDecisionReason`
    /// is not part of that arm (`types/hooks.ts:120-133`): the schema strips it,
    /// so `HookResult.hookPermissionDecisionReason` stays undefined here.
    ///
    /// This is the dead read the headless deny arm used to take its message
    /// from — it could only ever see `None`, so every hook deny reported the
    /// `'Permission denied by hook'` fallback with no reason. The deny arm's
    /// `interrupt` had the same problem one level up: carried as untyped JSON
    /// that nothing destructured.
    #[test]
    fn permission_request_deny_carries_message_and_interrupt_only_on_the_decision() {
        let ParsedHookOutput::Json(json) = parse_hook_output(
            r#"{
                "hookSpecificOutput": {
                    "hookEventName": "PermissionRequest",
                    "permissionDecisionReason": "stripped by the schema",
                    "decision": {
                        "behavior": "deny",
                        "message": "blocked by policy",
                        "interrupt": true
                    }
                }
            }"#,
        ) else {
            panic!("a PermissionRequest deny is valid hook output");
        };
        let result = process_hook_json_output(&json, "echo hook");
        assert_eq!(result.permission_behavior, Some(PermissionBehavior::Deny));
        assert_eq!(
            result.hook_permission_decision_reason, None,
            "permissionDecisionReason belongs to the PreToolUse arm and is stripped here"
        );
        assert_eq!(
            result.permission_request_result,
            Some(PermissionRequestResult::Deny {
                message: Some("blocked by policy".to_string()),
                interrupt: Some(true),
            })
        );

        // The allow arm's projections stay where the port's consumers read
        // them, and the decision keeps its own copy.
        let ParsedHookOutput::Json(json) = parse_hook_output(
            r#"{
                "hookSpecificOutput": {
                    "hookEventName": "PermissionRequest",
                    "decision": {
                        "behavior": "allow",
                        "updatedInput": {"command": "echo hooked"},
                        "updatedPermissions": [
                            {"type": "setMode", "mode": "acceptEdits", "destination": "session"}
                        ]
                    }
                }
            }"#,
        ) else {
            panic!("a PermissionRequest allow is valid hook output");
        };
        let result = process_hook_json_output(&json, "echo hook");
        assert_eq!(result.permission_behavior, Some(PermissionBehavior::Allow));
        assert_eq!(
            result.updated_input,
            Some(serde_json::json!({"command": "echo hooked"}))
        );
        assert_eq!(result.permission_updates.len(), 1);
        assert!(matches!(
            result.permission_request_result,
            Some(PermissionRequestResult::Allow { .. })
        ));
    }
}
