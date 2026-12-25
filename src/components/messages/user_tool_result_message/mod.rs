//! Maps to: CC `components/messages/UserToolResultMessage/*`.
//! Official Claude Code does not render a generic "✓ Tool completed" row for
//! tool_result blocks. The visible chrome belongs to the originating tool's
//! result renderer (Bash output, Read snippet, Edit diff, etc.). This Rust port
//! keeps that split at the UserToolResultMessage boundary and degrades to
//! content only when no typed renderer data is available.

pub mod rejected_plan_message;
pub mod rejected_tool_use_message;
pub mod user_tool_canceled_message;
pub mod user_tool_error_message;
pub mod user_tool_reject_message;
pub mod user_tool_success_message;
pub mod utils;

use self::user_tool_canceled_message::UserToolCanceledMessage;
use self::user_tool_error_message::UserToolErrorMessage;
use self::user_tool_reject_message::UserToolRejectMessage;
use self::user_tool_success_message::UserToolSuccessMessage;
use self::utils::{ToolRenderLine, ToolRenderOptions, ToolRenderTone};
use crate::components::shell::output_line::OutputLine;
use crate::tools::{
    ask_user_question_tool, bash_tool, config_tool, enter_plan_mode_tool, enter_worktree_tool,
    exit_plan_mode_tool, exit_worktree_tool, file_edit_tool, file_read_tool, file_write_tool,
    glob_tool, grep_tool, list_mcp_resources_tool, lsp_tool, mcp_tool, notebook_edit_tool,
    powershell_tool, read_mcp_resource_tool, remote_trigger_tool, schedule_cron_tool,
    send_message_tool, skill_tool, synthetic_output_tool, task_output_tool, task_stop_tool,
    web_fetch_tool, web_search_tool,
};
use crate::types::message::ToolResultStatus;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct UserToolResultMessageProps {
    pub tool_name: String,
    /// CC `ToolResultBlockParam.is_error` — with the content-prefix checks
    /// above it, this fully determines the leaf (UserToolResultMessage.tsx:
    /// cancel → reject → is_error → success). No stored status.
    pub is_error: bool,
    pub content: String,
    /// Maps to: CC `toolUse.toolUse.id` (`UserToolResultMessage.tsx:91`), the
    /// success leaf's `toolUseID`.
    pub tool_use_id: String,
    /// Maps to: CC `message.toolUseResult`, forwarded to the success leaf —
    /// the error leaf never reads it (`UserToolSuccessMessage.tsx:80` is the
    /// only consumer among the leaves).
    pub tool_use_result: Option<serde_json::Value>,
    /// Maps to: CC's `input` resolved from the paired tool_use in the lookups
    /// (`UserToolRejectMessage.tsx:14`; the success leaf forwards it as
    /// `options.input`, `UserToolSuccessMessage.tsx:97`).
    pub tool_input: Option<serde_json::Value>,
    /// Maps to: CC `progressMessagesForMessage` — resolved from
    /// `lookups.progress_messages_by_tool_use_id` at the mount site; the
    /// Agent transcript block and the Agent/Skill rejected and error replays
    /// consume it.
    pub progress_messages: Vec<crate::types::message::ToolUseProgressMessage>,
    /// Maps to: CC `lookups` (`UserToolResultMessage.tsx:23`), forwarded to
    /// the success leaf (`:90`) for its PostToolUse `HookProgressMessage`.
    pub lookups: Option<std::sync::Arc<crate::components::messages_list::MessageLookups>>,
    pub verbose: bool,
    pub is_transcript_mode: bool,
    /// Maps to: CC `style?: 'condensed'` (MessageComponent → leaf →
    /// renderToolResultMessage / renderToolUseRejectedMessage). Set by the
    /// collapsed subagent view (AgentTool/UI.tsx:705).
    pub style: Option<String>,
}

/// Maps to: CC
/// `components/messages/UserToolResultMessage/UserToolResultMessage.tsx:32-101`
/// `UserToolResultMessage`.
#[component]
pub fn UserToolResultMessage(props: &UserToolResultMessageProps) -> impl Into<AnyElement<'static>> {
    // CC `UserToolResultMessage.tsx:43-46`: `useGetToolFromMessages` misses
    // for an orphan tool_result (no originating tool_use in the transcript)
    // and the component returns null. The Rust call sites resolve the same
    // lookup and hand an empty `tool_name` on a miss (message.rs; CC
    // UserToolResultMessage.tsx:43).
    if props.tool_name.is_empty() {
        return element! { Fragment }.into_any();
    }
    // The upstream status/content routing below mirrors CC :48-100; each leaf
    // owns its corresponding rendering contract.
    if crate::utils::messages::is_tool_cancel_message(&props.content) {
        return element! { UserToolCanceledMessage }.into_any();
    }
    if crate::utils::messages::is_plain_tool_reject_message(&props.content) {
        return element! {
            UserToolRejectMessage(
                tool_name: props.tool_name.clone(),
                tool_input: props.tool_input.clone(),
                progress_messages: props.progress_messages.clone(),
                verbose: props.verbose,
                is_transcript_mode: props.is_transcript_mode,
                style: props.style.clone(),
            )
        }
        .into_any();
    }
    if props
        .content
        .starts_with(crate::utils::messages::REJECT_MESSAGE_WITH_REASON_PREFIX)
    {
        return element! {
            UserToolErrorMessage(
                tool_name: props.tool_name.clone(),
                content: props.content.clone(),
                progress_messages: props.progress_messages.clone(),
                verbose: props.verbose,
                is_transcript_mode: props.is_transcript_mode,
            )
        }
        .into_any();
    }

    // CC UserToolResultMessage.tsx:73-90: after the prefix checks, is_error
    // selects the error leaf and everything else is success.
    if props.is_error {
        element! {
            UserToolErrorMessage(
                tool_name: props.tool_name.clone(),
                content: props.content.clone(),
                progress_messages: props.progress_messages.clone(),
                verbose: props.verbose,
                is_transcript_mode: props.is_transcript_mode,
            )
        }
        .into_any()
    } else {
        element! {
            UserToolSuccessMessage(
                tool_name: props.tool_name.clone(),
                content: props.content.clone(),
                tool_use_id: props.tool_use_id.clone(),
                tool_use_result: props.tool_use_result.clone(),
                tool_input: props.tool_input.clone(),
                progress_messages: props.progress_messages.clone(),
                lookups: props.lookups.clone(),
                verbose: props.verbose,
                is_transcript_mode: props.is_transcript_mode,
                style: props.style.clone(),
            )
        }
        .into_any()
    }
}

