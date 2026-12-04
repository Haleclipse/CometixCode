//! Maps to: CC `components/permissions/hooks.ts`.
//!
//! Official React hooks log permission prompt analytics and unary events.
//! This port keeps the event names, metadata and decision-log formatting as
//! pure values, its telemetry side effects disabled; the one effect that is
//! not analytics — the permission prompt count — is
//! [`use_permission_request_logging`].

use crate::types::permissions::{PermissionBehavior, PromptDecision, ToolUseConfirm};
use crate::utils::permissions::permission_rule_parser::permission_rule_value_to_string;
use crate::utils::permissions::permission_update::extract_rules;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnaryEvent {
    pub completion_type: String,
    pub language_name: String,
}

impl UnaryEvent {
    pub fn tool_use_single() -> Self {
        Self {
            completion_type: "tool_use_single".to_string(),
            language_name: "none".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionRequestLoggingRecord {
    pub event_name: String,
    pub message_id: String,
    pub tool_name: String,
    pub is_mcp: bool,
    pub decision_reason_type: Option<String>,
    pub sandbox_enabled: bool,
    pub unary_event: UnaryEvent,
    pub telemetry_sent: bool,
}

/// Maps to: CC `permissionResultToLog(...)` for the currently ported Rust
/// permission decision shape. The full CC `decisionReason` union is not yet in
/// `PromptDecision`, so this formats behavior, transcript, and suggested
/// rule updates without inventing runtime reasons.
pub fn permission_result_to_log(permission_result: &PromptDecision) -> String {
    match permission_result.behavior {
        PermissionBehavior::Allow => "allow".to_string(),
        PermissionBehavior::Ask => {
            let suggestions = permission_suggestions_log(permission_result);
            format!(
                "ask: {}, \nsuggestions: {suggestions}",
                permission_result.transcript
            )
        }
        PermissionBehavior::Deny => format!("deny: {}", permission_result.transcript),
    }
}

fn permission_suggestions_log(permission_result: &PromptDecision) -> String {
    let rules = extract_rules(&permission_result.updates);
    if rules.is_empty() {
        "none".to_string()
    } else {
        rules
            .iter()
            .map(permission_rule_value_to_string)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Maps to: CC `usePermissionRequestLogging`'s analytics payload
/// (`hooks.ts:131-140`, `tengu_tool_use_show_permission_request`).
///
/// Safety behavior: telemetry/analytics are disabled; this returns the record
/// that would have been logged and marks `telemetry_sent=false`.
pub fn permission_request_logging_record(
    tool_use_confirm: &ToolUseConfirm,
    unary_event: UnaryEvent,
    sandbox_enabled: bool,
) -> PermissionRequestLoggingRecord {
    PermissionRequestLoggingRecord {
        event_name: "tengu_tool_use_show_permission_request".to_string(),
        message_id: if tool_use_confirm.request.id.trim().is_empty() {
            tool_use_confirm.request.tool_use_id.clone()
        } else {
            tool_use_confirm.request.id.clone()
        },
        tool_name: tool_use_confirm.request.tool_name.clone(),
        is_mcp: tool_use_confirm.request.tool_name.starts_with("mcp__"),
        decision_reason_type: None,
        sandbox_enabled,
        unary_event,
        telemetry_sent: false,
    }
}

/// Maps to: CC `usePermissionRequestLogging` (`hooks.ts:101-209`), the part
/// that is not analytics: once per mounted dialog — the REPL keys the dialog
/// by its row, and a row mounted again counts again (`:112-113`) — the
/// attribution's permission prompt count goes up by one. CC's effect
/// depends on the `toolUseConfirm` object and dedupes re-fires with a ref
/// holding the last `toolUseID` (`:113-120`); this effect depends on the
/// `toolUseID` itself, the same rule. The `tengu_tool_use_show_permission_request`,
/// internal and unary events are not sent (see
/// [`permission_request_logging_record`]), so CC's `unaryEvent` argument has
/// nothing to feed here.
pub fn use_permission_request_logging(hooks: &mut iocraft::prelude::Hooks, tool_use_id: &str) {
    use iocraft::prelude::UseEffect;
    let store = crate::state::app_state::use_set_app_state(hooks);
    hooks.use_effect(
        move || {
            // Increment permission prompt count for attribution tracking
            store.set_state(|prev| {
                let mut attribution = (*prev.attribution).clone();
                attribution.permission_prompt_count += 1;
                let mut next = (**prev).clone();
                next.attribution = std::sync::Arc::new(attribution);
                crate::state::store::UpdateDecision::Replace {
                    next: std::sync::Arc::new(next),
                    result: (),
                }
            });
        },
        tool_use_id.to_string(),
    );
}

/// Maps to: CC ant-only `tengu_internal_tool_use_permission_request_no_always_allow` guard.
pub fn should_log_no_always_allow_event(
    audience: crate::utils::build_profile::BuildAudience,
    tool_name: &str,
    permission_result: &PromptDecision,
) -> bool {
    crate::utils::build_profile::audience_has_internal_capability(
        audience,
        crate::utils::build_profile::InternalCapability::TelemetryPayloads,
    ) && tool_name == crate::tools::bash_tool::tool_name::BASH_TOOL_NAME
        && permission_result.behavior == PermissionBehavior::Ask
        && extract_rules(&permission_result.updates).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::permissions::{
        PermissionMode, PermissionPromptChoice, PermissionRequest, PermissionRuleValue,
        PermissionUpdate, PermissionUpdateDestination,
    };

    use crate::utils::test_render::{KeyBatch, play_keys};
    use iocraft::prelude::*;

    #[derive(Default, Props)]
    struct LoggingProbeProps {
        tool_use_id: String,
    }

    /// Mounts the hook for `tool_use_id` and draws the store's count.
    #[component]
    fn LoggingProbe(props: &LoggingProbeProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        use_permission_request_logging(&mut hooks, &props.tool_use_id);
        let count = crate::state::app_state::use_app_state(&mut hooks, |state| {
            state.attribution.permission_prompt_count
        });
        element!(Text(content: format!("count={count}")))
    }

    /// `n` moves the probe to another row; `r` re-renders it on the same one.
    #[component]
    fn LoggingHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let store = hooks.use_const(|| {
            crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            )
        });
        let mut row = hooks.use_state(|| "toolu_a".to_string());
        let mut renders = hooks.use_state(|| 0u32);
        hooks.use_terminal_events(move |event| {
            if let TerminalEvent::Key(KeyEvent {
                code: KeyCode::Char(ch),
                kind: KeyEventKind::Press,
                ..
            }) = event
            {
                match ch {
                    'n' => row.set("toolu_b".to_string()),
                    'r' => renders.set(renders.get() + 1),
                    _ => {}
                }
            }
        });
        element! {
            ContextProvider(value: Context::owned(store.clone())) {
                View(flex_direction: FlexDirection::Column) {
                    LoggingProbe(tool_use_id: row.read().clone())
                    Text(content: format!("renders={}", renders.get()))
                }
            }
        }
    }

    fn key(ch: char) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, KeyCode::Char(ch)))
    }

