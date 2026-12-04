//! Maps to: CC `components/TaskListV2.tsx`.
//!
//! The task list as the spinner and the REPL show it: the props are the
//! tasks and whether the list stands alone; the component reads the team,
//! the running teammates, and the terminal size itself, and keeps when each
//! task turned completed so a recent completion stays in view for 30s.

use crate::constants::figures;
use crate::utils::string_utils::js_parse_int;
use crate::utils::tasks::{TaskRecord, is_todo_v2_enabled};
use crate::utils::theme::Theme;
use crate::utils::truncate::truncate_to_width;
use iocraft::prelude::*;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use unicode_width::UnicodeWidthStr;

/// Maps to: CC `TaskListV2.tsx:25` `RECENT_COMPLETED_TTL_MS`.
pub const RECENT_COMPLETED_TTL_MS: u64 = 30_000;

#[derive(Default, Props)]
pub struct TaskListV2Props {
    /// CC `tasks: Task[]`.
    pub tasks: Arc<Vec<TaskRecord>>,
    /// CC `isStandalone?: boolean`.
    pub is_standalone: bool,
}

/// Maps to: CC `TaskListV2.tsx:27-34#byIdAsc`: `parseInt(id, 10)` on both,
/// `aNum - bNum` when neither is NaN, else `localeCompare`. Mixing the two is
/// not a total order, so callers sort through `js_sort::sort_by`.
pub fn task_list_v2_by_id_asc(a: &TaskRecord, b: &TaskRecord) -> std::cmp::Ordering {
    let a_num = js_parse_int(&a.id, Some(10));
    let b_num = js_parse_int(&b.id, Some(10));
    if !a_num.is_nan() && !b_num.is_nan() {
        // The sign of `aNum - bNum`; `Infinity - Infinity` is NaN, which
        // `sort` takes as 0.
        return a_num
            .partial_cmp(&b_num)
            .unwrap_or(std::cmp::Ordering::Equal);
    }
    crate::tools::grep_tool::javascript_locale_compare(&a.id, &b.id)
}