/// Maps to: CC `tool.renderToolResultMessage?.(toolResult, progress,
/// options)` — the per-tool success render that `UserToolSuccessMessage.tsx:
/// 86-99` calls inside its width column and `CollapsedReadSearchContent.tsx:
/// 107-115` calls bare. `None` is the renderer's `null`. CC's renderers read
/// their hooks themselves (`<CtrlOToExpand />`, `useShortcutDisplay`,
/// `useTheme`, the `MessageResponse` nesting context); the line renderers here
/// are plain functions, so the mounting component reads them and passes them
/// in `options`, `theme` and `nested_response`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_tool_result_message(
    tool_name: &str,
    content: &str,
    tool_use_result: Option<&serde_json::Value>,
    tool_input: Option<&serde_json::Value>,
    progress_messages: &[crate::types::message::ToolUseProgressMessage],
    style: Option<&str>,
    is_brief_only: bool,
    nested_response: bool,
    options: ToolRenderOptions,
    theme: &crate::utils::theme::Theme,
) -> Option<AnyElement<'static>> {
    use crate::tools::brief_tool::ui::BriefToolResultMessage;
    // CC ToolSearch/TodoWrite have no `renderToolResultMessage`: the `?.()`
    // call is undefined on both mount paths.
    if success_tool_result_is_nonvisual(tool_name, tool_use_result) {
        return None;
    }
    // CC `tool.outputSchema?.safeParse(toolUseResult)`: a rejected raw renders
    // nothing (`UserToolSuccessMessage.tsx:80-83`;
    // `CollapsedReadSearchContent.tsx:75-79`, `:107`). A tool without a parser
    // here keeps rendering from the content.
    if let Some(parses) = migrated_output_parses(tool_name)
        && !tool_use_result.is_some_and(parses)
    {
        return None;
    }
    let verbose = options.verbose;
    let is_transcript_mode = options.is_transcript_mode;
    // The Agent body lives with its owner (`tools/AgentTool/UI.tsx:325-470`).
    if let Some(agent_transcript) = crate::tools::agent_tool::ui::render_tool_result_message(
        tool_name,
        tool_use_result,
        progress_messages,
        ToolResultStatus::Success,
        verbose,
        is_transcript_mode,
        theme,
    ) {
        return Some(agent_transcript);
    }
    // Brief renders from the raw `toolUseResult` on the row, resolved by tool
    // name exactly as CC's per-tool renderToolResultMessage is
    // (SendUserMessage is the tool name; Brief is its legacy alias). No raw,
    // or output the schema rejects, renders nothing
    // (`UserToolSuccessMessage.tsx:72,81`).
    if tool_name.eq_ignore_ascii_case("SendUserMessage") || tool_name.eq_ignore_ascii_case("Brief")
    {
        let output = tool_use_result.and_then(crate::tools::brief_tool::ui::parse_output)?;
        let rendered = crate::tools::brief_tool::ui::render_tool_result_message(
            &output,
            crate::tools::brief_tool::ui::BriefRenderOptions {
                is_transcript_mode,
                is_brief_only,
            },
        )?;
        return Some(element! { BriefToolResultMessage(rendered) }.into_any());
    }
    // The file tools — and the results whose CC shape is no single
    // `MessageResponse` (plan-mode, worktree, AskUserQuestion, WebFetch,
    // Read's empty notebook, the shells, MCP) — render their success element
    // from the raw `toolUseResult`, resolved by tool name — CC's per-tool
    // render runs unconditionally: UserToolSuccessMessage.tsx:86-99 always
    // calls `tool.renderToolResultMessage`, and FileEditTool's implementation
    // (UI.tsx:92) destructures `{ style, verbose }` only; `isTranscriptMode` is
    // passed but ignored.
    if let Some(element) = official_tool_result_element(
        tool_name,
        ToolResultStatus::Success,
        tool_use_result,
        tool_input,
        progress_messages,
        verbose,
        style,
        theme,
    ) {
        return Some(element);
    }
    // The verbose summaries that paint their gutter as text and so keep it
    // when nested: Grep/Glob (`GrepTool/UI.tsx:53`; Glob reuses Grep's
    // renderer, `GlobTool/UI.tsx:56`) and LSP's counted path only, which
    // paints the same `&nbsp;&nbsp;⎿ &nbsp;` gutter over a `marginLeft={5}`
    // body (`LSPTool/UI.tsx:71-87`) — its count-less fallback is a
    // `MessageResponse` (`LSPTool/UI.tsx:194-202`), which renders bare when
    // nested.
    let painted_search_gutter = tool_name.eq_ignore_ascii_case("Grep")
        || tool_name.eq_ignore_ascii_case("Glob")
        || (tool_name.eq_ignore_ascii_case("LSP")
            && tool_use_result
                .and_then(lsp_tool::ui::parse_output)
                .is_some_and(|output| {
                    output.result_count.is_some() && output.file_count.is_some()
                }));
    let lines = render_tool_result_lines_for_result(
        tool_name,
        ToolResultStatus::Success,
        content.trim(),
        tool_use_result,
        tool_input,
        progress_messages,
        options,
    );

    Some(
        element! {
        View(
            flex_direction: FlexDirection::Column,
        ) {
            #(lines.into_iter().enumerate().map(|(idx, line)| {
                let line_color = match line.tone {
                    ToolRenderTone::Normal => None,
                    ToolRenderTone::Success => Some(theme.success),
                    ToolRenderTone::Warning => Some(theme.warning),
                    ToolRenderTone::Error => Some(theme.error),
                    ToolRenderTone::Inactive => Some(theme.inactive),
                    ToolRenderTone::Text => Some(theme.text),
                };
                let background_color = line.background.map(|background| background.resolve(theme));
                let has_ansi = contains_ansi_escape(&line.text);
                let dim_text = line.dim;
                let dim_ansi = matches!(line.tone, ToolRenderTone::Inactive) || line.dim;
                // CC `MessageResponse.tsx:18`: `height` and the vertical clip
                // sit on the gutter row's Box, which a nested response skips
                // (`:12-15`), so a nested line is never clamped.
                let line_height = line.height.filter(|_| !nested_response);
                // Every tool result line is a default-wrapping Ink `<Text>`
                // (no CC tool result passes `wrap="truncate…"`): it wraps in
                // the width left of the gutter, and a `height` response shows
                // its first rows only (UI-056).
                element! {
                    View(
                        flex_direction: FlexDirection::Row,
                        height: line_height.map_or(Size::Auto, Size::Length),
                        overflow_y: if line_height.is_some() { Overflow::Hidden } else { Overflow::Visible },
                    ) {
                        // The projected rows stand for a tool's
                        // `MessageResponse`; inside another one (an Agent
                        // transcript row) CC's nested `MessageResponse`
                        // renders its children bare (`MessageResponse.tsx:
                        // 12-15`), so neither the `⎿` nor its indent is drawn.
                        // A verbose summary that paints its `⎿` as text does
                        // not read the nesting, so CC shows it there too.
                        // Both gutters are five columns: a verbose search
                        // summary's painted `&nbsp;&nbsp;⎿ &nbsp;` over its
                        // `marginLeft={5}` body (`GrepTool/UI.tsx:53-57`,
                        // `LSPTool/UI.tsx:76`), and `MessageResponse`'s
                        // `{'  '}⎿ &nbsp;` (`MessageResponse.tsx:19-21`) — the
                        // non-verbose summaries' too (`GrepTool/UI.tsx:63`) —
                        // whose later lines sit in its content box, five in.
                        #((!nested_response || (painted_search_gutter && verbose)).then(|| element! {
                            Text(
                                content: if idx > 0 {
                                    "     ".to_string()
                                } else if painted_search_gutter && verbose {
                                    "\u{a0}\u{a0}⎿ \u{a0}".to_string()
                                } else {
                                    "  ⎿ \u{a0}".to_string()
                                },
                                color: theme.inactive,
                                wrap: TextWrap::NoWrap,
                            )
                        }))
                        // CC `MessageResponse.tsx:22-24` `<Box flexShrink={1}
                        // flexGrow={1}>`: the width left of the gutter.
                        View(flex_shrink: 1.0f32, flex_grow: 1.0f32) {
                            #(if has_ansi {
                                Some(element! {
                                    Ansi(content: line.text, color: line_color, dim_color: dim_ansi)
                                }.into_any())
                            } else if !line.segments.is_empty() {
                                // CC's nested `<Text>` runs are one paragraph,
                                // so the styled segments wrap as one Text.
                                let segments = line.segments.into_iter().map(|segment| {
                                    let mut styled = StyledSegment::new(segment.text);
                                    styled.styles.background_color = segment
                                        .background
                                        .map(|background| background.resolve(theme))
                                        .or(background_color);
                                    styled.styles.color = if segment.dim_color {
                                        Some(theme.inactive)
                                    } else {
                                        segment.foreground.or(line_color)
                                    };
                                    styled.styles.dim = Some(dim_text || segment.dim);
                                    styled.styles.bold = Some(segment.bold);
                                    styled
                                }).collect::<Vec<_>>();
                                Some(element! {
                                    Text(segments: Some(segments))
                                }.into_any())
                            } else {
                                Some(element! {
                                    Text(content: line.text, color: line_color, background_color: background_color, dim: dim_text)
                                }.into_any())
                            })
                        }
                    }
                }
            }))
        }
    }
        .into_any(),
    )
}

/// TaskOutput by the name set this file's other TaskOutput dispatch uses
/// ([`migrated_output_parses`]). CC resolves the tool by `TaskOutput` and its
/// aliases `AgentOutputTool` / `BashOutputTool` (`TaskOutputTool.tsx:170`,
/// `:175`), case-sensitively; the extra names and the case folding are this
/// port's, shared by every TaskOutput dispatch site.
fn is_task_output_tool(tool_name: &str) -> bool {
    [
        "TaskOutput",
        "BashOutput",
        "AgentOutput",
        "TaskOutputTool",
        "BashOutputTool",
        "AgentOutputTool",
    ]
    .iter()
    .any(|name| tool_name.eq_ignore_ascii_case(name))
}

