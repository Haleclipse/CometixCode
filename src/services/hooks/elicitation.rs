//! Elicitation hook execution.
//! Maps to: CC utils/hooks.ts:4371-4575 (`ElicitationHookResult`,
//! `parseElicitationHookOutput`, executeElicitationHooks,
//! executeElicitationResultHooks), over `executeHooksOutsideREPL`
//! ([`execute_hooks_outside_repl_with_config`]).

use super::env::{
    HookOutsideReplResult, TOOL_HOOK_EXECUTION_TIMEOUT_MS, execute_hooks_outside_repl_with_config,
};
use super::{
    HookBlockingError, HookContext, HookElicitationResponse, HookEvent, RegisteredHooks,
    create_base_hook_input,
};
use serde_json::{Map, Value};

fn base_object(ctx: &HookContext) -> Map<String, Value> {
    create_base_hook_input(ctx)
        .as_object()
        .cloned()
        .unwrap_or_default()
}

fn insert_optional_string(map: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        map.insert(key.to_string(), Value::String(value.to_string()));
    }
}

/// Maps to: CC `executeElicitationHooks()` hookInput construction.
pub fn build_elicitation_hook_input(
    hook_context: &HookContext,
    server_name: &str,
    message: &str,
    requested_schema: Option<Value>,
    mode: Option<&str>,
    url: Option<&str>,
    elicitation_id: Option<&str>,
) -> Value {
    let mut input = base_object(hook_context);
    input.insert(
        "hook_event_name".to_string(),
        Value::String("Elicitation".to_string()),
    );
    input.insert(
        "mcp_server_name".to_string(),
        Value::String(server_name.to_string()),
    );
    input.insert("message".to_string(), Value::String(message.to_string()));
    insert_optional_string(&mut input, "mode", mode);
    insert_optional_string(&mut input, "url", url);
    insert_optional_string(&mut input, "elicitation_id", elicitation_id);
    if let Some(requested_schema) = requested_schema {
        input.insert("requested_schema".to_string(), requested_schema);
    }
    Value::Object(input)
}

/// Maps to: CC `executeElicitationResultHooks()` hookInput construction.
pub fn build_elicitation_result_hook_input(
    hook_context: &HookContext,
    server_name: &str,
    action: &str,
    content: Option<Value>,
    mode: Option<&str>,
    elicitation_id: Option<&str>,
) -> Value {
    let mut input = base_object(hook_context);
    input.insert(
        "hook_event_name".to_string(),
        Value::String("ElicitationResult".to_string()),
    );
    input.insert(
        "mcp_server_name".to_string(),
        Value::String(server_name.to_string()),
    );
    input.insert("action".to_string(), Value::String(action.to_string()));
    insert_optional_string(&mut input, "mode", mode);
    insert_optional_string(&mut input, "elicitation_id", elicitation_id);
    if let Some(content) = content {
        input.insert("content".to_string(), content);
    }
    Value::Object(input)
}

/// Maps to: CC `ElicitationHookResult` (`hooks.ts:4371-4376`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElicitationHookResult {
    pub elicitation_response: Option<HookElicitationResponse>,
    pub blocking_error: Option<HookBlockingError>,
}

/// Maps to: CC `ElicitationResultHookResult` (`hooks.ts:4377-4382`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElicitationResultHookResult {
    pub elicitation_result_response: Option<HookElicitationResponse>,
    pub blocking_error: Option<HookBlockingError>,
}

