//! UI-only port of official `TaskOutputTool/TaskOutputTool.tsx`.

use super::{Output, TaskOutput};
use crate::components::messages::user_tool_result_message::utils::{
    ToolRenderLine, ToolRenderOptions, ToolRenderTone,
};
use crate::tools::bash_tool;

pub fn render_tool_use_message(block: Option<bool>) -> String {
    if block == Some(false) {
        "non-blocking".to_string()
    } else {
        String::new()
    }
}

/// Maps to CC `TaskOutputTool.tsx:377-382`:
/// `if (!input.task_id) return null; return <Text dimColor> {input.task_id}</Text>`.
///
/// The guard is plain truthiness, so a whitespace-only id renders in CC; the
/// earlier `.trim()` here dropped it. The leading space belongs to the JSX
/// literal and is applied by the renderer, not stored in the tag. CC's
/// `aliases` (`:176`) rename the tool, not its input: `task_id` alone.
pub fn render_tool_use_tag(input: &serde_json::Value) -> Option<String> {
    input
        .get("task_id")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

#[derive(Default, iocraft::Props)]
pub(crate) struct TaskOutputToolUseProgressMessageProps {
    pub progress_messages: Vec<crate::types::message::ToolUseProgressMessage>,
}

/// Maps to: CC `TaskOutputTool.tsx:384-401` `renderToolUseProgressMessage`: a
/// bare column, with no `MessageResponse` gutter — the description on two
/// no-break spaces when there is one (`taskDescription &&`), then the waiting
/// line on five. Both are default-coloured `<Text>`; only the parenthetical is
/// `dimColor`. It never returns null: without progress the waiting line stands
/// alone. A description holding SGR mounts `Ansi`, as
/// [`TaskOutputResultDisplay`] does for the same field.
#[iocraft::component]
pub(crate) fn TaskOutputToolUseProgressMessage(
    props: &TaskOutputToolUseProgressMessageProps,
    hooks: iocraft::Hooks,
) -> impl Into<iocraft::AnyElement<'static>> {
    use crate::types::message::ToolUseProgressMessage;
    use iocraft::prelude::*;
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let task_description = match props.progress_messages.last() {
        Some(ToolUseProgressMessage::WaitingForTask {
            task_description, ..
        }) if !task_description.is_empty() => Some(task_description.clone()),
        _ => None,
    };
    let mut hint = StyledSegment::new("(esc to give additional instructions)");
    hint.styles.color = Some(theme.inactive);
    let waiting = vec![
        StyledSegment::new("\u{a0}\u{a0}\u{a0}\u{a0}\u{a0}Waiting for task "),
        hint,
    ];
    element! {
        View(flex_direction: FlexDirection::Column) {
            #(task_description.map(|description| {
                let content = format!("\u{a0}\u{a0}{description}");
                if crate::components::messages::user_tool_result_message::contains_ansi_escape(&content) {
                    element! { Ansi(content: content) }.into_any()
                } else {
                    element! { Text(content: content) }.into_any()
                }
            }))
            Text(segments: Some(waiting))
        }
    }
}

/// The renderer's view of the raw `toolUseResult`. TaskOutputTool defines no
/// outputSchema, so CC's `tool.outputSchema?.safeParse` short-circuits and
/// `TaskOutputResultDisplay` receives the raw value — a string is
/// `jsonParse`d first (`TaskOutputTool.tsx:436-437`). Field access is
/// unchecked in CC; absent fields interpolate empty.
pub(crate) fn parse_output(value: &serde_json::Value) -> Option<Output> {
    let parsed;
    let value = match value {
        serde_json::Value::String(text) => {
            parsed = serde_json::from_str::<serde_json::Value>(text).ok()?;
            &parsed
        }
        other => other,
    };
    let map = value.as_object()?;
    let string = |target: &serde_json::Map<String, serde_json::Value>, key: &str| {
        target
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned)
    };
    let task = match map.get("task") {
        None | Some(serde_json::Value::Null) => None,
        Some(task) => {
            let task = task.as_object()?;
            Some(TaskOutput {
                task_id: string(task, "task_id").unwrap_or_default(),
                task_type: string(task, "task_type").unwrap_or_default(),
                status: string(task, "status").unwrap_or_default(),
                description: string(task, "description").unwrap_or_default(),
                output: string(task, "output").unwrap_or_default(),
                exit_code: task
                    .get("exitCode")
                    .and_then(serde_json::Value::as_i64)
                    .and_then(|code| i32::try_from(code).ok()),
                error: string(task, "error"),
                prompt: string(task, "prompt"),
                result: string(task, "result"),
            })
        }
    };
    Some(Output {
        retrieval_status: string(map, "retrieval_status").unwrap_or_default(),
        task,
    })
}

