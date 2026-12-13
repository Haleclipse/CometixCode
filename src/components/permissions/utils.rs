//! Maps to: CC `components/permissions/utils.ts`.
//!
//! The official module emits unary telemetry for accept/reject decisions. This
//! project intentionally does not implement telemetry; the helper below keeps
//! the official event/metadata shape as a pure value so permission handlers can
//! be tested without sending analytics.

use crate::types::permissions::ToolUseConfirm;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryPermissionEventKind {
    Accept,
    Reject,
}

impl UnaryPermissionEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::Reject => "reject",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnaryPermissionEventRecord {
    pub completion_type: String,
    pub event: UnaryPermissionEventKind,
    pub language_name: String,
    pub message_id: String,
    pub platform: String,
    pub has_feedback: bool,
    pub telemetry_sent: bool,
}

fn host_platform_for_analytics() -> &'static str {
    match crate::utils::env::get().platform {
        crate::utils::env::Platform::MacOS => "darwin",
        crate::utils::env::Platform::Linux => "linux",
        crate::utils::env::Platform::Windows => "win32",
    }
}

/// Maps to: CC `logUnaryPermissionEvent(...)`.
///
/// Safety behavior: telemetry is disabled, so this returns the exact metadata
/// that would be logged and marks `telemetry_sent=false`.
pub fn log_unary_permission_event(
    completion_type: impl Into<String>,
    tool_use_confirm: &ToolUseConfirm,
    event: UnaryPermissionEventKind,
    has_feedback: Option<bool>,
) -> UnaryPermissionEventRecord {
    UnaryPermissionEventRecord {
        completion_type: completion_type.into(),
        event,
        language_name: "none".to_string(),
        message_id: if tool_use_confirm.request.id.trim().is_empty() {
            tool_use_confirm.request.tool_use_id.clone()
        } else {
            tool_use_confirm.request.id.clone()
        },
        platform: host_platform_for_analytics().to_string(),
        has_feedback: has_feedback.unwrap_or(false),
        telemetry_sent: false,
    }
}
