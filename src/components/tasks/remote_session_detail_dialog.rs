//! Maps to: CC `components/tasks/RemoteSessionDetailDialog.tsx:1-656`.
//!
//! Browser opening, teleport, and remote termination are emitted as typed
//! actions; this UI boundary does not execute network/process mutation.

use super::remote_session_progress::{
    RemoteSessionProgress, RemoteSessionProgressData, ReviewStage, format_review_stage_counts,
};
use super::task_status_utils::TaskStatus;
use crate::components::agents::new_agent_creation::wizard_steps::choice::WizardChoice;
use crate::components::custom_select::SelectOptionData;
use crate::components::design_system::dialog::Dialog;
use crate::utils::theme::Theme;
use crate::utils::truncate::truncate_to_width;
use iocraft::prelude::*;

#[derive(Clone, Debug, PartialEq)]
pub struct RemoteToolUse {
    pub name: String,
    pub input: serde_json::Value,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteDetailKind {
    Generic,
    Ultraplan { phase: Option<String> },
    Review,
}
impl Default for RemoteDetailKind {
    fn default() -> Self {
        Self::Generic
    }
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RemoteSessionDetailData {
    pub session_id: String,
    pub title: String,
    pub status: TaskStatus,
    pub elapsed: String,
    pub session_url: String,
    pub kind: RemoteDetailKind,
    pub progress: RemoteSessionProgressData,
    pub tool_uses: Vec<RemoteToolUse>,
    pub recent_messages: Vec<String>,
    pub log_message_count: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteSessionDetailAction {
    OpenUrl(String),
    Teleport(String),
    Stop(String),
}

fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}
pub fn format_tool_use_summary(name: &str, input: &serde_json::Value) -> String {
    if name == crate::tools::exit_plan_mode_tool::constants::EXIT_PLAN_MODE_V2_TOOL_NAME {
        return "Review the plan in Claude Code on the web".to_string();
    }
    let Some(object) = input.as_object() else {
        return name.to_string();
    };
    if name == crate::tools::ask_user_question_tool::prompt::ASK_USER_QUESTION_TOOL_NAME {
        if let Some(first) = object
            .get("questions")
            .and_then(|value| value.as_array())
            .and_then(|values| values.first())
            .and_then(|value| value.as_object())
        {
            let question = first
                .get("question")
                .and_then(|value| value.as_str())
                .filter(|value| !value.is_empty())
                .or_else(|| first.get("header").and_then(|value| value.as_str()));
            if let Some(question) = question {
                return format!(
                    "Answer in browser: {}",
                    truncate_to_width(&collapse_whitespace(question), 50)
                );
            }
        }
    }
    object
        .values()
        .find_map(|value| value.as_str().filter(|value| !value.trim().is_empty()))
        .map(|value| {
            format!(
                "{name} {}",
                truncate_to_width(&collapse_whitespace(value), 60)
            )
        })
        .unwrap_or_else(|| name.to_string())
}

pub fn review_counts_line(data: &RemoteSessionDetailData) -> String {
    if !data.progress.has_review_progress {
        return if data.status == TaskStatus::Completed {
            "done".to_string()
        } else {
            "setting up".to_string()
        };
    }
    if data.status == TaskStatus::Completed {
        let mut parts = vec![format!(
            "{} {}",
            data.progress.bugs_verified,
            if data.progress.bugs_verified == 1 {
                "finding"
            } else {
                "findings"
            }
        )];
        if data.progress.bugs_refuted > 0 {
            parts.push(format!("{} refuted", data.progress.bugs_refuted));
        }
        return parts.join(" · ");
    }
    format_review_stage_counts(
        data.progress.review_stage,
        data.progress.bugs_found,
        data.progress.bugs_verified,
        data.progress.bugs_refuted,
    )
}

#[derive(Clone, Copy)]
enum InputAction {
    Done,
    Back,
    Teleport,
}
#[derive(Clone, Copy)]
enum MenuAction {
    Open,
    Stop,
    Back,
    Dismiss,
}
#[derive(Clone, Copy)]
enum StopConfirmAction {
    Confirm,
    Back,
}
#[derive(Default, Props)]
pub struct RemoteSessionDetailDialogProps<'a> {
    pub session: Option<RemoteSessionDetailData>,
    /// CC `onDone(result?, { display? })`.
    pub on_done: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
    pub on_back: HandlerMut<'a, ()>,
    pub on_kill: HandlerMut<'a, ()>,
    pub on_action: HandlerMut<'a, RemoteSessionDetailAction>,
}

#[component]
pub fn RemoteSessionDetailDialog<'a>(
    props: &mut RemoteSessionDetailDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let Some(session) = props.session.clone() else {
        return element! { Fragment }.into_any();
    };
    // CC's dismissals are `onDone('Remote session details dismissed',
    // { display: 'system' })`; opening the URL is a bare `onDone()`.
    let dismissed = || crate::types::command::LocalCommandUiDone {
        result: Some("Remote session details dismissed".to_string()),
        display: Some(crate::types::command::CommandResultDisplay::System),
        ..Default::default()
    };
    // The keys of one read, in order: CC runs every one's handler.
    let mut pending = hooks.use_state(Vec::<InputAction>::new);
    let mut pending_menu = hooks.use_state(|| None::<MenuAction>);
    let mut confirming_stop = hooks.use_state(|| false);
    let mut pending_stop = hooks.use_state(|| None::<StopConfirmAction>);
    let stop_action = { *pending_stop.read() };
    if let Some(action) = stop_action {
        pending_stop.set(None);
        match action {
            StopConfirmAction::Back => confirming_stop.set(false),
            StopConfirmAction::Confirm => {
                confirming_stop.set(false);
                if !props.on_kill.is_default() {
                    (props.on_kill)(());
                }
                (props.on_action)(RemoteSessionDetailAction::Stop(session.session_id.clone()));
                if props.on_back.is_default() {
                    (props.on_done)(dismissed());
                } else {
                    (props.on_back)(());
                }
            }
        }
    }
    let menu_action = { *pending_menu.read() };
    if let Some(action) = menu_action {
        pending_menu.set(None);
        match action {
            MenuAction::Open => {
                (props.on_action)(RemoteSessionDetailAction::OpenUrl(
                    session.session_url.clone(),
                ));
                (props.on_done)(Default::default());
            }
            MenuAction::Stop => confirming_stop.set(true),
            MenuAction::Back => {
                if props.on_back.is_default() {
                    (props.on_done)(dismissed());
                } else {
                    (props.on_back)(());
                }
            }
            MenuAction::Dismiss => (props.on_done)(dismissed()),
        }
    }
    let actions = if pending.read().is_empty() {
        Vec::new()
    } else {
        std::mem::take(&mut *pending.write())
    };
    for action in actions {
        match action {
            InputAction::Done => (props.on_done)(dismissed()),
            // The plain view's ← needs an `onBack`; the ultraplan and review
            // views' cancel is CC's `goBackOrClose` (`:149-151`, `:346-347`).
            InputAction::Back if !props.on_back.is_default() => (props.on_back)(()),
            InputAction::Back => (props.on_done)(dismissed()),
            InputAction::Teleport => (props.on_action)(RemoteSessionDetailAction::Teleport(
                session.session_id.clone(),
            )),
        }
    }
    // CC `:513-526` `handleKeyDown`, the plain view's raw `onKeyDown`; the
    // ultraplan (`:98-317`) and review (`:322-455`) views close through their
    // menu. CC's `e.key` (`ink/events/keyboard-event.ts:33-52`) is ' ' only
    // for a space with no modifier, 'left' and 'return' under any modifier,
    // and a letter's own name under Ctrl (and under Alt as CSI-u terminals
    // report it; the legacy ESC-prefixed Alt, which CC leaves as the raw
    // sequence, reads the same here); its `preventDefault` stops nothing else
    // from hearing the key. CC skips `t` while a teleport is in flight
    // (`isTeleporting`); the teleport itself is the caller's here, so every
    // `t` reaches it.
    let plain_view = session.kind == RemoteDetailKind::Generic;
    let has_back = !props.on_back.is_default();
    hooks.use_propagated_terminal_events(move |event| {
        let TerminalEvent::Key(key) = event.event() else {
            return;
        };
        if !plain_view || key.kind == KeyEventKind::Release {
            return;
        }
        let action = match key.code {
            KeyCode::Char(' ') if key.modifiers.is_empty() => InputAction::Done,
            KeyCode::Left if has_back => InputAction::Back,
            KeyCode::Char('t') => InputAction::Teleport,
            KeyCode::Enter => InputAction::Done,
            _ => return,
        };
        pending.write().push(action);
    });
    let theme = hooks.use_context::<Theme>();
    if confirming_stop.get() {
        let (title, message, label) = match session.kind {
            RemoteDetailKind::Review => (
                "Stop ultrareview?",
                "This archives the remote session and stops local tracking. Findings so far are discarded.",
                "Stop ultrareview",
            ),
            RemoteDetailKind::Ultraplan { .. } => (
                "Stop ultraplan?",
                "This will terminate the Claude Code on the web session.",
                "Terminate session",
            ),
            RemoteDetailKind::Generic => (
                "Stop remote session?",
                "This will stop the remote session.",
                "Stop session",
            ),
        };
        let mut select = pending_stop;
        let mut cancel = pending_stop;
        // The choice list takes Escape before the `Dialog` does; CC's `Select`
        // has no cancel of its own and leaves it to `Dialog.onCancel`, so the
        // list gets the same one.
        let mut choice_cancel = pending_stop;
        return element! { Dialog(title: title.to_string(), color: Some(theme.background), on_cancel: move |_| cancel.set(Some(StopConfirmAction::Back))) {
            View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                Text(content: message.to_string(), dim: true)
                WizardChoice(options: vec![option(label, "stop"), option("Back", "back")], on_select: move |value: String| select.set(Some(if value == "stop" { StopConfirmAction::Confirm } else { StopConfirmAction::Back })), on_cancel: move |_| choice_cancel.set(Some(StopConfirmAction::Back)))
            }
        }}.into_any();
    }
    match &session.kind {
        RemoteDetailKind::Generic => {
            let status_label = match session.status {
                TaskStatus::Pending => "starting",
                TaskStatus::Running => "running",
                TaskStatus::Completed => "completed",
                TaskStatus::Failed => "failed",
                TaskStatus::Killed => "killed",
            };
            let status_color = match session.status {
                TaskStatus::Pending | TaskStatus::Running => theme.background,
                TaskStatus::Completed => theme.success,
                TaskStatus::Failed | TaskStatus::Killed => theme.error,
            };
            let messages = session
                .recent_messages
                .iter()
                .map(|message| element! { Text(content: message.clone()) })
                .collect::<Vec<_>>();
            let guide = format!(
                "{}Esc/Enter/Space to close · t to teleport",
                if props.on_back.is_default() {
                    ""
                } else {
                    "← to go back · "
                }
            );
            let mut done = pending;
            element! { Dialog(title: "Remote session details".to_string(), color: Some(theme.background), input_guide: Some(guide), on_cancel: move |_| done.write().push(InputAction::Done)) {
                View(flex_direction: FlexDirection::Column) {
                    MixedText(contents: vec![MixedTextContent::new("Status: ").weight(Weight::Bold), MixedTextContent::new(status_label).color(status_color)])
                    MixedText(contents: vec![MixedTextContent::new("Runtime: ").weight(Weight::Bold), MixedTextContent::new(session.elapsed.clone())])
                    MixedText(contents: vec![MixedTextContent::new("Title: ").weight(Weight::Bold), MixedTextContent::new(truncate_to_width(&session.title, 50))])
                    View(flex_direction: FlexDirection::Row) { Text(content: "Progress: ".to_string(), weight: Weight::Bold) RemoteSessionProgress(session: Some(session.progress.clone())) }
                    MixedText(contents: vec![MixedTextContent::new("Session URL: ").weight(Weight::Bold), MixedTextContent::new(session.session_url.clone()).weight(Weight::Light)])
                    #((session.log_message_count > 0).then(|| element! { View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                        Text(content: "Recent messages:".to_string(), weight: Weight::Bold) View(flex_direction: FlexDirection::Column, height: 10u32, overflow: Overflow::Hidden) { #(messages) }
                        Text(content: format!("Showing last {} of {} messages", session.recent_messages.len(), session.log_message_count), dim: true, italic: true)
                    }}))
                }
            }}.into_any()
        }
        RemoteDetailKind::Review => render_review_detail(
            &session,
            !props.on_kill.is_default(),
            pending,
            pending_menu,
            *theme,
        ),
        RemoteDetailKind::Ultraplan { phase } => render_ultraplan_detail(
            &session,
            phase.as_deref(),
            !props.on_kill.is_default(),
            pending,
            pending_menu,
            *theme,
        ),
    }
}

