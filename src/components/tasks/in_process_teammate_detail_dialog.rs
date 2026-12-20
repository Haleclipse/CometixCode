//! Maps to: CC `components/tasks/InProcessTeammateDetailDialog.tsx:1-193`.

use super::task_status_utils::TaskStatus;
use crate::components::design_system::dialog::Dialog;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::utils::theme::Theme;
use crate::utils::truncate::truncate_to_width;
use iocraft::prelude::*;

/// The fields of CC `InProcessTeammateTaskState` this dialog reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TeammateDetailData {
    pub agent_name: String,
    /// CC `teammate.identity.color`, resolved by `toInkColor` at render.
    pub color: Option<String>,
    /// CC `describeTeammateActivity(teammate)`.
    pub activity: String,
    pub prompt: String,
    pub status: TaskStatus,
    /// CC `teammate.startTime` and `teammate.totalPausedMs ?? 0`, for
    /// `useElapsedTime` (`:35-40`).
    pub start_time_ms: u64,
    pub total_paused_ms: u64,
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
    Foreground,
}
#[derive(Default, Props)]
pub struct InProcessTeammateDetailDialogProps<'a> {
    pub teammate: Option<TeammateDetailData>,
    pub on_done: HandlerMut<'a, ()>,
    pub on_kill: HandlerMut<'a, ()>,
    pub on_back: HandlerMut<'a, ()>,
    pub on_foreground: HandlerMut<'a, ()>,
}

#[component]
pub fn InProcessTeammateDetailDialog<'a>(
    props: &mut InProcessTeammateDetailDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // Every hook runs before the absent-teammate return, so the hook order
    // never depends on the prop.
    let running = props
        .teammate
        .as_ref()
        .is_some_and(|teammate| teammate.status == TaskStatus::Running);
    // CC `:35-40`.
    let elapsed_time = crate::hooks::use_elapsed_time::use_elapsed_time(
        &mut hooks,
        props
            .teammate
            .as_ref()
            .map_or(0, |teammate| teammate.start_time_ms),
        running,
        1000,
        props
            .teammate
            .as_ref()
            .map_or(0, |teammate| teammate.total_paused_ms),
        None,
    );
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
            Action::Stop if running && !props.on_kill.is_default() => (props.on_kill)(()),
            Action::Foreground if running && !props.on_foreground.is_default() => {
                (props.on_foreground)(())
            }
            _ => {}
        }
    }
    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    // CC `:43-48`.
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
    // CC `:50-64` `handleKeyDown`, the dialog's raw `onKeyDown`. CC's
    // `e.key` (`ink/events/keyboard-event.ts:33-52`) is ' ' only for a space
    // with no modifier, 'left' under any modifier, and a letter's own name
    // under Ctrl (and under Alt as CSI-u terminals report it; the legacy
    // ESC-prefixed Alt, which CC leaves as the raw sequence, reads the same
    // here); its `preventDefault` stops nothing else from hearing the key.
    let has_back = !props.on_back.is_default();
    let can_kill = running && !props.on_kill.is_default();
    let can_foreground = running && !props.on_foreground.is_default();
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
            KeyCode::Char('f') if can_foreground => Action::Foreground,
            _ => return,
        };
        pending.write().push(action);
    });
    let Some(teammate) = props.teammate.clone() else {
        return element! { Fragment }.into_any();
    };
    let theme = hooks.use_context::<Theme>();
    // CC `:84-115`: any status but `running` gets the label, coloured
    // `success` / `warning` (killed) / `error`, then the `dimColor` stats.
    let mut subtitle = Vec::new();
    if teammate.status != TaskStatus::Running {
        let mut label = StyledSegment::new(format!(
            "{} · ",
            match teammate.status {
                TaskStatus::Completed => "Completed",
                TaskStatus::Failed => "Failed",
                _ => "Stopped",
            }
        ));
        label.styles.color = Some(match teammate.status {
            TaskStatus::Completed => theme.success,
            TaskStatus::Killed => theme.warning,
            _ => theme.error,
        });
        subtitle.push(label);
    }
    let mut stats = StyledSegment::new(format!(
        "{}{}{}",
        elapsed_time,
        teammate
            .token_count
            .filter(|count| *count > 0)
            .map(|count| format!(" · {} tokens", crate::utils::format::format_number(count)))
            .unwrap_or_default(),
        teammate
            .tool_use_count
            .filter(|count| *count > 0)
            .map(|count| format!(" · {count} {}", if count == 1 { "tool" } else { "tools" }))
            .unwrap_or_default()
    ));
    stats.styles.color = Some(theme.inactive);
    subtitle.push(stats);
    let activities = teammate.recent_activities.iter().enumerate().map(|(index, activity)| { let last = index + 1 == teammate.recent_activities.len(); element! { Text(content: format!("{} {activity}", if last { "›" } else { " " }), color: (!last).then_some(theme.inactive), wrap: TextWrap::Truncate) } }).collect::<Vec<_>>();
    let guide = format!(
        "{}Esc/Enter/Space to close{}{}",
        if props.on_back.is_default() {
            ""
        } else {
            "← to go back · "
        },
        if teammate.status == TaskStatus::Running && !props.on_kill.is_default() {
            " · x to stop"
        } else {
            ""
        },
        if teammate.status == TaskStatus::Running && !props.on_foreground.is_default() {
            " · f to foreground"
        } else {
            ""
        }
    );
    let mut done = pending;
    // CC `:75-82`: the name in `toInkColor(identity.color)`, the activity
    // after it in `dimColor` (`ThemedText`'s `inactive`) when there is one;
    // `Dialog`'s title text makes both bold.
    let mut name = StyledSegment::new(format!("@{}", teammate.agent_name));
    name.styles.color = Some(crate::utils::iocraft_color::to_iocraft_color(
        teammate.color.as_deref(),
        *theme,
    ));
    let mut title = vec![name];
    if !teammate.activity.is_empty() {
        let mut activity = StyledSegment::new(format!(" ({})", teammate.activity));
        activity.styles.color = Some(theme.inactive);
        title.push(activity);
    }
    element! { Dialog(
        title_segments: Some(title),
        subtitle_segments: Some(subtitle), color: Some(theme.background), input_guide: Some(guide), on_cancel: move |_| done.write().push(Action::Done),
    ) {
        View(flex_direction: FlexDirection::Column) {
            #((teammate.status == TaskStatus::Running && !activities.is_empty()).then(|| element! { View(flex_direction: FlexDirection::Column) { Text(content: "Progress".to_string(), weight: Weight::Bold, color: theme.inactive) #(activities) } }))
            View(flex_direction: FlexDirection::Column, margin_top: 1u32) { Text(content: "Prompt".to_string(), weight: Weight::Bold, color: theme.inactive) Text(content: truncate_to_width(&teammate.prompt, 300)) }
            #((teammate.status == TaskStatus::Failed).then(|| teammate.error.clone()).flatten().map(|error| element! { View(flex_direction: FlexDirection::Column, margin_top: 1u32) { Text(content: "Error".to_string(), weight: Weight::Bold, color: theme.error) Text(content: error, color: theme.error) } }))
        }
    }}.into_any()
}