/// Maps to official tool-specific component delegation in:
/// - `tools/FileEditTool/UI.tsx#renderToolResultMessage`
/// - `tools/FileEditTool/UI.tsx#renderToolUseRejectedMessage`
/// - `tools/NotebookEditTool/UI.tsx#renderToolUseRejectedMessage`
/// Maps to: CC's per-tool element renderers for the file tools.
/// Success renders from the raw `toolUseResult` with the tool's own schema —
/// `FileEditTool/UI.tsx:89-108` and `FileWriteTool/UI.tsx:282-335` (update
/// arm); a missing or schema-rejected raw renders nothing
/// (`UserToolSuccessMessage.tsx:72,81`). Rejection renders from the paired
/// tool_use INPUT at render time, computing the preview diff on the spot —
/// `FileEditTool/UI.tsx:110-171` / `FileWriteTool/UI.tsx:138-150`. `None`
/// hands the row to the line pipeline (the other tools, Write `create`
/// success, and input-less rejections falling to the fallback leaf).
/// By-tool-name dispatch to the element-pipeline renderers, the stand-in for
/// CC's `tool.renderToolResultMessage` / `tool.renderToolUseRejectedMessage`
/// dynamic dispatch. The render bodies live with their defining owners
/// (`file_edit_tool/ui.rs`, `file_write_tool/ui.rs`, …); this shim only
/// resolves the tool and parses the raw `toolUseResult`.
///
/// It also renders the results whose CC shape the line pipeline (which
/// prefixes only its first row with `⎿`) cannot draw: the renderers that
/// return their own `Box` rather than a `MessageResponse` — EnterPlanMode,
/// ExitPlanMode's success, EnterWorktree, ExitWorktree, AskUserQuestion,
/// Read's empty notebook, four TaskOutput branches — WebFetch, whose verbose
/// body sits outside its `MessageResponse`, Bash/PowerShell and MCP,
/// whose parts are each their own `MessageResponse`, and the MCP resource
/// tools' non-empty `OutputLine`, which folds its body unless verbose. Their
/// line forms now serve only text
/// consumers (the skill progress text). CC passes those renderers a theme
/// name they ignore; their ThemedText reads the palette from context, which
/// `theme` stands in for. SyntheticOutput's renderer returns a bare string
/// into a `Box`, which CC's Ink rejects (`ink/reconciler.ts:367`); it stays
/// on the line pipeline.
#[allow(clippy::too_many_arguments)]
fn official_tool_result_element(
    tool_name: &str,
    status: ToolResultStatus,
    tool_use_result: Option<&serde_json::Value>,
    tool_input: Option<&serde_json::Value>,
    progress_messages: &[crate::types::message::ToolUseProgressMessage],
    verbose: bool,
    style: Option<&str>,
    theme: &crate::utils::theme::Theme,
) -> Option<AnyElement<'static>> {
    // CC's success leaf returns null when the raw output fails the tool's
    // schema (`UserToolSuccessMessage.tsx:72,81`).
    let nothing = || element! { View(width: 0u32, height: 0u32) }.into_any();
    if tool_name.eq_ignore_ascii_case("EnterPlanMode") {
        return match status {
            ToolResultStatus::Success => Some(
                match tool_use_result.and_then(enter_plan_mode_tool::ui::parse_output) {
                    Some(_) => enter_plan_mode_tool::ui::render_tool_result_message_element(theme),
                    None => nothing(),
                },
            ),
            ToolResultStatus::Rejected => {
                Some(enter_plan_mode_tool::ui::render_tool_use_rejected_message_element(theme))
            }
            _ => None,
        };
    }
    if tool_name.eq_ignore_ascii_case("AskUserQuestion") {
        return match status {
            ToolResultStatus::Success => Some(
                match tool_use_result.and_then(ask_user_question_tool::ui::parse_output) {
                    Some(output) => ask_user_question_tool::ui::render_tool_result_message_element(
                        &output, theme,
                    ),
                    None => nothing(),
                },
            ),
            ToolResultStatus::Rejected => {
                Some(ask_user_question_tool::ui::render_tool_use_rejected_message_element(theme))
            }
            _ => None,
        };
    }
    if status == ToolResultStatus::Success {
        // CC `BashTool/UI.tsx:174-198` (`BashToolResultMessage`) and
        // `PowerShellTool/UI.tsx:103-166`: stdout, stderr, the empty state and
        // the timeout are each a `MessageResponse`. `timeoutMs` comes from the
        // last progress message (`:189-190`, `:118-119`).
        if tool_name.eq_ignore_ascii_case("Bash") {
            return Some(
                match tool_use_result.and_then(bash_tool::ui::parse_output) {
                    Some(output) => bash_tool::ui::render_tool_result_message_element(
                        &output,
                        shell_timeout_ms_from_progress(progress_messages),
                        verbose,
                    ),
                    None => nothing(),
                },
            );
        }
        if tool_name.eq_ignore_ascii_case("PowerShell") {
            return Some(
                match tool_use_result.and_then(powershell_tool::ui::parse_output) {
                    Some(output) => powershell_tool::ui::render_tool_result_message_element(
                        &output,
                        shell_timeout_ms_from_progress(progress_messages),
                        verbose,
                        theme,
                    ),
                    None => nothing(),
                },
            );
        }
        // CC `MCPTool/UI.tsx:115-207`: the warning and each content block are
        // their own `MessageResponse`. A string or an array renders (the
        // schema note on the line pipeline's MCP branch) — `""` included, as
        // `(No content)` in a collapsed group; the success row's falsy check
        // (`UserToolSuccessMessage.tsx:72`) is its own. Any other value fails
        // `z.string()` (`:80-83`) and would throw in `getContentSizeEstimate`
        // past it.
        if crate::services::mcp::utils::is_mcp_tool_name(tool_name) {
            return Some(match tool_use_result {
                Some(raw @ (serde_json::Value::String(_) | serde_json::Value::Array(_))) => {
                    mcp_tool::ui::render_tool_result_message_element(
                        raw, tool_input, verbose, theme,
                    )
                }
                _ => nothing(),
            });
        }
        // CC `TaskOutputTool.tsx:422-562`: four branches are no
        // `MessageResponse` (see `task_output_needs_element`).
        if is_task_output_tool(tool_name)
            && let Some(output) = tool_use_result.and_then(task_output_tool::ui::parse_output)
            && task_output_tool::ui::task_output_needs_element(&output, verbose)
        {
            return Some(
                element! {
                    task_output_tool::ui::TaskOutputResultDisplay(output: Some(output), verbose: verbose)
                }
                .into_any(),
            );
        }
        // CC `WebFetchTool/UI.tsx:31-59`: the summary is a `MessageResponse`
        // with the size bold, and the verbose body sits outside it.
        if tool_name.eq_ignore_ascii_case("WebFetch") {
            return Some(
                match tool_use_result.and_then(web_fetch_tool::ui::parse_output) {
                    Some(output) => {
                        web_fetch_tool::ui::render_tool_result_message_element(&output, verbose)
                    }
                    None => nothing(),
                },
            );
        }
        // CC `ListMcpResourcesTool/UI.tsx:31-34` and `ReadMcpResourceTool/
        // UI.tsx:39-44`: a non-empty result is `jsonStringify(output, null,
        // 2)` in an `OutputLine`, which folds it unless verbose; the empty
        // state is a one-row response and stays on the line pipeline.
        if tool_name.eq_ignore_ascii_case("ListMcpResources")
            || tool_name.eq_ignore_ascii_case("ListMcpResourcesTool")
        {
            if let Some(output) =
                tool_use_result.and_then(list_mcp_resources_tool::ui::parse_output)
                && !output.is_empty()
            {
                let content = crate::utils::slow_operations::json_stringify(
                    &list_mcp_resources_tool::output_to_value(&output),
                    2,
                );
                return Some(element! { OutputLine(content, verbose) }.into_any());
            }
        } else if (tool_name.eq_ignore_ascii_case("ReadMcpResource")
            || tool_name.eq_ignore_ascii_case("ReadMcpResourceTool"))
            && let Some(output) = tool_use_result.and_then(read_mcp_resource_tool::ui::parse_output)
            && !output.contents.is_empty()
        {
            let content = crate::utils::slow_operations::json_stringify(
                &read_mcp_resource_tool::ui::parsed_output_value(&output),
                2,
            );
            return Some(element! { OutputLine(content, verbose) }.into_any());
        }
        // CC `FileReadTool/UI.tsx:100-102`: an empty notebook is a bare error
        // `<Text>`, not a `MessageResponse`; every other Read branch has one
        // and stays on the line pipeline.
        // Only a notebook result is parsed here, so the other reads are not
        // copied on every render; the Notebook branch reads no numbers, so the
        // runtime-number coercion is not needed.
        if tool_name.eq_ignore_ascii_case("Read")
            && let Some(raw) = tool_use_result.filter(|raw| {
                raw.get("type").and_then(serde_json::Value::as_str) == Some("notebook")
            })
            && matches!(
                file_read_tool::parse_output(raw),
                Some(crate::tools::file_read_tool::Output::Notebook { cells, .. }) if cells.is_empty()
            )
        {
            return Some(
                element! {
                    Text(content: "No cells found in notebook", color: theme.error)
                }
                .into_any(),
            );
        }
        if tool_name.eq_ignore_ascii_case("ExitPlanMode") {
            return Some(
                match tool_use_result.and_then(exit_plan_mode_tool::ui::parse_output) {
                    Some(output) => {
                        exit_plan_mode_tool::ui::render_tool_result_message_element(&output, theme)
                    }
                    None => nothing(),
                },
            );
        }
        if tool_name.eq_ignore_ascii_case("EnterWorktree") {
            return Some(
                match tool_use_result.and_then(enter_worktree_tool::ui::parse_output) {
                    Some(output) => {
                        enter_worktree_tool::ui::render_tool_result_message_element(&output, theme)
                    }
                    None => nothing(),
                },
            );
        }
        if tool_name.eq_ignore_ascii_case("ExitWorktree") {
            return Some(
                match tool_use_result.and_then(exit_worktree_tool::ui::parse_output) {
                    Some(output) => {
                        exit_worktree_tool::ui::render_tool_result_message_element(&output, theme)
                    }
                    None => nothing(),
                },
            );
        }
    }
    let is_edit = tool_name.eq_ignore_ascii_case("Edit")
        || tool_name.eq_ignore_ascii_case("MultiEdit")
        || tool_name.eq_ignore_ascii_case("FileEdit");
    let is_write =
        tool_name.eq_ignore_ascii_case("Write") || tool_name.eq_ignore_ascii_case("FileWrite");
    let is_notebook = tool_name.eq_ignore_ascii_case("NotebookEdit");
    if is_notebook {
        // CC `NotebookEditTool/UI.tsx:99-124` renderToolResultMessage; the
        // rejected leaf keeps its own input-driven component
        // (user_tool_reject_message.rs), so only success lands here.
        if status != ToolResultStatus::Success {
            return None;
        }
        let output =
            tool_use_result.and_then(crate::tools::notebook_edit_tool::ui::parse_output)?;
        return Some(
            crate::tools::notebook_edit_tool::ui::render_tool_result_message(&output, verbose),
        );
    }
    if !is_edit && !is_write {
        return None;
    }

    match status {
        ToolResultStatus::Success if is_edit => {
            let Some(output) = tool_use_result.and_then(file_edit_tool::ui::parse_output) else {
                return Some(nothing());
            };
            Some(file_edit_tool::ui::render_tool_result_message(
                &output, verbose, style,
            ))
        }
        ToolResultStatus::Success => {
            let Some(output) = tool_use_result.and_then(file_write_tool::ui::parse_output) else {
                return Some(nothing());
            };
            file_write_tool::ui::render_tool_result_message(&output, verbose, style)
        }
        ToolResultStatus::Rejected if is_edit => {
            file_edit_tool::ui::render_tool_use_rejected_message(tool_input?, verbose, style)
        }
        ToolResultStatus::Rejected => {
            file_write_tool::ui::render_tool_use_rejected_message(tool_input?, verbose, style)
        }
        _ => None,
    }
}

