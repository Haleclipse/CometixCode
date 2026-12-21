//! Maps to: CC `components/messages/UserToolResultMessage/UserToolSuccessMessage.tsx`.

use super::render_tool_result_message;
use super::utils::ToolRenderOptions;
use crate::components::ctrl_o_to_expand::use_ctrl_o_to_expand;
use crate::components::message_response::{MessageResponse, MessageResponseContext};
use crate::components::messages::hook_progress_message::HookProgressMessage;
use crate::components::structured_diff::color_diff::SyntaxHighlightTheme;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_shortcut_display::use_shortcut_display;
use crate::state::app_state::use_app_state;
use crate::utils::classifier_approvals::{
    delete_classifier_approval, get_classifier_approval, get_yolo_classifier_approval,
};
use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
use crate::utils::theme::Theme;
use iocraft::components::InVirtualListContext;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct UserToolSuccessMessageProps {
    pub tool_name: String,
    pub content: String,
    /// Maps to: CC `toolUseID` (`UserToolSuccessMessage.tsx:28`) — the key of
    /// the classifier approval the row captures on mount.
    pub tool_use_id: String,
    /// Maps to: CC `message.toolUseResult` — the raw per-tool output the
    /// success renderer parses with the tool's own schema
    /// (`UserToolSuccessMessage.tsx:80`); the by-tool-name dispatch reads it.
    pub tool_use_result: Option<serde_json::Value>,
    /// Maps to: CC `options.input` — the paired tool_use input resolved from
    /// the lookups (`UserToolSuccessMessage.tsx:97`).
    pub tool_input: Option<serde_json::Value>,
    /// Maps to: CC `progressMessagesForMessage` (`UserToolSuccessMessage.tsx:89`).
    pub progress_messages: Vec<crate::types::message::ToolUseProgressMessage>,
    /// Maps to: CC `lookups`, read only by the PostToolUse
    /// `HookProgressMessage` (`:138-146`).
    pub lookups: Option<std::sync::Arc<crate::components::messages_list::MessageLookups>>,
    pub verbose: bool,
    pub is_transcript_mode: bool,
    /// Maps to: CC `style?: 'condensed'` — forwarded to the per-tool
    /// `renderToolResultMessage` (AgentTool/UI.tsx:705 sets it).
    pub style: Option<String>,
}