/// Maps to: CC `TaskListV2.tsx:53` `maxDisplay`.
pub fn task_list_v2_max_display(rows: usize) -> usize {
    if rows <= 10 {
        0
    } else {
        10.min(3.max(rows.saturating_sub(14)))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskListV2Counts {
    pub completed: usize,
    pub pending: usize,
    pub in_progress: usize,
}

/// Maps to: CC `TaskListV2.tsx:145-147`: in progress is whatever is neither
/// completed nor pending.
pub fn task_list_v2_counts(tasks: &[TaskRecord]) -> TaskListV2Counts {
    let completed = tasks
        .iter()
        .filter(|task| task.status == "completed")
        .count();
    let pending = tasks.iter().filter(|task| task.status == "pending").count();
    TaskListV2Counts {
        completed,
        pending,
        in_progress: tasks.len().saturating_sub(completed + pending),
    }
}

/// The visible and hidden tasks, by reference: the list re-renders with the
/// spinner's frames, so nothing here copies a task.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskListV2Visibility<'a> {
    pub visible_tasks: Vec<&'a TaskRecord>,
    pub hidden_tasks: Vec<&'a TaskRecord>,
    pub hidden_summary: String,
}

fn sorted_by_id(mut tasks: Vec<&TaskRecord>) -> Vec<&TaskRecord> {
    crate::utils::js_sort::sort_by(&mut tasks, |a, b| task_list_v2_by_id_asc(a, b));
    tasks
}

/// Maps to: CC `TaskListV2.tsx:154-199`: past `max_display`, recently
/// completed tasks (completed less than 30s before `now`) first, then in
/// progress, then pending (unblocked before blocked), then older completed.
pub fn task_list_v2_visible_tasks<'a>(
    tasks: &'a [TaskRecord],
    max_display: usize,
    completion_timestamps: &HashMap<String, u64>,
    now: u64,
) -> TaskListV2Visibility<'a> {
    let needs_truncation = tasks.len() > max_display;
    let (visible_tasks, hidden_tasks) = if needs_truncation {
        let is_recent = |task: &TaskRecord| {
            completion_timestamps
                .get(&task.id)
                .is_some_and(|ts| now.saturating_sub(*ts) < RECENT_COMPLETED_TTL_MS)
        };
        let completed = || tasks.iter().filter(|task| task.status == "completed");
        let recent_completed = sorted_by_id(completed().filter(|task| is_recent(task)).collect());
        let older_completed = sorted_by_id(completed().filter(|task| !is_recent(task)).collect());
        let in_progress = sorted_by_id(
            tasks
                .iter()
                .filter(|task| task.status == "in_progress")
                .collect(),
        );
        let unresolved = unresolved_task_ids(tasks);
        let mut pending = tasks
            .iter()
            .filter(|task| task.status == "pending")
            .collect::<Vec<_>>();
        crate::utils::js_sort::sort_by(&mut pending, |a, b| {
            let a_blocked = a.blocked_by.iter().any(|id| unresolved.contains(id));
            let b_blocked = b.blocked_by.iter().any(|id| unresolved.contains(id));
            if a_blocked != b_blocked {
                return if a_blocked {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Less
                };
            }
            task_list_v2_by_id_asc(a, b)
        });
        let mut prioritized = recent_completed;
        prioritized.extend(in_progress);
        prioritized.extend(pending);
        prioritized.extend(older_completed);
        let hidden = prioritized.split_off(max_display.min(prioritized.len()));
        (prioritized, hidden)
    } else {
        (sorted_by_id(tasks.iter().collect()), Vec::new())
    };

    let hidden_summary = task_list_v2_hidden_summary(&hidden_tasks);
    TaskListV2Visibility {
        visible_tasks,
        hidden_tasks,
        hidden_summary,
    }
}

/// Maps to: CC `TaskListV2.tsx:201-217` hidden summary copy.
pub fn task_list_v2_hidden_summary(hidden_tasks: &[&TaskRecord]) -> String {
    if hidden_tasks.is_empty() {
        return String::new();
    }
    let count = |status: &str| {
        hidden_tasks
            .iter()
            .filter(|task| task.status == status)
            .count()
    };
    let mut parts = Vec::new();
    let in_progress = count("in_progress");
    if in_progress > 0 {
        parts.push(format!("{in_progress} in progress"));
    }
    let pending = count("pending");
    if pending > 0 {
        parts.push(format!("{pending} pending"));
    }
    let completed = count("completed");
    if completed > 0 {
        parts.push(format!("{completed} completed"));
    }
    format!(" … +{}", parts.join(", "))
}

/// Maps to: CC `TaskListV2.tsx:149-151`: open (not completed) tasks block
/// the tasks that depend on them.
fn unresolved_task_ids(tasks: &[TaskRecord]) -> HashSet<String> {
    tasks
        .iter()
        .filter(|task| task.status != "completed")
        .map(|task| task.id.clone())
        .collect()
}

/// Maps to: CC `TaskListV2.tsx:272-284#getTaskIcon`. A status outside the
/// three is rejected by the task schema before a task reaches the list.
pub fn task_list_v2_icon(status: &str) -> (&'static str, Option<&'static str>) {
    let fig = figures::get();
    match status {
        "completed" => (fig.tick, Some("success")),
        "in_progress" => (fig.square_small_filled, Some("claude")),
        _ => (fig.square_small, None),
    }
}

fn open_blockers(task: &TaskRecord, unresolved_ids: &HashSet<String>) -> Vec<String> {
    task.blocked_by
        .iter()
        .filter(|id| unresolved_ids.contains(*id))
        .cloned()
        .collect()
}