pub fn render_tool_result_lines(
    tool_name: &str,
    status: ToolResultStatus,
    content: &str,
) -> Vec<ToolRenderLine> {
    render_tool_result_lines_with_options(tool_name, status, content, ToolRenderOptions::default())
}

/// The name→output-parser registry — CC has NO such function. CC hangs
/// `outputSchema` on each Tool object and the render layer resolves it by
/// name (`tool.outputSchema?.safeParse(message.toolUseResult)`,
/// `UserToolSuccessMessage.tsx:80`); Rust keeps the same knowledge in one
/// table instead of on the trait, because the render side resolves tools by
/// name rather than through the registry object. `Some` means the tool has a
/// strict output parser: a Success row whose raw is missing or fails that
/// parse renders nothing (`UserToolSuccessMessage.tsx:72,81`). Consumers: the
/// emit gate (`transcript_tool_result_should_emit_ui`) and
/// [`render_tool_result_message`]. The terminal shape would be the per-tool
/// schema on `ToolCall` itself.
pub(crate) fn migrated_output_parses(tool_name: &str) -> Option<fn(&serde_json::Value) -> bool> {
    let parses: fn(&serde_json::Value) -> bool = match tool_name.to_ascii_lowercase().as_str() {
        "read" => |raw| {
            crate::tools::file_read_tool::parse_output(
                &crate::tools::file_read_tool::javascript_runtime_value(raw),
            )
            .is_some()
        },
        "grep" => |raw| crate::tools::grep_tool::ui::parse_output(raw).is_some(),
        "glob" => |raw| crate::tools::glob_tool::ui::parse_output(raw).is_some(),
        "notebookedit" => |raw| crate::tools::notebook_edit_tool::ui::parse_output(raw).is_some(),
        "webfetch" => |raw| crate::tools::web_fetch_tool::ui::parse_output(raw).is_some(),
        "websearch" => |raw| crate::tools::web_search_tool::ui::parse_output(raw).is_some(),
        "croncreate" => {
            |raw| crate::tools::schedule_cron_tool::ui::parse_create_output(raw).is_some()
        }
        "crondelete" => {
            |raw| crate::tools::schedule_cron_tool::ui::parse_delete_output(raw).is_some()
        }
        "cronlist" => |raw| crate::tools::schedule_cron_tool::ui::parse_list_output(raw).is_some(),
        "listmcpresources" | "listmcpresourcestool" => {
            |raw| crate::tools::list_mcp_resources_tool::ui::parse_output(raw).is_some()
        }
        "readmcpresource" | "readmcpresourcetool" => {
            |raw| crate::tools::read_mcp_resource_tool::ui::parse_output(raw).is_some()
        }
        "enterworktree" => |raw| crate::tools::enter_worktree_tool::ui::parse_output(raw).is_some(),
        "exitworktree" => |raw| crate::tools::exit_worktree_tool::ui::parse_output(raw).is_some(),
        // KillShell is TaskStopTool's deprecated alias (TaskStopTool.ts:44).
        "taskstop" | "killshell" => {
            |raw| crate::tools::task_stop_tool::ui::parse_output(raw).is_some()
        }
        "structuredoutput" => {
            |raw| crate::tools::synthetic_output_tool::ui::parse_output(raw).is_some()
        }
        "remotetrigger" => |raw| crate::tools::remote_trigger_tool::ui::parse_output(raw).is_some(),
        "config" => |raw| crate::tools::config_tool::ui::parse_output(raw).is_some(),
        "lsp" => |raw| crate::tools::lsp_tool::ui::parse_output(raw).is_some(),
        "askuserquestion" => {
            |raw| crate::tools::ask_user_question_tool::ui::parse_output(raw).is_some()
        }
        "enterplanmode" => {
            |raw| crate::tools::enter_plan_mode_tool::ui::parse_output(raw).is_some()
        }
        "exitplanmode" => |raw| crate::tools::exit_plan_mode_tool::ui::parse_output(raw).is_some(),
        "skill" => |raw| crate::tools::skill_tool::ui::parse_output(raw).is_some(),
        // TaskOutputTool (aliases BashOutputTool/AgentOutputTool) defines no
        // outputSchema — the only gate is the raw's presence.
        "taskoutput" | "bashoutput" | "agentoutput" | "taskoutputtool" | "bashoutputtool"
        | "agentoutputtool" => |_raw| true,
        // SendMessageTool defines no outputSchema — CC's
        // `tool.outputSchema?.safeParse` short-circuits, so the only gate is
        // the raw's presence (`UserToolSuccessMessage.tsx:72`).
        "sendmessage" => |_raw| true,
        "sendusermessage" | "brief" => {
            |raw| crate::tools::brief_tool::ui::parse_output(raw).is_some()
        }
        // AgentTool (legacy alias Task).
        "agent" | "task" => |raw| crate::tools::agent_tool::ui::parse_output(raw).is_some(),
        "bash" => |raw| crate::tools::bash_tool::ui::parse_output(raw).is_some(),
        "powershell" => |raw| crate::tools::powershell_tool::ui::parse_output(raw).is_some(),
        "edit" | "multiedit" | "fileedit" => {
            |raw| crate::tools::file_edit_tool::ui::parse_output(raw).is_some()
        }
        "write" | "filewrite" => {
            |raw| crate::tools::file_write_tool::ui::parse_output(raw).is_some()
        }
        // MCP dynamic tools: a string or an array parses (see the deviation
        // note in `render_tool_result_lines_by_tool_name` — CC 2.1.88's
        // z.string() safeParse would null the recorded array shape); any
        // other value fails `z.string()`.
        name if crate::services::mcp::utils::is_mcp_tool_name(name) => {
            |raw| raw.is_string() || raw.is_array()
        }
        _ => return None,
    };
    Some(parses)
}

/// Maps to: CC `progressMessagesForMessage.at(-1)?.data?.timeoutMs`
/// (`BashTool/UI.tsx:189-190`, `PowerShellTool/UI.tsx:118-119`) — a last
/// progress message of any other shape yields `undefined` there, `None` here.
fn shell_timeout_ms_from_progress(
    progress_messages: &[crate::types::message::ToolUseProgressMessage],
) -> Option<u64> {
    match progress_messages.last()? {
        crate::types::message::ToolUseProgressMessage::BashProgress { timeout_ms, .. }
        | crate::types::message::ToolUseProgressMessage::PowerShellProgress {
            timeout_ms, ..
        } => *timeout_ms,
        _ => None,
    }
}