    /// CC `hooks.ts:113-130`: the permission prompt count goes up once per
    /// row — re-rendering the same row adds nothing, another row adds one.
    #[test]
    fn permission_request_logging_counts_each_row_once() {
        let played = play_keys(
            element!(LoggingHarness).into_any(),
            (40, 5),
            vec![
                KeyBatch::after("count=1", vec![key('r')]),
                KeyBatch::after("renders=1", vec![key('n')]),
                // The new row's effect writes the store after its render.
                KeyBatch::after("count=2", Vec::new()),
            ],
        );
        let after_rerender = played.settled[1].to_string();
        assert!(
            after_rerender.contains("count=1") && after_rerender.contains("renders=1"),
            "frame=\n{after_rerender}"
        );
        let after_new_row = played.settled.last().expect("a frame").to_string();
        assert!(after_new_row.contains("count=2"), "frame=\n{after_new_row}");
        let last = played.frames.last().expect("a frame").to_string();
        assert!(last.contains("count=2"), "frame=\n{last}");
    }

    fn confirm(tool_name: &str) -> ToolUseConfirm {
        ToolUseConfirm::new(PermissionRequest {
            permission_result: None,
            id: "msg_456".to_string(),
            tool_use_id: "toolu_456".to_string(),
            tool_name: tool_name.to_string(),
            mcp_info: None,
            decision_reason: None,
            description: String::new(),
            message: String::new(),
            input_summary: String::new(),
            input: serde_json::Value::Null,
            call_input: None,
            rule: PermissionRuleValue::new(tool_name, None),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        })
    }

    #[test]
    fn permission_logging_record_preserves_official_event_name_without_sending() {
        let record = permission_request_logging_record(
            &confirm("mcp__server__tool"),
            UnaryEvent::tool_use_single(),
            true,
        );
        assert_eq!(record.event_name, "tengu_tool_use_show_permission_request");
        assert_eq!(record.message_id, "msg_456");
        assert_eq!(record.tool_name, "mcp__server__tool");
        assert!(record.is_mcp);
        assert!(record.sandbox_enabled);
        assert_eq!(record.unary_event.completion_type, "tool_use_single");
        assert!(!record.telemetry_sent);
    }

    #[test]
    fn permission_result_log_formats_suggestions_like_official() {
        let decision = PromptDecision {
            behavior: PermissionBehavior::Ask,
            choice: PermissionPromptChoice::AlwaysAllow,
            updates: vec![PermissionUpdate::AddRules {
                destination: PermissionUpdateDestination::LocalSettings,
                behavior: PermissionBehavior::Allow,
                rules: vec![PermissionRuleValue::new(
                    "Bash",
                    Some("cargo test:*".to_string()),
                )],
            }],
            transcript: "needs confirmation".to_string(),
            updated_input: None,
        };
        let log = permission_result_to_log(&decision);
        assert!(log.contains("ask: needs confirmation"));
        assert!(log.contains("Bash(cargo test:*)"));
        assert!(!should_log_no_always_allow_event(
            crate::utils::build_profile::BuildAudience::AnthropicInternal,
            "Bash",
            &decision
        ));

        let no_rules = PromptDecision {
            updates: Vec::new(),
            ..decision
        };
        assert!(should_log_no_always_allow_event(
            crate::utils::build_profile::BuildAudience::AnthropicInternal,
            "Bash",
            &no_rules
        ));
        assert!(!should_log_no_always_allow_event(
            crate::utils::build_profile::BuildAudience::External,
            "Bash",
            &no_rules
        ));
    }
}
