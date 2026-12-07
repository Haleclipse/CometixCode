//! Maps to: CC `components/messages/UserPromptMessage.tsx:1-119`.

use super::highlighted_thinking_text::HighlightedThinkingText;
use crate::components::message_actions::MessageActionsSelectedContext;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

const MAX_DISPLAY_CHARS: usize = 10_000;
const TRUNCATE_HEAD_CHARS: usize = 2_500;
const TRUNCATE_TAIL_CHARS: usize = 2_500;

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn utf16_slice(text: &str, start: usize, end: usize) -> String {
    let units = text.encode_utf16().collect::<Vec<_>>();
    String::from_utf16_lossy(&units[start.min(units.len())..end.min(units.len())])
}

pub fn truncate_prompt_for_display(text: &str) -> String {
    let length = utf16_len(text);
    if length <= MAX_DISPLAY_CHARS {
        return text.to_string();
    }
    let head = utf16_slice(text, 0, TRUNCATE_HEAD_CHARS);
    let tail_start = length.saturating_sub(TRUNCATE_TAIL_CHARS);
    let tail = utf16_slice(text, tail_start, length);
    let hidden_section = utf16_slice(text, TRUNCATE_HEAD_CHARS, tail_start);
    let hidden_lines = hidden_section.matches('\n').count();
    format!("{head}\n… +{hidden_lines} lines …\n{tail}")
}

/// Maps to: CC `Props` (`:14-19`).
#[derive(Default, Props)]
pub struct UserPromptMessageProps {
    pub content: String,
    pub add_margin: bool,
    pub is_transcript_mode: bool,
    pub timestamp: Option<String>,
}

