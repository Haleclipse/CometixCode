//! Maps to: CC `components/CoordinatorAgentStatus.tsx`.
//!
//! The steerable list of background agents under the prompt footer. It
//! exists on ant builds only: CC gates the mount (`PromptInputFooter.tsx:227`)
//! and the count (`:127`) on `"external" === 'ant'`.
//!
//! The rows' `onClick` / `onMouseEnter` handlers need Ink's mouse tracking,
//! which only fullscreen turns on, so on the inline path hover is always false
//! and the rows are plain text.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use crate::constants::figures::{BLACK_CIRCLE, PAUSE_ICON, PLAY_ICON};
use crate::state::app_state::{use_app_state, use_app_state_store};
use crate::state::app_state_store::FooterItem;
use crate::tasks::local_agent_task::{
    LocalAgentTaskState, is_local_agent_task, is_panel_agent_task,
};
use crate::tasks::types::TaskState;
use crate::utils::format::{format_duration, format_number};
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use unicode_width::UnicodeWidthStr;

/// Maps to: CC `CoordinatorAgentStatus.tsx:40-49` `getVisibleAgentTasks` —
/// the panel's tasks, minus one dismissed with `x` (`evictAfter === 0`), by
/// start time. The sort is stable, as JS's is.
pub fn get_visible_agent_tasks(
    tasks: &BTreeMap<String, Arc<TaskState>>,
) -> Vec<&LocalAgentTaskState> {
    let mut visible = tasks
        .values()
        .filter(|task| is_panel_agent_task(task))
        .filter_map(|task| is_local_agent_task(task))
        .filter(|task| task.evict_after != Some(0))
        .collect::<Vec<_>>();
    visible.sort_by_key(|task| task.start_time_ms);
    visible
}

/// Maps to: CC `CoordinatorAgentStatus.tsx:124-131` `useCoordinatorTaskCount`
/// — the visible rows plus the `main` row, or 0 on external builds and when
/// there are none. The panel's tick evicts expired tasks from `tasks`, so the
/// count needs no tick of its own.
pub fn use_coordinator_task_count(hooks: &mut Hooks) -> usize {
    let tasks = use_app_state(hooks, |state| Arc::clone(&state.tasks));
    coordinator_task_count(&tasks)
}

/// The body of [`use_coordinator_task_count`], for callers that already hold
/// the tasks.
pub fn coordinator_task_count(tasks: &BTreeMap<String, Arc<TaskState>>) -> usize {
    if !crate::utils::build_profile::build_audience().is_internal() {
        return 0;
    }
    match get_visible_agent_tasks(tasks).len() {
        0 => 0,
        count => count + 1,
    }
}

/// Rows the mounted panel takes: `marginTop={1}`, the `main` row and each
/// visible task's line(s) (`:98-115`), or nothing when it renders null. The
/// footer height budget reserves them; a row is one line unless its name or
/// description carries line breaks (see `agent_line`).
pub fn coordinator_task_panel_height(
    tasks: &BTreeMap<String, Arc<TaskState>>,
    agent_name_registry: &indexmap::IndexMap<String, crate::types::ids::AgentId>,
) -> usize {
    if coordinator_task_count(tasks) == 0 {
        return 0;
    }
    let name_by_agent_id = name_by_agent_id(agent_name_registry);
    2 + get_visible_agent_tasks(tasks)
        .into_iter()
        .map(|task| agent_line_height(task, name_by_agent_id.get(task.task_id.as_str()).copied()))
        .sum::<usize>()
}

/// CC `:88-92` `nameByAgentId`: the registry inverted; a later name for the
/// same id wins.
fn name_by_agent_id(
    agent_name_registry: &indexmap::IndexMap<String, crate::types::ids::AgentId>,
) -> std::collections::HashMap<&str, &str> {
    agent_name_registry
        .iter()
        .map(|(name, agent_id)| (agent_id.0.as_str(), name.as_str()))
        .collect()
}

