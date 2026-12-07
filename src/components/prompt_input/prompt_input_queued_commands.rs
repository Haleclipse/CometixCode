//! Maps to: CC `components/PromptInput/PromptInputQueuedCommands.tsx:1-166`.

use crate::components::messages::user_bash_input_message::UserBashInputMessage;
use crate::components::messages::user_text_message::UserTextMessage;
use crate::constants::xml::{STATUS_TAG, SUMMARY_TAG, TASK_NOTIFICATION_TAG};
use crate::context::queued_message_context::QueuedMessageProvider;
use crate::utils::message_queue_manager::{QueuedCommand, is_queued_command_visible};
use iocraft::prelude::*;

pub const MAX_VISIBLE_NOTIFICATIONS: usize = 3;

pub fn is_idle_notification(value: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(value)
        .ok()
        .and_then(|value| {
            value
                .get("type")
                .and_then(|kind| kind.as_str())
                .map(str::to_string)
        })
        .as_deref()
        == Some("idle_notification")
}

pub fn create_overflow_notification_message(count: usize) -> String {
    format!(
        "<{TASK_NOTIFICATION_TAG}>\n<{SUMMARY_TAG}>+{count} more tasks completed</{SUMMARY_TAG}>\n<{STATUS_TAG}>completed</{STATUS_TAG}>\n</{TASK_NOTIFICATION_TAG}>"
    )
}

pub fn process_queued_commands(commands: &[QueuedCommand]) -> Vec<QueuedCommand> {
    let filtered = commands
        .iter()
        .filter(|command| !is_idle_notification(&command.value))
        .cloned()
        .collect::<Vec<_>>();
    let tasks = filtered
        .iter()
        .filter(|command| command.mode == "task-notification")
        .cloned()
        .collect::<Vec<_>>();
    let mut others = filtered
        .into_iter()
        .filter(|command| command.mode != "task-notification")
        .collect::<Vec<_>>();
    if tasks.len() <= MAX_VISIBLE_NOTIFICATIONS {
        others.extend(tasks);
        return others;
    }
    others.extend(tasks.into_iter().take(MAX_VISIBLE_NOTIFICATIONS - 1));
    others.push(QueuedCommand::new(
        create_overflow_notification_message(
            commands
                .iter()
                .filter(|command| {
                    command.mode == "task-notification" && !is_idle_notification(&command.value)
                })
                .count()
                - (MAX_VISIBLE_NOTIFICATIONS - 1),
        ),
        "task-notification",
    ));
    others
}

#[derive(Default, Props)]
pub struct PromptInputQueuedCommandsProps {
    pub commands: Option<Vec<QueuedCommand>>,
    pub viewing_agent: bool,
}

