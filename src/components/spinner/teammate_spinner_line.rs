//! Maps to: CC `components/Spinner/TeammateSpinnerLine.tsx`.
//!
//! One line of the teammate tree, a component per teammate with its own
//! state: the verbs it picked when it mounted, when it went idle, and the work
//! time it froze when every teammate went idle.

use crate::components::spinner::teammate_select_hint::TEAMMATE_SELECT_HINT;
use crate::constants::figures::figures;
use crate::constants::turn_completion_verbs::TURN_COMPLETION_VERBS;
use crate::hooks::use_elapsed_time::use_elapsed_time;
use crate::tasks::types::TaskState;
use crate::types::message::{AssistantContent, Message};
use crate::utils::format::{format_duration, format_number};
use crate::utils::string_utils::JsTrim;
use crate::utils::theme::Theme;
use crate::utils::truncate::truncate_to_width;
use iocraft::prelude::*;
use std::sync::Arc;
use unicode_width::UnicodeWidthStr;

/// Maps to: CC `TeammateSpinnerLine.tsx:34-92` `getMessagePreview` — up to
/// three lines from the newest messages, oldest first.
///
/// User messages are skipped whole. CC only reads blocks of a user message
/// whose `content` is an array: a string `content` is walked character by
/// character and no character is an object block (`:55-57`). Rust's
/// `UserMessage` keeps no record of that shape, and the teammate's string
/// user messages — its prompts, injected and mailbox messages — are the
/// common case. The cost is every array-content user text block (an
/// interruption marker, injected meta text), which CC would show.
pub fn get_message_preview(messages: &[Message]) -> Vec<String> {
    const MAX_LINE_LENGTH: usize = 80;
    let mut lines = Vec::new();

    for message in messages.iter().rev() {
        if lines.len() >= 3 {
            break;
        }
        let Message::Assistant(assistant) = message else {
            continue;
        };
        for block in &assistant.content {
            if lines.len() >= 3 {
                break;
            }
            match block {
                AssistantContent::ToolUse(tool_use) => {
                    let mut tool_line = format!("Using {}…", tool_use.name);
                    // CC `:66-74` — the first truthy of the five input fields,
                    // then its first line.
                    let description = ["description", "prompt", "command", "query", "pattern"]
                        .into_iter()
                        .find_map(|key| {
                            tool_use
                                .input
                                .get(key)
                                .and_then(serde_json::Value::as_str)
                                .filter(|text| !text.is_empty())
                        });
                    if let Some(description) = description {
                        tool_line = description
                            .split('\n')
                            .next()
                            .unwrap_or_default()
                            .to_string();
                    }
                    lines.push(truncate_to_width(&tool_line, MAX_LINE_LENGTH));
                }
                AssistantContent::Text(text) => {
                    // CC `:78-86` — non-blank lines, newest first.
                    let text_lines = text
                        .split('\n')
                        .filter(|line| !line.js_trim().is_empty())
                        .collect::<Vec<_>>();
                    for line in text_lines.iter().rev() {
                        if lines.len() >= 3 {
                            break;
                        }
                        lines.push(truncate_to_width(line, MAX_LINE_LENGTH));
                    }
                }
                _ => {}
            }
        }
    }

    lines.reverse();
    lines
}

#[derive(Default, Props)]
pub struct TeammateSpinnerLineProps {
    /// Maps to: CC `teammate: InProcessTeammateTaskState`. The task as it sits
    /// in `AppState.tasks`, shared rather than copied (it carries the
    /// teammate's messages); anything but an in-process teammate renders
    /// nothing.
    pub teammate: Option<Arc<TaskState>>,
    pub is_last: bool,
    pub is_selected: bool,
    pub is_foregrounded: bool,
    pub all_idle: bool,
    pub show_preview: bool,
}

