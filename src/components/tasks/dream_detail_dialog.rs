//! Maps to: CC `components/tasks/DreamDetailDialog.tsx:1-136`.

use super::task_status_utils::TaskStatus;
use crate::components::design_system::dialog::Dialog;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
pub use crate::tasks::dream_task::DreamTurn;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

pub const VISIBLE_TURNS: usize = 6;

/// The fields of CC `DreamTaskState` this dialog reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DreamDetailData {
    pub status: TaskStatus,
    /// CC `task.startTime`, for `useElapsedTime` (`:29-34`).
    pub start_time_ms: u64,
    pub sessions_reviewing: usize,
    /// CC `task.filesTouched.length`.
    pub files_touched: usize,
    pub turns: Vec<DreamTurn>,
}
#[derive(Clone, Copy)]
enum Action {
    Done,
    Back,
    Stop,
}

#[derive(Default, Props)]
pub struct DreamDetailDialogProps<'a> {
    pub task: Option<DreamDetailData>,
    pub on_done: HandlerMut<'a, ()>,
    pub on_back: HandlerMut<'a, ()>,
    pub on_kill: HandlerMut<'a, ()>,
}

#[component]
pub fn DreamDetailDialog<'a>(
    props: &mut DreamDetailDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // Every hook runs before the absent-task return, so the hook order never
    // depends on the prop.
    let running = props
        .task
        .as_ref()
        .is_some_and(|task| task.status == TaskStatus::Running);
    // CC `:29-34`.
    let elapsed_time = crate::hooks::use_elapsed_time::use_elapsed_time(
        &mut hooks,
        props.task.as_ref().map_or(0, |task| task.start_time_ms),
        running,
        1000,
        0,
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
            _ => {}
        }
    }
    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    // CC `:36-37`.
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
    // CC `:39-50` `handleKeyDown`, the dialog's raw `onKeyDown`. CC's
    // `e.key` (`ink/events/keyboard-event.ts:33-52`) is ' ' only for a space
    // with no modifier, 'left' under any modifier, and a letter's own name
    // under Ctrl (and under Alt as CSI-u terminals report it; the legacy
    // ESC-prefixed Alt, which CC leaves as the raw sequence, reads the same
    // here); its `preventDefault` stops nothing else from hearing the key.
    let has_back = !props.on_back.is_default();
    let can_kill = running && !props.on_kill.is_default();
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
    let Some(task) = props.task.clone() else {
        return element! { Fragment }.into_any();
    };
    let visible = task
        .turns
        .iter()
        .filter(|turn| !turn.text.is_empty())
        .cloned()
        .collect::<Vec<_>>();
    let hidden = visible.len().saturating_sub(VISIBLE_TURNS);
    let shown = visible.into_iter().skip(hidden).map(|turn| element! { View(flex_direction: FlexDirection::Column) {
        Text(content: turn.text) #((turn.tool_use_count > 0).then(|| element! { Text(content: format!("  ({} {})", turn.tool_use_count, if turn.tool_use_count == 1 { "tool" } else { "tools" }), dim: true) }))
    }}.into_any()).collect::<Vec<_>>();
    let turn_rows: Vec<AnyElement<'static>> = if shown.is_empty() {
        vec![element! { Text(content: if task.status == TaskStatus::Running { "Starting…".to_string() } else { "(no text output)".to_string() }, dim: true) }.into_any()]
    } else {
        shown
    };
    let theme = hooks.use_context::<Theme>();
    let status_color = match task.status {
        TaskStatus::Running | TaskStatus::Pending => theme.background,
        TaskStatus::Completed => theme.success,
        TaskStatus::Failed | TaskStatus::Killed => theme.error,
    };
    let subtitle = format!(
        "{} · reviewing {} {}{}",
        elapsed_time,
        task.sessions_reviewing,
        if task.sessions_reviewing == 1 {
            "session"
        } else {
            "sessions"
        },
        if task.files_touched > 0 {
            format!(
                " · {} {} touched",
                task.files_touched,
                if task.files_touched == 1 {
                    "file"
                } else {
                    "files"
                }
            )
        } else {
            String::new()
        }
    );
    let guide = format!(
        "{}Esc/Enter/Space to close{}",
        if props.on_back.is_default() {
            ""
        } else {
            "← to go back · "
        },
        if task.status == TaskStatus::Running && !props.on_kill.is_default() {
            " · x to stop"
        } else {
            ""
        }
    );
    let mut done = pending;
    element! { Dialog(title: "Memory consolidation".to_string(), subtitle: Some(subtitle), color: Some(theme.background), input_guide: Some(guide), on_cancel: move |_| done.write().push(Action::Done)) {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
            MixedText(contents: vec![MixedTextContent::new("Status: ").weight(Weight::Bold), MixedTextContent::new(match task.status { TaskStatus::Running => "running", TaskStatus::Pending => "pending", TaskStatus::Completed => "completed", TaskStatus::Failed => "failed", TaskStatus::Killed => "killed" }).color(status_color)])
            #((hidden > 0).then(|| element! { Text(content: format!("({hidden} earlier {})", if hidden == 1 { "turn" } else { "turns" }), dim: true) }))
            #(turn_rows)
        }
    }}.into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_tool_only_turns_and_collapses_before_last_six() {
        let turns = (0..8)
            .map(|i| DreamTurn {
                text: format!("turn {i}"),
                tool_use_count: i,
            })
            .chain(std::iter::once(DreamTurn {
                text: String::new(),
                tool_use_count: 9,
            }))
            .collect();
        let data = DreamDetailData {
            status: TaskStatus::Running,
            start_time_ms: crate::utils::task::framework::now_ms(),
            sessions_reviewing: 2,
            files_touched: 1,
            turns,
        };
        let text = element! { ContextProvider(value: Context::owned(*crate::utils::theme::current())) { DreamDetailDialog(task: Some(data)) } }.render(Some(100)).to_string();
        assert!(text.contains("(2 earlier turns)"));
        assert!(!text.contains("turn 0"));
        assert!(text.contains("turn 7"));
        assert!(!text.contains("(9 tools)"));
    }
}
