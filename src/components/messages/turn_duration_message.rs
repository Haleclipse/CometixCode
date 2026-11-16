//! Extracted Rust component for the nested `TurnDurationMessage` helper in
//! CC `components/messages/SystemTextMessage.tsx`.

use crate::constants::figures::TEARDROP_ASTERISK;
use crate::constants::turn_completion_verbs::TURN_COMPLETION_VERBS;
use crate::tasks::pill_label::PillTask;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Mount-time projection of `AppState.tasks` into pill inputs.
///
/// Maps to: CC `SystemTextMessage.tsx:352-357` — `Object.values(tasks)` filtered
/// by `isBackgroundTask` and fed to `getPillLabel`; the projection enum stands
/// in for CC's `BackgroundTaskState` union (`tasks/pill_label.rs`).
fn pill_tasks_from_app_state(state: &crate::state::app_state_store::AppState) -> Vec<PillTask> {
    use crate::tasks::types::TaskState;
    state
        .tasks
        .values()
        .filter(|task| crate::tasks::types::is_background_task(task))
        .filter_map(|task| match task.as_ref() {
            TaskState::LocalShell(shell) => Some(PillTask::LocalBash {
                is_monitor: shell.kind.as_deref() == Some("monitor"),
            }),
            // CC `pillLabel.ts:29-36` dedupes by `identity.teamName`.
            TaskState::InProcessTeammate(teammate) => Some(PillTask::InProcessTeammate {
                team_name: teammate.identity.team_name.clone(),
            }),
            TaskState::LocalAgent(_) => Some(PillTask::LocalAgent),
            TaskState::Dream(_) => Some(PillTask::Dream),
            TaskState::Other(other) => match other.task_type.as_str() {
                "local_workflow" => Some(PillTask::LocalWorkflow),
                "monitor_mcp" => Some(PillTask::MonitorMcp),
                // SEAM (producer missing): the Other stub carries no
                // isUltraplan/ultraplanPhase fields and no Rust site writes
                // remote_agent entries yet.
                "remote_agent" => Some(PillTask::RemoteAgent {
                    is_ultraplan: false,
                    ultraplan_phase: None,
                }),
                _ => None,
            },
        })
        .collect()
}

#[derive(Default, Props)]
pub struct TurnDurationMessageProps {
    pub duration: String,
    pub duration_ms: Option<u64>,
    pub budget_tokens: Option<u64>,
    pub budget_limit: Option<u64>,
    pub budget_nudges: u64,
    pub add_margin: bool,
}

#[component]
pub fn TurnDurationMessage(
    props: &TurnDurationMessageProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // Maps to: CC SystemTextMessage.tsx:350 — picked once, when the row mounts.
    let verb = hooks.use_state(|| {
        crate::utils::lodash::sample(TURN_COMPLETION_VERBS)
            .copied()
            .unwrap_or("Worked")
    });
    // Maps to: CC SystemTextMessage.tsx:351-358 — a MOUNT-TIME snapshot
    // (useState initializer) of the running background tasks; the label is
    // frozen for the life of the transcript row.
    let app_store = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.clone());
    let background_task_summary = hooks.use_state(move || {
        let running = app_store
            .map(|store| pill_tasks_from_app_state(&store.get()))
            .unwrap_or_default();
        (!running.is_empty()).then(|| crate::tasks::pill_label::get_pill_label(&running))
    });
    // Maps to: CC SystemTextMessage.tsx:360 — the setting hides the duration
    // half; a budget still shows on its own (`:379-381`).
    let show_turn_duration = crate::utils::config::load_global_config()
        .show_turn_duration
        .unwrap_or(true);
    let duration = if props.duration.trim().is_empty() {
        props
            .duration_ms
            .map(format_duration_ms)
            .unwrap_or_default()
    } else {
        props.duration.clone()
    };
    let budget_suffix = budget_suffix(
        props.budget_tokens,
        props.budget_limit,
        props.budget_nudges,
        show_turn_duration,
    );

    if !show_turn_duration && props.budget_limit.is_none() {
        return element! { View }.into_any();
    }

    // Maps to: CC SystemTextMessage.tsx:396-397 —
    // `` ` · ${backgroundTaskSummary} still running` ``.
    let summary_suffix = background_task_summary
        .read()
        .as_ref()
        .map(|summary| format!(" · {summary} still running"))
        .unwrap_or_default();
    let text = if !show_turn_duration {
        format!("{budget_suffix}{summary_suffix}")
    } else {
        format!(
            "{} for {duration}{budget_suffix}{summary_suffix}",
            verb.get()
        )
    };

    element! {
        View(
            flex_direction: FlexDirection::Row,
            margin_top: if props.add_margin { 1u32 } else { 0u32 },
            width: 100pct,
        ) {
            View(min_width: 2u32, flex_shrink: 0.0f32) {
                Text(content: TEARDROP_ASTERISK.to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
            }
            Text(content: text, color: theme.inactive)
        }
    }
    .into_any()
}

