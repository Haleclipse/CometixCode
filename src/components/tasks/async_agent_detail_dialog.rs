//! Maps to: CC `components/tasks/AsyncAgentDetailDialog.tsx:1-200`.

use super::task_status_utils::{
    TaskStatus, TaskStatusOptions, get_task_status_color, get_task_status_icon,
};
use crate::components::design_system::dialog::Dialog;
use crate::components::messages::user_plan_message::UserPlanMessage;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AsyncAgentDetailData {
    pub agent_type: Option<String>,
    pub description: String,
    pub prompt: String,
    pub status: TaskStatus,
    pub elapsed: String,
    pub token_count: Option<u64>,
    pub tool_use_count: Option<usize>,
    pub recent_activities: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone, Copy)]
enum Action {
    Done,
    Back,
    Stop,
}

#[derive(Default, Props)]
pub struct AsyncAgentDetailDialogProps<'a> {
    pub agent: Option<AsyncAgentDetailData>,
    pub on_done: HandlerMut<'a, ()>,
    pub on_kill_agent: HandlerMut<'a, ()>,
    pub on_back: HandlerMut<'a, ()>,
}

#[component]
pub fn AsyncAgentDetailDialog<'a>(
    props: &mut AsyncAgentDetailDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // Every hook runs before the absent-agent return, so the hook order never
    // depends on the prop.
    let running = props
        .agent
        .as_ref()
        .is_some_and(|agent| agent.status == TaskStatus::Running);
    // The keys of one read, in order: CC runs every one's handler.
    let mut pending = hooks.use_state(Vec::<Action>::new);
    let actions = if pending.read().is_empty() {
        Vec::new()
    } else {
        std::mem::take(&mut *pending.write())
    };
    for action in actions {
        match action {
            Action::Done => (props.on_done)(()),
            Action::Back if !props.on_back.is_default() => (props.on_back)(()),
            Action::Stop if running && !props.on_kill_agent.is_default() => {
                (props.on_kill_agent)(())
            }
            _ => {}
        }
    }
    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    // CC `:46-52`.
    use_keybinding(
        &mut hooks,
        runtime,
        "confirm:yes",
        ContextName::Confirmation,
        || true,
        move || {
            pending.write().push(Action::Done);
            true
        },
    );
    // CC `:59-69` `handleKeyDown`, the dialog's raw `onKeyDown`. CC's
    // `e.key` (`ink/events/keyboard-event.ts:33-52`) is ' ' only for a space
    // with no modifier, 'left' under any modifier, and a letter's own name
    // under Ctrl (and under Alt as CSI-u terminals report it; the legacy
    // ESC-prefixed Alt, which CC leaves as the raw sequence, reads the same
    // here); its `preventDefault` stops nothing else from hearing the key.
    let has_back = !props.on_back.is_default();
    let can_kill = running && !props.on_kill_agent.is_default();
    hooks.use_propagated_terminal_events(move |event| {
        let TerminalEvent::Key(key) = event.event() else {
            return;
        };
        if key.kind == KeyEventKind::Release {
            return;
        }
        let action = match key.code {
            KeyCode::Char(' ') if key.modifiers.is_empty() => Action::Done,
            KeyCode::Left if has_back => Action::Back,
            KeyCode::Char('x') if can_kill => Action::Stop,
            _ => return,
        };
        pending.write().push(action);
    });
    let Some(agent) = props.agent.clone() else {
        return element! { Fragment }.into_any();
    };
    let theme = hooks.use_context::<Theme>();
    let status = if agent.status == TaskStatus::Running {
        None
    } else {
        let label = match agent.status {
            TaskStatus::Completed => "Completed",
            TaskStatus::Failed => "Failed",
            TaskStatus::Killed => "Stopped",
            TaskStatus::Pending => "Pending",
            TaskStatus::Running => "Running",
        };
        Some(format!(
            "{} {label} · ",
            get_task_status_icon(agent.status, TaskStatusOptions::default())
        ))
    };
    let subtitle = format!(
        "{}{}{}{}",
        status.unwrap_or_default(),
        agent.elapsed,
        agent
            .token_count
            .filter(|count| *count > 0)
            .map(|count| format!(" · {} tokens", crate::utils::format::format_number(count)))
            .unwrap_or_default(),
        agent
            .tool_use_count
            .filter(|count| *count > 0)
            .map(|count| format!(" · {count} {}", if count == 1 { "tool" } else { "tools" }))
            .unwrap_or_default()
    );
    let plan = crate::utils::messages::extract_tag(&agent.prompt, "plan");
    let display_prompt = if agent.prompt.chars().count() > 300 {
        format!("{}…", agent.prompt.chars().take(297).collect::<String>())
    } else {
        agent.prompt.clone()
    };
    let activities = agent.recent_activities.iter().enumerate().map(|(index, activity)| {
        let last = index + 1 == agent.recent_activities.len();
        element! { Text(content: format!("{} {activity}", if last { "›" } else { " " }), dim: !last, wrap: TextWrap::Truncate) }
    }).collect::<Vec<_>>();
    let guide = format!(
        "{}Esc/Enter/Space to close{}",
        if props.on_back.is_default() {
            ""
        } else {
            "← to go back · "
        },
        if agent.status == TaskStatus::Running && !props.on_kill_agent.is_default() {
            " · x to stop"
        } else {
            ""
        }
    );
    let done = pending;
    element! {
        Dialog(
            title: format!("{} › {}", agent.agent_type.as_deref().unwrap_or("agent"), if agent.description.is_empty() { "Async agent" } else { &agent.description }),
            subtitle: Some(subtitle), color: Some(theme.background), input_guide: Some(guide),
            on_cancel: move |_| { let mut done = done; done.write().push(Action::Done); },
        ) {
            View(flex_direction: FlexDirection::Column) {
                #((agent.status == TaskStatus::Running && !activities.is_empty()).then(|| element! { View(flex_direction: FlexDirection::Column) {
                    Text(content: "Progress".to_string(), weight: Weight::Bold, dim: true) #(activities)
                }}))
                #(plan.map(|content| element! { View(margin_top: 1u32) { UserPlanMessage(content: content, add_margin: false) } }).or_else(|| Some(element! { View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                    Text(content: "Prompt".to_string(), weight: Weight::Bold, dim: true) Text(content: display_prompt)
                }})))
                #((agent.status == TaskStatus::Failed).then(|| agent.error.clone()).flatten().map(|error| element! { View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                    Text(content: "Error".to_string(), weight: Weight::Bold, color: get_task_status_color(&theme, TaskStatus::Failed, TaskStatusOptions::default())) Text(content: error, color: theme.error)
                }}))
            }
        }
    }.into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn running_progress_and_failed_error_shapes_render() {
        let theme = *crate::utils::theme::current();
        let running = AsyncAgentDetailData {
            description: "review".to_string(),
            prompt: "do work".to_string(),
            status: TaskStatus::Running,
            elapsed: "12s".to_string(),
            recent_activities: vec!["Read(a.rs)".to_string(), "Edit(a.rs)".to_string()],
            ..Default::default()
        };
        let text = element! { ContextProvider(value: Context::owned(theme)) { AsyncAgentDetailDialog(agent: Some(running)) } }.render(Some(100)).to_string();
        assert!(text.contains("agent › review"));
        assert!(text.contains("Progress"));
        assert!(text.contains("› Edit(a.rs)"));
        let failed = AsyncAgentDetailData {
            prompt: "x".to_string(),
            status: TaskStatus::Failed,
            elapsed: "1s".to_string(),
            error: Some("boom".to_string()),
            ..Default::default()
        };
        let text = element! { ContextProvider(value: Context::owned(theme)) { AsyncAgentDetailDialog(agent: Some(failed)) } }.render(Some(100)).to_string();
        assert!(text.contains("Failed"));
        assert!(text.contains("Error"));
        assert!(text.contains("boom"));
    }
}
