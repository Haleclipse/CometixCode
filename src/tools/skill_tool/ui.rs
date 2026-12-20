//! UI-only port of official `SkillTool/UI.tsx`.

use super::Output;
use crate::components::messages::user_tool_result_message::utils::{
    ToolRenderLine, ToolRenderSegment, ToolRenderTone,
};

pub fn render_tool_use_message(
    skill: Option<&str>,
    loaded_from_legacy_commands: bool,
) -> Option<String> {
    let skill = skill.map(str::trim).filter(|value| !value.is_empty())?;
    if loaded_from_legacy_commands && !skill.starts_with('/') {
        Some(format!("/{skill}"))
    } else {
        Some(skill.to_string())
    }
}

/// The Rust stand-in for CC's `outputSchema.safeParse(toolUseResult)`
/// (`UserToolSuccessMessage.tsx:80`): a union tried left to right — inline
/// `{success, commandName, allowedTools?, model?, status?: 'inline'}` first,
/// then forked `{success, commandName, status: 'forked', agentId, result}`
/// (`SkillTool.ts:301-326`).
pub(crate) fn parse_output(value: &serde_json::Value) -> Option<Output> {
    let map = value.as_object()?;
    let success = map.get("success")?.as_bool()?;
    let command_name = map.get("commandName")?.as_str()?.to_string();

    let inline = || -> Option<Output> {
        let allowed_tools = match map.get("allowedTools") {
            None => None,
            Some(serde_json::Value::Array(items)) => Some(
                items
                    .iter()
                    .map(|item| item.as_str().map(ToOwned::to_owned))
                    .collect::<Option<Vec<_>>>()?,
            ),
            Some(_) => return None,
        };
        let model = match map.get("model") {
            None => None,
            Some(serde_json::Value::String(model)) => Some(model.clone()),
            Some(_) => return None,
        };
        let status = match map.get("status") {
            None => None,
            Some(serde_json::Value::String(status)) if status == "inline" => Some(status.clone()),
            Some(_) => return None,
        };
        Some(Output::Inline {
            success,
            command_name: command_name.clone(),
            allowed_tools,
            model,
            status,
            // Not part of CC's outputSchema — the recorded `toolUseResult`
            // never carries the `contextModifier` captures back.
            context_modifier: None,
        })
    };
    let forked = || -> Option<Output> {
        if map.get("status")?.as_str()? != "forked" {
            return None;
        }
        Some(Output::Forked {
            success,
            command_name: command_name.clone(),
            agent_id: map.get("agentId")?.as_str()?.to_string(),
            result: map.get("result")?.as_str()?.to_string(),
        })
    };
    inline().or_else(forked)
}

/// Serializes [`Output`] to CC's exact `toolUseResult` wire shape — each
/// branch follows its `call()` construction (`SkillTool.ts:277-283`,
/// `:768-773`, `:1102`), optionals omitted.
pub(crate) fn output_to_value(output: &Output) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    match output {
        Output::Inline {
            success,
            command_name,
            allowed_tools,
            model,
            status,
            // Rust-only `contextModifier` transport; CC's `toolUseResult` is
            // the `data` object alone, so it is deliberately not serialized.
            context_modifier: _,
        } => {
            map.insert("success".to_string(), serde_json::Value::Bool(*success));
            map.insert(
                "commandName".to_string(),
                serde_json::Value::String(command_name.clone()),
            );
            if let Some(allowed_tools) = allowed_tools {
                map.insert(
                    "allowedTools".to_string(),
                    serde_json::Value::Array(
                        allowed_tools
                            .iter()
                            .map(|tool| serde_json::Value::String(tool.clone()))
                            .collect(),
                    ),
                );
            }
            if let Some(model) = model {
                map.insert(
                    "model".to_string(),
                    serde_json::Value::String(model.clone()),
                );
            }
            if let Some(status) = status {
                map.insert(
                    "status".to_string(),
                    serde_json::Value::String(status.clone()),
                );
            }
        }
        Output::Forked {
            success,
            command_name,
            agent_id,
            result,
        } => {
            map.insert("success".to_string(), serde_json::Value::Bool(*success));
            map.insert(
                "commandName".to_string(),
                serde_json::Value::String(command_name.clone()),
            );
            map.insert(
                "status".to_string(),
                serde_json::Value::String("forked".to_string()),
            );
            map.insert(
                "agentId".to_string(),
                serde_json::Value::String(agent_id.clone()),
            );
            map.insert(
                "result".to_string(),
                serde_json::Value::String(result.clone()),
            );
        }
    }
    serde_json::Value::Object(map)
}

