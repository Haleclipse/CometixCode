//! Maps to: CC `components/tasks/RemoteSessionDetailDialog.tsx:1-656`.
//!
//! Browser opening, teleport, and remote termination are emitted as typed
//! actions; this UI boundary does not execute network/process mutation.
//!
//! CC splits the ultraplan and review views into `UltraplanSessionDetail`
//! (`:98-317`) and `ReviewSessionDetail` (`:322-455`), each owning its
//! `confirmingStop` state and `useElapsedTime`. Here they are render functions
//! and that state lives in `RemoteSessionDetailDialog`. Nothing can observe
//! the difference: a session's kind is fixed at spawn and the dialog is keyed
//! per session (`background_tasks_dialog.rs`), so the hoisted state never
//! outlives the view it belongs to; each menu is still its own
//! `RemoteSessionDetailSelect` instance, as each CC `<Select>` is.

use super::remote_session_progress::{
    RemoteSessionProgressData, ReviewStage, format_review_stage_counts,
    remote_session_progress_segments,
};
use super::task_status_utils::TaskStatus;
use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectOptionData, UseSelectInputOptions, UseSelectStateProps,
    use_select_input, use_select_state,
};
use crate::components::design_system::byline::Byline;
use crate::components::design_system::dialog::Dialog;
use crate::components::design_system::keyboard_shortcut_hint::KeyboardShortcutHint;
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
    /// CC `session.startTime` / `session.endTime` (Unix ms), from which the
    /// views compute the elapsed time (`:111-117`, `:336-342`, `:588-590`).
    pub start_time_ms: u64,
    pub end_time_ms: Option<u64>,
    pub session_url: String,
    pub kind: RemoteDetailKind,
    pub progress: RemoteSessionProgressData,
    pub tool_uses: Vec<RemoteToolUse>,
    pub recent_messages: Vec<String>,
    pub log_message_count: usize,
}
/// The view's runtime requests the caller performs. Stopping is not one: CC
/// stops through the caller's `onKill` alone (`:172-174`, `:369-371`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteSessionDetailAction {
    OpenUrl(String),
    Teleport(String),
}