/// Maps to: CC `parseElicitationHookOutput(result, expectedEventName)`
/// (`hooks.ts:4388-4468`): what one hook's `HookOutsideReplResult` says to
/// an elicitation. A block — exit code 2, or `decision: 'block'` — is a
/// blocking error; otherwise only a sync JSON object that passes
/// `hookJSONOutputSchema` and names the expected event with an action
/// counts, a `decline` also being a blocking error. Anything that fails to
/// parse says nothing (CC's `catch`).
fn parse_elicitation_hook_output(
    result: &HookOutsideReplResult,
    expected_event_name: HookEvent,
) -> (Option<HookElicitationResponse>, Option<HookBlockingError>) {
    use crate::utils::string_utils::JsTrim as _;
    // `reason || fallback`: an empty string is falsy.
    let blocking = |reason: Option<&str>, fallback: &str| HookBlockingError {
        blocking_error: reason
            .filter(|reason| !reason.is_empty())
            .unwrap_or(fallback)
            .to_string(),
        command: result.command.clone(),
    };
    // Exit code 2 = blocking (same as executeHooks path).
    if result.blocked && !result.succeeded {
        return (
            None,
            Some(blocking(
                Some(&result.output),
                "Elicitation blocked by hook",
            )),
        );
    }
    let trimmed = result.output.js_trim();
    if trimmed.is_empty() || !trimmed.starts_with('{') {
        return (None, None);
    }
    // `JSON.parse(trimmed)`.
    let Ok(value) = crate::utils::json::parse_json_value(trimmed) else {
        return (None, None);
    };
    let Ok(parsed) =
        crate::utils::zod::safe_parse(crate::types::hooks::hook_json_output_schema(), &value)
    else {
        return (None, None);
    };
    // `isAsyncHookJSONOutput` (`types/hooks.ts:189-193`).
    if parsed.get("async") == Some(&Value::Bool(true)) {
        return (None, None);
    }
    let reason = parsed.get("reason").and_then(Value::as_str);
    if parsed.get("decision").and_then(Value::as_str) == Some("block") || result.blocked {
        return (None, Some(blocking(reason, "Elicitation blocked by hook")));
    }
    let Some(specific) = parsed.get("hookSpecificOutput") else {
        return (None, None);
    };
    if specific.get("hookEventName").and_then(Value::as_str) != Some(expected_event_name.as_str()) {
        return (None, None);
    }
    let Some(action) = specific.get("action").and_then(Value::as_str) else {
        return (None, None);
    };
    let response = HookElicitationResponse {
        action: action.to_string(),
        content: specific.get("content").cloned(),
    };
    let blocking_error = (action == "decline").then(|| {
        blocking(
            reason,
            if expected_event_name == HookEvent::Elicitation {
                "Elicitation denied by hook"
            } else {
                "Elicitation result blocked by hook"
            },
        )
    });
    (Some(response), blocking_error)
}

/// Maps to: CC `executeElicitationHooks()` (hooks.ts:4470-4523): the
/// Elicitation hooks run outside the REPL under the request's signal, each
/// result parsed, the last response and the last blocking error kept.
pub async fn execute_elicitation_hooks(
    config: &RegisteredHooks,
    hook_context: &HookContext,
    server_name: &str,
    message: &str,
    requested_schema: Option<Value>,
    mode: Option<&str>,
    url: Option<&str>,
    elicitation_id: Option<&str>,
    base_env: Vec<(String, String)>,
    signal: Option<&crate::tool::AbortController>,
) -> ElicitationHookResult {
    let hook_input = build_elicitation_hook_input(
        hook_context,
        server_name,
        message,
        requested_schema,
        mode,
        url,
        elicitation_id,
    );
    let results = execute_hooks_outside_repl_with_config(
        config,
        hook_input,
        Some(server_name),
        TOOL_HOOK_EXECUTION_TIMEOUT_MS,
        base_env,
        signal,
    )
    .await;
    let mut out = ElicitationHookResult::default();
    for result in &results {
        let (response, blocking_error) =
            parse_elicitation_hook_output(result, HookEvent::Elicitation);
        if blocking_error.is_some() {
            out.blocking_error = blocking_error;
        }
        if response.is_some() {
            out.elicitation_response = response;
        }
    }
    out
}