/// CC `TaskListV2.tsx:344` `(a, b) => parseInt(a, 10) - parseInt(b, 10)`:
/// a NaN difference is 0 to `sort`, so a non-numeric id ties with every id.
fn compare_blocker_ids(a: &String, b: &String) -> std::cmp::Ordering {
    let difference = js_parse_int(a, Some(10)) - js_parse_int(b, Some(10));
    difference
        .partial_cmp(&0.0)
        .unwrap_or(std::cmp::Ordering::Equal)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskListV2RowDisplay {
    pub icon: String,
    pub icon_color_key: Option<&'static str>,
    pub subject: String,
    pub show_owner: bool,
    pub owner: Option<String>,
    pub blocked_text: Option<String>,
    pub activity_text: Option<String>,
    pub completed: bool,
    pub blocked: bool,
    pub in_progress: bool,
}

/// Maps to: CC `TaskListV2.tsx:286-361#TaskItem` display derivation.
pub fn task_list_v2_row_display(
    task: &TaskRecord,
    open_blockers: &[String],
    activity: Option<&str>,
    owner_active: bool,
    columns: usize,
) -> TaskListV2RowDisplay {
    let is_completed = task.status == "completed";
    let is_in_progress = task.status == "in_progress";
    let is_blocked = !open_blockers.is_empty();
    let (icon, color) = task_list_v2_icon(&task.status);
    // CC `:304`: the owner shows on 60+ columns, while its teammate runs.
    let show_owner = columns >= 60
        && task.owner.as_deref().is_some_and(|owner| !owner.is_empty())
        && owner_active;
    let owner_width = if show_owner {
        UnicodeWidthStr::width(
            format!(" (@{})", task.owner.as_deref().unwrap_or_default()).as_str(),
        )
    } else {
        0
    };
    let max_subject_width = 15.max(columns.saturating_sub(15 + owner_width));
    let subject = truncate_to_width(&task.subject, max_subject_width);
    let mut blockers = open_blockers.to_vec();
    crate::utils::js_sort::sort_by(&mut blockers, compare_blocker_ids);
    let blocked_text = (!blockers.is_empty()).then(|| {
        format!(
            " {} blocked by {}",
            figures::get().pointer_small,
            blockers
                .iter()
                .map(|id| format!("#{id}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    });
    let max_activity_width = 15.max(columns.saturating_sub(15));
    let activity_text = (is_in_progress && !is_blocked)
        .then(|| {
            activity.filter(|text| !text.is_empty()).map(|text| {
                format!(
                    "  {}{}",
                    truncate_to_width(text, max_activity_width),
                    figures::get().ellipsis
                )
            })
        })
        .flatten();

    TaskListV2RowDisplay {
        icon: icon.to_string(),
        icon_color_key: color,
        subject,
        show_owner,
        owner: task.owner.clone(),
        blocked_text,
        activity_text,
        completed: is_completed,
        blocked: is_blocked,
        in_progress: is_in_progress,
    }
}

fn themed_color(theme: &Theme, key: Option<&str>) -> Option<Color> {
    match key {
        Some("success") => Some(theme.success),
        Some("claude") => Some(theme.claude),
        _ => None,
    }
}

/// Maps to: CC `components/TaskListV2.tsx:36-261` `TaskListV2`.
#[component]
pub fn TaskListV2(props: &TaskListV2Props, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // CC `:40-41`.
    let team_context =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.team_context.clone());
    let app_state_tasks =
        crate::state::app_state::use_app_state(&mut hooks, |state| Arc::clone(&state.tasks));
    // CC `:42` `forceUpdate`.
    let force_update = hooks.use_state(|| 0u64);
    let _ = force_update.get();
    let (columns, rows) = hooks.use_terminal_size();
    let tasks = Arc::clone(&props.tasks);

    // CC `:45-69`: when each task was last seen turning completed. The
    // first render takes the completed tasks it finds as old.
    let mut completion_timestamps = hooks.use_ref(HashMap::<String, u64>::new);
    let mut previous_completed_ids = hooks.use_ref(|| Option::<HashSet<String>>::None);
    let completed_ids = tasks
        .iter()
        .filter(|task| task.status == "completed")
        .map(|task| task.id.clone())
        .collect::<HashSet<_>>();
    if previous_completed_ids.read().is_none() {
        previous_completed_ids.set(Some(completed_ids.clone()));
    }
    let now = crate::utils::task::framework::now_ms();
    {
        let previous = previous_completed_ids.read();
        let mut timestamps = completion_timestamps.write();
        for id in &completed_ids {
            if !previous
                .as_ref()
                .is_some_and(|previous| previous.contains(id))
            {
                timestamps.insert(id.clone(), now);
            }
        }
        timestamps.retain(|id, _| completed_ids.contains(id));
    }
    previous_completed_ids.set(Some(completed_ids));
    // The effect below depends on the task list's identity, as CC's
    // `[tasks]` does. The previous list is held here, so a new list can never
    // reuse its address and pass for it.
    let mut rendered_tasks = hooks.use_ref(|| Option::<Arc<Vec<TaskRecord>>>::None);
    let mut tasks_generation = hooks.use_ref(|| 0u64);
    if !rendered_tasks
        .read()
        .as_ref()
        .is_some_and(|rendered| Arc::ptr_eq(rendered, &tasks))
    {
        rendered_tasks.set(Some(Arc::clone(&tasks)));
        tasks_generation.set(tasks_generation.get() + 1);
    }

    // CC `:71-95`: re-render when the next recent completion expires. The
    // timer restarts only when the task list changes; a change cancels the
    // pending one, as the effect's cleanup does.
    let expiry_channel = hooks.use_const(|| Arc::new(async_channel::unbounded::<Option<u64>>()));
    hooks.use_future({
        let receiver = expiry_channel.1.clone();
        let mut force_update = force_update;
        async move {
            let mut due: Option<futures_timer::Delay> = None;
            loop {
                let next = match due.as_mut() {
                    Some(delay) => {
                        match futures::future::select(delay, Box::pin(receiver.recv())).await {
                            futures::future::Either::Left(((), _)) => {
                                due = None;
                                force_update += 1;
                                continue;
                            }
                            futures::future::Either::Right((next, _)) => next,
                        }
                    }
                    None => receiver.recv().await,
                };
                let Ok(next) = next else {
                    break;
                };
                due = next.map(|delay_ms| {
                    futures_timer::Delay::new(std::time::Duration::from_millis(delay_ms))
                });
            }
        }
    });
    hooks.use_effect(
        {
            let sender = expiry_channel.0.clone();
            move || {
                let now = crate::utils::task::framework::now_ms();
                let earliest_expiry = completion_timestamps
                    .read()
                    .values()
                    .map(|ts| ts + RECENT_COMPLETED_TTL_MS)
                    .filter(|expiry| *expiry > now)
                    .min();
                let _ = sender.try_send(earliest_expiry.map(|expiry| expiry - now));
            }
        },
        tasks_generation.get(),
    );

    // CC `:98-104`.
    if !is_todo_v2_enabled() || tasks.is_empty() {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    }

    let swarms_enabled = crate::utils::agent_swarms_enabled::is_agent_swarms_enabled();
    // CC `:106-118`: each teammate's color, by name.
    let mut teammate_colors = HashMap::<String, Color>::new();
    if swarms_enabled {
        if let Some(team_context) = team_context.as_ref() {
            for teammate in team_context.teammates.values() {
                if let Some(color) = teammate
                    .color
                    .as_deref()
                    .and_then(crate::tools::agent_tool::agent_color_manager::parse_agent_color_name)
                {
                    teammate_colors.insert(teammate.name.clone(), theme.color(color.theme_key()));
                }
            }
        }
    }
    // CC `:120-142`: each running teammate's current activity, keyed by both
    // its name and its agent id, so an owner written either way matches.
    let mut teammate_activity = HashMap::<String, String>::new();
    let mut active_teammates = HashSet::<String>::new();
    if swarms_enabled {
        for task in app_state_tasks.values() {
            let Some(teammate) =
                crate::tasks::in_process_teammate_task::is_in_process_teammate_task(task)
            else {
                continue;
            };
            if teammate.status != "running" {
                continue;
            }
            active_teammates.insert(teammate.identity.agent_name.clone());
            active_teammates.insert(teammate.identity.agent_id.clone());
            let description = teammate
                .progress
                .as_ref()
                .and_then(|progress| {
                    crate::utils::collapse_read_search::summarize_recent_activities(
                        &progress.recent_activities,
                    )
                })
                .or_else(|| {
                    teammate
                        .progress
                        .as_ref()
                        .and_then(|progress| progress.last_activity.as_ref())
                        .and_then(|activity| activity.activity_description.clone())
                });
            if let Some(description) = description.filter(|description| !description.is_empty()) {
                teammate_activity.insert(teammate.identity.agent_name.clone(), description.clone());
                teammate_activity.insert(teammate.identity.agent_id.clone(), description);
            }
        }
    }

    let max_display = task_list_v2_max_display(rows as usize);
    let counts = task_list_v2_counts(&tasks);
    let unresolved_ids = unresolved_task_ids(&tasks);
    let visibility =
        task_list_v2_visible_tasks(&tasks, max_display, &completion_timestamps.read(), now);
    let rows = visibility
        .visible_tasks
        .iter()
        .map(|task| {
            let blockers = open_blockers(task, &unresolved_ids);
            let owner = task.owner.as_deref().filter(|owner| !owner.is_empty());
            let activity = owner.and_then(|owner| teammate_activity.get(owner).map(String::as_str));
            let owner_active = owner.is_some_and(|owner| active_teammates.contains(owner));
            let owner_color = owner.and_then(|owner| teammate_colors.get(owner)).copied();
            (
                task_list_v2_row_display(task, &blockers, activity, owner_active, columns as usize),
                owner_color,
            )
        })
        .collect::<Vec<_>>();
    let hidden_summary = (max_display > 0)
        .then_some(visibility.hidden_summary)
        .filter(|summary| !summary.is_empty());

    // `dimColor` is the theme's inactive color (`ThemedText.tsx:105-110`),
    // which keeps bold, not ANSI dim. A task row lays out per PORTING.md
    // `Ink row box holding wrapping text`: the icon, the subject (already cut
    // to fit, `:306-308`) and the owner keep their width and only the
    // blocker text wraps; CC lets the subject share the shrink as well.
    let inactive = theme.inactive;
    let content = element! {
        View(flex_direction: FlexDirection::Column) {
            #(rows.into_iter().map(|(row, owner_color)| element! {
                View(flex_direction: FlexDirection::Column) {
                    View(flex_direction: FlexDirection::Row) {
                        View(flex_shrink: 0.0f32) {
                            Text(content: format!("{} ", row.icon), color: themed_color(&theme, row.icon_color_key), wrap: TextWrap::NoWrap)
                        }
                        View(flex_shrink: 0.0f32) {
                            Text(
                                content: row.subject,
                                weight: if row.in_progress { Weight::Bold } else { Weight::Normal },
                                strikethrough: row.completed,
                                color: (row.completed || row.blocked).then_some(inactive),
                                wrap: TextWrap::NoWrap,
                            )
                        }
                        #(if row.show_owner {
                            Some(element! {
                                View(flex_direction: FlexDirection::Row, flex_shrink: 0.0f32) {
                                    Text(content: " (".to_string(), color: inactive, wrap: TextWrap::NoWrap)
                                    Text(content: format!("@{}", row.owner.unwrap_or_default()), color: owner_color.unwrap_or(inactive), wrap: TextWrap::NoWrap)
                                    Text(content: ")".to_string(), color: inactive, wrap: TextWrap::NoWrap)
                                }
                            }.into_any())
                        } else { None })
                        #(row.blocked_text.map(|text| element! { Text(content: text, color: inactive) }.into_any()))
                    }
                    #(row.activity_text.map(|text| element! { Text(content: text, color: inactive) }))
                }
            }).collect::<Vec<_>>())
            #(hidden_summary.map(|summary| element! { Text(content: summary, color: inactive) }))
        }
    };

    // CC `:236-258`: one dimmed text whose counts are bold.
    if props.is_standalone {
        let bold = |text: String| {
            let mut segment = StyledSegment::new(text);
            segment.styles.bold = Some(true);
            segment
        };
        let mut header = vec![
            bold(tasks.len().to_string()),
            StyledSegment::new(" tasks ("),
            bold(counts.completed.to_string()),
            StyledSegment::new(" done, "),
        ];
        if counts.in_progress > 0 {
            header.push(bold(counts.in_progress.to_string()));
            header.push(StyledSegment::new(" in progress, "));
        }
        header.push(bold(counts.pending.to_string()));
        header.push(StyledSegment::new(" open)"));
        element! {
            View(flex_direction: FlexDirection::Column, margin_top: 1u32, margin_left: 2u32) {
                View {
                    Text(color: inactive, segments: Some(header))
                }
                #(Some(content))
            }
        }
        .into_any()
    } else {
        content.into_any()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::spinner::teammate_spinner_line::test_support::ExitOnceSized;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use crate::utils::theme;
    use futures::StreamExt;

    fn task(id: &str, status: &str) -> TaskRecord {
        TaskRecord {
            id: id.to_string(),
            subject: format!("task {id}"),
            description: String::new(),
            active_form: None,
            status: status.to_string(),
            owner: None,
            blocks: Vec::new(),
            blocked_by: Vec::new(),
            metadata: None,
        }
    }

    #[test]
    fn task_list_v2_id_sort_matches_official_numeric_then_string() {
        let mut tasks = vec![
            task("10", "pending"),
            task("2", "pending"),
            task("a", "pending"),
        ];
        crate::utils::js_sort::sort_by(&mut tasks, task_list_v2_by_id_asc);
        assert_eq!(
            tasks.into_iter().map(|t| t.id).collect::<Vec<_>>(),
            vec!["2", "10", "a"]
        );
        // `parseInt` takes a prefix: "3b" is 3 and "3a" ties with it.
        let mut tasks = vec![
            task("3b", "pending"),
            task("12", "pending"),
            task("3a", "pending"),
        ];
        crate::utils::js_sort::sort_by(&mut tasks, task_list_v2_by_id_asc);
        assert_eq!(
            tasks.into_iter().map(|t| t.id).collect::<Vec<_>>(),
            vec!["3b", "3a", "12"]
        );
    }

    #[test]
    fn task_list_v2_max_display_and_counts_match_official() {
        assert_eq!(task_list_v2_max_display(10), 0);
        assert_eq!(task_list_v2_max_display(12), 3);
        assert_eq!(task_list_v2_max_display(30), 10);
        let counts = task_list_v2_counts(&[
            task("1", "completed"),
            task("2", "pending"),
            task("3", "in_progress"),
        ]);
        assert_eq!(
            counts,
            TaskListV2Counts {
                completed: 1,
                pending: 1,
                in_progress: 1
            }
        );
    }

    /// CC `:154-199`: a completion less than 30s old ranks first; an older
    /// one ranks last.
    #[test]
    fn task_list_v2_prioritizes_recent_in_progress_pending_unblocked_then_completed() {
        let tasks = vec![
            task("1", "completed"),
            task("2", "completed"),
            task("3", "in_progress"),
            TaskRecord {
                blocked_by: vec!["3".to_string()],
                ..task("4", "pending")
            },
            task("5", "pending"),
        ];
        let now = 100_000;
        let timestamps = HashMap::from([
            ("1".to_string(), now - RECENT_COMPLETED_TTL_MS),
            ("2".to_string(), now - 1_000),
        ]);
        let visible = task_list_v2_visible_tasks(&tasks, 3, &timestamps, now);
        assert_eq!(
            visible
                .visible_tasks
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>(),
            vec!["2", "3", "5"]
        );
        assert_eq!(visible.hidden_summary, " … +1 pending, 1 completed");
    }

    #[test]
    fn task_list_v2_row_display_matches_official_owner_blocker_activity_logic() {
        let row = task_list_v2_row_display(
            &TaskRecord {
                subject: "Investigate a very long task subject".to_string(),
                owner: Some("researcher".to_string()),
                ..task("7", "in_progress")
            },
            &[],
            Some("Reading files"),
            true,
            70,
        );
        assert!(row.show_owner);
        assert_eq!(row.owner.as_deref(), Some("researcher"));
        assert_eq!(row.activity_text.as_deref(), Some("  Reading files…"));

        let blocked = task_list_v2_row_display(
            &task("10", "pending"),
            &["2".to_string(), "10".to_string()],
            None,
            false,
            40,
        );
        assert_eq!(
            blocked.blocked_text.as_deref(),
            Some(" › blocked by #2, #10")
        );
        assert!(blocked.activity_text.is_none());
    }

    fn running_teammate(name: &str, activity: &str) -> crate::tasks::types::TaskState {
        let mut teammate =
            crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                &format!("task-{name}"),
                name,
                "team",
            );
        teammate.progress = Some(crate::tasks::local_agent_task::AgentProgress {
            last_activity: Some(crate::tasks::local_agent_task::ToolActivity {
                tool_name: "Bash".to_string(),
                input: serde_json::Value::Null,
                activity_description: Some(activity.to_string()),
                is_search: false,
                is_read: false,
            }),
            ..crate::tasks::local_agent_task::AgentProgress::default()
        });
        crate::tasks::types::TaskState::InProcessTeammate(teammate)
    }

    /// CC `TaskListV2.tsx:106-142`, `:236-258`: the component reads the team
    /// and the running teammates itself — an owner that is a running teammate
    /// shows with its activity under its task; the standalone list opens
    /// with the counts and folds what does not fit (17 rows: 3 shown — the
    /// task in progress, then the open ones, unblocked first; the completed
    /// ones it found on its first render are old and fold).
    #[tokio::test]
    async fn task_list_v2_reads_teammates_from_app_state_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _swarms = EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        let _tasks_enabled = EnvVarGuard::set("CLAUDE_CODE_ENABLE_TASKS", "1");
        let mut initial = crate::state::app_state_store::AppState::default();
        Arc::make_mut(&mut initial.tasks).insert(
            "task-agent".to_string(),
            Arc::new(running_teammate("agent", "Searching")),
        );
        let store = crate::state::store::AppStore::new(initial, None);
        let tasks = Arc::new(vec![
            TaskRecord {
                subject: "Done".to_string(),
                ..task("1", "completed")
            },
            TaskRecord {
                subject: "Run".to_string(),
                owner: Some("agent".to_string()),
                ..task("2", "in_progress")
            },
            TaskRecord {
                subject: "Open".to_string(),
                blocked_by: vec!["2".to_string()],
                ..task("3", "pending")
            },
            task("4", "pending"),
            task("5", "completed"),
        ]);
        let mut app = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        ExitOnceSized(width: 140u16) {
                            TaskListV2(tasks: Arc::clone(&tasks), is_standalone: true)
                        }
                    }.into_any()),
                )
            }
        };
        let mut frames = Box::pin(
            app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(140, 17)),
        );
        let mut last = String::new();
        while let Some(frame) = frames.next().await {
            last = frame.to_string();
        }
        assert!(
            last.contains("5 tasks (2 done, 1 in progress, 2 open)"),
            "canvas=\n{last}"
        );
        assert!(last.contains("Run (@agent)"), "canvas=\n{last}");
        assert!(last.contains("  Searching…"), "canvas=\n{last}");
        assert!(last.contains("… +2 completed"), "canvas=\n{last}");
        assert!(!last.contains("Done"), "canvas=\n{last}");
    }

    #[derive(Default, Props)]
    struct CompletionHarnessProps {
        initial: Arc<Vec<TaskRecord>>,
        updates: Option<async_channel::Receiver<Arc<Vec<TaskRecord>>>>,
    }

    /// Hands the list each new task list it receives, as the store does.
    #[component]
    fn CompletionHarness(
        props: &CompletionHarnessProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let initial = Arc::clone(&props.initial);
        let mut tasks = hooks.use_state(move || initial);
        let updates = props.updates.clone();
        hooks.use_future(async move {
            let Some(updates) = updates else {
                return;
            };
            while let Ok(next) = updates.recv().await {
                tasks.set(next);
            }
        });
        let tasks = Arc::clone(&tasks.read());
        element! { TaskListV2(tasks: tasks) }
    }

    fn task_rows(text: &str) -> Vec<String> {
        text.lines()
            .filter(|line| line.contains("task "))
            .map(|line| line.trim_end().to_string())
            .collect()
    }

    /// CC `:45-69`, `:154-199`: a task that turns completed while the list
    /// is up ranks first; the completed task the first render found stays
    /// old and folds. 17 rows show 3.
    #[tokio::test]
    async fn a_task_completed_while_shown_ranks_first_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _tasks_enabled = EnvVarGuard::set("CLAUDE_CODE_ENABLE_TASKS", "1");
        let before = Arc::new(vec![
            task("1", "completed"),
            task("2", "in_progress"),
            task("3", "pending"),
            task("4", "pending"),
            task("5", "pending"),
        ]);
        let after = Arc::new(
            before
                .iter()
                .cloned()
                .map(|task| {
                    if task.id == "4" {
                        TaskRecord {
                            status: "completed".to_string(),
                            ..task
                        }
                    } else {
                        task
                    }
                })
                .collect::<Vec<_>>(),
        );
        let (sender, receiver) = async_channel::unbounded();
        let mut app = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        CompletionHarness(initial: Arc::clone(&before), updates: Some(receiver.clone()))
                    }.into_any()),
                )
            }
        };
        let mut frames = Box::pin(
            app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(140, 17)),
        );
        loop {
            let text = frames.next().await.expect("the list ended").to_string();
            if text.contains("… +1 pending, 1 completed") {
                let rows = task_rows(&text);
                assert_eq!(rows.len(), 3, "canvas=\n{text}");
                assert!(rows[0].ends_with("task 2"), "canvas=\n{text}");
                break;
            }
        }
        sender.send(after).await.unwrap();
        let completed = format!("{} task 4", figures::get().tick);
        loop {
            let text = frames.next().await.expect("the list ended").to_string();
            let rows = task_rows(&text);
            if rows.first().is_some_and(|row| row.ends_with(&completed)) {
                assert_eq!(rows.len(), 3, "canvas=\n{text}");
                assert!(rows[1].ends_with("task 2"), "canvas=\n{text}");
                assert!(rows[2].ends_with("task 3"), "canvas=\n{text}");
                assert!(
                    text.contains("… +1 pending, 1 completed"),
                    "canvas=\n{text}"
                );
                break;
            }
        }
    }

    /// CC `:98-104`: nothing for an empty list.
    #[test]
    fn task_list_v2_empty_renders_nothing() {
        let text = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        TaskListV2(tasks: Arc::new(Vec::new()))
                    }.into_any()),
                )
            }
        }
        .render(Some(80))
        .to_string();
        assert_eq!(text.trim(), "");
    }
}