/// Maps to: CC `TeammateSpinnerLine` (`:95-299`).
///
/// The line itself is held to one row and clipped. CC's progressive widths
/// keep it inside the terminal down to about 34 columns; below that the
/// 25-column activity floor overflows, and Yoga shrinks and wraps its texts
/// where this row is clipped. Preview rows wrap as CC's do (PORTING.md `Ink
/// row box holding wrapping text`).
#[component]
pub fn TeammateSpinnerLine(
    props: &TeammateSpinnerLineProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let teammate = props
        .teammate
        .as_deref()
        .and_then(crate::tasks::in_process_teammate_task::is_in_process_teammate_task);
    // CC `:103-108`: picked once, when the line mounts.
    let spinner_verb = teammate.and_then(|teammate| teammate.spinner_verb.clone());
    let random_verb = hooks.use_state(move || {
        spinner_verb.unwrap_or_else(|| {
            let verbs = crate::constants::spinner_verbs::get_spinner_verbs(Some(
                &crate::utils::settings::get_initial_settings(),
            ));
            crate::utils::lodash::sample(&verbs)
                .cloned()
                .unwrap_or_default()
        })
    });
    let past_tense_verb = teammate.and_then(|teammate| teammate.past_tense_verb.clone());
    let past_tense_verb = hooks.use_state(move || {
        past_tense_verb.unwrap_or_else(|| {
            crate::utils::lodash::sample(TURN_COMPLETION_VERBS)
                .map(|verb| verb.to_string())
                .unwrap_or_default()
        })
    });
    let theme = *hooks.use_context::<Theme>();
    let (columns, _) = hooks.use_terminal_size();
    // CC `:114-117`.
    let mut idle_start_ref = hooks.use_ref(|| None::<u64>);
    let mut frozen_duration_ref = hooks.use_ref(|| None::<String>);
    let is_idle = teammate.is_some_and(|teammate| teammate.is_idle);
    let now_ms = crate::utils::task::framework::now_ms();

    // CC `:120-124` — track when the teammate became idle.
    if is_idle && idle_start_ref.get().is_none() {
        idle_start_ref.set(Some(now_ms));
    } else if !is_idle {
        idle_start_ref.set(None);
    }
    // CC `:127-129` — reset the frozen duration on leaving all-idle.
    if !props.all_idle && frozen_duration_ref.read().is_some() {
        frozen_duration_ref.set(None);
    }
    // CC `:132-135`.
    let idle_elapsed_time = use_elapsed_time(
        &mut hooks,
        idle_start_ref.get().unwrap_or(now_ms),
        is_idle && !props.all_idle,
        1000,
        0,
        None,
    );

    let Some(teammate) = teammate else {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    };

    // CC `:139-146` — freeze the work time (since the task started) the first
    // time every teammate is idle.
    if props.all_idle && frozen_duration_ref.read().is_none() {
        frozen_duration_ref.set(Some(format_duration(
            now_ms
                .saturating_sub(teammate.start_time_ms)
                .saturating_sub(teammate.total_paused_ms.unwrap_or(0)),
        )));
    }
    // CC `:149-156`.
    let display_time = if props.all_idle {
        frozen_duration_ref.read().clone().unwrap_or_default()
    } else {
        idle_elapsed_time.clone()
    };

    let is_selected = props.is_selected;
    let is_highlighted = is_selected || props.is_foregrounded;
    let tree_char = match (is_highlighted, props.is_last) {
        (true, true) => "╘═",
        (true, false) => "╞═",
        (false, true) => "└─",
        (false, false) => "├─",
    };
    let name_color =
        crate::utils::iocraft_color::to_iocraft_color(teammate.identity.color.as_deref(), theme);

    // CC `:158-211` — the progressive layout.
    let columns = columns as usize;
    let base_prefix = 8;
    let full_agent_name = format!("@{}", teammate.identity.agent_name);
    let full_name_width = UnicodeWidthStr::width(full_agent_name.as_str());
    let tool_use_count = teammate
        .progress
        .as_ref()
        .map_or(0, |progress| progress.tool_use_count);
    let token_count = teammate
        .progress
        .as_ref()
        .map_or(0, |progress| progress.token_count);
    let stats_text = format!(
        " · {tool_use_count} tool {} · {} tokens",
        if tool_use_count == 1 { "use" } else { "uses" },
        format_number(token_count),
    );
    let stats_width = UnicodeWidthStr::width(stats_text.as_str());
    let select_hint_text = format!(" · {TEAMMATE_SELECT_HINT}");
    let select_hint_width = UnicodeWidthStr::width(select_hint_text.as_str());
    let view_hint_text = " · enter to view";
    let view_hint_width = UnicodeWidthStr::width(view_hint_text);
    let min_activity_width = 25;
    let space_with_full_name = columns as isize - (base_prefix + full_name_width + 2) as isize;
    let show_name = columns >= 60 && space_with_full_name >= min_activity_width as isize;
    let name_width = if show_name { full_name_width + 2 } else { 0 };
    let available_for_activity = columns as isize - (base_prefix + name_width) as isize;
    let show_view_hint = is_selected
        && !props.is_foregrounded
        && available_for_activity
            > (view_hint_width + stats_width + min_activity_width + 5) as isize;
    let show_select_hint = is_highlighted
        && available_for_activity
            > (select_hint_width
                + if show_view_hint { view_hint_width } else { 0 }
                + stats_width
                + min_activity_width
                + 5) as isize;
    let show_stats = available_for_activity > (stats_width + min_activity_width + 5) as isize;
    let extras_cost = if show_stats { stats_width } else { 0 }
        + if show_select_hint {
            select_hint_width
        } else {
            0
        }
        + if show_view_hint { view_hint_width } else { 0 };
    let activity_max_width = (available_for_activity - extras_cost as isize - 1)
        .max(min_activity_width as isize) as usize;

    // CC `:214-223`.
    let activity_text = teammate
        .progress
        .as_ref()
        .filter(|progress| !progress.recent_activities.is_empty())
        .and_then(|progress| {
            crate::utils::collapse_read_search::summarize_recent_activities(
                &progress.recent_activities,
            )
        })
        .map(|summary| truncate_to_width(&summary, activity_max_width))
        .or_else(|| {
            teammate
                .progress
                .as_ref()
                .and_then(|progress| progress.last_activity.as_ref())
                .and_then(|activity| activity.activity_description.as_deref())
                .filter(|description| !description.is_empty())
                .map(|description| truncate_to_width(description, activity_max_width))
        })
        .unwrap_or_else(|| random_verb.read().clone());

    // CC `:226-253` `renderStatus`.
    let status: Option<(String, Color)> = if teammate.shutdown_requested {
        Some(("[stopping]".to_string(), theme.inactive))
    } else if teammate.awaiting_plan_approval {
        Some(("[awaiting approval]".to_string(), theme.warning))
    } else if teammate.is_idle {
        if props.all_idle {
            Some((
                format!("{} for {display_time}", past_tense_verb.read().as_str()),
                theme.inactive,
            ))
        } else {
            Some((format!("Idle for {idle_elapsed_time}"), theme.inactive))
        }
    } else if is_highlighted {
        // The main spinner above already shows the verb.
        None
    } else if activity_text.ends_with('…') {
        Some((activity_text, theme.inactive))
    } else {
        Some((format!("{activity_text}…"), theme.inactive))
    };

    // CC `:256-259`.
    let preview_lines = if props.show_preview {
        get_message_preview(&teammate.messages)
    } else {
        Vec::new()
    };
    let preview_tree_char = if props.is_last { "   " } else { "│  " };

    element! {
        View(flex_direction: FlexDirection::Column) {
            View(flex_direction: FlexDirection::Row, padding_left: 3u32, height: 1u32, overflow: Overflow::Hidden) {
                // Selection indicator: pointer when selected, otherwise space.
                Text(content: if is_selected { figures().pointer } else { " " }, color: is_selected.then_some(theme.suggestion), weight: if is_selected { Weight::Bold } else { Weight::Normal }, wrap: TextWrap::NoWrap)
                Text(content: format!("{tree_char} "), color: (!is_selected).then_some(theme.inactive), wrap: TextWrap::NoWrap)
                #(show_name.then(|| element! {
                    Text(content: full_agent_name.clone(), color: if is_selected { theme.suggestion } else { name_color }, wrap: TextWrap::NoWrap)
                }))
                #(show_name.then(|| element! {
                    Text(content: ": ", color: (!is_selected).then_some(theme.inactive), wrap: TextWrap::NoWrap)
                }))
                #(status.map(|(text, color)| element! {
                    Text(content: text, color: color, wrap: TextWrap::NoWrap)
                }))
                #(show_stats.then(|| element! {
                    Text(content: stats_text.clone(), color: theme.inactive, wrap: TextWrap::NoWrap)
                }))
                #(show_select_hint.then(|| element! {
                    Text(content: select_hint_text.clone(), color: theme.inactive, wrap: TextWrap::NoWrap)
                }))
                #(show_view_hint.then(|| element! {
                    Text(content: view_hint_text, color: theme.inactive, wrap: TextWrap::NoWrap)
                }))
            }
            // A preview line is up to 80 columns behind an 8-column prefix,
            // so below 88 columns it wraps under itself.
            #(preview_lines.into_iter().map(|line| element! {
                View(flex_direction: FlexDirection::Row, padding_left: 3u32) {
                    View(flex_shrink: 0.0f32) {
                        Text(content: " ", color: theme.inactive, wrap: TextWrap::NoWrap)
                    }
                    View(flex_shrink: 0.0f32) {
                        Text(content: format!("{preview_tree_char} "), color: theme.inactive, wrap: TextWrap::NoWrap)
                    }
                    Text(content: line, color: theme.inactive, wrap: TextWrap::Wrap)
                }
            }))
        }
    }
    .into_any()
}