fn option(label: &str, value: &str) -> SelectOptionData {
    SelectOptionData {
        label: label.to_string(),
        value: value.to_string(),
        ..Default::default()
    }
}

fn render_review_detail(
    session: &RemoteSessionDetailData,
    can_kill: bool,
    pending: State<Vec<InputAction>>,
    mut pending_menu: State<Option<MenuAction>>,
    theme: Theme,
) -> AnyElement<'static> {
    let completed = session.status == TaskStatus::Completed;
    let running = matches!(session.status, TaskStatus::Pending | TaskStatus::Running);
    let stages = [
        ("Setup", None),
        ("Find", Some(ReviewStage::Finding)),
        ("Verify", Some(ReviewStage::Verifying)),
        ("Dedupe", Some(ReviewStage::Synthesizing)),
    ];
    let stage_contents = stages
        .into_iter()
        .enumerate()
        .flat_map(|(index, (label, stage))| {
            let current = !completed
                && if !session.progress.has_review_progress {
                    stage.is_none()
                } else {
                    stage == session.progress.review_stage
                };
            let mut values = Vec::new();
            if index > 0 {
                values.push(MixedTextContent::new(" → ").weight(Weight::Light));
            }
            let mut value = MixedTextContent::new(label);
            value.color = current.then_some(theme.background);
            value.weight = if current {
                Weight::Normal
            } else {
                Weight::Light
            };
            values.push(value);
            values
        })
        .chain(completed.then(|| MixedTextContent::new(" ✓").color(theme.success)))
        .collect::<Vec<_>>();
    let mut menu = pending;
    // The choice list takes Escape before the `Dialog` does; CC's `Select`
    // has no cancel of its own and leaves it to `Dialog.onCancel`, so the list
    // gets the same one.
    let mut choice_cancel = pending;
    let can_kill = can_kill && running;
    let options = if completed {
        vec![
            option("Open in Claude Code on the web", "open"),
            option("Dismiss", "dismiss"),
        ]
    } else {
        let mut options = vec![option("Open in Claude Code on the web", "open")];
        if can_kill {
            options.push(option("Stop ultrareview", "stop"));
        }
        options.push(option("Back", "back"));
        options
    };
    element! { Dialog(title: format!("{} ultrareview · {} · {}", if completed { crate::constants::figures::DIAMOND_FILLED } else { crate::constants::figures::DIAMOND_OPEN }, session.elapsed, if completed { "ready" } else if running { "running" } else { "failed" }), color: Some(theme.background), on_cancel: move |_| menu.write().push(InputAction::Back)) {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
            MixedText(contents: stage_contents) Text(content: review_counts_line(session)) Text(content: session.session_url.clone(), dim: true)
            WizardChoice(options: options, on_select: move |value: String| pending_menu.set(Some(match value.as_str() {
                "open" => MenuAction::Open, "stop" => MenuAction::Stop, "dismiss" => MenuAction::Dismiss, _ => MenuAction::Back,
            })), on_cancel: move |_| choice_cancel.write().push(InputAction::Back))
        }
    }}.into_any()
}