/// CC `v.replace(/\s+/g, ' ').trim()`, with JS's `\s`.
fn collapse_whitespace(value: &str) -> String {
    value
        .split(crate::utils::string_utils::is_js_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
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
            // CC `:62-73`: `question` when it is a non-empty string, else
            // `header`; `if (q)` then skips an empty header too.
            let question = first
                .get("question")
                .and_then(|value| value.as_str())
                .filter(|value| !value.is_empty())
                .or_else(|| first.get("header").and_then(|value| value.as_str()))
                .filter(|value| !value.is_empty());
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
        .find_map(|value| {
            value
                .as_str()
                .filter(|value| !crate::utils::string_utils::JsTrim::js_trim(*value).is_empty())
        })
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
    // Every hook runs before the absent-session return, so the hook order never
    // depends on the prop.
    // The keys of one read, in order: CC runs every one's handler.
    let mut pending = hooks.use_state(Vec::<InputAction>::new);
    let mut pending_menu = hooks.use_state(|| None::<MenuAction>);
    let mut confirming_stop = hooks.use_state(|| false);
    let mut pending_stop = hooks.use_state(|| None::<StopConfirmAction>);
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
    let plain_view = props
        .session
        .as_ref()
        .is_some_and(|session| session.kind == RemoteDetailKind::Generic);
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
    // CC `:111-117`, `:336-342` `useElapsedTime(startTime, running, 1000, 0,
    // endTime)`: the ultraplan and review views tick each second while
    // running. CC calls it inside those two sub-components; the one call here
    // ticks only for them, and a session's kind is fixed at spawn
    // (`RemoteAgentTask.tsx:654-655`), so it is the same subscription. The
    // generic view computes `formatDuration((endTime ?? Date.now()) -
    // startTime)` in render (`:588-590`): the same value, read fresh each
    // render, with no tick — except that a start ahead of the clock prints
    // CC's negative duration and `0s` here.
    let running = props
        .session
        .as_ref()
        .is_some_and(|session| matches!(session.status, TaskStatus::Pending | TaskStatus::Running));
    let elapsed_time = crate::hooks::use_elapsed_time::use_elapsed_time(
        &mut hooks,
        props
            .session
            .as_ref()
            .map_or(0, |session| session.start_time_ms),
        running && !plain_view,
        1000,
        0,
        props
            .session
            .as_ref()
            .and_then(|session| session.end_time_ms),
    );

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
    let stop_action = { *pending_stop.read() };
    if let Some(action) = stop_action {
        pending_stop.set(None);
        match action {
            StopConfirmAction::Back => confirming_stop.set(false),
            StopConfirmAction::Confirm => {
                confirming_stop.set(false);
                // CC `onKill?.(); goBackOrClose()`: a session that stopped
                // running while the confirmation was open has no `onKill`,
                // and confirming then only closes.
                if !props.on_kill.is_default() {
                    (props.on_kill)(());
                }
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
    if confirming_stop.get() {
        let (title, message, label) = match session.kind {
            // CC `:353-363`.
            RemoteDetailKind::Review => (
                "Stop ultrareview?",
                "This archives the remote session and stops local tracking. The review will not complete and any findings so far are discarded.",
                "Stop ultrareview",
            ),
            RemoteDetailKind::Ultraplan { .. } => (
                "Stop ultraplan?",
                "This will terminate the Claude Code on the web session.",
                "Terminate session",
            ),
            // CC's generic view (`:508-654`) has no stop path and nothing here
            // sets `confirming_stop` for it; the arm only keeps the match total.
            RemoteDetailKind::Generic => (
                "Stop remote session?",
                "This will stop the remote session.",
                "Stop session",
            ),
        };
        let mut select = pending_stop;
        let mut cancel = pending_stop;
        return element! { Dialog(title: title.to_string(), color: Some(theme.background), on_cancel: move |_| cancel.set(Some(StopConfirmAction::Back))) {
            View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                // CC `:163`, `:359` `<Text dimColor>`.
                Text(content: message.to_string(), color: theme.inactive)
                RemoteSessionDetailSelect(options: vec![option(label, "stop"), option("Back", "back")], on_change: move |value: String| select.set(Some(if value == "stop" { StopConfirmAction::Confirm } else { StopConfirmAction::Back })))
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
            // CC `:599-604`: `<Text bold>Session URL</Text>:` then a `<Link>`
            // around a `<Text dimColor>` — `link_segment` is Link's
            // hyperlink-support branch, the colour ThemedText's inactive.
            let mut url_label = StyledSegment::new("Session URL");
            url_label.styles.bold = Some(true);
            let url_link = session_url_segment(&session.session_url, theme.inactive);
            // The generic view never shows a review session, so the progress
            // has no rainbow to animate. CC hands both rows the one `session`
            // (`:597`), so the progress reads the same status as the Status row.
            let mut progress_label = StyledSegment::new("Progress");
            progress_label.styles.bold = Some(true);
            let mut progress_line = vec![progress_label, StyledSegment::new(": ")];
            let mut progress = session.progress.clone();
            progress.status = session.status;
            progress_line.extend(remote_session_progress_segments(&progress, &theme, 0));
            // CC `RemoteSessionDetailDialog.tsx:575-640`: the labels box and
            // the messages box are the Dialog's two children (its `gap={1}`
            // plus the messages box's `marginTop={1}` between them); each
            // label is `<Text bold>Name</Text>:` with the colon not bold; the
            // title is `wrap="truncate-end"`; "Showing last" sits in a
            // `<Box marginTop={1}>`.
            element! { Dialog(title: "Remote session details".to_string(), color: Some(theme.background), input_guide: Some(guide), on_cancel: move |_| done.write().push(InputAction::Done)) {
                View(flex_direction: FlexDirection::Column) {
                    MixedText(contents: vec![MixedTextContent::new("Status").weight(Weight::Bold), MixedTextContent::new(": "), MixedTextContent::new(status_label).color(status_color)])
                    MixedText(contents: vec![MixedTextContent::new("Runtime").weight(Weight::Bold), MixedTextContent::new(": "), MixedTextContent::new(elapsed_time.as_str())])
                    MixedText(contents: vec![MixedTextContent::new("Title").weight(Weight::Bold), MixedTextContent::new(": "), MixedTextContent::new(truncate_to_width(&session.title, 50))], wrap: TextWrap::TruncateEnd)
                    // CC `:595-598`: one `<Text>` holding the progress runs.
                    Text(segments: Some(progress_line))
                    Text(segments: Some(vec![url_label, StyledSegment::new(": "), url_link]))
                }
                #((session.log_message_count > 0).then(|| element! { View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                    MixedText(contents: vec![MixedTextContent::new("Recent messages").weight(Weight::Bold), MixedTextContent::new(":")])
                    View(flex_direction: FlexDirection::Column, height: 10u32, overflow_y: Overflow::Hidden) { #(messages) }
                    View(margin_top: 1u32) {
                        Text(content: format!("Showing last {} of {} messages", session.recent_messages.len(), session.log_message_count), color: theme.inactive, italic: true)
                    }
                }}))
            }}.into_any()
        }
        RemoteDetailKind::Review => render_review_detail(
            &session,
            &elapsed_time,
            !props.on_kill.is_default(),
            pending,
            pending_menu,
            *theme,
        ),
        RemoteDetailKind::Ultraplan { phase } => render_ultraplan_detail(
            &session,
            &elapsed_time,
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

#[derive(Default, Props)]
struct RemoteSessionDetailSelectProps<'a> {
    options: Vec<SelectOptionData>,
    on_change: HandlerMut<'a, String>,
}

/// Maps to CC's four `<Select options onChange>` (`:166`, `:217`, `:363`,
/// `:456`): the default viewport, indexes and compact layout, and no
/// `onCancel`, so Escape reaches the Dialog's `onCancel`. L1 (inline Select
/// state carrier, PORTING.md): each mount site is its own instance, as each
/// CC `<Select>` owns its state.
#[component]
fn RemoteSessionDetailSelect<'a>(
    props: &mut RemoteSessionDetailSelectProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: props
                .options
                .iter()
                .map(|option| option.value.clone())
                .collect(),
            default_value: None,
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            option_metas: props
                .options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    if let Some(value) = events.take_accepted() {
        (props.on_change)(value);
    }
    let navigation = state.navigation.snapshot();
    element! {
        Select(
            options: props.options.clone(),
            focused_index: navigation.focused_index().unwrap_or(0),
            selected_value: state.committed_value(),
            visible_option_count: navigation.visible_option_count,
            visible_from_index: navigation.visible_from_index,
        )
    }
}

/// CC's `<Link url={sessionUrl}><Text dimColor>{sessionUrl}</Text></Link>`
/// (`:214-216`, `:451-453`, `:601-603`): `link_segment` decides the
/// hyperlink-support branch, as `Link.tsx:20-30` does, and the text takes
/// ThemedText's inactive foreground.
fn session_url_segment(url: &str, inactive: Color) -> StyledSegment {
    let mut segment = link_segment(url.to_string(), None, None, None);
    segment.styles.color = Some(inactive);
    segment
}

fn render_review_detail(
    session: &RemoteSessionDetailData,
    elapsed_time: &str,
    can_kill: bool,
    pending: State<Vec<InputAction>>,
    mut pending_menu: State<Option<MenuAction>>,
    theme: Theme,
) -> AnyElement<'static> {
    let completed = session.status == TaskStatus::Completed;
    let running = matches!(session.status, TaskStatus::Pending | TaskStatus::Running);
    let tinted = |text: &str, color: Color| {
        let mut segment = StyledSegment::new(text);
        segment.styles.color = Some(color);
        segment
    };
    // CC `:265-297` `StagePipeline`: Setup is current only before the first
    // progress snapshot; afterwards only the snapshot's stage is, so a snapshot
    // without a stage lights nothing. The rest are `dimColor` (inactive).
    let in_setup = !completed && !session.progress.has_review_progress;
    let mut stage_pipeline = vec![
        tinted(
            "Setup",
            if in_setup {
                theme.background
            } else {
                theme.inactive
            },
        ),
        tinted(" → ", theme.inactive),
    ];
    let stages = [
        ("Find", ReviewStage::Finding),
        ("Verify", ReviewStage::Verifying),
        ("Dedupe", ReviewStage::Synthesizing),
    ];
    for (index, (label, stage)) in stages.into_iter().enumerate() {
        if index > 0 {
            stage_pipeline.push(tinted(" → ", theme.inactive));
        }
        let current = !completed && !in_setup && session.progress.review_stage == Some(stage);
        stage_pipeline.push(tinted(
            label,
            if current {
                theme.background
            } else {
                theme.inactive
            },
        ));
    }
    if completed {
        stage_pipeline.push(tinted(" ✓", theme.success));
    }
    // CC `:349` `completed ? 'ready' : running ? 'running' : session.status`.
    let status_label = if completed {
        "ready"
    } else if running {
        "running"
    } else {
        session.status.as_str()
    };
    // CC `:414-428`: the diamond in `background`, `ultrareview`, then the
    // `dimColor` elapsed time and status, in Dialog's bold title.
    let title = vec![
        tinted(
            &format!(
                "{} ",
                if completed {
                    crate::constants::figures::DIAMOND_FILLED
                } else {
                    crate::constants::figures::DIAMOND_OPEN
                }
            ),
            theme.background,
        ),
        StyledSegment::new("ultrareview"),
        tinted(
            &format!(" · {elapsed_time} · {status_label}"),
            theme.inactive,
        ),
    ];
    let mut menu = pending;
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
    // CC `:431-440` `inputGuide`: Dialog itself keeps the pending-exit text
    // ahead of these children.
    let input_guide = vec![
        element! {
            Byline {
                KeyboardShortcutHint(shortcut: "Enter".to_string(), action: "select".to_string())
                KeyboardShortcutHint(shortcut: "Esc".to_string(), action: "go back".to_string())
            }
        }
        .into_any(),
    ];
    element! { Dialog(title_segments: Some(title), color: Some(theme.background), input_guide_children: input_guide, on_cancel: move |_| menu.write().push(InputAction::Back)) {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
            Text(segments: Some(stage_pipeline))
            // CC `:449-454`: the counts and the URL share one inner column.
            View(flex_direction: FlexDirection::Column) {
                Text(content: review_counts_line(session))
                // CC `:451-453`: `<Link url><Text dimColor>{url}</Text></Link>`.
                Text(segments: Some(vec![session_url_segment(&session.session_url, theme.inactive)]))
            }
            RemoteSessionDetailSelect(options: options, on_change: move |value: String| pending_menu.set(Some(match value.as_str() {
                "open" => MenuAction::Open, "stop" => MenuAction::Stop, "dismiss" => MenuAction::Dismiss, _ => MenuAction::Back,
            })))
        }
    }}.into_any()
}

fn render_ultraplan_detail(
    session: &RemoteSessionDetailData,
    elapsed_time: &str,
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
        .filter(|tool| {
            tool.name == crate::tools::agent_tool::constants::AGENT_TOOL_NAME
                || tool.name == crate::tools::agent_tool::constants::LEGACY_AGENT_TOOL_NAME
        })
        .count();
    // CC `:213` `lastToolCall && …`: an empty summary draws nothing.
    let last = session
        .tool_uses
        .last()
        .map(|tool| format_tool_use_summary(&tool.name, &tool.input))
        .filter(|summary| !summary.is_empty());
    // CC `:106-110`: the phase label only while running, else the status.
    let status = if running {
        phase
            .map(|phase| {
                if phase == "needs_input" {
                    "input required"
                } else {
                    "ready"
                }
            })
            .unwrap_or("running")
    } else {
        session.status.as_str()
    };
    let plan_ready = phase == Some("plan_ready");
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
    let can_kill = can_kill && running;
    let mut options = vec![option("Review in Claude Code on the web", "open")];
    if can_kill {
        options.push(option("Stop ultraplan", "stop"));
    }
    options.push(option("Back", "back"));
    let tinted = |text: String, color: Color| {
        let mut segment = StyledSegment::new(text);
        segment.styles.color = Some(color);
        segment
    };
    // CC `:186-200`: the diamond in `background`, `ultraplan`, then the
    // `dimColor` elapsed time and status, in Dialog's bold title.
    let title = vec![
        tinted(
            format!(
                "{} ",
                if plan_ready {
                    crate::constants::figures::DIAMOND_FILLED
                } else {
                    crate::constants::figures::DIAMOND_OPEN
                }
            ),
            theme.background,
        ),
        StyledSegment::new("ultraplan"),
        tinted(format!(" · {elapsed_time} · {status}"), theme.inactive),
    ];
    // CC `:205-211`: a `success` tick leads the line once the plan is ready.
    let mut counts = Vec::new();
    if plan_ready {
        counts.push(tinted(
            format!("{} ", crate::constants::figures::get().tick),
            theme.success,
        ));
    }
    counts.push(StyledSegment::new(format!(
        "{} {} {verb} · {} {}",
        1 + spawns,
        if spawns == 0 { "agent" } else { "agents" },
        session.tool_uses.len(),
        if session.tool_uses.len() == 1 {
            "tool call"
        } else {
            "tool calls"
        }
    )));
    element! { Dialog(title_segments: Some(title), color: Some(theme.background), on_cancel: move |_| menu.write().push(InputAction::Back)) {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
            Text(segments: Some(counts))
            // CC `:213` `<Text dimColor>`; `:214-216`:
            // `<Link url><Text dimColor>{url}</Text></Link>`.
            #(last.map(|last| element! { Text(content: last, color: theme.inactive) })) Text(segments: Some(vec![session_url_segment(&session.session_url, theme.inactive)]))
            RemoteSessionDetailSelect(options: options, on_change: move |value: String| pending_menu.set(Some(match value.as_str() {
                "open" => MenuAction::Open, "stop" => MenuAction::Stop, _ => MenuAction::Back,
            })))
        }
    }}.into_any()
}
