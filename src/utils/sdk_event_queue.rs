//! SDK-facing system events that headless print writes between messages.
//!
//! Maps to: CC `utils/sdkEventQueue.ts`. Producers anywhere in the process
//! queue events; `cli/print.rs` drains them into its output at the points
//! `print.ts` does (`:2218`, `:2240`, `:2374`, `:2466`).

use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex, PoisonError};

/// The usage a progress or terminal event reports (`sdkEventQueue.ts:23-27`,
/// `:49-53`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SdkTaskUsage {
    pub total_tokens: u64,
    pub tool_uses: u64,
    pub duration_ms: u64,
}

impl SdkTaskUsage {
    fn to_value(self) -> serde_json::Value {
        serde_json::json!({
            "total_tokens": self.total_tokens,
            "tool_uses": self.tool_uses,
            "duration_ms": self.duration_ms,
        })
    }
}

/// The status a terminal `task_notification` carries (`sdkEventQueue.ts:46`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SdkTaskStatus {
    Completed,
    Failed,
    Stopped,
}

impl SdkTaskStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }
}

/// Maps to: CC `sdkEventQueue.ts:68-72` `SdkEvent`. An `undefined` field of
/// CC's object is `None` here and absent from the JSON.
///
/// `task_progress`'s `workflow_progress` (`:33`) is not carried: it comes
/// only from workflows, which are not ported.
#[derive(Clone, Debug, PartialEq)]
pub enum SdkEvent {
    /// `:6-15`.
    TaskStarted {
        task_id: String,
        tool_use_id: Option<String>,
        description: String,
        task_type: Option<String>,
        workflow_name: Option<String>,
        prompt: Option<String>,
    },
    /// `:17-34`.
    TaskProgress {
        task_id: String,
        tool_use_id: Option<String>,
        description: String,
        usage: SdkTaskUsage,
        last_tool_name: Option<String>,
        summary: Option<String>,
    },
    /// `:36-54`.
    TaskNotification {
        task_id: String,
        tool_use_id: Option<String>,
        status: SdkTaskStatus,
        output_file: String,
        summary: String,
        usage: Option<SdkTaskUsage>,
    },
    /// `:56-66`.
    SessionStateChanged {
        state: crate::utils::session_state::SessionState,
    },
}

impl SdkEvent {
    /// The event as CC builds it, keys in its order.
    fn to_object(&self) -> serde_json::Map<String, serde_json::Value> {
        fn optional(
            object: &mut serde_json::Map<String, serde_json::Value>,
            key: &str,
            value: &Option<String>,
        ) {
            if let Some(value) = value {
                object.insert(key.to_string(), value.clone().into());
            }
        }
        let mut object = serde_json::Map::new();
        object.insert("type".into(), "system".into());
        match self {
            Self::TaskStarted {
                task_id,
                tool_use_id,
                description,
                task_type,
                workflow_name,
                prompt,
            } => {
                object.insert("subtype".into(), "task_started".into());
                object.insert("task_id".into(), task_id.clone().into());
                optional(&mut object, "tool_use_id", tool_use_id);
                object.insert("description".into(), description.clone().into());
                optional(&mut object, "task_type", task_type);
                optional(&mut object, "workflow_name", workflow_name);
                optional(&mut object, "prompt", prompt);
            }
            Self::TaskProgress {
                task_id,
                tool_use_id,
                description,
                usage,
                last_tool_name,
                summary,
            } => {
                object.insert("subtype".into(), "task_progress".into());
                object.insert("task_id".into(), task_id.clone().into());
                optional(&mut object, "tool_use_id", tool_use_id);
                object.insert("description".into(), description.clone().into());
                object.insert("usage".into(), usage.to_value());
                optional(&mut object, "last_tool_name", last_tool_name);
                optional(&mut object, "summary", summary);
            }
            Self::TaskNotification {
                task_id,
                tool_use_id,
                status,
                output_file,
                summary,
                usage,
            } => {
                object.insert("subtype".into(), "task_notification".into());
                object.insert("task_id".into(), task_id.clone().into());
                optional(&mut object, "tool_use_id", tool_use_id);
                object.insert("status".into(), status.as_str().into());
                object.insert("output_file".into(), output_file.clone().into());
                object.insert("summary".into(), summary.clone().into());
                if let Some(usage) = usage {
                    object.insert("usage".into(), usage.to_value());
                }
            }
            Self::SessionStateChanged { state } => {
                object.insert("subtype".into(), "session_state_changed".into());
                object.insert("state".into(), state.as_str().into());
            }
        }
        object
    }
}

/// `MAX_QUEUE_SIZE` (`:74`).
const MAX_QUEUE_SIZE: usize = 1000;

static QUEUE: LazyLock<Mutex<VecDeque<SdkEvent>>> = LazyLock::new(|| Mutex::new(VecDeque::new()));

/// Maps to: CC `sdkEventQueue.ts:77-87` `enqueueSdkEvent`. Only a headless
/// session drains the queue, so an interactive one queues nothing; past
/// 1,000 events the oldest is dropped.
pub fn enqueue_sdk_event(event: SdkEvent) {
    if !crate::bootstrap::state::get_is_non_interactive_session() {
        return;
    }
    let mut queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
    if queue.len() >= MAX_QUEUE_SIZE {
        queue.pop_front();
    }
    queue.push_back(event);
}

