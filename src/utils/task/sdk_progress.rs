//! SDK `task_progress` event emission.
//!
//! Maps to: CC `utils/task/sdkProgress.ts`.

/// Maps to: CC `utils/task/sdkProgress.ts:10-36` `emitTaskProgress`: a
/// `task_progress` event on the SDK queue, its duration counted from
/// `start_time_ms` to now. Shared by background agents (per tool use) and
/// agent summaries; workflows, its third caller, are not ported.
pub fn emit_task_progress(params: EmitTaskProgressParams<'_>) {
    crate::utils::sdk_event_queue::enqueue_sdk_event(
        crate::utils::sdk_event_queue::SdkEvent::TaskProgress {
            task_id: params.task_id.to_string(),
            tool_use_id: params.tool_use_id.map(ToOwned::to_owned),
            description: params.description.to_string(),
            usage: crate::utils::sdk_event_queue::SdkTaskUsage {
                total_tokens: params.total_tokens,
                tool_uses: params.tool_uses as u64,
                duration_ms: crate::utils::task::framework::now_ms()
                    .saturating_sub(params.start_time_ms),
            },
            last_tool_name: params.last_tool_name.map(ToOwned::to_owned),
            summary: params.summary.map(ToOwned::to_owned),
        },
    );
}

pub struct EmitTaskProgressParams<'a> {
    pub task_id: &'a str,
    pub tool_use_id: Option<&'a str>,
    pub description: &'a str,
    pub start_time_ms: u64,
    pub total_tokens: u64,
    pub tool_uses: usize,
    pub last_tool_name: Option<&'a str>,
    pub summary: Option<&'a str>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `sdkProgress.ts:21-35`, keys in its order.
    #[test]
    fn emit_task_progress_queues_the_event_like_official() {
        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        crate::bootstrap::state::set_is_interactive(false);
        let _ = crate::utils::sdk_event_queue::drain_sdk_events();
        emit_task_progress(EmitTaskProgressParams {
            task_id: "agent-1",
            tool_use_id: Some("toolu_1"),
            description: "inspect",
            start_time_ms: crate::utils::task::framework::now_ms(),
            total_tokens: 12,
            tool_uses: 3,
            last_tool_name: Some("Read"),
            summary: None,
        });
        let events = crate::utils::sdk_event_queue::drain_sdk_events();
        assert_eq!(events.len(), 1);
        let event = &events[0];
        assert_eq!(
            event.as_object().unwrap().keys().collect::<Vec<_>>(),
            [
                "type",
                "subtype",
                "task_id",
                "tool_use_id",
                "description",
                "usage",
                "last_tool_name",
                "uuid",
                "session_id"
            ]
        );
        assert_eq!(event["subtype"], "task_progress");
        assert_eq!(event["usage"]["total_tokens"], 12);
        assert_eq!(event["usage"]["tool_uses"], 3);
        assert_eq!(event["last_tool_name"], "Read");
    }
}