/// Maps to: CC `CoordinatorAgentStatus.tsx:51-117` `CoordinatorTaskPanel`.
#[component]
pub fn CoordinatorTaskPanel(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    let tasks = use_app_state(&mut hooks, |state| Arc::clone(&state.tasks));
    let viewing_agent_task_id =
        use_app_state(&mut hooks, |state| state.viewing_agent_task_id.clone());
    let agent_name_registry =
        use_app_state(&mut hooks, |state| Arc::clone(&state.agent_name_registry));
    let coordinator_task_index = use_app_state(&mut hooks, |state| state.coordinator_task_index);
    let tasks_selected = use_app_state(&mut hooks, |state| {
        state.footer_selection == Some(FooterItem::Tasks)
    });
    let selected_index = tasks_selected.then_some(coordinator_task_index);
    let store = use_app_state_store(&mut hooks);
    let (columns, _) = hooks.use_terminal_size();

    let has_tasks = tasks.values().any(|task| is_panel_agent_task(task));

    // `:63-87`: a 1s tick while panel tasks exist — evict the ones past their
    // `evictAfter` deadline, then re-render for the elapsed times. The tick
    // reads the store at fire time, as CC reads `tasksRef.current`.
    let mut tick = hooks.use_state(|| 0u64);
    hooks.use_interval(
        move || {
            let now = crate::utils::task::framework::now_ms();
            let expired = store
                .get()
                .tasks
                .values()
                .filter(|task| is_panel_agent_task(task))
                .filter_map(|task| is_local_agent_task(task))
                // `(t.evictAfter ?? Infinity) <= now`.
                .filter(|task| task.evict_after.is_some_and(|deadline| deadline <= now))
                .map(|task| task.task_id.clone())
                .collect::<Vec<_>>();
            for task_id in expired {
                crate::utils::task::framework::evict_terminal_task(&task_id, &store);
            }
            tick.set(tick.get().wrapping_add(1));
        },
        has_tasks.then_some(Duration::from_secs(1)),
    );

    let visible_tasks = get_visible_agent_tasks(&tasks);
    if visible_tasks.is_empty() {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    }

    let name_by_agent_id = name_by_agent_id(&agent_name_registry);
    let now = crate::utils::task::framework::now_ms();

    let mut rows = vec![main_line(
        selected_index == Some(0),
        viewing_agent_task_id.is_none(),
        &theme,
    )];
    rows.extend(visible_tasks.iter().enumerate().map(|(index, task)| {
        agent_line(
            task,
            name_by_agent_id.get(task.task_id.as_str()).copied(),
            selected_index == Some(index as i32 + 1),
            viewing_agent_task_id.as_deref() == Some(task.task_id.as_str()),
            usize::from(columns),
            now,
            &theme,
        )
    }));

    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
            #(rows)
        }
    }
    .into_any()
}

/// Maps to: CC `CoordinatorAgentStatus.tsx:133-157` `MainLine`. Its `Text`
/// is `ThemedText`, whose `dimColor` is the `inactive` foreground
/// (`ThemedText.tsx:108-111`), not ANSI dim.
fn main_line(is_selected: bool, is_viewed: bool, theme: &Theme) -> AnyElement<'static> {
    let figures = crate::constants::figures::get();
    let prefix = if is_selected {
        format!("{} ", figures.pointer)
    } else {
        "  ".to_string()
    };
    let bullet = if is_viewed {
        BLACK_CIRCLE
    } else {
        figures.circle
    };
    element! {
        View {
            Text(
                content: format!("{prefix}{bullet} main"),
                color: (!is_selected && !is_viewed).then_some(theme.inactive),
                weight: if is_viewed { Weight::Bold } else { Weight::Normal },
                wrap: TextWrap::NoWrap,
            )
        }
    }
    .into_any()
}