/// Maps to: CC `SkillTool/UI.tsx:23-59` `renderToolResultMessage` — forked
/// renders the "Done" byline; inline joins "Successfully loaded skill",
/// the tool count, and a truthy model with " · ". An empty-string model is
/// falsy in JS and drops; whitespace is truthy and renders as-is.
pub(crate) fn render_tool_result_message(
    raw_output: Option<&serde_json::Value>,
) -> Vec<ToolRenderLine> {
    let Some(output) = raw_output.and_then(parse_output) else {
        return Vec::new();
    };
    // CC `UI.tsx:27-31`, `:53-57`: both branches are a
    // `<MessageResponse height={1}>`.
    match output {
        Output::Forked { .. } => {
            vec![ToolRenderLine::new("Done", ToolRenderTone::Normal).with_height(1)]
        }
        Output::Inline {
            allowed_tools,
            model,
            ..
        } => {
            let mut parts = vec!["Successfully loaded skill".to_string()];
            let count = allowed_tools.as_deref().map_or(0, <[_]>::len);
            if count > 0 {
                let noun = if count == 1 { "tool" } else { "tools" };
                parts.push(format!("{count} {noun} allowed"));
            }
            if let Some(model) = model.filter(|model| !model.is_empty()) {
                parts.push(model);
            }
            // CC `design-system/Byline.tsx`: a dim ` · ` between the parts.
            let mut segments = Vec::with_capacity(parts.len() * 2);
            for (index, part) in parts.iter().enumerate() {
                if index > 0 {
                    segments.push(ToolRenderSegment::new(" · ").with_dim_color(true));
                }
                segments.push(ToolRenderSegment::new(part.clone()));
            }
            vec![
                ToolRenderLine::new(parts.join(" · "), ToolRenderTone::Normal)
                    .with_segments(segments)
                    .with_height(1),
            ]
        }
    }
}

pub(crate) fn skill_tool_use_summary(input: &serde_json::Value) -> Option<String> {
    let skill = crate::components::messages::user_tool_result_message::utils::first_string(
        input,
        &["skill"],
    );
    let loaded_from_legacy_commands = input
        .get("loadedFrom")
        .or_else(|| input.get("loaded_from"))
        .and_then(|value| value.as_str())
        == Some("commands_DEPRECATED");
    crate::tools::skill_tool::ui::render_tool_use_message(
        skill.as_deref(),
        loaded_from_legacy_commands,
    )
}

/// CC `INITIALIZING_TEXT` (`SkillTool/UI.tsx:21`).
const INITIALIZING_TEXT: &str = "Initializing…";

#[derive(Default, iocraft::Props)]
pub(crate) struct SkillToolUseProgressMessageProps {
    pub progress_messages: Vec<crate::types::message::ToolUseProgressMessage>,
    pub verbose: bool,
}