/// Maps to: CC `UserToolSuccessMessage.tsx:86-96` — the tool found by name
/// renders its own result from the raw `toolUseResult`. `None` means the
/// caller falls through to the generic tail. The migrated set is
/// `migrated_output_parses`.
fn render_tool_result_lines_by_tool_name(
    tool_name: &str,
    status: ToolResultStatus,
    content: &str,
    tool_use_result: Option<&serde_json::Value>,
    tool_input: Option<&serde_json::Value>,
    progress_messages: &[crate::types::message::ToolUseProgressMessage],
    options: &ToolRenderOptions,
) -> Option<Vec<ToolRenderLine>> {
    // Edit/Write line-pipeline rows: the success element renders via
    // `official_tool_result_element`; this branch serves the error leaf
    // (`FileEditTool/UI.tsx:173-210` / `FileWriteTool/UI.tsx:264-280` compact
    // copies) and the transcript-mode / Write-create line rendering, all from
    // the raw `toolUseResult`.
    {
        let is_edit = tool_name.eq_ignore_ascii_case("Edit")
            || tool_name.eq_ignore_ascii_case("MultiEdit")
            || tool_name.eq_ignore_ascii_case("FileEdit");
        let is_write =
            tool_name.eq_ignore_ascii_case("Write") || tool_name.eq_ignore_ascii_case("FileWrite");
        if is_edit {
            if status == ToolResultStatus::Error {
                return Some(file_edit_tool::ui::render_tool_result_lines(
                    None,
                    None,
                    0,
                    0,
                    "update",
                    &[],
                    &[],
                    status,
                    content,
                    options.clone(),
                ));
            }
            let Some(output) = tool_use_result.and_then(file_edit_tool::ui::parse_output) else {
                // Missing raw, or a shape the schema rejects (including the
                // EditError `toolUseResult` string), renders nothing
                // (`UserToolSuccessMessage.tsx:72,81`).
                return Some(Vec::new());
            };
            let diff_lines = output
                .structured_patch
                .iter()
                .flat_map(|hunk| hunk.lines.iter().cloned())
                .collect::<Vec<_>>();
            return Some(file_edit_tool::ui::render_tool_result_lines(
                Some(&output.file_path),
                output.original_file.split('\n').next(),
                crate::utils::diff::count_added_lines(&diff_lines),
                crate::utils::diff::count_removed_lines(&diff_lines),
                "update",
                &diff_lines,
                &output.structured_patch,
                status,
                content,
                options.clone(),
            ));
        }
        if is_write {
            if status == ToolResultStatus::Error {
                return Some(file_write_tool::ui::render_tool_result_lines(
                    None,
                    None,
                    "update",
                    status,
                    content,
                    None,
                    &[],
                    &[],
                    options.clone(),
                ));
            }
            let Some(output) = tool_use_result.and_then(file_write_tool::ui::parse_output) else {
                return Some(Vec::new());
            };
            let diff_lines = output
                .structured_patch
                .iter()
                .flat_map(|hunk| hunk.lines.iter().cloned())
                .collect::<Vec<_>>();
            let operation = match output.kind {
                crate::tools::file_write_tool::WriteOutputKind::Create => "create",
                crate::tools::file_write_tool::WriteOutputKind::Update => "update",
            };
            return Some(file_write_tool::ui::render_tool_result_lines(
                Some(&output.file_path),
                Some(crate::tools::file_write_tool::ui::count_lines(
                    &output.content,
                )),
                operation,
                status,
                content,
                Some(&output.content),
                &diff_lines,
                &output.structured_patch,
                options.clone(),
            ));
        }
    }

    // Bash and PowerShell resolve `timeoutMs` from the last progress message
    // (`BashTool/UI.tsx:189-190`, `PowerShellTool/UI.tsx:118-119`); their
    // error leaf is `FallbackToolUseErrorMessage` (`UI.tsx:200` / `:168`).
    if tool_name.eq_ignore_ascii_case("Bash") || tool_name.eq_ignore_ascii_case("PowerShell") {
        if status == ToolResultStatus::Error {
            return Some(fallback_shell_error_lines(content, options.clone()));
        }
        let Some(raw) = tool_use_result else {
            return Some(Vec::new());
        };
        let timeout_ms = shell_timeout_ms_from_progress(progress_messages);
        return Some(if tool_name.eq_ignore_ascii_case("Bash") {
            match bash_tool::ui::parse_output(raw) {
                Some(output) => {
                    bash_tool::ui::render_tool_result_message(&output, timeout_ms, options.clone())
                }
                None => Vec::new(),
            }
        } else {
            match powershell_tool::ui::parse_output(raw) {
                Some(output) => powershell_tool::ui::render_tool_result_message(
                    &output,
                    timeout_ms,
                    options.clone(),
                ),
                None => Vec::new(),
            }
        });
    }
    // MCP dynamic tools (`mcp__server__tool`). No renderToolUseErrorMessage →
    // fallback. Cometix-specific deviation: CC 2.1.88's success leaf runs
    // `safeParse(z.string())` on the raw (UserToolSuccessMessage.tsx:80) and
    // rejects the array-of-content-blocks shape `mcpClient` actually records
    // (client.ts:1898), nulling every MCP result row — an upstream regression
    // of the #39817 defense; the renderer itself has an explicit
    // Array.isArray branch (MCPTool/UI.tsx:143). We keep the renderer's
    // intent: any present raw renders.
    if crate::services::mcp::utils::is_mcp_tool_name(tool_name) {
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        // A missing raw renders nothing (`UserToolSuccessMessage.tsx:72`).
        let Some(raw) = tool_use_result else {
            return Some(Vec::new());
        };
        return Some(mcp_tool::ui::render_tool_result_message(
            raw,
            tool_input,
            options.clone(),
        ));
    }
    if tool_name.eq_ignore_ascii_case("Read") {
        // Unparseable Read output never reaches here — the caller
        // short-circuits it above, which is the same "render nothing" the raw
        // entry returns for output it cannot parse.

        // Maps to: CC `UserToolResultMessage.tsx` routing an `is_error` result
        // to the error leaf — the raw output plays no part there; the error
        // copy comes from the tool-result content.
        if status == ToolResultStatus::Error {
            return Some(
                match file_read_tool::ui::render_tool_use_error_message(content, options.verbose) {
                    Some(message) => vec![ToolRenderLine::new(message, ToolRenderTone::Error)],
                    None => fallback_tool_use_error_lines(content, options),
                },
            );
        }

        // The raw is CC's `message.toolUseResult`, handed in by the caller.
        // Unconditional, as CC is: a Read success row with no `toolUseResult`
        // renders nothing (`UserToolSuccessMessage.tsx:72` returns null before
        // it even reaches the tool).
        return Some(file_read_tool::ui::render_tool_result_message(
            tool_use_result,
            status,
            content,
        ));
    }
    if tool_name.eq_ignore_ascii_case("Grep") {
        // Maps to: CC `UserToolResultMessage.tsx` routing an `is_error` result
        // to the error leaf — `GrepTool/UI.tsx:100-124` short-circuits the
        // tagged copy, else `FallbackToolUseErrorMessage`.
        if status == ToolResultStatus::Error {
            return Some(
                match grep_tool::ui::search_tool_use_error_message(content, options.verbose) {
                    Some(message) => vec![ToolRenderLine::new(message, ToolRenderTone::Error)],
                    None => fallback_tool_use_error_lines(content, options),
                },
            );
        }

        // Success leaf: parse the raw `toolUseResult` with the tool's own
        // output schema and render `SearchResultSummary` from it
        // (`UserToolSuccessMessage.tsx:80-96` → `GrepTool/UI.tsx:126-172`).
        return Some(grep_tool::ui::render_tool_result_message(
            tool_use_result,
            status,
            content,
            options,
        ));
    }
    if tool_name.eq_ignore_ascii_case("Glob") {
        // Maps to: CC `UserToolResultMessage.tsx` error leaf —
        // `GlobTool/UI.tsx:29-53` short-circuits the tagged copy, else
        // `FallbackToolUseErrorMessage`.
        if status == ToolResultStatus::Error {
            return Some(
                match glob_tool::ui::render_tool_use_error_message(content, options.verbose) {
                    Some(message) => vec![ToolRenderLine::new(message, ToolRenderTone::Error)],
                    None => fallback_tool_use_error_lines(content, options),
                },
            );
        }

        // Success leaf: Glob parses with its own schema and reuses Grep's
        // renderer (`GlobTool/UI.tsx:56`).
        return Some(glob_tool::ui::render_tool_result_message(
            tool_use_result,
            status,
            content,
            options,
        ));
    }
    if tool_name.eq_ignore_ascii_case("EnterWorktree")
        || tool_name.eq_ignore_ascii_case("ExitWorktree")
    {
        // Neither tool defines renderToolUseErrorMessage, so the error leaf
        // is FallbackToolUseErrorMessage directly.
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        return Some(if tool_name.eq_ignore_ascii_case("EnterWorktree") {
            enter_worktree_tool::ui::render_tool_result_message(tool_use_result)
        } else {
            exit_worktree_tool::ui::render_tool_result_message(tool_use_result)
        });
    }
    if tool_name.eq_ignore_ascii_case("ListMcpResources")
        || tool_name.eq_ignore_ascii_case("ListMcpResourcesTool")
        || tool_name.eq_ignore_ascii_case("ReadMcpResource")
        || tool_name.eq_ignore_ascii_case("ReadMcpResourceTool")
    {
        // Neither tool defines renderToolUseErrorMessage, so the error leaf
        // is FallbackToolUseErrorMessage directly.
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        return Some(
            if tool_name
                .to_ascii_lowercase()
                .starts_with("listmcpresources")
            {
                list_mcp_resources_tool::ui::render_tool_result_message(tool_use_result)
            } else {
                read_mcp_resource_tool::ui::render_tool_result_message(tool_use_result)
            },
        );
    }
    if tool_name.eq_ignore_ascii_case("CronCreate")
        || tool_name.eq_ignore_ascii_case("CronDelete")
        || tool_name.eq_ignore_ascii_case("CronList")
    {
        // None of the cron tools define renderToolUseErrorMessage, so the
        // error leaf is FallbackToolUseErrorMessage directly.
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        return Some(if tool_name.eq_ignore_ascii_case("CronCreate") {
            schedule_cron_tool::ui::render_create_result_message(tool_use_result)
        } else if tool_name.eq_ignore_ascii_case("CronDelete") {
            schedule_cron_tool::ui::render_delete_result_message(tool_use_result)
        } else {
            schedule_cron_tool::ui::render_list_result_message(tool_use_result)
        });
    }
    if tool_name.eq_ignore_ascii_case("WebFetch") || tool_name.eq_ignore_ascii_case("WebSearch") {
        // Neither tool defines renderToolUseErrorMessage, so the error leaf
        // is FallbackToolUseErrorMessage directly.
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        let render = if tool_name.eq_ignore_ascii_case("WebFetch") {
            web_fetch_tool::ui::render_tool_result_message
        } else {
            web_search_tool::ui::render_tool_result_message
        };
        return Some(render(tool_use_result, status, content, options));
    }
    if tool_name.eq_ignore_ascii_case("TaskStop") || tool_name.eq_ignore_ascii_case("KillShell") {
        // TaskStopTool defines no renderToolUseErrorMessage, so the error
        // leaf is FallbackToolUseErrorMessage directly.
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        return Some(task_stop_tool::ui::render_tool_result_message(
            tool_use_result,
            options.verbose,
        ));
    }
    if tool_name.eq_ignore_ascii_case("StructuredOutput") {
        // `renderToolUseErrorMessage` is the bare constant string
        // (`SyntheticOutputTool.ts:85-87`) — React renders the naked return
        // with no color.
        if status == ToolResultStatus::Error {
            return Some(vec![ToolRenderLine::new(
                synthetic_output_tool::ui::render_error_message(),
                ToolRenderTone::Normal,
            )]);
        }
        return Some(synthetic_output_tool::ui::render_tool_result_message(
            tool_use_result,
        ));
    }
    if tool_name.eq_ignore_ascii_case("RemoteTrigger") {
        // RemoteTriggerTool defines no renderToolUseErrorMessage, so the
        // error leaf is FallbackToolUseErrorMessage directly.
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        return Some(remote_trigger_tool::ui::render_tool_result_message(
            tool_use_result,
        ));
    }
    // AskUserQuestion's rejected leaf renders from the reject dispatch
    // (`renderToolUseRejectedMessage`); its error renderer returns null,
    // which `?? FallbackToolUseErrorMessage` resolves to the fallback.
    if tool_name.eq_ignore_ascii_case("AskUserQuestion") && status != ToolResultStatus::Rejected {
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        return Some(ask_user_question_tool::ui::render_tool_result_message(
            tool_use_result,
        ));
    }
    // EnterPlanMode's rejected leaf also renders from the reject dispatch;
    // it defines no renderToolUseErrorMessage.
    if tool_name.eq_ignore_ascii_case("EnterPlanMode") && status != ToolResultStatus::Rejected {
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        return Some(enter_plan_mode_tool::ui::render_tool_result_message(
            tool_use_result,
        ));
    }
    // ExitPlanMode's rejected leaf renders from the reject dispatch (input
    // plan ?? getPlan() ?? 'No plan found'); PLAN_REJECTION_PREFIX error
    // rows are already routed by the central error leaf before this
    // dispatch. No renderToolUseErrorMessage → fallback.
    if tool_name.eq_ignore_ascii_case("ExitPlanMode") && status != ToolResultStatus::Rejected {
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        return Some(exit_plan_mode_tool::ui::render_tool_result_message(
            tool_use_result,
        ));
    }
    // AgentTool (legacy alias Task). CC's error/rejected renderers replay
    // progress and then the fallback (`AgentTool/UI.tsx:723-789`). The
    // component path carries that replay: the error/reject leaves dispatch to
    // `agent_tool::ui::render_tool_use_error_message_element` /
    // `render_tool_use_rejected_message_element`. This line pipeline has no
    // progress channel, so its error arm stays the bare fallback for the
    // plain-text consumers.
    if tool_name.eq_ignore_ascii_case("Agent") || tool_name.eq_ignore_ascii_case("Task") {
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        let Some(output) = tool_use_result.and_then(crate::tools::agent_tool::ui::parse_output)
        else {
            return Some(Vec::new());
        };
        return Some(crate::tools::agent_tool::ui::render_tool_result_lines(
            &output.status,
            output.agent_id.as_deref(),
            output.task_id.as_deref(),
            output.session_url.as_deref(),
            output.prompt.as_deref(),
            &output.content,
            output.total_tool_use_count,
            output.total_duration_ms,
            output.total_tokens,
            options.clone(),
        ));
    }
    // Its renderToolUseErrorMessage (TaskOutputTool.tsx:417-419) is defined
    // but its body IS FallbackToolUseErrorMessage, so the fallback here is
    // behaviorally 1:1.
    if is_task_output_tool(tool_name) {
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        return Some(task_output_tool::ui::render_tool_result_message(
            tool_use_result,
            options.clone(),
        ));
    }
    if tool_name.eq_ignore_ascii_case("Skill") {
        // CC's Skill error/rejected renderers replay progress messages and
        // then the fallback (`SkillTool/UI.tsx:137-181`); the error leaf
        // mounts that replay (`skill_tool::ui`), so this line form — read by
        // the nested progress rows and the recovery projection — keeps the
        // fallback alone.
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        return Some(skill_tool::ui::render_tool_result_message(tool_use_result));
    }
    // SendUserMessage (legacy alias Brief) — the line-pipeline projection of
    // the component-level BriefToolResultMessage: the message text, or
    // nothing when the renderer returns null (`BriefTool/UI.tsx:24-27`).
    // No renderToolUseErrorMessage → fallback.
    if tool_name.eq_ignore_ascii_case("SendUserMessage") || tool_name.eq_ignore_ascii_case("Brief")
    {
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        let Some(output) = tool_use_result.and_then(crate::tools::brief_tool::ui::parse_output)
        else {
            return Some(Vec::new());
        };
        let has_attachments = output
            .attachments
            .as_deref()
            .is_some_and(|attachments| !attachments.is_empty());
        if output.message.is_empty() && !has_attachments {
            return Some(Vec::new());
        }
        return Some(vec![ToolRenderLine::new(
            output.message,
            ToolRenderTone::Normal,
        )]);
    }
    if tool_name.eq_ignore_ascii_case("SendMessage") {
        // SendMessageTool defines no renderToolUseErrorMessage, so the error
        // leaf is FallbackToolUseErrorMessage directly.
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        return Some(send_message_tool::ui::render_tool_result_message(
            tool_use_result,
        ));
    }
    if tool_name.eq_ignore_ascii_case("Config") {
        // ConfigTool defines no renderToolUseErrorMessage, so the error leaf
        // is FallbackToolUseErrorMessage directly.
        if status == ToolResultStatus::Error {
            return Some(fallback_tool_use_error_lines(content, options));
        }
        return Some(config_tool::ui::render_tool_result_message(tool_use_result));
    }
    if tool_name.eq_ignore_ascii_case("LSP") {
        // Maps to: CC `UserToolResultMessage.tsx` error leaf —
        // `LSPTool/UI.tsx:160-176` compacts tagged copy to "LSP operation
        // failed" when not verbose, else `FallbackToolUseErrorMessage`.
        if status == ToolResultStatus::Error {
            return Some(
                match lsp_tool::ui::render_tool_use_error_message(content, options.verbose) {
                    Some(message) => vec![ToolRenderLine::new(message, ToolRenderTone::Error)],
                    None => fallback_tool_use_error_lines(content, options),
                },
            );
        }
        return Some(lsp_tool::ui::render_tool_result_message(
            tool_use_result,
            options,
        ));
    }
    // NotebookEdit's rejected leaf renders from the tool INPUT
    // (`renderToolUseRejectedMessage`, UI.tsx:56-79), so a Rejected row falls
    // through to its input-driven display variant below.
    if tool_name.eq_ignore_ascii_case("NotebookEdit") && status != ToolResultStatus::Rejected {
        // Maps to: CC `UserToolResultMessage.tsx` error leaf —
        // `NotebookEditTool/UI.tsx:81-97` compacts tagged copy to "Error
        // editing notebook", else `FallbackToolUseErrorMessage`.
        if status == ToolResultStatus::Error {
            if !options.verbose
                && crate::utils::messages::extract_tag(content, "tool_use_error").is_some()
            {
                return Some(vec![ToolRenderLine::new(
                    "Error editing notebook",
                    ToolRenderTone::Error,
                )]);
            }
            return Some(fallback_tool_use_error_lines(content, options));
        }

        // Success leaf: parse the raw `toolUseResult` with the tool's own
        // output schema (`UserToolSuccessMessage.tsx:80-96` →
        // `NotebookEditTool/UI.tsx:99-127`).
        return Some(notebook_edit_tool::ui::render_tool_result_lines(
            tool_use_result,
            status,
            content,
            options,
        ));
    }
    None
}

