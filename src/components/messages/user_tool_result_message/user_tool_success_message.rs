//! Maps to: CC `components/messages/UserToolResultMessage/UserToolSuccessMessage.tsx`.

use super::utils::{ToolRenderBackground, ToolRenderOptions, ToolRenderTone};
use super::{
    contains_ansi_escape, official_file_result_element, render_tool_result_lines_for_result,
    success_tool_result_is_nonvisual,
};
use crate::components::ctrl_o_to_expand::use_ctrl_o_to_expand;
use crate::components::shell::use_expand_shell_output;
use crate::components::structured_diff::color_diff::SyntaxHighlightTheme;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_shortcut_display::use_shortcut_display;
use crate::state::app_state::use_app_state;
use crate::tools::brief_tool::ui::BriefToolResultMessage;
use crate::types::message::ToolResultStatus;
use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
use crate::utils::theme::Theme;
use iocraft::components::InVirtualListContext;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct UserToolSuccessMessageProps {
    pub tool_name: String,
    pub content: String,
    /// Maps to: CC `message.toolUseResult` — the raw per-tool output the
    /// success renderer parses with the tool's own schema
    /// (`UserToolSuccessMessage.tsx:80`); the by-tool-name dispatch reads it.
    pub tool_use_result: Option<serde_json::Value>,
    /// Maps to: CC `options.input` — the paired tool_use input resolved from
    /// the lookups (`UserToolSuccessMessage.tsx:97`).
    pub tool_input: Option<serde_json::Value>,
    /// Maps to: CC `progressMessagesForMessage` (`UserToolSuccessMessage.tsx:89`).
    pub progress_messages: Vec<crate::types::message::ToolUseProgressMessage>,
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
    // Maps to CC OutputLine `shouldShowFull = verbose || expandShellOutput`.
    let expand_shell_output = use_expand_shell_output(&mut hooks);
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
    let in_virtual_list = hooks.try_use_context::<InVirtualListContext>().is_some();

    // CC ToolSearch/TodoWrite have no renderToolResultMessage → success is null.
    if success_tool_result_is_nonvisual(&props.tool_name, props.tool_use_result.as_ref()) {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    }

    let text = props.content.trim().to_string();
    // CC `UserToolSuccessMessage.tsx:86-99` `tool.renderToolResultMessage?.()`;
    // the Agent body lives with its owner (`tools/AgentTool/UI.tsx:325-470`).
    if let Some(agent_transcript) = crate::tools::agent_tool::ui::render_tool_result_message(
        &props.tool_name,
        props.tool_use_result.as_ref(),
        &props.progress_messages,
        ToolResultStatus::Success,
        props.verbose,
        props.is_transcript_mode,
    ) {
        return agent_transcript;
    }
    // Brief renders from the raw `toolUseResult` on the row, resolved by
    // tool name exactly as CC's per-tool renderToolResultMessage is
    // (SendUserMessage is the tool name; Brief is its legacy alias).
    if props.tool_name.eq_ignore_ascii_case("SendUserMessage")
        || props.tool_name.eq_ignore_ascii_case("Brief")
    {
        let Some(output) = props
            .tool_use_result
            .as_ref()
            .and_then(crate::tools::brief_tool::ui::parse_output)
        else {
            // No raw, or output the schema rejects — CC's success leaf
            // returns null (`UserToolSuccessMessage.tsx:72,81`).
            return element! { View(width: 0u32, height: 0u32) }.into_any();
        };
        let Some(rendered) = crate::tools::brief_tool::ui::render_tool_result_message(
            &output,
            crate::tools::brief_tool::ui::BriefRenderOptions {
                is_transcript_mode: props.is_transcript_mode,
                is_brief_only,
            },
        ) else {
            return element! { View(width: 0u32, height: 0u32) }.into_any();
        };
        return element! { BriefToolResultMessage(rendered) }.into_any();
    }
    // The file tools render their success element from the raw
    // `toolUseResult`, resolved by tool name — CC's per-tool render runs
    // unconditionally: UserToolSuccessMessage.tsx:86-99 always calls
    // `tool.renderToolResultMessage`, and FileEditTool's implementation
    // (UI.tsx:92) destructures `{ style, verbose }` only; `isTranscriptMode`
    // is passed but ignored.
    if let Some(element) = official_file_result_element(
        &props.tool_name,
        ToolResultStatus::Success,
        props.tool_use_result.as_ref(),
        props.tool_input.as_ref(),
        props.verbose,
        props.style.as_deref(),
    ) {
        return element;
    }
    // Official `expandShellOutput` only affects Bash/PowerShell OutputLine.
    // Those tools carry no display variant, so the gate keys on the tool
    // name, as CC's per-tool render does.
    let shell_verbose = props.verbose
        || (expand_shell_output
            && (props.tool_name.eq_ignore_ascii_case("Bash")
                || props.tool_name.eq_ignore_ascii_case("PowerShell")));
    // Grep and Glob no longer carry display variants, so the
    // SearchResultSummary wrap behavior keys on the tool name, as CC's
    // per-tool render does (Glob reuses Grep's renderer, GlobTool/UI.tsx:56).
    let search_result_gutter = props.tool_name.eq_ignore_ascii_case("Grep")
        || props.tool_name.eq_ignore_ascii_case("Glob");
    let lines = render_tool_result_lines_for_result(
        &props.tool_name,
        ToolResultStatus::Success,
        &text,
        props.tool_use_result.as_ref(),
        props.tool_input.as_ref(),
        &props.progress_messages,
        ToolRenderOptions {
            verbose: shell_verbose,
            is_transcript_mode: props.is_transcript_mode,
            terminal_width: terminal_width as usize,
            syntax_highlighting: true,
            syntax_theme: SyntaxHighlightTheme::from_theme(*theme),
            transcript_shortcut,
            ctrl_o_to_expand,
            in_virtual_list,
        },
    );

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
                };
                let background_color = line.background.map(|background| match background {
                    ToolRenderBackground::DiffAdded => theme.diff_added,
                    ToolRenderBackground::DiffRemoved => theme.diff_removed,
                    ToolRenderBackground::DiffAddedWord => theme.diff_added_word,
                    ToolRenderBackground::DiffRemovedWord => theme.diff_removed_word,
                });
                let has_ansi = contains_ansi_escape(&line.text);
                let line_wrap = if search_result_gutter && props.verbose && idx > 0 {
                    TextWrap::Wrap
                } else {
                    TextWrap::NoWrap
                };
                let dim_text = line.dim;
                let dim_ansi = matches!(line.tone, ToolRenderTone::Inactive) || line.dim;
                element! {
                    View(flex_direction: FlexDirection::Row) {
                        Text(
                            content: if search_result_gutter {
                                if idx == 0 { "  ⎿  ".to_string() } else { "     ".to_string() }
                            } else if idx == 0 {
                                "  ⎿ ".to_string()
                            } else {
                                "    ".to_string()
                            },
                            color: theme.inactive,
                            wrap: TextWrap::NoWrap,
                        )
                        #(if has_ansi {
                            Some(element! {
                                Ansi(content: line.text, color: line_color, dim_color: dim_ansi, wrap: line_wrap)
                            }.into_any())
                        } else if !line.segments.is_empty() {
                            Some(element! {
                                View(flex_direction: FlexDirection::Row) {
                                    #(line.segments.into_iter().map(|segment| {
                                        let segment_background = segment.background.map(|background| match background {
                                            ToolRenderBackground::DiffAdded => theme.diff_added,
                                            ToolRenderBackground::DiffRemoved => theme.diff_removed,
                                            ToolRenderBackground::DiffAddedWord => theme.diff_added_word,
                                            ToolRenderBackground::DiffRemovedWord => theme.diff_removed_word,
                                        }).or(background_color);
                                        let segment_color = segment.foreground.or(line_color);
                                        let segment_dim = dim_text || segment.dim;
                                        element! {
                                            Text(content: segment.text, color: segment_color, background_color: segment_background, dim: segment_dim, bold: segment.bold, wrap: TextWrap::NoWrap)
                                        }
                                    }))
                                }
                            }.into_any())
                        } else {
                            Some(element! {
                                Text(content: line.text, color: line_color, background_color: background_color, dim: dim_text, wrap: line_wrap)
                            }.into_any())
                        })
                    }
                }
            }))
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::app_state_store::AppState;
    use crate::state::store::AppStore;

    fn render_with_provider(is_brief_only: bool, is_transcript_mode: bool) -> String {
        let mut state = AppState::default();
        state.is_brief_only = is_brief_only;
        let store = AppStore::new(state, None);
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        UserToolSuccessMessage(
                            tool_name: "SendUserMessage".to_string(),
                            content: "Message delivered to user.".to_string(),
                            // The raw `toolUseResult` drives the Brief
                            // component (CC call() data, BriefTool.ts:193).
                            tool_use_result: Some(serde_json::json!({
                                "message": "Hello **there**"
                            })),
                            verbose: false,
                            is_transcript_mode: is_transcript_mode,
                        )
                    }.into_any()),
                )
            }
        }
        .render(Some(80))
        .to_string()
    }

    #[test]
    fn user_tool_success_brief_dispatch_matches_official_default_and_transcript_ui() {
        let default = render_with_provider(false, false);
        assert!(default.contains("Hello there"), "canvas=\n{default}");
        assert!(!default.contains(crate::constants::figures::BLACK_CIRCLE));
        assert!(!default.contains("Claude"));

        let transcript = render_with_provider(true, true);
        assert!(transcript.contains("Hello there"), "canvas=\n{transcript}");
        assert!(transcript.contains(crate::constants::figures::BLACK_CIRCLE));
        assert!(!transcript.contains("Claude"));
    }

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

    /// CC `OutputLine.tsx:87-95` with `utils/terminal.ts:103-112`: with colour
    /// on, the fold line is chalk-dim inside the output's `<Ansi>`, under the
    /// output's `<Text color>` — default colour for stdout, the error colour
    /// for stderr.
    #[test]
    fn bash_fold_line_draws_dim_in_the_output_colour_like_official() {
        let previous_level = chalk::stdout_level();
        chalk::set_stdout_level(3);
        let row = crate::state::app_state::test_app_state_root(|| {
            element! {
                UserToolSuccessMessage(
                    tool_name: "Bash".to_string(),
                    tool_use_result: Some(serde_json::json!({
                        "stdout": "o1\no2\no3\no4\no5",
                        "stderr": "e1\ne2\ne3\ne4\ne5",
                        "interrupted": false,
                    })),
                )
            }
            .into_any()
        });
        let canvas = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                #(Some(row))
            }
        }
        .render(Some(80));
        chalk::set_stdout_level(previous_level);
        let text = canvas.to_string();
        let fold_rows = text
            .lines()
            .enumerate()
            .filter(|(_, row)| row.contains("+2 lines"))
            .collect::<Vec<_>>();
        assert_eq!(fold_rows.len(), 2, "canvas=\n{text}");
        let error = crate::utils::theme::current().error;
        for ((y, row), expected_color) in fold_rows.into_iter().zip([None, Some(error)]) {
            let x = row[..row.find('…').expect("fold marker")].chars().count();
            let style = canvas.resolved_text_style(x, y).expect("fold style");
            assert!(style.is_dim(), "row {y}: {style:?}");
            assert_eq!(style.color, expected_color, "row {y}: {style:?}");
        }
    }

    /// CC `:54-58`: KAIROS_BRIEF is on in the production build (SrcRef
    /// `scripts/build.ts:108`), so a brief-only view lays SendUserMessage out
    /// as brief-only, with its label.
    #[test]
    fn user_tool_success_reads_the_brief_only_view_in_the_production_build() {
        let canvas = render_with_provider(true, false);
        assert!(canvas.contains("Hello there"), "canvas=\n{canvas}");
        assert!(canvas.contains("Claude"), "canvas=\n{canvas}");
    }

    /// Without the brief build features the view is never read. Set before
    /// the row mounts.
    #[test]
    fn user_tool_success_ignores_the_brief_only_view_without_the_brief_build_features() {
        let _brief =
            crate::utils::test_env::FeatureOverrideGuard::set(FeatureFlag::KairosBrief, false);
        let canvas = render_with_provider(true, false);
        assert!(canvas.contains("Hello there"), "canvas=\n{canvas}");
        assert!(!canvas.contains("Claude"), "canvas=\n{canvas}");
    }
}