/// Maps to: CC `executeElicitationResultHooks()` (hooks.ts:4525-4575), as
/// [`execute_elicitation_hooks`] for the ElicitationResult hooks.
pub async fn execute_elicitation_result_hooks(
    config: &RegisteredHooks,
    hook_context: &HookContext,
    server_name: &str,
    action: &str,
    content: Option<Value>,
    mode: Option<&str>,
    elicitation_id: Option<&str>,
    base_env: Vec<(String, String)>,
    signal: Option<&crate::tool::AbortController>,
) -> ElicitationResultHookResult {
    let hook_input = build_elicitation_result_hook_input(
        hook_context,
        server_name,
        action,
        content,
        mode,
        elicitation_id,
    );
    let results = execute_hooks_outside_repl_with_config(
        config,
        hook_input,
        Some(server_name),
        TOOL_HOOK_EXECUTION_TIMEOUT_MS,
        base_env,
        signal,
    )
    .await;
    let mut out = ElicitationResultHookResult::default();
    for result in &results {
        let (response, blocking_error) =
            parse_elicitation_hook_output(result, HookEvent::ElicitationResult);
        if blocking_error.is_some() {
            out.blocking_error = blocking_error;
        }
        if response.is_some() {
            out.elicitation_result_response = response;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::hooks::{HookCommand, HookConfigEntry, HooksConfig};

    fn hook_context() -> HookContext {
        HookContext {
            session_id: "session-1".to_string(),
            transcript_path: "/tmp/transcript.jsonl".to_string(),
            cwd: "/repo".to_string(),
            permission_mode: Some("default".to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn build_elicitation_hook_input_matches_official_shape() {
        let input = build_elicitation_hook_input(
            &hook_context(),
            "docs",
            "Authorize docs",
            Some(serde_json::json!({"type":"object"})),
            Some("url"),
            Some("https://example.com/auth"),
            Some("elicit-1"),
        );
        assert_eq!(input["hook_event_name"], "Elicitation");
        assert_eq!(input["mcp_server_name"], "docs");
        assert_eq!(input["message"], "Authorize docs");
        assert_eq!(input["mode"], "url");
        assert_eq!(input["url"], "https://example.com/auth");
        assert_eq!(input["elicitation_id"], "elicit-1");
        assert_eq!(
            input["requested_schema"],
            serde_json::json!({"type":"object"})
        );
        assert_eq!(input["cwd"], "/repo");
    }

    #[test]
    fn build_elicitation_result_hook_input_matches_official_shape() {
        let input = build_elicitation_result_hook_input(
            &hook_context(),
            "docs",
            "accept",
            Some(serde_json::json!({"email":"user@example.com"})),
            Some("form"),
            None,
        );
        assert_eq!(input["hook_event_name"], "ElicitationResult");
        assert_eq!(input["mcp_server_name"], "docs");
        assert_eq!(input["action"], "accept");
        assert_eq!(input["mode"], "form");
        assert_eq!(
            input["content"],
            serde_json::json!({"email":"user@example.com"})
        );
        assert!(input.get("elicitation_id").is_none());
    }

    #[test]
    fn execute_elicitation_hooks_matches_server_name_like_official() {
        // The executor now opens with CC's trust gate, which would also return
        // an empty list — state trust so the emptiness below still means
        // "the `other` matcher did not match `docs`".
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let config: HooksConfig = std::collections::HashMap::from([(
            "Elicitation".to_string(),
            vec![HookConfigEntry {
                matcher: Some("other".to_string()),
                hooks: vec![HookCommand {
                    command: "sh -c 'exit 2'".to_string(),
                    shell: None,
                    timeout: Some(1.0),
                    condition: None,
                    status: None,
                    once: None,
                    is_async: None,
                    async_rewake: None,
                }],
                plugin_root: None,
                plugin_name: None,
                plugin_id: None,
            }],
        )]);
        let config = crate::services::hooks::test_support::registered_config(&config);
        let result = futures::executor::block_on(execute_elicitation_hooks(
            &config,
            &hook_context(),
            "docs",
            "Authorize docs",
            None,
            Some("url"),
            Some("https://example.com/auth"),
            Some("elicit-1"),
            Vec::new(),
            None,
        ));
        assert_eq!(result, ElicitationHookResult::default());
    }

    /// CC's own `parseElicitationHookOutput`, exported by the oracle harness
    /// (`tests/fixtures/oracles/generators/r10a_elicitation_hook_parse_oracle.mjs`),
    /// over the results `executeHooksOutsideREPL` can give: exit codes,
    /// blank and non-JSON output, schema failures, async output, blocks,
    /// declines, the event name, and what `JSON.parse` takes that a strict
    /// parser does not, under both expected events.
    #[test]
    fn a_hook_result_parses_as_official() {
        let records = include_str!(
            "../../../tests/fixtures/oracles/elicitation-hook-parse-2.1.88/cases.jsonl"
        )
        .lines()
        // A lone surrogate in CC's answer is written as its escape.
        .map(|line| crate::utils::json::parse_json_value(line).unwrap())
        .collect::<Vec<_>>();
        assert_eq!(records.len(), 116);
        for record in &records {
            let result = &record["result"];
            let result = HookOutsideReplResult {
                command: result["command"].as_str().unwrap().to_string(),
                succeeded: result["succeeded"].as_bool().unwrap(),
                output: result["output"].as_str().unwrap().to_string(),
                blocked: result["blocked"].as_bool().unwrap(),
                ..Default::default()
            };
            let expected = match record["expected"].as_str().unwrap() {
                "Elicitation" => HookEvent::Elicitation,
                _ => HookEvent::ElicitationResult,
            };
            let (response, blocking_error) = parse_elicitation_hook_output(&result, expected);
            let mut outcome = serde_json::Map::new();
            if let Some(response) = response {
                let mut value = serde_json::json!({ "action": response.action });
                if let Some(content) = response.content {
                    value["content"] = content;
                }
                outcome.insert("response".to_string(), value);
            }
            if let Some(blocking_error) = blocking_error {
                outcome.insert(
                    "blockingError".to_string(),
                    serde_json::to_value(blocking_error).unwrap(),
                );
            }
            assert_eq!(Value::Object(outcome), record["outcome"], "{record}");
        }
    }
}