/// Maps to: CC `SkillTool/UI.tsx:75-135` `renderToolUseProgressMessage`: no
/// progress yet is one `dimColor` `Initializing…` row clamped to one line
/// (`:85-91`); otherwise one `MessageResponse` holding each windowed message
/// in a one-row clipped box (`:108`) and a `dimColor` `+N more tool uses`
/// line. The rows are the first lines of the string projection
/// (`assistant_tool_use_message::skill_progress_rows`) standing for CC's
/// mounted `MessageComponent`s, so they carry none of a mounted row's styling
/// (UI-092 ⑧ note); a message whose component renders null keeps its empty
/// one-row box, as CC's does.
#[iocraft::component]
pub(crate) fn SkillToolUseProgressMessage(
    props: &SkillToolUseProgressMessageProps,
    hooks: iocraft::Hooks,
) -> impl Into<iocraft::AnyElement<'static>> {
    use crate::components::message_response::MessageResponse;
    use iocraft::prelude::*;
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    if props.progress_messages.is_empty() {
        return element! {
            MessageResponse(height: Some(1u32)) {
                Text(content: INITIALIZING_TEXT, color: theme.inactive)
            }
        }
        .into_any();
    }
    // CC `:108-124` hands each mounted `MessageComponent` the pool `tools`;
    // its MCP half is the session's.
    let app_state = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.get());
    let (rows, hidden_count) =
        crate::components::messages::assistant_tool_use_message::skill_progress_rows(
            &props.progress_messages,
            props.verbose,
            app_state
                .as_deref()
                .map(|state| state.mcp.tools.as_slice())
                .unwrap_or_default(),
        );
    // CC `:127-131` `+{hiddenCount} more tool {plural(hiddenCount, 'use')}`.
    let hidden_line = (hidden_count > 0).then(|| {
        let noun = if hidden_count == 1 { "use" } else { "uses" };
        format!("+{hidden_count} more tool {noun}")
    });
    element! {
        MessageResponse {
            View(flex_direction: FlexDirection::Column) {
                #(rows.into_iter().map(|row| element! {
                    View(height: 1u32, overflow: Overflow::Hidden) {
                        Text(content: row)
                    }
                }))
                #(hidden_line.map(|line| element! {
                    Text(content: line, color: theme.inactive)
                }))
            }
        }
    }
    .into_any()
}

/// Maps to: CC `SkillTool/UI.tsx:137-158` `renderToolUseRejectedMessage`:
/// the progress replay, then `FallbackToolUseRejectedMessage`.
pub(crate) fn render_tool_use_rejected_message_element(
    progress_messages: &[crate::types::message::ToolUseProgressMessage],
    verbose: bool,
) -> iocraft::AnyElement<'static> {
    use crate::components::fallback_tool_use_rejected_message::FallbackToolUseRejectedMessage;
    use iocraft::prelude::*;
    element! {
        Fragment {
            SkillToolUseProgressMessage(progress_messages: progress_messages.to_vec(), verbose: verbose)
            FallbackToolUseRejectedMessage
        }
    }
    .into_any()
}

/// Maps to: CC `SkillTool/UI.tsx:160-181` `renderToolUseErrorMessage`: the
/// progress replay, then `FallbackToolUseErrorMessage` with the row's result.
pub(crate) fn render_tool_use_error_message_element(
    result: &str,
    progress_messages: &[crate::types::message::ToolUseProgressMessage],
    verbose: bool,
) -> iocraft::AnyElement<'static> {
    use crate::components::fallback_tool_use_error_message::FallbackToolUseErrorMessage;
    use iocraft::prelude::*;
    element! {
        Fragment {
            SkillToolUseProgressMessage(progress_messages: progress_messages.to_vec(), verbose: verbose)
            FallbackToolUseErrorMessage(result: Some(result.to_string()), verbose: verbose)
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_parse_follows_official_union_order_and_round_trips() {
        // The MCP-prompt inline shape carries `status: 'inline'`.
        let mcp_inline = serde_json::json!({
            "success": true,
            "commandName": "mcp-prompt",
            "status": "inline",
        });
        let output = parse_output(&mcp_inline).unwrap();
        assert!(
            matches!(output, Output::Inline { ref status, .. } if status.as_deref() == Some("inline"))
        );
        assert_eq!(output_to_value(&output), mcp_inline);

        let forked_raw = serde_json::json!({
            "success": true,
            "commandName": "review-pr",
            "status": "forked",
            "agentId": "agent-1",
            "result": "All good",
        });
        let output = parse_output(&forked_raw).unwrap();
        assert!(matches!(output, Output::Forked { .. }));
        assert_eq!(output_to_value(&output), forked_raw);

        // A forked shape missing its required fields fails both branches.
        assert!(
            parse_output(&serde_json::json!({
                "success": true,
                "commandName": "x",
                "status": "forked",
            }))
            .is_none()
        );
    }
}