fn budget_suffix(
    budget_tokens: Option<u64>,
    budget_limit: Option<u64>,
    budget_nudges: u64,
    show_turn_duration: bool,
) -> String {
    let Some(limit) = budget_limit else {
        return String::new();
    };
    let tokens = budget_tokens.unwrap_or(0);
    let usage = if tokens >= limit {
        format!(
            "{} used ({} min ✓)",
            format_compact_number(tokens),
            format_compact_number(limit)
        )
    } else if limit == 0 {
        format!("{} / 0 (0%)", format_compact_number(tokens))
    } else {
        let percent = ((tokens as f64 / limit as f64) * 100.0).round() as u64;
        format!(
            "{} / {} ({}%)",
            format_compact_number(tokens),
            format_compact_number(limit),
            percent
        )
    };
    let nudges = if budget_nudges > 0 {
        format!(
            " · {budget_nudges} {}",
            if budget_nudges == 1 {
                "nudge"
            } else {
                "nudges"
            }
        )
    } else {
        String::new()
    };
    format!(
        "{}{}{}",
        if show_turn_duration { " · " } else { "" },
        usage,
        nudges
    )
}

fn format_compact_number(value: u64) -> String {
    fn one_decimal(value: f64, suffix: &str) -> String {
        let rendered = format!("{value:.1}");
        format!(
            "{}{}",
            rendered.strip_suffix(".0").unwrap_or(&rendered),
            suffix
        )
    }

    if value >= 1_000_000 {
        one_decimal(value as f64 / 1_000_000.0, "M")
    } else if value >= 1_000 {
        one_decimal(value as f64 / 1_000.0, "K")
    } else {
        value.to_string()
    }
}