/// Serializes [`Output`] to CC's exact `toolUseResult` wire shape — the
/// `getTaskOutputData` construction (`TaskOutputTool.tsx:87-131`): the base
/// five fields, then the type-specific tail (local_bash always writes
/// `exitCode`, possibly null; agent/remote optionals omit when absent).
pub(crate) fn output_to_value(output: &Output) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert(
        "retrieval_status".to_string(),
        serde_json::Value::String(output.retrieval_status.clone()),
    );
    let task_value = match output.task.as_ref() {
        None => serde_json::Value::Null,
        Some(task) => {
            let mut object = serde_json::Map::new();
            object.insert("task_id".to_string(), serde_json::json!(task.task_id));
            object.insert("task_type".to_string(), serde_json::json!(task.task_type));
            object.insert("status".to_string(), serde_json::json!(task.status));
            object.insert(
                "description".to_string(),
                serde_json::json!(task.description),
            );
            object.insert("output".to_string(), serde_json::json!(task.output));
            if task.task_type == "local_bash" {
                object.insert(
                    "exitCode".to_string(),
                    task.exit_code
                        .map_or(serde_json::Value::Null, |code| serde_json::json!(code)),
                );
            }
            if let Some(prompt) = task.prompt.as_ref() {
                object.insert("prompt".to_string(), serde_json::json!(prompt));
            }
            if let Some(result) = task.result.as_ref() {
                object.insert("result".to_string(), serde_json::json!(result));
            }
            if let Some(error) = task.error.as_ref() {
                object.insert("error".to_string(), serde_json::json!(error));
            }
            serde_json::Value::Object(object)
        }
    };
    map.insert("task".to_string(), task_value);
    serde_json::Value::Object(map)
}

/// Whether [`TaskOutputResultDisplay`] must render this result: the branches
/// whose CC result is no single `MessageResponse` (`TaskOutputTool.tsx:
/// 450-459`, local_bash through `BashToolResultMessage`, one per part;
/// `:466-496`, the verbose local_agent success; `:529-548`, remote_agent;
/// `:550-561`, the default). The rest are a `MessageResponse`, which the line
/// pipeline's `⎿` stands for.
pub(crate) fn task_output_needs_element(output: &Output, verbose: bool) -> bool {
    let Some(task) = output.task.as_ref() else {
        return false;
    };
    match task.task_type.as_str() {
        "local_bash" => true,
        "local_agent" => output.retrieval_status == "success" && verbose,
        _ => true,
    }
}

#[derive(Default, iocraft::Props)]
pub(crate) struct TaskOutputResultDisplayProps {
    pub output: Option<Output>,
    pub verbose: bool,
}

