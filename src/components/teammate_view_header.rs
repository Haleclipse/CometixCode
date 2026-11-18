//! Maps to: CC `components/TeammateViewHeader.tsx`.
//!
//! Header shown when viewing a teammate's transcript: the teammate's name in
//! its color, the exit hint, and the teammate's prompt. REPL mounts it right
//! above the prompt screen's `Messages` (`REPL.tsx:6159`); it selects the
//! viewed teammate from AppState itself, as CC does, so it renders nothing
//! for the leader's view and for a viewed local agent.

use crate::components::design_system::keyboard_shortcut_hint::{
    KeyboardShortcutHint, KeyboardShortcutHintStyleContext,
};
use crate::components::offscreen_freeze::OffscreenFreeze;
use crate::state::app_state::use_app_state;
use crate::state::selectors::get_viewed_teammate_task;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Maps to: CC `components/TeammateViewHeader.tsx#TeammateViewHeader`.
#[component]
pub fn TeammateViewHeader(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    // CC `:14` — `useAppState(s => getViewedTeammateTask(s))`.
    let viewed_teammate = use_app_state(&mut hooks, |state| {
        get_viewed_teammate_task(state).map(|task| {
            (
                task.identity.agent_name.clone(),
                task.identity.color.clone(),
                task.prompt.clone(),
            )
        })
    });
    let theme = *hooks.use_context::<Theme>();

    // CC `:16-18`.
    let Some((agent_name, color, prompt)) = viewed_teammate else {
        return element! { Fragment }.into_any();
    };

    // CC `:20` — `toInkColor(viewedTeammate.identity.color)`.
    let name_color = crate::utils::iocraft_color::to_iocraft_color(color.as_deref(), theme);
    // CC `<Text dimColor>` resolves to the theme's inactive foreground
    // (`ThemedText.tsx:108-113`); the hint inside it inherits that color.
    let dim_color = theme.inactive;

    element! {
        OffscreenFreeze {
            View(flex_direction: FlexDirection::Column, margin_bottom: 1u32) {
                View(flex_direction: FlexDirection::Row) {
                    Text(content: "Viewing ".to_string(), wrap: TextWrap::NoWrap)
                    Text(
                        content: format!("@{agent_name}"),
                        color: name_color,
                        weight: Weight::Bold,
                        wrap: TextWrap::NoWrap,
                    )
                    Text(content: " · ".to_string(), color: dim_color, wrap: TextWrap::NoWrap)
                    ContextProvider(value: Context::owned(KeyboardShortcutHintStyleContext {
                        color: Some(dim_color),
                        ..Default::default()
                    })) {
                        KeyboardShortcutHint(shortcut: "esc".to_string(), action: "return".to_string())
                    }
                }
                Text(content: prompt, color: dim_color, wrap: TextWrap::Wrap)
            }
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::app_state_store::AppState;
    use crate::state::store::AppStore;
    use crate::tasks::types::TaskState;
    use std::sync::Arc;

    fn render(state: AppState) -> Canvas {
        let store = AppStore::new(state, None);
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        TeammateViewHeader
                    }.into_any()),
                )
            }
        }
        .render(Some(100))
    }

    fn with_task(task: TaskState, viewing: bool) -> AppState {
        let mut state = AppState::default();
        let id = task.id().to_string();
        Arc::make_mut(&mut state.tasks).insert(id.clone(), Arc::new(task));
        if viewing {
            state.viewing_agent_task_id = Some(id);
        }
        state
    }

    fn teammate() -> TaskState {
        let mut task =
            crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                "t-worker", "worker", "team",
            );
        task.identity.color = Some("blue".to_string());
        task.prompt = "Investigate failures".to_string();
        TaskState::InProcessTeammate(task)
    }

    #[test]
    fn teammate_view_header_renders_nothing_for_the_leader_or_a_local_agent() {
        assert_eq!(render(with_task(teammate(), false)).to_string().trim(), "");
        let local_agent =
            crate::tasks::local_agent_task::local_agent_task_state_for_test("a-1", "running");
        assert_eq!(
            render(with_task(TaskState::LocalAgent(local_agent), true))
                .to_string()
                .trim(),
            ""
        );
    }

    /// CC `:22-35`: the name in the teammate's color and bold, then `<Text
    /// dimColor>` around ` · ` and the hint, and the prompt on its own line in
    /// `dimColor` — the theme's inactive foreground, not SGR dim.
    #[test]
    fn teammate_view_header_renders_name_hint_and_prompt_in_the_official_colors() {
        let theme = *crate::utils::theme::current();
        let canvas = render(with_task(teammate(), true));
        let text = canvas.to_string();
        let lines = text.lines().collect::<Vec<_>>();
        assert_eq!(
            lines[0].trim_end(),
            "Viewing @worker · esc to return",
            "canvas=\n{text}"
        );
        assert_eq!(
            lines[1].trim_end(),
            "Investigate failures",
            "canvas=\n{text}"
        );

        let name = canvas
            .resolved_text_style("Viewing ".len(), 0)
            .expect("name style");
        assert_eq!(name.color, Some(theme.agent_blue));
        assert_eq!(name.weight, Weight::Bold);
        let plain = canvas.resolved_text_style(0, 0).expect("label style");
        assert_eq!(plain.color, None);
        for x in [
            "Viewing @worker ".len(),
            "Viewing @worker · ".chars().count(),
            "Viewing @worker · esc to ".chars().count(),
        ] {
            let style = canvas.resolved_text_style(x, 0).expect("dim style");
            assert_eq!(style.color, Some(theme.inactive), "x={x}");
            assert_ne!(style.weight, Weight::Light, "x={x}");
        }
        let prompt = canvas.resolved_text_style(0, 1).expect("prompt style");
        assert_eq!(prompt.color, Some(theme.inactive));
        assert_ne!(prompt.weight, Weight::Light);
    }
}