/// Maps to: CC `sdkEventQueue.ts:89-101` `drainSdkEvents`: every queued event,
/// each followed by a fresh `uuid` and the session id
/// (`{...e, uuid, session_id}`).
pub fn drain_sdk_events() -> Vec<serde_json::Value> {
    let events = std::mem::take(&mut *QUEUE.lock().unwrap_or_else(PoisonError::into_inner));
    events
        .into_iter()
        .map(|event| {
            let mut object = event.to_object();
            object.insert("uuid".into(), uuid::Uuid::new_v4().to_string().into());
            object.insert(
                "session_id".into(),
                crate::bootstrap::state::get_session_id().into(),
            );
            object.into()
        })
        .collect()
}

/// The optional fields of [`emit_task_terminated_sdk`] (CC's `opts`).
#[derive(Clone, Debug, Default)]
pub struct TaskTerminatedSdkOptions {
    pub tool_use_id: Option<String>,
    pub summary: Option<String>,
    pub output_file: Option<String>,
    pub usage: Option<SdkTaskUsage>,
}

/// Maps to: CC `sdkEventQueue.ts:103-134` `emitTaskTerminatedSdk`: the
/// closing bookend of a task's `task_started`, for the exits that do not
/// queue the XML notification print parses into the same event.
pub fn emit_task_terminated_sdk(
    task_id: &str,
    status: SdkTaskStatus,
    options: TaskTerminatedSdkOptions,
) {
    enqueue_sdk_event(SdkEvent::TaskNotification {
        task_id: task_id.to_string(),
        tool_use_id: options.tool_use_id,
        status,
        output_file: options.output_file.unwrap_or_default(),
        summary: options.summary.unwrap_or_default(),
        usage: options.usage,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `:77-101`: a headless session queues, the drain adds `uuid` and
    /// `session_id` after the event's own keys and empties the queue;
    /// `undefined` fields are absent.
    #[test]
    fn drained_events_keep_cc_keys_and_order() {
        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        crate::bootstrap::state::set_is_interactive(false);
        let _ = drain_sdk_events();
        enqueue_sdk_event(SdkEvent::TaskStarted {
            task_id: "a1".into(),
            tool_use_id: Some("toolu_1".into()),
            description: "explore".into(),
            task_type: Some("local_agent".into()),
            workflow_name: None,
            prompt: Some("look around".into()),
        });
        emit_task_terminated_sdk(
            "a1",
            SdkTaskStatus::Stopped,
            TaskTerminatedSdkOptions {
                summary: Some("explore".into()),
                ..TaskTerminatedSdkOptions::default()
            },
        );
        let events = drain_sdk_events();
        assert!(drain_sdk_events().is_empty());
        let keys = |event: &serde_json::Value| {
            event
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(
            keys(&events[0]),
            [
                "type",
                "subtype",
                "task_id",
                "tool_use_id",
                "description",
                "task_type",
                "prompt",
                "uuid",
                "session_id"
            ]
        );
        assert_eq!(events[0]["subtype"], "task_started");
        assert_eq!(
            keys(&events[1]),
            [
                "type",
                "subtype",
                "task_id",
                "status",
                "output_file",
                "summary",
                "uuid",
                "session_id"
            ]
        );
        assert_eq!(events[1]["status"], "stopped");
        assert_eq!(events[1]["output_file"], "");
        assert_eq!(
            events[1]["session_id"],
            crate::bootstrap::state::get_session_id()
        );
    }

    /// CC `:78-82`: an interactive session never drains, so nothing is
    /// queued there.
    #[test]
    fn an_interactive_session_queues_nothing() {
        use crate::utils::test_env::EnvVarGuard;
        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // The test-only overrides that make any session non-interactive.
        let _overrides = [
            EnvVarGuard::unset("CLAUDE_CODE_NON_INTERACTIVE"),
            EnvVarGuard::unset("COMETIX_NON_INTERACTIVE"),
            EnvVarGuard::unset("COMETIX_NON_INTERACTIVE_SESSION"),
        ];
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        crate::bootstrap::state::set_is_interactive(true);
        let _ = drain_sdk_events();
        enqueue_sdk_event(SdkEvent::SessionStateChanged {
            state: crate::utils::session_state::SessionState::Running,
        });
        assert!(drain_sdk_events().is_empty());
    }

    /// CC `:83-85`: the queue keeps the newest 1,000.
    #[test]
    fn the_queue_drops_the_oldest_past_its_cap() {
        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        crate::bootstrap::state::set_is_interactive(false);
        let _ = drain_sdk_events();
        for index in 0..=MAX_QUEUE_SIZE {
            emit_task_terminated_sdk(
                &index.to_string(),
                SdkTaskStatus::Completed,
                TaskTerminatedSdkOptions::default(),
            );
        }
        let events = drain_sdk_events();
        assert_eq!(events.len(), MAX_QUEUE_SIZE);
        assert_eq!(events[0]["task_id"], "1");
    }
}