pub fn render_tool_result_lines_with_options(
    tool_name: &str,
    status: ToolResultStatus,
    content: &str,
    options: ToolRenderOptions,
) -> Vec<ToolRenderLine> {
    render_tool_result_lines_for_result(tool_name, status, content, None, None, &[], options)
}

/// The full entry — what CC's render path receives: the tool resolved by
/// name, the raw `message.toolUseResult`, the paired tool_use input, and the
/// progress messages (`UserToolResultMessage.tsx:43`,
/// `UserToolSuccessMessage.tsx:72-103`). Callers holding a `ToolResult` pass
/// `result.tool_use_result.as_ref()`.
pub fn render_tool_result_lines_for_result(
    tool_name: &str,
    status: ToolResultStatus,
    content: &str,
    tool_use_result: Option<&serde_json::Value>,
    tool_input: Option<&serde_json::Value>,
    progress_messages: &[crate::types::message::ToolUseProgressMessage],
    options: ToolRenderOptions,
) -> Vec<ToolRenderLine> {
    // Maps to: CC `UserToolErrorMessage.tsx:52-59` — the central error leaf
    // routes PLAN_REJECTION_PREFIX content to `RejectedPlanMessage` before
    // any per-tool error renderer, for every tool. CC substrings without
    // trimming.
    if status == ToolResultStatus::Error
        && content.starts_with(crate::utils::messages::PLAN_REJECTION_PREFIX)
    {
        return exit_plan_mode_tool::ui::render_rejected_result_lines(
            &content[crate::utils::messages::PLAN_REJECTION_PREFIX.len()..],
        );
    }

    // Dispatch by tool name, as CC does — `UserToolSuccessMessage.tsx:80-96`
    // looks the tool up by name and hands it the raw `toolUseResult`.
    if let Some(lines) = render_tool_result_lines_by_tool_name(
        tool_name,
        status,
        content,
        tool_use_result,
        tool_input,
        progress_messages,
        &options,
    ) {
        return lines;
    }

    generic_lines(tool_name, status, content)
}