fn render_ultraplan_detail(
    session: &RemoteSessionDetailData,
    phase: Option<&str>,
    can_kill: bool,
    pending: State<Vec<InputAction>>,
    mut pending_menu: State<Option<MenuAction>>,
    theme: Theme,
) -> AnyElement<'static> {
    let running = matches!(session.status, TaskStatus::Pending | TaskStatus::Running);
    let spawns = session
        .tool_uses
        .iter()
        .filter(|tool| matches!(tool.name.as_str(), "Agent" | "Task"))
        .count();
    let last = session
        .tool_uses
        .last()
        .map(|tool| format_tool_use_summary(&tool.name, &tool.input));
    let status = phase
        .map(|phase| {
            if phase == "needs_input" {
                "input required"
            } else {
                "ready"
            }
        })
        .unwrap_or(if running { "running" } else { "completed" });
    let verb = phase
        .map(|phase| {
            if phase == "needs_input" {
                "waiting"
            } else {
                "done"
            }
        })
        .unwrap_or("working");
    let mut menu = pending;
    // The choice list takes Escape before the `Dialog` does; CC's `Select`
    // has no cancel of its own and leaves it to `Dialog.onCancel`, so the list
    // gets the same one.
    let mut choice_cancel = pending;
    let can_kill = can_kill && running;
    let mut options = vec![option("Review in Claude Code on the web", "open")];
    if can_kill {
        options.push(option("Stop ultraplan", "stop"));
    }
    options.push(option("Back", "back"));
    element! { Dialog(title: format!("{} ultraplan · {} · {status}", if phase == Some("plan_ready") { crate::constants::figures::DIAMOND_FILLED } else { crate::constants::figures::DIAMOND_OPEN }, session.elapsed), color: Some(theme.background), on_cancel: move |_| menu.write().push(InputAction::Back)) {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
            Text(content: format!("{} {} {verb} · {} {}", 1 + spawns, if spawns == 0 { "agent" } else { "agents" }, session.tool_uses.len(), if session.tool_uses.len() == 1 { "tool call" } else { "tool calls" }))
            #(last.map(|last| element! { Text(content: last, dim: true) })) Text(content: session.session_url.clone(), dim: true)
            WizardChoice(options: options, on_select: move |value: String| pending_menu.set(Some(match value.as_str() {
                "open" => MenuAction::Open, "stop" => MenuAction::Stop, _ => MenuAction::Back,
            })), on_cancel: move |_| choice_cancel.write().push(InputAction::Back))
        }
    }}.into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tool_summary_prefers_plan_question_and_first_string() {
        assert_eq!(
            format_tool_use_summary("ExitPlanMode", &serde_json::json!({})),
            "Review the plan in Claude Code on the web"
        );
        assert_eq!(
            format_tool_use_summary(
                "AskUserQuestion",
                &serde_json::json!({"questions":[{"question":"Which   option?","header":"Choice"}]})
            ),
            "Answer in browser: Which option?"
        );
        assert_eq!(
            format_tool_use_summary("Bash", &serde_json::json!({"command":"echo   hi"})),
            "Bash echo hi"
        );
    }
    #[test]
    fn review_counts_distinguish_setup_completed_and_refuted() {
        let mut data = RemoteSessionDetailData {
            status: TaskStatus::Running,
            ..Default::default()
        };
        assert_eq!(review_counts_line(&data), "setting up");
        data.status = TaskStatus::Completed;
        assert_eq!(review_counts_line(&data), "done");
        data.progress.has_review_progress = true;
        data.progress.bugs_verified = 2;
        data.progress.bugs_refuted = 1;
        assert_eq!(review_counts_line(&data), "2 findings · 1 refuted");
    }

    type Shared<T> = std::sync::Arc<std::sync::Mutex<Vec<T>>>;

    #[derive(Default, Props)]
    struct RemoteProbeProps {
        dones: Shared<crate::types::command::LocalCommandUiDone>,
        actions: Shared<RemoteSessionDetailAction>,
        kind: RemoteDetailKind,
    }

    #[component]
    fn RemoteProbe(props: &RemoteProbeProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut open = hooks.use_state(|| true);
        let mut action_count = hooks.use_state(|| 0usize);
        // F9 is the probe's own key: a frame showing its count has seen every
        // key sent before it.
        let mut barrier = hooks.use_state(|| 0usize);
        hooks.use_propagated_terminal_events(move |event| {
            if let TerminalEvent::Key(key) = event.event() {
                if key.code == KeyCode::F(9) {
                    barrier.set(barrier.get() + 1);
                }
            }
        });
        let dones = props.dones.clone();
        let actions = props.actions.clone();
        element! { View(flex_direction: FlexDirection::Column) {
            Text(content: format!(
                "{} actions={} barrier={}",
                if open.get() { "open" } else { "closed" },
                action_count.get(),
                barrier.get()
            ))
            #(open.get().then(|| element! { RemoteSessionDetailDialog(
                session: Some(RemoteSessionDetailData {
                    session_id: "s-1".to_string(),
                    title: "remote work".to_string(),
                    status: TaskStatus::Running,
                    kind: props.kind.clone(),
                    ..Default::default()
                }),
                on_done: move |done| {
                    dones.lock().unwrap().push(done);
                    open.set(false);
                },
                on_action: move |action| {
                    actions.lock().unwrap().push(action);
                    action_count.set(action_count.get() + 1);
                },
            ) }))
        }}
    }

    /// CC `RemoteSessionDetailDialog.tsx:513-526`: the plain view's raw keys
    /// are space and return to close, `t` to teleport, and ← only with an
    /// `onBack`; it has no `confirm:yes`, so `y` does nothing, and Ctrl+Space
    /// or Shift+Space is 'space', not ' ' (`ink/events/keyboard-event.ts:33-52`).
    #[test]
    fn plain_view_keys_close_teleport_and_ignore_the_rest_like_official() {
        use futures::StreamExt;
        let dismissed = crate::types::command::LocalCommandUiDone {
            result: Some("Remote session details dismissed".to_string()),
            display: Some(crate::types::command::CommandResultDisplay::System),
            ..Default::default()
        };
        futures::executor::block_on(async {
            for close in [KeyCode::Enter, KeyCode::Char(' ')] {
                let dones = Shared::default();
                let actions = Shared::default();
                let (tx, rx) = async_channel::unbounded();
                let store = crate::state::store::AppStore::new(Default::default(), None);
                let mut app = element! {
                    ContextProvider(value: Context::owned(store)) {
                        ContextProvider(value: Context::owned(
                            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
                        )) {
                            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                                RemoteProbe(dones: dones.clone(), actions: actions.clone())
                            }
                        }
                    }
                };
                let mut frames = Box::pin(app.mock_terminal_render_loop(
                    MockTerminalConfig::with_events(rx).with_size(100, 30),
                ));
                let mut wait = async |needle: &str| -> String {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    let mut last = String::new();
                    while std::time::Instant::now() < deadline {
                        let next = crate::utils::race(frames.next(), async {
                            futures_timer::Delay::new(std::time::Duration::from_millis(250)).await;
                            None
                        })
                        .await;
                        if let Some(canvas) = next {
                            last = canvas.to_string();
                            if last.contains(needle) {
                                return last;
                            }
                        }
                    }
                    panic!("missing {needle:?}; final frame: {last}");
                };
                let send = |code, modifiers| {
                    let mut key = KeyEvent::new(KeyEventKind::Press, code);
                    key.modifiers = modifiers;
                    tx.try_send(TerminalEvent::Key(key)).unwrap();
                };
                wait("Remote session details").await;
                send(KeyCode::Char('t'), KeyModifiers::NONE);
                wait("open actions=1").await;
                assert_eq!(
                    *actions.lock().unwrap(),
                    vec![RemoteSessionDetailAction::Teleport("s-1".to_string())]
                );
                send(KeyCode::Char('y'), KeyModifiers::NONE);
                send(KeyCode::Char(' '), KeyModifiers::CONTROL);
                send(KeyCode::Char(' '), KeyModifiers::SHIFT);
                send(KeyCode::Left, KeyModifiers::NONE);
                send(KeyCode::F(9), KeyModifiers::NONE);
                let frame = wait("barrier=1").await;
                assert!(frame.contains("open actions=1"), "{close:?}\n{frame}");
                assert!(dones.lock().unwrap().is_empty(), "{close:?}");
                send(close, KeyModifiers::NONE);
                wait("closed actions=1").await;
                assert_eq!(*dones.lock().unwrap(), vec![dismissed.clone()], "{close:?}");
            }
        });
    }

    /// CC `RemoteSessionDetailDialog.tsx:149-151,346-347`: the ultraplan and
    /// review views cancel through `goBackOrClose`, which closes with the
    /// dismissal when there is no `onBack`.
    #[test]
    fn menu_views_close_on_escape_without_on_back_like_official() {
        use futures::StreamExt;
        futures::executor::block_on(async {
            for (kind, title) in [
                (RemoteDetailKind::Review, "ultrareview"),
                (RemoteDetailKind::Ultraplan { phase: None }, "ultraplan"),
            ] {
                let dones = Shared::default();
                let (tx, rx) = async_channel::unbounded();
                let store = crate::state::store::AppStore::new(Default::default(), None);
                let mut app = element! {
                    ContextProvider(value: Context::owned(store)) {
                        ContextProvider(value: Context::owned(
                            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
                        )) {
                            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                                RemoteProbe(dones: dones.clone(), kind: kind.clone())
                            }
                        }
                    }
                };
                let mut frames = Box::pin(app.mock_terminal_render_loop(
                    MockTerminalConfig::with_events(rx).with_size(100, 30),
                ));
                let mut wait = async |needle: &str| {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    while std::time::Instant::now() < deadline {
                        let next = crate::utils::race(frames.next(), async {
                            futures_timer::Delay::new(std::time::Duration::from_millis(250)).await;
                            None
                        })
                        .await;
                        if next.is_some_and(|canvas| canvas.to_string().contains(needle)) {
                            return;
                        }
                    }
                    panic!("missing {needle:?}");
                };
                wait(title).await;
                tx.try_send(TerminalEvent::Key(KeyEvent::new(
                    KeyEventKind::Press,
                    KeyCode::Esc,
                )))
                .unwrap();
                wait("closed").await;
                assert_eq!(
                    *dones.lock().unwrap(),
                    vec![crate::types::command::LocalCommandUiDone {
                        result: Some("Remote session details dismissed".to_string()),
                        display: Some(crate::types::command::CommandResultDisplay::System),
                        ..Default::default()
                    }],
                    "{title}"
                );
            }
        });
    }
}