#[component]
pub fn UserPromptMessage(
    props: &UserPromptMessageProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
    let theme = hooks.use_context::<Theme>();
    // CC `:39-68`: the brief layout reads the store itself — REPL's
    // `viewedTeammateTask ? false : isBriefOnly` override is replicated by
    // reading `viewingAgentTaskId` — with the hooks inside the build-feature
    // ternaries (constant for the process, so the hook order is stable).
    let brief_feature =
        feature_enabled(FeatureFlag::Kairos) || feature_enabled(FeatureFlag::KairosBrief);
    let is_brief_only = if brief_feature {
        crate::state::app_state::use_app_state(&mut hooks, |state| state.is_brief_only)
    } else {
        false
    };
    let viewing_agent_task = if brief_feature {
        crate::state::app_state::use_app_state(&mut hooks, |state| {
            use crate::utils::process_env::JsTruthy;
            state.viewing_agent_task_id.as_deref().truthy().is_some()
        })
    } else {
        false
    };
    // Hoisted to mount time: a per-message component.
    let brief_env_enabled = if brief_feature {
        hooks.use_memo(
            || {
                crate::utils::env_utils::is_env_truthy(
                    crate::utils::process_env::var("CLAUDE_CODE_BRIEF").as_deref(),
                )
            },
            (),
        )
    } else {
        false
    };
    let use_brief_layout = brief_feature
        && (crate::bootstrap::state::get_kairos_active()
            || (crate::bootstrap::state::get_user_msg_opt_in()
                && (brief_env_enabled || feature_enabled(FeatureFlag::KairosBriefEntitlement))))
        && is_brief_only
        && !props.is_transcript_mode
        && !viewing_agent_task;

    // CC `:94-97`.
    if props.content.is_empty() {
        crate::utils::log::log_error(crate::utils::log::LogError::new(
            "No content found in user prompt message",
        ));
        return element! { Fragment }.into_any();
    }

    let is_selected = hooks
        .try_use_context::<MessageActionsSelectedContext>()
        .is_some_and(|context| context.0);
    let display_text = truncate_prompt_for_display(&props.content);
    let background = if is_selected {
        Some(theme.message_actions_bg)
    } else if use_brief_layout {
        None
    } else {
        Some(theme.user_message_bg)
    };

    element! {
        View(
            flex_direction: FlexDirection::Column,
            margin_top: if props.add_margin { 1u32 } else { 0u32 },
            padding_right: if use_brief_layout { 0u32 } else { 1u32 },
            background_color: background,
        ) {
            HighlightedThinkingText(
                text: display_text,
                use_brief_layout: use_brief_layout,
                timestamp: if use_brief_layout { props.timestamp.clone() } else { None },
            )
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::feature_flags::FeatureFlag;
    use crate::utils::test_env::{
        EnvVarGuard, FeatureOverrideGuard, TEST_ENV_LOCK, UserMsgOptInGuard,
    };

    #[test]
    fn prompt_truncation_keeps_official_utf16_head_tail_and_line_count() {
        let text = format!("{}\n{}\nquestion", "a".repeat(6_000), "b".repeat(6_000));
        let display = truncate_prompt_for_display(&text);
        assert!(display.starts_with(&"a".repeat(TRUNCATE_HEAD_CHARS)));
        assert!(display.contains("… +1 lines …"));
        assert!(display.ends_with("question"));
        assert!(utf16_len(&display) < MAX_DISPLAY_CHARS);
    }

    #[test]
    fn prompt_truncation_counts_astral_text_like_javascript_length() {
        let text = "😀".repeat(5_001);
        let display = truncate_prompt_for_display(&text);
        assert!(display.contains("… +0 lines …"));
    }

    /// The row's view of the store: brief-only or not, an agent viewed or not.
    #[derive(Clone, Copy, Default)]
    struct RowView {
        brief_only: bool,
        viewing_agent: bool,
        selected: bool,
        transcript: bool,
    }

    fn render_prompt(view: RowView) -> Canvas {
        let mut state = crate::state::app_state_store::AppState::default();
        state.is_brief_only = view.brief_only;
        state.viewing_agent_task_id = view.viewing_agent.then(|| "agent-1".to_string());
        let row = element! {
            crate::state::app_state::AppStateProvider(
                initial_state: Some(state),
                children: crate::state::app_state::ProviderChildren::new(move || element! {
                    UserPromptMessage(content: "hello".to_string(), is_transcript_mode: view.transcript)
                }.into_any()),
            )
        }
        .into_any();
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                ContextProvider(value: Context::owned(MessageActionsSelectedContext(view.selected))) {
                    #(Some(row))
                }
            }
        }
        .render(Some(80))
    }

    /// An opted-in, entitled session (`CLAUDE_CODE_BRIEF` entitles); the
    /// caller holds `TEST_ENV_LOCK`.
    fn opted_in() -> (EnvVarGuard, UserMsgOptInGuard) {
        (
            EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1"),
            UserMsgOptInGuard::set(true),
        )
    }

    fn uses_brief_layout(canvas: &Canvas) -> bool {
        let text = canvas.to_string();
        text.contains("You") && !text.contains("❯ hello")
    }

    /// The `❯` prompt layout, positively — an empty canvas is neither.
    fn uses_prompt_layout(canvas: &Canvas) -> bool {
        let text = canvas.to_string();
        text.contains("❯ hello") && !text.contains("You")
    }

    /// CC `:51-68`, `:99-122` with KAIROS_BRIEF on, as in the production
    /// build: an opted-in brief-only view lays the prompt out as a `You`
    /// label with no message background; selection still paints its own.
    #[test]
    fn selected_and_brief_background_rules_match_official_parent() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _session = opted_in();
        let theme = *crate::utils::theme::current();
        let selected = render_prompt(RowView {
            brief_only: true,
            selected: true,
            ..RowView::default()
        });
        assert_eq!(
            selected.cell(0, 0).and_then(|cell| cell.background_color),
            Some(theme.message_actions_bg)
        );

        let brief = render_prompt(RowView {
            brief_only: true,
            ..RowView::default()
        });
        assert_eq!(
            brief.cell(0, 0).and_then(|cell| cell.background_color),
            None
        );
        assert!(uses_brief_layout(&brief), "canvas=\n{brief}");
    }

    // The brief layout needs the brief-only view, the opt-in with its
    // entitlement, the prompt screen, and no agent in view: one test each.

    #[test]
    fn no_brief_layout_without_the_opt_in() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _brief = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = UserMsgOptInGuard::set(false);
        let canvas = render_prompt(RowView {
            brief_only: true,
            ..RowView::default()
        });
        assert!(uses_prompt_layout(&canvas), "canvas=\n{canvas}");
        assert_eq!(
            canvas.cell(0, 0).and_then(|cell| cell.background_color),
            Some(crate::utils::theme::current().user_message_bg)
        );
    }

    #[test]
    fn no_brief_layout_without_the_entitlement() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _brief = EnvVarGuard::unset("CLAUDE_CODE_BRIEF");
        let _opt_in = UserMsgOptInGuard::set(true);
        let canvas = render_prompt(RowView {
            brief_only: true,
            ..RowView::default()
        });
        assert!(uses_prompt_layout(&canvas), "canvas=\n{canvas}");
    }

    #[test]
    fn no_brief_layout_outside_the_brief_only_view() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _session = opted_in();
        let canvas = render_prompt(RowView::default());
        assert!(uses_prompt_layout(&canvas), "canvas=\n{canvas}");
    }

    #[test]
    fn no_brief_layout_on_the_transcript() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _session = opted_in();
        let canvas = render_prompt(RowView {
            brief_only: true,
            transcript: true,
            ..RowView::default()
        });
        assert!(uses_prompt_layout(&canvas), "canvas=\n{canvas}");
    }

    #[test]
    fn no_brief_layout_with_an_agent_in_view() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _session = opted_in();
        let canvas = render_prompt(RowView {
            brief_only: true,
            viewing_agent: true,
            ..RowView::default()
        });
        assert!(uses_prompt_layout(&canvas), "canvas=\n{canvas}");
    }

    /// The entitlement can come from GrowthBook `tengu_kairos_brief` (the
    /// table entry, off in the production build) instead of the variable.
    #[test]
    fn the_brief_layout_takes_the_growthbook_entitlement_too() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _entitlement = FeatureOverrideGuard::set(FeatureFlag::KairosBriefEntitlement, true);
        let _brief = EnvVarGuard::unset("CLAUDE_CODE_BRIEF");
        let _opt_in = UserMsgOptInGuard::set(true);
        let canvas = render_prompt(RowView {
            brief_only: true,
            ..RowView::default()
        });
        assert!(uses_brief_layout(&canvas), "canvas=\n{canvas}");
    }

    /// Without the brief build features the view is never consulted. Set
    /// before the row mounts.
    #[test]
    fn no_brief_layout_without_the_brief_build_features() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _kairos = FeatureOverrideGuard::set(FeatureFlag::Kairos, false);
        let _feature = FeatureOverrideGuard::set(FeatureFlag::KairosBrief, false);
        let _session = opted_in();
        let canvas = render_prompt(RowView {
            brief_only: true,
            ..RowView::default()
        });
        assert!(uses_prompt_layout(&canvas), "canvas=\n{canvas}");
    }

    /// And the store is never read: as in CC's external build, which never
    /// calls `useAppState` here, the row mounts with no provider at all.
    #[test]
    fn the_row_reads_no_store_without_the_brief_build_features() {
        let _kairos = FeatureOverrideGuard::set(FeatureFlag::Kairos, false);
        let _feature = FeatureOverrideGuard::set(FeatureFlag::KairosBrief, false);
        let canvas = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                UserPromptMessage(content: "hello".to_string())
            }
        }
        .render(Some(80));
        assert!(uses_prompt_layout(&canvas), "canvas=\n{canvas}");
    }
}