/// Maps to: CC `CoordinatorAgentStatus.tsx:167-257` `AgentLine`.
///
/// CC's `<Text>` wraps; here the row does not (`NoWrap`, UI-057). The
/// description is already truncated to the width the rest leaves
/// (`:216-226`), so the two differ only when the name and suffix alone
/// overrun the row. The footer is a fixed height budget, and a wrapped row's
/// height would follow the elapsed time: the `PromptInput-scoped footer
/// layout wake` carrier could wake the budget owner on the tick, but the
/// owner and the panel would each read the clock, and across a second
/// boundary their row heights would disagree.
fn agent_line(
    task: &LocalAgentTaskState,
    name: Option<&str>,
    is_selected: bool,
    is_viewed: bool,
    columns: usize,
    now: u64,
    theme: &Theme,
) -> AnyElement<'static> {
    let figures = crate::constants::figures::get();
    // `taskStatusUtils.ts#isTerminalStatus`, the same predicate.
    let is_running = !crate::task::is_terminal_task_status(&task.status);
    // `task.totalPausedMs ?? 0`: only in-process teammates write it
    // (`inProcessRunner.ts:1187`), so a local agent's is always 0.
    let elapsed_ms = if is_running {
        now.saturating_sub(task.start_time_ms)
    } else {
        task.end_time_ms
            .unwrap_or(task.start_time_ms)
            .saturating_sub(task.start_time_ms)
    };
    let elapsed = format_duration(elapsed_ms);

    // `:186-195`: the arrow follows the activity state, as Spinner's does.
    let token_count = task.progress.as_ref().map(|progress| progress.token_count);
    let arrow = if task
        .progress
        .as_ref()
        .is_some_and(|progress| progress.last_activity.is_some())
    {
        figures.arrow_down
    } else {
        figures.arrow_up
    };
    let token_text = match token_count {
        Some(tokens) if tokens > 0 => format!(" · {arrow} {} tokens", format_number(tokens)),
        _ => String::new(),
    };

    let queued_count = task.pending_messages.len();
    let queued_text = if queued_count > 0 {
        format!(" · {queued_count} queued")
    } else {
        String::new()
    };

    let display_description = display_description(task);

    let prefix = if is_selected {
        format!("{} ", figures.pointer)
    } else {
        "  ".to_string()
    };
    let bullet = if is_viewed {
        BLACK_CIRCLE
    } else {
        figures.circle
    };
    let dim = !is_selected && !is_viewed;

    let sep = if is_running { PLAY_ICON } else { PAUSE_ICON };
    // `:209-226`: the name is the steering handle — kept out of truncation
    // and undimmed.
    let name_part = name.map(|name| format!("{name}: ")).unwrap_or_default();
    let hint_part = if is_selected && !is_viewed {
        format!(" · x to {}", if is_running { "stop" } else { "clear" })
    } else {
        String::new()
    };
    let suffix_part = format!(" {sep} {elapsed}{token_text}{queued_text}{hint_part}");
    let available_for_desc = columns as isize
        - UnicodeWidthStr::width(prefix.as_str()) as isize
        - UnicodeWidthStr::width(format!("{bullet} ").as_str()) as isize
        - UnicodeWidthStr::width(name_part.as_str()) as isize
        - UnicodeWidthStr::width(suffix_part.as_str()) as isize;
    // `wrapText(.., 'truncate-end')` (`ink/wrap-text.ts:15-37`) gives `…` at
    // one column even for text that fits; iocraft's `wrap_text` keeps such
    // text, so that column is taken here — per line, as iocraft truncates, so
    // the row keeps the lines `agent_line_height` counts.
    let truncated = match available_for_desc.max(0) as usize {
        1 => display_description
            .split('\n')
            .map(|_| "…")
            .collect::<Vec<_>>()
            .join("\n"),
        available => wrap_text(display_description, available, TextWrap::TruncateEnd),
    };

    // `:228-245`, its nested `<Text>`s as segments (PORTING `Explicit
    // structured Ink text-flow carrier`): `None` inherits the row's style.
    // These are `ThemedText`s, so `dimColor` is the `inactive` foreground
    // (`ThemedText.tsx:108-111`); `dimColor={false}` sets no color, so the
    // name keeps the row's — the `:209` comment's "undimmed" is not what
    // renders.
    let mut segments = vec![StyledSegment::new(format!("{prefix}{bullet} "))];
    if let Some(name) = name {
        let mut name_segment = StyledSegment::new(name);
        name_segment.styles.bold = Some(true);
        segments.push(name_segment);
        segments.push(StyledSegment::new(": "));
    }
    segments.push(StyledSegment::new(format!(
        "{truncated} {sep} {elapsed}{token_text}"
    )));
    if queued_count > 0 {
        let mut queued_segment = StyledSegment::new(queued_text);
        queued_segment.styles.color = Some(theme.warning);
        segments.push(queued_segment);
    }
    if !hint_part.is_empty() {
        let mut hint_segment = StyledSegment::new(hint_part);
        hint_segment.styles.color = Some(theme.inactive);
        segments.push(hint_segment);
    }

    element! {
        View {
            Text(
                segments: segments,
                color: dim.then_some(theme.inactive),
                weight: if is_viewed { Weight::Bold } else { Weight::Normal },
                wrap: TextWrap::NoWrap,
            )
        }
    }
    .into_any()
}