/// Maps to: CC `TaskOutputTool.tsx:422-562` `TaskOutputResultDisplay`, for the
/// branches [`task_output_needs_element`] selects. It reads the expand
/// shortcut itself (`:431-435` `useShortcutDisplay`).
#[iocraft::component]
pub(crate) fn TaskOutputResultDisplay(
    props: &TaskOutputResultDisplayProps,
    mut hooks: iocraft::Hooks,
) -> impl Into<iocraft::AnyElement<'static>> {
    use crate::tools::agent_tool::ui::{AgentPromptDisplay, AgentResponseDisplay};
    use iocraft::prelude::*;
    let expand_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "app:toggleTranscript",
        crate::keybindings::types::ContextName::Global,
        "ctrl+o",
    );
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let Some(task) = props
        .output
        .as_ref()
        .and_then(|output| output.task.as_ref())
    else {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    };
    let verbose = props.verbose;
    // CC's `<Text>{…}</Text>` parses SGR in the task's strings into styles;
    // iocraft's `Text` strips it, so escaped text mounts `Ansi`, as the line
    // pipeline does.
    let task_text = |content: String, color: Option<Color>| -> AnyElement<'static> {
        if crate::components::messages::user_tool_result_message::contains_ansi_escape(&content) {
            element! { Ansi(content: content, color: color) }.into_any()
        } else {
            element! { Text(content: content, color: color) }.into_any()
        }
    };
    // CC `&nbsp;&nbsp;{task.description} [{task.status}]` (`:532-534`,
    // `:553-555`).
    let heading = format!("\u{a0}\u{a0}{} [{}]", task.description, task.status);
    match task.task_type.as_str() {
        // CC `:450-459`: a synthetic `bashOut` — `task.output` as stdout,
        // `task.error` as the return-code interpretation — with no
        // `timeoutMs`.
        "local_bash" => element! {
            crate::tools::bash_tool::bash_tool_result_message::BashToolResultMessage(
                content: crate::tools::bash_tool::bash_tool_result_message::BashToolResultContent {
                    stdout: task.output.clone(),
                    stderr: String::new(),
                    is_image: false,
                    return_code_interpretation: task.error.clone(),
                    no_output_expected: false,
                    background_task_id: None,
                },
                verbose: verbose,
            )
        }
        .into_any(),
        "local_agent" => {
            // CC `:463` `task.result ? countCharInString(task.result, '\n') + 1
            // : 0`.
            let line_count = task
                .result
                .as_deref()
                .filter(|result| !result.is_empty())
                .map_or(0, |result| result.matches('\n').count() + 1);
            let prompt = task.prompt.clone().filter(|prompt| !prompt.is_empty());
            let result = task.result.clone().filter(|result| !result.is_empty());
            let error = task.error.clone().filter(|error| !error.is_empty());
            // CC `:466-496`.
            element! {
                View(flex_direction: FlexDirection::Column) {
                    #(Some(task_text(format!("{} ({line_count} lines)", task.description), None)))
                    View(flex_direction: FlexDirection::Column, padding_left: 2u32, margin_top: 1u32) {
                        #(prompt.map(|prompt| element! { AgentPromptDisplay(prompt: prompt) }))
                        #(result.map(|result| element! {
                            View(margin_top: 1u32) {
                                AgentResponseDisplay(content: vec![result])
                            }
                        }))
                        #(error.map(|error| element! {
                            View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                                Text(content: "Error:", color: theme.error, weight: Weight::Bold)
                                View(padding_left: 2u32) {
                                    #(Some(task_text(error, Some(theme.error))))
                                }
                            }
                        }))
                    }
                }
            }
            .into_any()
        }
        // CC `:529-548`.
        "remote_agent" => element! {
            View(flex_direction: FlexDirection::Column) {
                #(Some(task_text(heading, None)))
                #((!task.output.is_empty() && verbose).then(|| element! {
                    View(padding_left: 4u32, margin_top: 1u32) {
                        #(Some(task_text(task.output.clone(), None)))
                    }
                }))
                #((!verbose && !task.output.is_empty()).then(|| element! {
                    Text(content: format!("     ({expand_shortcut} to expand)"), color: theme.inactive)
                }))
            }
        }
        .into_any(),
        // CC `:550-561`: `task.output.slice(0, 500)`, UTF-16 units. A cut
        // through a surrogate pair turns into U+FFFD here; Node writes the
        // lone surrogate left by CC's slice out as U+FFFD too.
        _ => {
            let output = (!task.output.is_empty()).then(|| {
                String::from_utf16_lossy(&task.output.encode_utf16().take(500).collect::<Vec<_>>())
            });
            element! {
                View(flex_direction: FlexDirection::Column) {
                    #(Some(task_text(heading, None)))
                    #(output.map(|output| element! {
                        View(padding_left: 4u32) {
                            #(Some(task_text(output, None)))
                        }
                    }))
                }
            }
            .into_any()
        }
    }
}