#[cfg(test)]
pub(crate) mod test_support {
    use iocraft::prelude::*;

    #[derive(Default, Props)]
    pub(crate) struct ExitOnceSizedProps<'a> {
        pub width: u16,
        pub children: Vec<AnyElement<'a>>,
    }

    /// Ends a mock render loop once the terminal is `width` columns wide.
    /// The lines lay themselves out by the terminal's width, and a mount
    /// frame still carries the host terminal's (crossterm's) size; the frame
    /// this ends on is the one laid out at `width`.
    #[component]
    pub(crate) fn ExitOnceSized<'a>(
        props: &mut ExitOnceSizedProps<'a>,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'a>> {
        let mut system = hooks.use_context_mut::<SystemContext>();
        let (width, _) = hooks.use_terminal_size();
        if width == props.width {
            system.exit();
        }
        element! {
            View(flex_direction: FlexDirection::Column) {
                #(&mut props.children)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::ExitOnceSized;
    use super::*;
    use crate::tasks::in_process_teammate_task::InProcessTeammateTaskState;
    use crate::tasks::local_agent_task::{AgentProgress, ToolActivity};
    use futures::StreamExt;

    fn teammate(name: &str) -> InProcessTeammateTaskState {
        crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
            &format!("task-{name}"),
            name,
            "team",
        )
    }

    fn activity(description: &str, is_search: bool, is_read: bool) -> ToolActivity {
        ToolActivity {
            tool_name: "Read".to_string(),
            input: serde_json::Value::Null,
            activity_description: Some(description.to_string()),
            is_search,
            is_read,
        }
    }

    #[derive(Default)]
    struct Line {
        is_last: bool,
        is_selected: bool,
        is_foregrounded: bool,
        all_idle: bool,
        show_preview: bool,
    }

    /// The line as laid out in a terminal `width` columns wide.
    fn render_line(teammate: InProcessTeammateTaskState, line: Line, width: u16) -> String {
        futures::executor::block_on(async move {
            element! {
                ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                    ExitOnceSized(width: width) {
                        TeammateSpinnerLine(
                            teammate: Some(Arc::new(TaskState::InProcessTeammate(teammate))),
                            is_last: line.is_last,
                            is_selected: line.is_selected,
                            is_foregrounded: line.is_foregrounded,
                            all_idle: line.all_idle,
                            show_preview: line.show_preview,
                        )
                    }
                }
            }
            .mock_terminal_render_loop(MockTerminalConfig::default().with_size(width, 8))
            .map(|canvas| canvas.to_string())
            .collect::<Vec<_>>()
            .await
            .pop()
            .expect("a frame")
        })
    }

    fn row(text: &str, prefix: &str) -> String {
        text.lines()
            .find(|line| line.trim_start().starts_with(prefix))
            .map(|line| line.trim().to_string())
            .unwrap_or_default()
    }

    fn assistant(content: Vec<AssistantContent>) -> Message {
        Message::Assistant(crate::types::message::AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content,
            model: None,
            stop_reason: None,
            usage: None,
        })
    }

    fn tool_use(name: &str, input: serde_json::Value) -> AssistantContent {
        AssistantContent::ToolUse(crate::types::message::ToolUseBlock {
            id: crate::types::ids::ToolUseId(format!("toolu_{name}")),
            name: name.to_string(),
            input,
        })
    }

    /// CC `:226-253`: stopping, then awaiting approval, then idle, then the
    /// activity — a rolled-up summary first, the last description next.
    #[test]
    fn the_status_follows_the_official_priority() {
        let wide = |teammate, line, prefix: &'static str, expected: &str| {
            let text = render_line(teammate, line, 120);
            assert_eq!(row(&text, prefix), expected, "canvas=\n{text}");
        };
        let mut stopping = teammate("stop");
        stopping.shutdown_requested = true;
        stopping.awaiting_plan_approval = true;
        wide(
            stopping,
            Line::default(),
            "├─",
            "├─ @stop: [stopping] · 0 tool uses · 0 tokens",
        );

        let mut planner = teammate("planner");
        planner.awaiting_plan_approval = true;
        planner.is_idle = true;
        wide(
            planner,
            Line::default(),
            "├─",
            "├─ @planner: [awaiting approval] · 0 tool uses · 0 tokens",
        );

        wide(
            reader(),
            Line {
                is_last: true,
                ..Line::default()
            },
            "└─",
            "└─ @reader: Searching for 1 pattern, reading 2 files… · 3 tool uses · 12.3k tokens",
        );

        let mut writer = teammate("writer");
        writer.progress = Some(AgentProgress {
            last_activity: Some(activity("Reviewing patch", false, false)),
            ..AgentProgress::default()
        });
        wide(
            writer,
            Line::default(),
            "├─",
            "├─ @writer: Reviewing patch… · 0 tool uses · 0 tokens",
        );
    }

    fn reader() -> InProcessTeammateTaskState {
        let mut reader = teammate("reader");
        reader.progress = Some(AgentProgress {
            tool_use_count: 3,
            token_count: 12_345,
            last_activity: Some(activity("Reviewing patch", false, false)),
            recent_activities: vec![
                activity("a", false, true),
                activity("b", false, true),
                activity("c", true, false),
            ],
            summary: None,
        });
        reader
    }

    /// CC `:158-211`: narrower terminals cut the activity to the room left
    /// beside the stats, then drop the stats and the name.
    #[test]
    fn narrow_terminals_shed_the_activity_tail_then_the_stats_and_name() {
        let last = || Line {
            is_last: true,
            ..Line::default()
        };
        let expected = "└─ @reader: Searching for 1 pattern, reading… · 3 tool uses · 12.3k tokens";
        let text = render_line(reader(), last(), 80);
        assert_eq!(row(&text, "└─"), expected, "canvas=\n{text}");

        let expected = "└─ Searching for 1 pattern, reading 2 files…";
        let text = render_line(reader(), last(), 50);
        assert_eq!(row(&text, "└─"), expected, "canvas=\n{text}");
    }

    /// CC `:103-108` and `:222`: with no activity the line shows the verb the
    /// spawn picked; without one it picks its own when it mounts.
    #[test]
    fn an_active_line_without_activity_shows_a_spinner_verb() {
        let mut spawned = teammate("spawned");
        spawned.spinner_verb = Some("Pondering".to_string());
        let expected = "├─ @spawned: Pondering… · 0 tool uses · 0 tokens";
        let text = render_line(spawned, Line::default(), 120);
        assert_eq!(row(&text, "├─"), expected, "canvas=\n{text}");

        let text = render_line(teammate("bare"), Line::default(), 120);
        let status = text
            .lines()
            .find_map(|line| line.split_once("@bare: "))
            .map(|(_, rest)| rest.split(" · ").next().unwrap_or_default().to_string())
            .expect("status");
        let verbs = crate::constants::spinner_verbs::get_spinner_verbs(Some(
            &crate::utils::settings::get_initial_settings(),
        ));
        assert!(
            verbs.iter().any(|verb| status == format!("{verb}…")),
            "status={status}"
        );
    }

    /// CC `:243-247`: a highlighted active line leaves the verb to the main
    /// spinner and shows the select hint.
    #[test]
    fn a_highlighted_active_line_shows_no_status() {
        let mut viewed = teammate("viewed");
        viewed.spinner_verb = Some("Pondering".to_string());
        let expected = format!("╞═ @viewed:  · 0 tool uses · 0 tokens · {TEAMMATE_SELECT_HINT}");
        let text = render_line(
            viewed,
            Line {
                is_foregrounded: true,
                ..Line::default()
            },
            120,
        );
        assert_eq!(row(&text, "╞═"), expected, "canvas=\n{text}");

        // Selected but not viewed: the view hint as well.
        let expected = format!(
            "❯╘═ @picked:  · 0 tool uses · 0 tokens · {TEAMMATE_SELECT_HINT} · enter to view"
        );
        let text = render_line(
            teammate("picked"),
            Line {
                is_selected: true,
                is_last: true,
                ..Line::default()
            },
            120,
        );
        assert_eq!(row(&text, "❯╘═"), expected, "canvas=\n{text}");

        // Selected and viewed: no view hint.
        let expected = format!("❯╞═ @both:  · 0 tool uses · 0 tokens · {TEAMMATE_SELECT_HINT}");
        let text = render_line(
            teammate("both"),
            Line {
                is_selected: true,
                is_foregrounded: true,
                ..Line::default()
            },
            120,
        );
        assert_eq!(row(&text, "❯╞═"), expected, "canvas=\n{text}");
    }

    /// CC `:139-146`, `:233-238`: once every teammate is idle the line shows
    /// its past-tense verb and its work time since the task started, frozen.
    #[test]
    fn an_all_idle_line_shows_the_past_tense_verb_and_its_work_time() {
        let mut idle = teammate("idle");
        idle.is_idle = true;
        idle.past_tense_verb = Some("Baked".to_string());
        // Two minutes of work and five paused: "2m" whatever seconds the
        // render takes to happen.
        idle.start_time_ms = crate::utils::task::framework::now_ms() - 125_000;
        idle.total_paused_ms = Some(5_000);
        let all_idle = || Line {
            all_idle: true,
            ..Line::default()
        };
        let text = render_line(idle, all_idle(), 120);
        let row_text = row(&text, "├─");
        assert!(
            row_text.starts_with("├─ @idle: Baked for 2m ")
                && row_text.ends_with("s · 0 tool uses · 0 tokens"),
            "canvas=\n{text}"
        );

        // Without a past-tense verb the line takes one of the turn
        // completion verbs. The task starts when the fixture is built, so
        // its work time depends on how soon the render follows and is not
        // checked here.
        let mut unnamed = teammate("unnamed");
        unnamed.is_idle = true;
        let text = render_line(unnamed, all_idle(), 120);
        assert!(
            TURN_COMPLETION_VERBS
                .iter()
                .any(|verb| text.contains(&format!("@unnamed: {verb} for "))),
            "canvas=\n{text}"
        );
    }

    /// CC `:132-135`, `:241`: an idle line among working teammates counts up
    /// from when it went idle, frame by frame.
    #[test]
    fn an_idle_line_counts_up_while_others_work() {
        let mut idle = teammate("waiting");
        idle.is_idle = true;
        let frames = futures::executor::block_on(async move {
            let mut app = element! {
                ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                    TeammateSpinnerLine(teammate: Some(Arc::new(TaskState::InProcessTeammate(idle))))
                }
            };
            let mut render_loop = Box::pin(
                app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(120, 4)),
            );
            // Until the count has moved past 0s, however late the first tick.
            let mut frames = Vec::new();
            while let Some(canvas) = render_loop.next().await {
                let text = canvas.to_string();
                let done = text.contains("Idle for ") && !text.contains("Idle for 0s");
                frames.push(text);
                if done {
                    break;
                }
            }
            frames
        });
        assert!(
            frames.iter().any(|text| text.contains("Idle for 0s")),
            "frames={frames:?}"
        );
        let last = frames
            .last()
            .map(|text| row(text, "├─"))
            .unwrap_or_default();
        assert!(
            last.starts_with("├─ @waiting: Idle for ")
                && last.ends_with("s · 0 tool uses · 0 tokens"),
            "frames={frames:?}"
        );
    }

    #[test]
    fn preview_lines_hang_under_the_line() {
        let mut previewed = teammate("previewed");
        previewed.messages = vec![assistant(vec![AssistantContent::Text(
            "checked permissions".to_string().into(),
        )])];
        // CC `:290-294`: blank pointer column, then the tree continuation.
        let text = render_line(
            previewed.clone(),
            Line {
                show_preview: true,
                ..Line::default()
            },
            120,
        );
        assert!(
            text.lines()
                .any(|line| line.trim_end() == "    │   checked permissions"),
            "canvas=\n{text}"
        );
        let text = render_line(
            previewed,
            Line {
                show_preview: true,
                is_last: true,
                ..Line::default()
            },
            120,
        );
        assert!(
            text.lines()
                .any(|line| line.trim_end() == "        checked permissions"),
            "canvas=\n{text}"
        );
    }

    /// A preview line is up to 80 columns behind an 8-column prefix: in a
    /// narrower terminal it wraps under itself (CC's last Text shrinks).
    #[test]
    fn a_long_preview_line_wraps_under_itself() {
        let mut previewed = teammate("previewed");
        previewed.messages = vec![assistant(vec![AssistantContent::Text(
            "one two three four five six seven eight nine ten eleven twelve"
                .to_string()
                .into(),
        )])];
        let text = render_line(
            previewed,
            Line {
                show_preview: true,
                ..Line::default()
            },
            40,
        );
        let rows = text
            .lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty())
            .skip(1)
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                "    │   one two three four five six",
                "        seven eight nine ten eleven",
                "        twelve",
            ],
            "canvas=\n{text}"
        );
    }

    #[test]
    fn message_preview_matches_official_recent_message_rules() {
        let user = Message::User(crate::types::message::UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "a prompt the teammate received".to_string().into(),
            )],
            is_compact_summary: false,
            plan_content: None,
            image_paste_ids: None,
            is_visible_in_transcript_only: false,
            mcp_meta: None,
            source_tool_assistant_uuid: None,
            permission_mode: None,
            origin: None,
            summarize_metadata: None,
        });
        let messages = vec![
            assistant(vec![AssistantContent::Text(
                "older line".to_string().into(),
            )]),
            user,
            assistant(vec![
                tool_use(
                    "Bash",
                    serde_json::json!({"description": "", "command": "cargo test\n--nocapture"}),
                ),
                AssistantContent::Text("\nnewer one\n   \nnewer two".to_string().into()),
            ]),
        ];

        // CC `:67-71` skips the empty description (`||`), takes the command's
        // first line; the blank text lines are filtered; the user message
        // (string content in CC) contributes nothing.
        assert_eq!(
            get_message_preview(&messages),
            vec!["newer one", "newer two", "cargo test"]
        );
    }

    #[test]
    fn message_preview_uses_the_tool_fallback_and_caps_at_three() {
        let messages = vec![assistant(vec![
            tool_use("Read", serde_json::json!({"file_path": "/tmp/a"})),
            AssistantContent::Text("one\ntwo\nthree\nfour".to_string().into()),
        ])];

        assert_eq!(
            get_message_preview(&messages),
            vec!["three", "four", "Using Read…"]
        );
    }
}