/// Maps to: CC
/// `components/messages/UserToolResultMessage/UserToolSuccessMessage.tsx:38-149`
/// `UserToolSuccessMessage`; the success renderer options correspond to
/// `Tool.ts:566-579` `renderToolResultMessage`.
#[component]
pub fn UserToolSuccessMessage(
    props: &UserToolSuccessMessageProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let (theme_name, _) = crate::components::design_system::theme_provider::use_theme(&hooks);
    let (terminal_width, _) = hooks.use_terminal_size();
    // Maps to: CC `:54-58`, the compile-time ternary
    // `feature('KAIROS') || feature('KAIROS_BRIEF') ? useAppState(s =>
    // s.isBriefOnly) : false` — KAIROS_BRIEF is on in the production build, so
    // every row reads it there. The canonical `useAppState`, not the
    // provider-optional hook.
    //
    // Not a conditional-hook violation, despite the shape: `feature_enabled`
    // resolves against the `FEATURE_SWITCHES` constant table, so the branch is
    // fixed for the life of the process. iocraft only requires the hook
    // SEQUENCE to be identical across renders of a component — a branch that is
    // always taken, or never, satisfies that. The source relies on the same
    // property, where `feature(...)` is eliminated at bundle time.
    let is_brief_only =
        if feature_enabled(FeatureFlag::Kairos) || feature_enabled(FeatureFlag::KairosBrief) {
            use_app_state(&mut hooks, |state| state.is_brief_only)
        } else {
            false
        };
    // CC `:60-70`: the classifier approval is captured once on mount — the
    // `useState` lazy initializers — then deleted from the store so it does not
    // grow without bound.
    let classifier_rule = hooks.use_state(|| get_classifier_approval(&props.tool_use_id));
    let yolo_reason = hooks.use_state(|| get_yolo_classifier_approval(&props.tool_use_id));
    hooks.use_effect(
        {
            let tool_use_id = props.tool_use_id.clone();
            move || delete_classifier_approval(&tool_use_id)
        },
        props.tool_use_id.clone(),
    );
    // The per-tool result elements CC renders here call these hooks in their
    // own components (`<CtrlOToExpand />`, TaskOutput's and the fallback
    // error's `useShortcutDisplay`); the line renderers are plain functions,
    // so the drawing component reads them and passes them down.
    let ctrl_o_to_expand = use_ctrl_o_to_expand(&mut hooks);
    let transcript_shortcut = use_shortcut_display(
        &mut hooks,
        "app:toggleTranscript",
        ContextName::Global,
        "ctrl+o",
    );
    // What the per-tool HighlightedCode / StructuredDiff read themselves in
    // CC: the setting, and a falsy `CLAUDE_CODE_SYNTAX_HIGHLIGHT`
    // (`StructuredDiff/colorDiff.ts:18-31`).
    let settings_disabled = use_app_state(&mut hooks, |state| {
        state.settings.syntax_highlighting_disabled.unwrap_or(false)
    });
    let env_disabled =
        crate::components::structured_diff::color_diff::syntax_highlighting_disabled_by_env();
    let syntax_highlighting = !settings_disabled && env_disabled.is_none();
    let in_virtual_list = hooks.try_use_context::<InVirtualListContext>().is_some();
    let nested_response = hooks.try_use_context::<MessageResponseContext>().is_some();

    // CC `:72` `!message.toolUseResult`: a falsy raw (an MCP `""`) is a null
    // row. A missing raw for a tool without an output parser still renders
    // from the content (see `render_tool_result_message`).
    if props
        .tool_use_result
        .as_ref()
        .is_some_and(|raw| !crate::utils::zod::js_to_boolean(raw))
    {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    }

    // The `renderToolResultMessage` `services/mcp/client.ts:1977-1987`
    // spreads over a Claude in Chrome or Computer Use server's tool, with the
    // server's own name for the tool.
    let mcp_rendering = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .and_then(|store| {
            store
                .get()
                .mcp
                .tools
                .iter()
                .find(|tool| tool.is_mcp && tool.name == props.tool_name)
                .and_then(|tool| {
                    Some((
                        tool.mcp_rendering_overrides?,
                        tool.mcp_info.as_ref()?.tool_name.clone(),
                    ))
                })
        });

    // CC `:80-103`: the schema gate and `tool.renderToolResultMessage?.()`; a
    // `null` render is a `null` row.
    let rendered_message = match mcp_rendering {
        Some((crate::types::tools::McpRenderingOverrides::ClaudeInChrome, server_tool_name)) => {
            props.tool_use_result.as_ref().and_then(|raw| {
                crate::utils::claude_in_chrome::tool_rendering::render_tool_result_message(
                    raw,
                    &server_tool_name,
                    props.verbose,
                    &theme,
                )
            })
        }
        Some((crate::types::tools::McpRenderingOverrides::ComputerUse, server_tool_name)) => {
            props.tool_use_result.as_ref().and_then(|raw| {
                crate::utils::computer_use::tool_rendering::render_tool_result_message(
                    raw,
                    &server_tool_name,
                    props.verbose,
                    &theme,
                )
            })
        }
        None => render_tool_result_message(
            &props.tool_name,
            &props.content,
            props.tool_use_result.as_ref(),
            props.tool_input.as_ref(),
            &crate::tool::filter_tool_progress_messages(&props.progress_messages),
            props.style.as_deref(),
            is_brief_only,
            nested_response,
            ToolRenderOptions {
                verbose: props.verbose,
                is_transcript_mode: props.is_transcript_mode,
                terminal_width: terminal_width as usize,
                syntax_highlighting,
                syntax_theme: SyntaxHighlightTheme::from_theme(*theme),
                theme_name,
                transcript_shortcut,
                ctrl_o_to_expand,
                in_virtual_list,
                style: props.style.clone(),
            },
            &theme,
        ),
    };
    let Some(rendered_message) = rendered_message else {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    };

    // CC `:105-110`: a tool whose `userFacingName(undefined)` is '' renders
    // like plain assistant text and skips the width constraint, so
    // MarkdownTable's margin holds.
    let renders_as_assistant_text =
        crate::services::tools::tool_execution::find_tool_call(&props.tool_name)
            .is_some_and(|tool| tool.user_facing_name(None).is_empty());
    // CC `:112-148`: the result inside a `columns - 5` wide column (`width`
    // is `Message.tsx:313`/`:345` `columns - 5`, threaded through
    // `UserToolResultMessage.tsx:97`; this row's `useTerminalSize` reads the
    // same `columns`).
    let width = if renders_as_assistant_text {
        Size::Auto
    } else {
        Size::Length(u32::from(terminal_width).saturating_sub(5))
    };
    // CC `:119-129`: `feature('BASH_CLASSIFIER') ? classifierRule && …` — the
    // tick in `success` inside the `dimColor` text.
    let classifier_rule_row = feature_enabled(FeatureFlag::BashClassifier)
        .then(|| classifier_rule.read().clone())
        .flatten()
        .filter(|rule| !rule.is_empty())
        .map(|rule| {
            let mut tick = StyledSegment::new(crate::constants::figures::figures().tick);
            tick.styles.color = Some(theme.success);
            element! {
                MessageResponse(height: Some(1u32)) {
                    Text(
                        segments: Some(vec![
                            tick,
                            StyledSegment::new(format!(" Auto-approved \u{b7} matched \"{rule}\"")),
                        ]),
                        color: theme.inactive,
                    )
                }
            }
        });
    // CC `:130-136`: `feature('TRANSCRIPT_CLASSIFIER') ? yoloReason && …`.
    let yolo_reason_row = feature_enabled(FeatureFlag::TranscriptClassifier)
        .then(|| yolo_reason.read().clone())
        .flatten()
        .filter(|reason| !reason.is_empty())
        .map(|_| {
            element! {
                MessageResponse(height: Some(1u32)) {
                    Text(content: "Allowed by auto mode classifier", color: theme.inactive)
                }
            }
        });
    // CC `:138-146`: the PostToolUse `HookProgressMessage`, beside the result
    // column.
    element! {
        View(flex_direction: FlexDirection::Column) {
            View(flex_direction: FlexDirection::Column, width: width) {
                #(Some(rendered_message))
                #(classifier_rule_row)
                #(yolo_reason_row)
            }
            HookProgressMessage(
                hook_event: "PostToolUse",
                lookups: props.lookups.clone(),
                tool_use_id: props.tool_use_id.clone(),
                verbose: props.verbose,
                is_transcript_mode: props.is_transcript_mode,
            )
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_tool_row(tool_name: &str, raw: serde_json::Value, in_sub_agent: bool) -> String {
        use crate::keybindings::keybinding_context::KeybindingRuntime;
        use crate::keybindings::parser::parse_chord;
        use crate::keybindings::types::ParsedBinding;
        let runtime = KeybindingRuntime::new(vec![ParsedBinding {
            chord: parse_chord("ctrl+y"),
            action: Some("app:toggleTranscript".to_string()),
            context: ContextName::Global,
        }]);
        let tool_name = tool_name.to_string();
        let row = crate::state::app_state::test_app_state_root(move || {
            element! {
                UserToolSuccessMessage(
                    tool_name: tool_name.clone(),
                    tool_use_result: Some(raw.clone()),
                )
            }
            .into_any()
        });
        let body = if in_sub_agent {
            element! {
                crate::components::ctrl_o_to_expand::SubAgentProvider { #(Some(row)) }
            }
            .into_any()
        } else {
            row
        };
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                ContextProvider(value: Context::owned(runtime)) { #(Some(body)) }
            }
        }
        .render(Some(80))
        .to_string()
    }

    /// The per-tool result rows read the hints the way CC's components do,
    /// through this drawing component: `<CtrlOToExpand />` (Grep `:66-69`)
    /// shows the configured shortcut and renders nothing in a sub-agent,
    /// while TaskOutput's own `useShortcutDisplay` (`TaskOutputTool.tsx:431`,
    /// `:500`) has no sub-agent gate.
    #[test]
    fn tool_rows_read_expand_hints_from_the_drawing_component_like_official() {
        let grep = serde_json::json!({
            "mode": "files_with_matches",
            "numFiles": 2,
            "filenames": ["a.rs", "b.rs"],
        });
        let top_level = render_tool_row("Grep", grep.clone(), false);
        assert!(
            top_level.contains("Found 2 files (ctrl+y to expand)"),
            "canvas=\n{top_level}"
        );
        let nested = render_tool_row("Grep", grep, true);
        assert!(nested.contains("Found 2 files"), "canvas=\n{nested}");
        assert!(!nested.contains("to expand"), "canvas=\n{nested}");

        let task_output = serde_json::json!({
            "retrieval_status": "success",
            "task": {
                "task_id": "task-7",
                "task_type": "local_agent",
                "status": "completed",
                "description": "Review auth",
                "output": "Done",
                "result": "Done",
                "prompt": "Inspect auth",
            },
        });
        let nested = render_tool_row("TaskOutput", task_output, true);
        assert!(
            nested.contains("Read output (ctrl+y to expand)"),
            "canvas=\n{nested}"
        );
    }
}
