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