fn format_duration_ms(ms: u64) -> String {
    if ms < 60_000 {
        return format!("{}s", ms / 1000);
    }

    let mut seconds = ((ms % 60_000) as f64 / 1000.0).round() as u64;
    let mut minutes_total = ms / 60_000;
    if seconds == 60 {
        seconds = 0;
        minutes_total += 1;
    }

    let days = minutes_total / (24 * 60);
    let hours = (minutes_total % (24 * 60)) / 60;
    let minutes = minutes_total % 60;

    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m {seconds}s")
    } else {
        format!("{minutes}m {seconds}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The row's verb is drawn from `TURN_COMPLETION_VERBS` when it mounts.
    fn says_for(rendered: &str, rest: &str) -> bool {
        TURN_COMPLETION_VERBS
            .iter()
            .any(|verb| rendered.contains(&format!("{verb} for {rest}")))
    }

    #[test]
    fn turn_duration_verb_is_one_of_the_turn_completion_verbs() {
        let rendered = render_turn_duration("5s", None, None, None, 0);
        assert!(says_for(&rendered, "5s"), "canvas=\n{rendered}");
    }

    fn render_turn_duration(
        duration: &str,
        duration_ms: Option<u64>,
        budget_tokens: Option<u64>,
        budget_limit: Option<u64>,
        budget_nudges: u64,
    ) -> String {
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                TurnDurationMessage(
                    duration: duration.to_string(),
                    duration_ms: duration_ms,
                    budget_tokens: budget_tokens,
                    budget_limit: budget_limit,
                    budget_nudges: budget_nudges,
                )
            }
        }
        .render(None)
        .to_string()
    }

    #[test]
    fn turn_duration_formats_duration_ms_like_official_system_message() {
        assert_eq!(format_duration_ms(0), "0s");
        assert_eq!(format_duration_ms(1_234), "1s");
        assert_eq!(format_duration_ms(61_400), "1m 1s");
        assert_eq!(format_duration_ms(3_661_000), "1h 1m 1s");

        let rendered = render_turn_duration("", Some(1_234), None, None, 0);
        assert!(rendered.contains("✻"));
        assert!(says_for(&rendered, "1s"), "canvas=\n{rendered}");
    }

    #[test]
    fn turn_duration_renders_budget_suffixes_from_official_fields() {
        let partial = render_turn_duration("5s", None, Some(1_200), Some(4_000), 1);
        assert!(
            says_for(&partial, "5s · 1.2K / 4K (30%) · 1 nudge"),
            "canvas=\n{partial}"
        );

        let exhausted = render_turn_duration("5s", None, Some(4_200), Some(4_000), 2);
        assert!(exhausted.contains("4.2K used (4K min ✓) · 2 nudges"));
    }

    /// CC `SystemTextMessage.tsx:360`, `:376-394`: with `showTurnDuration`
    /// off the duration half is gone; a budget still shows, without its
    /// leading separator, and a row with neither renders nothing.
    #[test]
    fn turn_duration_setting_off_leaves_only_the_budget() {
        struct ConfigRestore(Option<crate::utils::config::GlobalConfig>);
        impl Drop for ConfigRestore {
            fn drop(&mut self) {
                crate::utils::config::replace_test_global_config(self.0.take());
            }
        }
        let mut config = crate::utils::config::GlobalConfig::default();
        config.show_turn_duration = Some(false);
        let _restore = ConfigRestore(crate::utils::config::replace_test_global_config(Some(
            config,
        )));

        let plain = render_turn_duration("", Some(45_000), None, None, 0);
        assert_eq!(plain.trim(), "", "canvas=\n{plain}");

        let budget = render_turn_duration("", Some(45_000), Some(1_200), Some(4_000), 0);
        assert!(budget.contains("✻"), "canvas=\n{budget}");
        assert!(budget.contains("1.2K / 4K (30%)"), "canvas=\n{budget}");
        assert!(!budget.contains("for 45s"), "canvas=\n{budget}");
        assert!(!budget.contains("· 1.2K"), "canvas=\n{budget}");
    }

    fn agent_task(id: &str, status: &str, is_backgrounded: bool) -> crate::tasks::types::TaskState {
        crate::tasks::types::TaskState::LocalAgent(
            crate::tasks::local_agent_task::LocalAgentTaskState {
                is_backgrounded,
                ..crate::tasks::local_agent_task::local_agent_task_state_for_test(id, status)
            },
        )
    }

    /// CC `pillLabel.ts:29-36` — teammates count by distinct
    /// `identity.teamName`.
    #[test]
    fn teammate_pills_carry_their_team_name() {
        let mut state = crate::state::app_state_store::AppState::default();
        for (id, name, team) in [
            ("t1", "a", "alpha"),
            ("t2", "b", "alpha"),
            ("t3", "c", "beta"),
        ] {
            std::sync::Arc::make_mut(&mut state.tasks).insert(
                id.to_string(),
                std::sync::Arc::new(crate::tasks::types::TaskState::InProcessTeammate(
                    crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                        id, name, team,
                    ),
                )),
            );
        }
        let pills = pill_tasks_from_app_state(&state);
        assert_eq!(crate::tasks::pill_label::get_pill_label(&pills), "2 teams");
    }

    #[test]
    fn pill_projection_filters_by_is_background_task_and_maps_types() {
        // CC SystemTextMessage.tsx:352-357 filter + the union projection.
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        store.replace_with(|state| {
            let tasks = std::sync::Arc::make_mut(&mut state.tasks);
            for (id, task) in [
                (
                    "agent-running",
                    agent_task("agent-running", "running", true),
                ),
                (
                    "agent-foreground",
                    agent_task("agent-foreground", "running", false),
                ),
                ("agent-done", agent_task("agent-done", "completed", true)),
            ] {
                tasks.insert(id.to_string(), std::sync::Arc::new(task));
            }
        });
        let pills = pill_tasks_from_app_state(&store.get());
        assert_eq!(pills, vec![PillTask::LocalAgent]);
    }

    #[test]
    fn turn_duration_appends_running_background_task_summary_from_mount_snapshot() {
        // CC SystemTextMessage.tsx:352-358 (mount snapshot) + :396-397
        // (` · ${summary} still running`).
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        store.replace_with(|state| {
            std::sync::Arc::make_mut(&mut state.tasks).insert(
                "agent-1".to_string(),
                std::sync::Arc::new(agent_task("agent-1", "running", true)),
            );
        });
        let rendered = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                ContextProvider(value: Context::owned(store)) {
                    TurnDurationMessage(duration: "5s".to_string())
                }
            }
        }
        .render(Some(100))
        .to_string();
        assert!(
            says_for(&rendered, "5s · 1 local agent still running"),
            "canvas=\n{rendered}"
        );
    }
}