#[component]
pub fn PromptInputQueuedCommands(
    props: &PromptInputQueuedCommandsProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let queue_snapshot = crate::hooks::use_command_queue::use_command_queue(&mut hooks);
    // CC `:96-104`: brief layout dims the queue and drops its paddingX (brief
    // rows indent themselves); the hook sits inside the build-feature
    // ternary. No teammate-view override: the queue is hidden then anyway.
    let use_brief_layout = if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::Kairos,
    ) || crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::KairosBrief,
    ) {
        crate::state::app_state::use_app_state(&mut hooks, |state| state.is_brief_only)
    } else {
        false
    };
    // CC `:107-128`: the rows are `createUserMessage`s minted in a memo over
    // the queue, so each carries the time the queue last changed — what the
    // brief layout's `You` label shows.
    let commands = props.commands.clone().unwrap_or(queue_snapshot);
    let created_at = hooks.use_memo(
        || chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        commands
            .iter()
            .map(|command| (command.value.as_str(), command.mode.as_str()))
            .collect::<Vec<_>>(),
    );
    if props.viewing_agent {
        return element! { Fragment }.into_any();
    }
    let visible = commands
        .into_iter()
        .filter(is_queued_command_visible)
        .collect::<Vec<_>>();
    if visible.is_empty() {
        return element! { Fragment }.into_any();
    }
    // CC `:137-160`: each row under a `QueuedMessageProvider`, rendered
    // through `Message`, whose user branch is a full-width column
    // (`Message.tsx:169`). These rows skip `Message`, so the column is here:
    // without it the row's background shrinks to its text.
    let rows = process_queued_commands(&visible)
        .into_iter()
        .enumerate()
        .map(|(index, command)| {
            let row = if command.mode == "bash" {
                element! { UserBashInputMessage(command: command.value, add_margin: false) }
                    .into_any()
            } else {
                element! {
                    UserTextMessage(
                        content: command.value,
                        add_margin: false,
                        is_transcript_mode: false,
                        timestamp: Some(created_at.clone()),
                    )
                }
                .into_any()
            };
            element! {
                QueuedMessageProvider(is_first: index == 0, use_brief_layout: use_brief_layout) {
                    View(flex_direction: FlexDirection::Column, width: 100pct) {
                        #(Some(row))
                    }
                }
            }
            .into_any()
        })
        .collect::<Vec<_>>();
    element! { View(margin_top: 1u32, flex_direction: FlexDirection::Column) { #(rows) } }
        .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn idle_notifications_are_hidden_and_task_overflow_is_capped() {
        let mut commands = vec![
            QueuedCommand::new(r#"{"type":"idle_notification"}"#, "prompt"),
            QueuedCommand::new("normal", "prompt"),
        ];
        for index in 0..5 {
            commands.push(QueuedCommand::new(
                format!("task {index}"),
                "task-notification",
            ));
        }
        let result = process_queued_commands(&commands);
        assert_eq!(result.len(), 4);
        assert_eq!(result[0].value, "normal");
        assert_eq!(result[1].value, "task 0");
        assert_eq!(result[2].value, "task 1");
        assert!(result[3].value.contains("+3 more tasks completed"));
    }
    /// The queue over a store whose view is `brief_only`.
    fn render_queue(commands: Vec<QueuedCommand>, viewing_agent: bool, brief_only: bool) -> String {
        render_queue_canvas(commands, viewing_agent, brief_only).to_string()
    }

    fn render_queue_canvas(
        commands: Vec<QueuedCommand>,
        viewing_agent: bool,
        brief_only: bool,
    ) -> Canvas {
        let mut state = crate::state::app_state_store::AppState::default();
        state.is_brief_only = brief_only;
        // PromptInput mounts the queue in a full-width column; a bare root
        // would shrink to its content.
        let queue = element! {
            crate::state::app_state::AppStateProvider(
                initial_state: Some(state),
                children: crate::state::app_state::ProviderChildren::new(move || element! {
                    View(flex_direction: FlexDirection::Column, width: 60u32) {
                        PromptInputQueuedCommands(commands: Some(commands.clone()), viewing_agent: viewing_agent)
                    }
                }.into_any()),
            )
        }
        .into_any();
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                #(Some(queue))
            }
        }
        .render(Some(60))
    }

    /// CC renders each queued row through `Message`, a full-width column
    /// (`Message.tsx:169`), inside the provider's paddingX: the row's
    /// background spans the width less two columns a side, not its text.
    #[test]
    fn a_queued_rows_background_spans_the_padded_width() {
        let theme = *crate::utils::theme::current();
        let canvas = render_queue_canvas(vec![QueuedCommand::new("hi", "prompt")], false, false);
        // Row 0 is the queue's top margin.
        let background = |x: usize| canvas.cell(x, 1).and_then(|cell| cell.background_color);
        assert_eq!(
            background(2),
            Some(theme.user_message_bg),
            "canvas=\n{canvas}"
        );
        assert_eq!(
            background(55),
            Some(theme.user_message_bg),
            "canvas=\n{canvas}"
        );
        assert_eq!(background(1), None, "canvas=\n{canvas}");
        assert_eq!(background(58), None, "canvas=\n{canvas}");
    }

    #[test]
    fn render_hides_agent_queue_and_wraps_bash_copy() {
        let bash = vec![QueuedCommand::new("echo hi", "bash")];
        let hidden = render_queue(bash.clone(), true, false);
        assert!(hidden.trim().is_empty());
        let visible = render_queue(bash, false, false);
        assert!(visible.contains("! echo hi"));
    }

    /// CC `:137-160` with `QueuedMessageContext.tsx:34-42`: each queued row
    /// sits two columns in.
    #[test]
    fn queued_rows_are_padded() {
        let padded = render_queue(vec![QueuedCommand::new("echo hi", "bash")], false, false);
        assert!(
            padded.lines().any(|line| line.starts_with("  ! echo hi")),
            "canvas=\n{padded}"
        );
    }

    /// KAIROS_BRIEF on, as in the production build: the brief-only view drops
    /// that padding (`:96-104`).
    #[test]
    fn the_brief_only_view_drops_the_queue_padding() {
        let brief = render_queue(vec![QueuedCommand::new("echo hi", "bash")], false, true);
        assert!(
            brief.lines().any(|line| line.starts_with("! echo hi")),
            "canvas=\n{brief}"
        );
    }

    /// Without the brief build features the view is never read: the rows
    /// stay padded. Set before mounting.
    #[test]
    fn queued_rows_stay_padded_without_the_brief_build_features() {
        use crate::utils::feature_flags::FeatureFlag;
        use crate::utils::test_env::FeatureOverrideGuard;
        let _kairos = FeatureOverrideGuard::set(FeatureFlag::Kairos, false);
        let _brief = FeatureOverrideGuard::set(FeatureFlag::KairosBrief, false);
        let canvas = render_queue(vec![QueuedCommand::new("echo hi", "bash")], false, true);
        assert!(
            canvas.lines().any(|line| line.starts_with("  ! echo hi")),
            "canvas=\n{canvas}"
        );
        // And the store is never read: as in CC's external build, the queue
        // mounts with no provider at all.
        let unprovided = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                PromptInputQueuedCommands(commands: Some(vec![QueuedCommand::new("echo hi", "bash")]))
            }
        }
        .render(Some(60))
        .to_string();
        assert!(
            unprovided
                .lines()
                .any(|line| line.starts_with("  ! echo hi")),
            "canvas=\n{unprovided}"
        );
    }

    #[test]
    fn live_component_re_renders_from_queue_subscription() {
        use futures::StreamExt;
        let _guard = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::message_queue_manager::clear_command_queue();
        let queue = crate::state::app_state::test_app_state_root(|| {
            element!(PromptInputQueuedCommands).into_any()
        });
        let mut app = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                #(Some(queue))
            }
        };
        futures::executor::block_on(async {
            let mut frames = Box::pin(app.mock_terminal_render_loop(MockTerminalConfig::default()));
            // The first render subscribes to the queue (`use_command_queue`),
            // so a command enqueued after the mount frame must draw one.
            frames.next().await.expect("the mount frame");
            crate::utils::message_queue_manager::enqueue(QueuedCommand::new(
                "reactive command",
                "prompt",
            ));
            eprintln!("queued commands: waiting for the enqueued command's frame");
            while !frames
                .next()
                .await
                .expect("the render loop ended")
                .to_string()
                .contains("reactive command")
            {}
        });
        crate::utils::message_queue_manager::clear_command_queue();
    }
}