/// Maps to: CC `TaskOutputTool.tsx:422-562` `TaskOutputResultDisplay`, as
/// lines. The transcript row draws its `MessageResponse` branches from these;
/// the branches [`task_output_needs_element`] selects
/// render as [`TaskOutputResultDisplay`] there and remain here for the text
/// consumers.
pub(crate) fn render_tool_result_message(
    raw_output: Option<&serde_json::Value>,
    options: ToolRenderOptions,
) -> Vec<ToolRenderLine> {
    let Some(output) = raw_output.and_then(parse_output) else {
        return Vec::new();
    };
    let Some(task) = output.task.as_ref() else {
        return vec![ToolRenderLine::new(
            "No task output available",
            ToolRenderTone::Inactive,
        )];
    };

    match task.task_type.as_str() {
        // CC builds a synthetic BashOut and hands it to BashToolResultMessage
        // (TaskOutputTool.tsx:450-459): only stdout, stderr: '', isImage:
        // false, dangerouslyDisableSandbox: true, and returnCodeInterpretation
        // = task.error are set; there is no timeoutMs (no progress channel).
        "local_bash" => bash_tool::ui::render_tool_result_message(
            &crate::tools::bash_tool::BashOutput {
                stdout: task.output.clone(),
                stderr: String::new(),
                interrupted: false,
                is_image: Some(false),
                structured_content: None,
                raw_output_path: None,
                background_task_id: None,
                backgrounded_by_user: false,
                assistant_auto_backgrounded: None,
                dangerously_disable_sandbox: Some(true),
                no_output_expected: None,
                persisted_output_path: None,
                persisted_output_size: None,
                exit_code: None,
                return_code_interpretation: task.error.clone(),
                command: String::new(),
                shell_error: None,
            },
            None,
            options,
        ),
        "local_agent" => render_local_agent_lines(&output, task, options),
        "remote_agent" => {
            let mut lines = vec![ToolRenderLine::new(
                format!("  {} [{}]", task.description, task.status),
                ToolRenderTone::Normal,
            )];
            if !task.output.is_empty() {
                if options.show_full() {
                    lines.push(ToolRenderLine::new(
                        format!("    {}", task.output),
                        ToolRenderTone::Normal,
                    ));
                } else {
                    // CC `TaskOutputTool.tsx:540-543`: the component's own
                    // `useShortcutDisplay`, not `<CtrlOToExpand />`.
                    lines.push(ToolRenderLine::new(
                        format!("     ({} to expand)", options.transcript_shortcut),
                        ToolRenderTone::Inactive,
                    ));
                }
            }
            lines
        }
        // Default rendering: `task.output.slice(0, 500)` in every mode —
        // CC has no verbose full-text branch here.
        _ => {
            let mut lines = vec![ToolRenderLine::new(
                format!("  {} [{}]", task.description, task.status),
                ToolRenderTone::Normal,
            )];
            if !task.output.is_empty() {
                lines.push(ToolRenderLine::new(
                    format!(
                        "    {}",
                        String::from_utf16_lossy(
                            &task.output.encode_utf16().take(500).collect::<Vec<_>>()
                        )
                    ),
                    ToolRenderTone::Normal,
                ));
            }
            lines
        }
    }
}

/// Maps to: CC `TaskOutputTool.tsx:462-526` — the local_agent branch.
fn render_local_agent_lines(
    output: &Output,
    task: &TaskOutput,
    options: ToolRenderOptions,
) -> Vec<ToolRenderLine> {
    // `task.result ? countCharInString(task.result, '\n') + 1 : 0`.
    let line_count = task
        .result
        .as_deref()
        .filter(|result| !result.is_empty())
        .map_or(0, |result| {
            result.chars().filter(|ch| *ch == '\n').count() + 1
        });

    if output.retrieval_status == "success" {
        if options.show_full() {
            let mut lines = vec![ToolRenderLine::new(
                format!("{} ({line_count} lines)", task.description),
                ToolRenderTone::Normal,
            )];
            if let Some(prompt) = task.prompt.as_deref().filter(|prompt| !prompt.is_empty()) {
                lines.push(ToolRenderLine::new("Prompt:", ToolRenderTone::Success));
                lines.push(ToolRenderLine::new(
                    prompt.to_string(),
                    ToolRenderTone::Normal,
                ));
            }
            if let Some(result) = task.result.as_deref().filter(|result| !result.is_empty()) {
                lines.push(ToolRenderLine::new("Response:", ToolRenderTone::Success));
                lines.push(ToolRenderLine::new(
                    result.to_string(),
                    ToolRenderTone::Normal,
                ));
            }
            if let Some(error) = task.error.as_deref().filter(|error| !error.is_empty()) {
                lines.push(ToolRenderLine::new("Error:", ToolRenderTone::Error));
                lines.push(ToolRenderLine::new(
                    error.to_string(),
                    ToolRenderTone::Error,
                ));
            }
            return lines;
        }
        // CC `TaskOutputTool.tsx:500`: `expandShortcut` is the component's
        // `useShortcutDisplay` (`:431`).
        return vec![ToolRenderLine::new(
            format!("Read output ({} to expand)", options.transcript_shortcut),
            ToolRenderTone::Inactive,
        )];
    }

    // timeout, a still-running task, and not_ready all show the waiting
    // copy (TaskOutputTool.tsx:505-519).
    if matches!(output.retrieval_status.as_str(), "timeout" | "not_ready")
        || task.status == "running"
    {
        return vec![ToolRenderLine::new(
            "Task is still running…",
            ToolRenderTone::Inactive,
        )];
    }

    vec![ToolRenderLine::new(
        "Task not ready",
        ToolRenderTone::Inactive,
    )]
}