/// CC `:201` `task.progress?.summary || task.description` — an empty summary
/// is falsy.
fn display_description(task: &LocalAgentTaskState) -> &str {
    task.progress
        .as_ref()
        .and_then(|progress| progress.summary.as_deref())
        .filter(|summary| !summary.is_empty())
        .unwrap_or(&task.description)
}

/// Lines an [`agent_line`] takes: one, plus each line break in the name or
/// the description, which are model-written and drawn as they are; the
/// suffix has none. Truncation is per line and never removes a break, so
/// this holds at any width.
fn agent_line_height(task: &LocalAgentTaskState, name: Option<&str>) -> usize {
    1 + name.map_or(0, |name| name.matches('\n').count())
        + display_description(task).matches('\n').count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::local_agent_task::local_agent_task_state_for_test;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{AudienceOverrideGuard, audience_tests};

    fn tasks_of(tasks: Vec<LocalAgentTaskState>) -> Arc<BTreeMap<String, Arc<TaskState>>> {
        Arc::new(
            tasks
                .into_iter()
                .map(|task| (task.task_id.clone(), Arc::new(TaskState::LocalAgent(task))))
                .collect(),
        )
    }

    fn task(id: &str, start: u64, status: &str) -> LocalAgentTaskState {
        let mut task = local_agent_task_state_for_test(id, status);
        task.start_time_ms = start;
        task.description = format!("working {id}");
        task
    }

    audience_tests!(#[test] fn visible_tasks_drop_dismissed_and_main_session_and_sort_by_start);

    fn visible_tasks_drop_dismissed_and_main_session_and_sort_by_start(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        // CC CoordinatorAgentStatus.tsx:40-49 with LocalAgentTask.tsx:216-218.
        let mut dismissed = task("ahidden", 30, "completed");
        dismissed.evict_after = Some(0);
        let mut main_session = task("smain", 5, "running");
        main_session.agent_type = "main-session".to_string();
        let mut later = task("aexpiring", 40, "completed");
        later.evict_after = Some(u64::MAX);
        let tasks = tasks_of(vec![
            dismissed,
            main_session,
            task("bsecond", 20, "running"),
            task("cfirst", 10, "running"),
            later,
        ]);
        assert_eq!(
            get_visible_agent_tasks(&tasks)
                .iter()
                .map(|task| task.task_id.as_str())
                .collect::<Vec<_>>(),
            vec!["cfirst", "bsecond", "aexpiring"]
        );
        // `:127-129`: the rows plus `main`, on ant builds only.
        let expected = if crate::utils::build_profile::build_audience().is_internal() {
            4
        } else {
            0
        };
        assert_eq!(coordinator_task_count(&tasks), expected);
        assert_eq!(
            coordinator_task_panel_height(&tasks, &indexmap::IndexMap::new()),
            if expected == 0 { 0 } else { expected + 1 }
        );
        assert_eq!(coordinator_task_count(&tasks_of(Vec::new())), 0);
    }

    audience_tests!(#[test] fn panel_height_counts_line_breaks_in_names_and_descriptions);

    fn panel_height_counts_line_breaks_in_names_and_descriptions(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        // A model-written description or name with a line break draws more
        // than one line; the budget follows what is drawn.
        let mut multi = task("amulti", 10, "running");
        multi.description = "first\nsecond\nthird".to_string();
        let tasks = tasks_of(vec![multi.clone(), task("aplain", 20, "running")]);
        let mut registry = indexmap::IndexMap::new();
        registry.insert(
            "two\nlines".to_string(),
            crate::types::ids::as_agent_id("aplain"),
        );
        if crate::utils::build_profile::build_audience().is_internal() {
            // margin + main + (1 + 2) + (1 + 1)
            assert_eq!(coordinator_task_panel_height(&tasks, &registry), 7);
        } else {
            assert_eq!(coordinator_task_panel_height(&tasks, &registry), 0);
        }
        let theme = *crate::utils::theme::current();
        for columns in [80, 51, 40] {
            let text = line_text(
                agent_line(&multi, None, false, false, columns, 5_000, &theme),
                columns as u16,
            );
            assert_eq!(
                text.lines().filter(|line| !line.trim().is_empty()).count(),
                agent_line_height(&multi, None),
                "columns={columns}\n{text}"
            );
        }
    }

    fn line_canvas(element: AnyElement<'static>, width: u16) -> Canvas {
        let mut element = element;
        element.render(Some(width as usize))
    }

    fn line_text(element: AnyElement<'static>, width: u16) -> String {
        line_canvas(element, width).to_string()
    }

    /// The foreground and ANSI dim of the first cell of `needle`.
    fn style_at(canvas: &Canvas, needle: &str) -> (Option<Color>, bool, Weight) {
        let text = canvas.to_string();
        let (y, line) = text
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains(needle))
            .unwrap_or_else(|| panic!("{needle:?} not in\n{text}"));
        let x = UnicodeWidthStr::width(&line[..line.find(needle).unwrap()]);
        let style = canvas
            .cell(x, y)
            .and_then(|cell| cell.text_style())
            .cloned()
            .unwrap_or_default();
        (style.color, style.dim, style.weight)
    }

    #[test]
    fn main_line_marks_selection_and_view() {
        // CC `:133-157`; `dimColor` is the inactive foreground.
        let theme = *crate::utils::theme::current();
        let figures = crate::constants::figures::get();
        assert_eq!(
            line_text(main_line(false, true, &theme), 40).trim_end(),
            format!("  {BLACK_CIRCLE} main")
        );
        assert_eq!(
            line_text(main_line(true, false, &theme), 40).trim_end(),
            format!("{} {} main", figures.pointer, figures.circle)
        );
        let idle = line_canvas(main_line(false, false, &theme), 40);
        assert_eq!(
            style_at(&idle, "main"),
            (Some(theme.inactive), false, Weight::Normal)
        );
        let viewed = line_canvas(main_line(false, true, &theme), 40);
        assert_eq!(style_at(&viewed, "main"), (None, false, Weight::Bold));
    }

    #[test]
    fn agent_line_shows_name_summary_elapsed_tokens_queued_and_hint() {
        // CC `:167-245`.
        let theme = *crate::utils::theme::current();
        let figures = crate::constants::figures::get();
        let mut running = task("aworker", 1_000, "running");
        running.description = "static description".to_string();
        running.progress = Some(crate::tasks::local_agent_task::AgentProgress {
            token_count: 12_500,
            summary: Some("AI summary".to_string()),
            ..Default::default()
        });
        running.pending_messages = vec!["one".to_string(), "two".to_string()];
        let text = line_text(
            agent_line(&running, Some("research"), true, false, 120, 62_000, &theme),
            120,
        );
        assert_eq!(
            text.trim_end(),
            format!(
                "{} {} research: AI summary {PLAY_ICON} 1m 1s · {} 12.5k tokens · 2 queued · x to stop",
                figures.pointer, figures.circle, figures.arrow_up
            )
        );

        // A finished agent's time stops at its end; the hint says clear, and
        // an empty summary falls back to the description.
        let mut done = task("adone", 1_000, "completed");
        done.end_time_ms = Some(3_000);
        done.progress = Some(crate::tasks::local_agent_task::AgentProgress {
            summary: Some(String::new()),
            ..Default::default()
        });
        let text = line_text(agent_line(&done, None, true, false, 80, 99_000, &theme), 80);
        assert_eq!(
            text.trim_end(),
            format!(
                "{} {} working adone {PAUSE_ICON} 2s · x to clear",
                figures.pointer, figures.circle
            )
        );

        // `:216-226`: the description gives way to the name and suffix, which
        // take 50 columns here, with an ellipsis; viewing the row drops the
        // hint.
        let text = line_text(
            agent_line(&running, Some("research"), true, true, 55, 62_000, &theme),
            55,
        );
        assert_eq!(
            text.trim_end(),
            format!(
                "{} {BLACK_CIRCLE} research: AI s… {PLAY_ICON} 1m 1s · {} 12.5k tokens · 2 queued",
                figures.pointer, figures.arrow_up
            )
        );
        assert_eq!(UnicodeWidthStr::width(text.trim_end()), 55, "{text}");

        // At one column the description is `…`, as Ink's truncate gives even
        // for text that fits (`wrap-text.ts:20-21`).
        let mut short = task("ashort", 1_000, "running");
        short.description = "a".to_string();
        let suffix_width = UnicodeWidthStr::width(format!(" {PLAY_ICON} 1m 1s").as_str());
        let columns = 2 + 2 + 1 + suffix_width;
        let text = line_text(
            agent_line(&short, None, false, false, columns, 62_000, &theme),
            columns as u16,
        );
        assert!(text.contains(&format!(" … {PLAY_ICON}")), "{text}");
    }

    #[test]
    fn agent_line_colors_follow_themed_text() {
        // CC `:228-245` through `ThemedText`: an inactive row is the inactive
        // foreground, the name inside it keeps that color but is bold
        // (`dimColor={false}` sets no color), the queued count is warning and
        // the hint inactive — none of it ANSI dim.
        let theme = *crate::utils::theme::current();
        let mut queued = task("aqueued", 1_000, "running");
        queued.pending_messages = vec!["one".to_string()];
        let row = line_canvas(
            agent_line(&queued, Some("scout"), false, false, 120, 5_000, &theme),
            120,
        );
        assert_eq!(
            style_at(&row, "working"),
            (Some(theme.inactive), false, Weight::Normal)
        );
        assert_eq!(
            style_at(&row, "scout"),
            (Some(theme.inactive), false, Weight::Bold)
        );
        assert_eq!(
            style_at(&row, "1 queued"),
            (Some(theme.warning), false, Weight::Normal)
        );
        let selected = line_canvas(
            agent_line(&queued, Some("scout"), true, false, 120, 5_000, &theme),
            120,
        );
        assert_eq!(
            style_at(&selected, "working"),
            (None, false, Weight::Normal)
        );
        assert_eq!(
            style_at(&selected, "x to stop"),
            (Some(theme.inactive), false, Weight::Normal)
        );
    }

    /// CC `:63-87`: the panel's 1s tick evicts a finished, notified task past
    /// its `evictAfter` deadline, and the panel stops listing it. The panel is
    /// internal-audience only, so the test holds that audience.
    #[tokio::test(flavor = "current_thread")]
    async fn the_tick_evicts_tasks_past_their_deadline() {
        let _audience = AudienceOverrideGuard::set(BuildAudience::AnthropicInternal);
        use futures::StreamExt;
        let mut expired = task("aexpired", 10, "completed");
        expired.end_time_ms = Some(20);
        expired.notified = true;
        expired.evict_after = Some(1);
        let mut state = crate::state::app_state_store::AppState::default();
        state.tasks = tasks_of(vec![expired, task("arunning", 30, "running")]);
        let store = crate::state::store::AppStore::new(state, None);
        let mut panel = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        CoordinatorTaskPanel
                    }.into_any()),
                )
            }
        };
        let (_keys, events) = async_channel::unbounded();
        let mut frames =
            Box::pin(panel.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(100, 10),
            ));
        let mut frame = frames.next().await.expect("the panel ended").to_string();
        assert!(frame.contains("working aexpired"), "{frame}");
        // The panel evicts on its first 1 s tick (product time), and the
        // eviction redraws. The other ticks draw nothing new: the running
        // task's elapsed time, days long, shows no seconds. A panel that
        // never evicts leaves the test to the harness timeout.
        while frame.contains("working aexpired") {
            frame = frames.next().await.expect("the panel ended").to_string();
        }
        assert!(!store.get().tasks.contains_key("aexpired"));
        assert!(frame.contains("working arunning"), "{frame}");
    }
}