fn generic_lines(tool_name: &str, status: ToolResultStatus, content: &str) -> Vec<ToolRenderLine> {
    let text = if content.trim().is_empty() {
        match status {
            ToolResultStatus::Canceled => "Interrupted by user".to_string(),
            ToolResultStatus::Rejected => "Tool use rejected".to_string(),
            ToolResultStatus::Success => format!("{tool_name} completed"),
            ToolResultStatus::Error => format!("{tool_name} failed"),
        }
    } else {
        content.trim().to_string()
    };
    vec![ToolRenderLine::new(text, status_tone(status))]
}

// Pure-row iocraft carrier for CC `FallbackToolUseErrorMessage`. Error
// normalization and truncation stay in the canonical fallback owner; this
// generic result owner only converts its render data for non-component users.
fn fallback_tool_use_error_lines(
    content: &str,
    options: &ToolRenderOptions,
) -> Vec<ToolRenderLine> {
    // Owner: the component's own line-pipeline projection.
    crate::components::fallback_tool_use_error_message::fallback_tool_use_error_lines(
        content,
        options.verbose,
        &options.transcript_shortcut,
    )
}

/// Maps to: CC Bash/PowerShell `renderToolUseErrorMessage` →
/// `FallbackToolUseErrorMessage` (10 raw lines; verbose shows all).
fn fallback_shell_error_lines(content: &str, options: ToolRenderOptions) -> Vec<ToolRenderLine> {
    let render = crate::components::fallback_tool_use_error_message::fallback_tool_use_error_render(
        Some(content),
        options.show_full(),
    );
    let mut lines = vec![ToolRenderLine::new(
        render.visible_error,
        ToolRenderTone::Error,
    )];
    if render.hidden_lines > 0 {
        lines.push(ToolRenderLine::new(
            format!(
                "… +{} {} ({} to see all)",
                render.hidden_lines,
                if render.hidden_lines == 1 {
                    "line"
                } else {
                    "lines"
                },
                options.transcript_shortcut,
            ),
            ToolRenderTone::Inactive,
        ));
    }
    lines
}

fn status_tone(status: ToolResultStatus) -> ToolRenderTone {
    // Generic success fallbacks use default text color (official has no
    // `color="success"` on `{tool} completed`). Keep Success only for Agent
    // Prompt:/Response: labels which officially use `color="success"` — those
    // labels are emitted by `agent_tool::ui::push_agent_prompt_lines` /
    // `push_agent_response_lines`, not from here.
    match status {
        ToolResultStatus::Success => ToolRenderTone::Normal,
        ToolResultStatus::Error => ToolRenderTone::Error,
        ToolResultStatus::Rejected => ToolRenderTone::Warning,
        ToolResultStatus::Canceled => ToolRenderTone::Inactive,
    }
}

/// Whether a tool's text carries SGR/OSC escapes. CC's `<Text>` parses them
/// into styles; iocraft's `Text` strips them, so such text mounts `Ansi`.
pub(crate) fn contains_ansi_escape(content: &str) -> bool {
    content.contains("\x1b[") || content.contains("\x1b]")
}

// ─── Recorded tool-result routing ─────────────────────────────────────────
// Maps to: CC `components/messages/UserToolResultMessage/UserToolResultMessage.tsx`
// (:32) content-prefix routing (CANCEL_MESSAGE / REJECT_MESSAGE /
// INTERRUPT_MESSAGE_FOR_TOOL_USE / is_error) plus the Success/Error/Reject
// leaf components (`UserToolSuccessMessage.tsx`:38, `UserToolErrorMessage.tsx`:33,
// `UserToolRejectMessage.tsx`:24).

pub(crate) fn success_tool_result_is_nonvisual(
    tool_name: &str,
    tool_use_result: Option<&serde_json::Value>,
) -> bool {
    let lower = tool_name.to_ascii_lowercase();
    match lower.as_str() {
        "taskcreate" => !crate::tools::task_create_tool::ui::renders_success_result(),
        "taskupdate" => !crate::tools::task_update_tool::ui::renders_success_result(),
        "tasklist" => !crate::tools::task_list_tool::ui::renders_success_result(),
        "taskget" => !crate::tools::task_get_tool::ui::renders_success_result(),
        "teamcreate" => !crate::tools::team_create_tool::ui::renders_success_result(),
        "teamdelete" => {
            !crate::tools::team_delete_tool::ui::renders_success_result(true, true, true)
        }
        "sendmessage" => tool_use_result
            .and_then(crate::tools::send_message_tool::ui::parse_result)
            .is_some_and(|view| !crate::tools::send_message_tool::ui::renders_result(&view)),
        // `createMcpAuthTool` defines no renderToolResultMessage. Cold replay
        // has the persisted registry name/output rather than the live Tool
        // object, so retain only the exact generated-name plus output-status
        // projection; ordinary MCP tools named `authenticate` are unaffected.
        _ if lower.starts_with("mcp__") && lower.ends_with("__authenticate") => tool_use_result
            .and_then(|result| result.get("status"))
            .and_then(serde_json::Value::as_str)
            .is_some_and(|status| matches!(status, "auth_url" | "unsupported" | "error")),
        // CC ToolSearchTool / TodoWriteTool: no renderToolResultMessage → null UI.
        "todowrite" | "toolsearch" => true,
        _ => false,
    }
}