/// Maps to CC `TaskOutputTool.tsx:369-375` `renderToolUseMessage`, which reads
/// ONLY `block` (`const { block = true } = input`) and never the task id — the
/// id is the separate `renderToolUseTag` member above.
///
/// This used to join the two into `"non-blocking · {task_id}"`, which
/// `assistant_tool_use_display_parts` then reverse-parsed back apart. That is
/// the reverse-parse disease Cut E removed from the Agent row: CC composes the
/// row from two independent sources and never recovers one from the other.
///
/// The `None` return is NOT part of `renderToolUseMessage`, which never returns
/// null. It stands in for a layer above: CC's schema is
/// `z.strictObject({ task_id: z.string(), … })` (`TaskOutputTool.tsx:30-43`), so
/// `task_id` is required, and a row failing `inputSchema.safeParse` renders
/// nothing at all (`AssistantToolUseMessage.tsx:88-89`, `:145-150`).
///
/// Audit follow-up 11 has since landed that parse as
/// `assistant_tool_use_message.rs#assistant_tool_use_input_parses`, so on the
/// transcript row this check is now redundant — but it is NOT dead, and it is
/// not equivalent:
/// - the gate only runs inside `AssistantToolUseMessage`; the other callers of
///   `render_tool_use_message` (`message.rs`, `grouped_tool_use_content.rs`)
///   have no gate, matching the CC sites they map to;
/// - the gate is keyed on names CC resolves to a tool, so the invented
///   `bashoutput` alias reaches this function ungated.
///
/// A string `task_id`, `""` included, is exactly `z.string()`'s boundary.
pub(crate) fn task_output_tool_use_summary(input: &serde_json::Value) -> Option<String> {
    input.get("task_id")?.as_str()?;
    Some(render_tool_use_message(
        crate::components::messages::user_tool_result_message::utils::first_bool(input, &["block"]),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_output_tool_use_message_and_tag_match_official_subset() {
        assert_eq!(render_tool_use_message(Some(false)), "non-blocking");
        assert_eq!(render_tool_use_message(Some(true)), "");
        // `const { block = true }` — the default applies to absence only.
        assert_eq!(render_tool_use_message(None), "");

        assert_eq!(
            render_tool_use_tag(&serde_json::json!({ "task_id": "task-7" })),
            Some("task-7".to_string())
        );
        assert_eq!(
            render_tool_use_tag(&serde_json::json!({ "task_id": "" })),
            None
        );
        assert_eq!(render_tool_use_tag(&serde_json::json!({})), None);
        // `if (!input.task_id)` is truthiness, so whitespace survives in CC.
        assert_eq!(
            render_tool_use_tag(&serde_json::json!({ "task_id": " " })),
            Some(" ".to_string())
        );
    }

    #[test]
    fn task_output_round_trips_local_bash_wire_shape() {
        let output = Output {
            retrieval_status: "success".to_string(),
            task: Some(TaskOutput {
                task_id: "task-1".to_string(),
                task_type: "local_bash".to_string(),
                status: "completed".to_string(),
                description: "build".to_string(),
                output: "build ok".to_string(),
                exit_code: Some(0),
                error: None,
                prompt: None,
                result: None,
            }),
        };
        let value = output_to_value(&output);
        // local_bash always writes exitCode, null when absent.
        assert_eq!(value["task"]["exitCode"], serde_json::json!(0));
        assert_eq!(parse_output(&value).unwrap(), output);
    }
}

#[cfg(test)]
mod phase_tp_c_tests {
    use super::*;
    use serde_json::json;

    /// CC `TaskOutputTool.tsx:202` reads `input.task_id` alone (its
    /// `aliases` rename the tool, not the input): `taskId`, `shell_id` and
    /// `shellId` give no tag and no summary.
    #[test]
    fn task_output_reads_only_task_id_like_official() {
        for spelling in ["taskId", "shell_id", "shellId"] {
            let input = json!({ spelling: "task-7" });
            assert_eq!(render_tool_use_tag(&input), None, "{spelling}");
            assert_eq!(task_output_tool_use_summary(&input), None, "{spelling}");
        }
        let input = json!({"task_id": "task-7"});
        assert_eq!(render_tool_use_tag(&input), Some("task-7".to_string()));
        assert!(task_output_tool_use_summary(&input).is_some());
    }
}