/// Whether a live `QueryEvent::Row` tool_result row should be pushed to the
/// transcript UI. Model `tool_result` history is unaffected.
/// Maps to: CC rendering null for a success row whose tool defines no
/// `renderToolResultMessage` (`UserToolSuccessMessage.tsx:86-103`) or whose
/// raw `toolUseResult` is missing / schema-rejected (`:72,81`). CC leaves the
/// message in the list and lets React render nothing; this Rust seam drops
/// the row from the render list — visually identical, and it keeps the
/// row-count/index space the iocraft list depends on.
pub(crate) fn transcript_tool_result_should_emit_ui(
    message: &crate::types::message::RenderableMessage,
    tool_name: Option<&str>,
) -> bool {
    use crate::types::message::RenderableMessageKind;
    match &message.kind {
        RenderableMessageKind::User { message } => match message.first_content_block() {
            Some(crate::types::message::UserContent::ToolResult(tool_result)) => {
                // CC's lookup is two-layered and runs BEFORE any status
                // dispatch (`UserToolResultMessage/utils.tsx:12-19`): the
                // paired tool_use must exist AND `findToolByName` must
                // resolve the name against the session tools; either miss
                // renders the whole row null — error rows included
                // (`UserToolResultMessage.tsx:43-46`). Rows carry no tool
                // name, so the pairing miss arrives here as `None`.
                let Some(tool_name) = tool_name else {
                    return false;
                };
                if !tool_name_resolves(tool_name) {
                    return false;
                }
                if tool_result.derived_status() != ToolResultStatus::Success {
                    return true;
                }
                let raw = tool_result.tool_use_result.as_ref();
                if success_tool_result_is_nonvisual(tool_name, raw) {
                    return false;
                }
                // CC `:72` `!message.toolUseResult` (JS truthiness), then
                // `:80-83` the schema.
                if let Some(parses) = migrated_output_parses(tool_name) {
                    return matches!(raw, Some(raw) if crate::utils::zod::js_to_boolean(raw) && parses(raw));
                }
                true
            }
            _ => true,
        },
        _ => true,
    }
}

/// The second lookup layer — CC `findToolByName(tools, name)` matching the
/// primary name or an alias (`Tool.ts:349-361`). The Rust registry stands in
/// for the session tools array. Declared deviation: any `mcp__*` name
/// resolves, because CC's array holds only the FETCHED dynamic MCP tools and
/// the render layer here has no fetch snapshot — an offline server's tool
/// name renders where CC would null it.
pub(crate) fn tool_name_resolves(tool_name: &str) -> bool {
    crate::services::tools::tool_execution::find_tool_call(tool_name).is_some()
        || crate::services::mcp::utils::is_mcp_tool_name(tool_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_read_success_keeps_raw_output_while_hiding_the_row() {
        // Read output the strict parser rejects: the raw stays on the row for
        // round trips, while the emit gate hides the row exactly as CC's
        // success leaf null-renders a `safeParse` failure
        // (`UserToolSuccessMessage.tsx:80-83`).
        let raw_output = serde_json::json!({
            "type": "text",
            "file": {"filePath": "src/lib.rs", "content": "content", "numLines": 1}
        });
        assert!(crate::tools::file_read_tool::parse_output(&raw_output).is_none());

        let tool_result = crate::types::message::ToolResult {
            tool_use_id: crate::types::ids::ToolUseId("toolu-read-malformed".to_string()),
            content: "1\tcontent".to_string(),
            is_error: false,
            content_blocks: Vec::new(),
            tool_use_result: Some(raw_output.clone()),
        };
        assert_eq!(tool_result.tool_use_result.as_ref(), Some(&raw_output));
        let message = crate::types::message::RenderableMessage::user_block(
            "malformed-read-result",
            crate::types::message::UserContent::ToolResult(tool_result),
        );
        assert!(!transcript_tool_result_should_emit_ui(
            &message,
            Some("Read")
        ));
    }

    /// Maps to: CC `UserToolResultMessage/utils.tsx:12-19` — the lookup is
    /// two-layered and precedes status dispatch: a pairing miss OR a
    /// `findToolByName` miss nulls the whole row, error rows included
    /// (`UserToolResultMessage.tsx:43-46`).
    #[test]
    fn registry_miss_hides_the_row_for_every_status_like_official() {
        let row = |is_error: bool| {
            crate::types::message::RenderableMessage::user_block(
                "registry-miss-row",
                crate::types::message::UserContent::ToolResult(crate::types::message::ToolResult {
                    tool_use_id: crate::types::ids::ToolUseId("toolu-x".to_string()),
                    content: if is_error {
                        "<tool_use_error>boom</tool_use_error>".to_string()
                    } else {
                        "ok".to_string()
                    },
                    is_error,
                    content_blocks: Vec::new(),
                    tool_use_result: None,
                }),
            )
        };

        // Any mcp__* name resolves (declared deviation: no fetch snapshot at
        // render, so offline servers' names pass where CC would null).
        assert!(transcript_tool_result_should_emit_ui(
            &row(true),
            Some("mcp__linear__list_issues")
        ));
    }

    /// Maps to: CC hanging `outputSchema` on each Tool and the render layer
    /// resolving it by name (`UserToolSuccessMessage.tsx:80`). Every name in
    /// the table must reach a parser that accepts that tool's real output and
    /// rejects a malformed one.
    #[test]
    fn migrated_output_parsers_accept_official_shapes_and_reject_malformed() {
        let read_ok = serde_json::json!({
            "type": "text",
            "file": {
                "filePath": "src/lib.rs",
                "content": "line",
                "numLines": 1,
                "startLine": 1,
                "totalLines": 1
            }
        });
        let read_bad = serde_json::json!({"type": "text", "file": {"filePath": "src/lib.rs"}});
        let parses = migrated_output_parses("Read").expect("Read is in the table");
        assert!(parses(&read_ok));
        assert!(!parses(&read_bad));

        // Aliases resolve to the same parser as their canonical name
        // (Task/Agent, KillShell/TaskStop, Brief/SendUserMessage,
        // BashOutput/TaskOutput).
        for (alias, canonical) in [
            ("Task", "Agent"),
            ("KillShell", "TaskStop"),
            ("Brief", "SendUserMessage"),
            ("BashOutput", "TaskOutput"),
        ] {
            assert!(
                migrated_output_parses(alias).is_some(),
                "alias {alias} must resolve"
            );
            assert!(
                migrated_output_parses(canonical).is_some(),
                "canonical {canonical} must resolve"
            );
        }

        // Any `mcp__*` name resolves through the MCP arm.
        assert!(migrated_output_parses("mcp__linear__list_issues").is_some());

        // A name with no parser falls through to the generic tail rather than
        // being gated.
        assert!(migrated_output_parses("NoSuchTool").is_none());
    }

    #[test]
    fn recovered_write_tool_use_result_retains_original_file_and_git_diff() {
        // No Write display shape — the cold projection is Generic and the
        // raw parses back through the tool's own schema, keeping
        // originalFile and gitDiff intact.
        let raw = serde_json::json!({
            "type": "update",
            "filePath": "src/a.rs",
            "content": "new",
            "originalFile": "old",
            "structuredPatch": [],
            "gitDiff": {
                "filename": "src/a.rs",
                "status": "modified",
                "additions": 1,
                "deletions": 1,
                "changes": 2,
                "patch": "@@ -1 +1 @@\n-old\n+new\n",
                "repository": "owner/repository"
            }
        });
        let output =
            crate::tools::file_write_tool::ui::parse_output(&raw).expect("write raw parses");
        assert_eq!(output.original_file.as_deref(), Some("old"));
        let diff = output.git_diff.expect("gitDiff survives");
        assert_eq!(
            diff.status,
            crate::utils::git_diff::ToolUseDiffStatus::Modified
        );
        assert_eq!((diff.additions, diff.deletions), (1, 1));
        assert_eq!(diff.repository.as_deref(), Some("owner/repository"));
    }

    #[test]
    fn user_tool_result_ansi_output_inherits_error_color_after_sgr_reset() {
        let theme = *crate::utils::theme::current();
        let canvas = element! {
            ContextProvider(value: Context::owned(theme)) {
                UserToolResultMessage(
                    tool_name: "Bash".to_string(),
                    is_error: true,
                    // Error rendering consumes the model-facing tool_result
                    // content, not the success-only raw `toolUseResult`.
                    content: "\x1b[32mgreen\x1b[0m plain".to_string(),                    tool_use_result: Some(serde_json::Value::String(
                        "\x1b[32mgreen\x1b[0m plain".to_string(),
                    )),
                    verbose: true,
                    is_transcript_mode: false,
                )
            }
        }
        .render(None);

        let text = canvas.to_string();
        assert!(text.contains("Error: green plain"), "canvas=\n{text:?}");
        // The gutter is MessageResponse's five columns (`  ⎿ ` + NBSP), so
        // `Error: ` fills columns 5-11, `green` starts at 12 and the reset
        // `plain` at 18.
        assert!(
            canvas
                .resolved_text_style(12, 0)
                .is_some_and(|style| style.color == Some(Color::DarkGreen)),
            "canvas=\n{text:?}\nstyle at 12: {:?}",
            canvas.resolved_text_style(12, 0)
        );
        assert!(
            canvas
                .resolved_text_style(18, 0)
                .is_some_and(|style| style.color == Some(theme.error))
        );
    }
}
