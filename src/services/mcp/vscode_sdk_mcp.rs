//! VSCode SDK MCP integration.
//! Maps to: CC `services/mcp/vscodeSdkMcp.ts`.

use serde_json::Value;
use std::collections::BTreeMap;

pub const VSCODE_MCP_SERVER_NAME: &str = "claude-vscode";
pub const LOG_EVENT_METHOD: &str = "log_event";
pub const FILE_UPDATED_METHOD: &str = "file_updated";
pub const EXPERIMENT_GATES_METHOD: &str = "experiment_gates";

/// Maps to: CC `vscodeSdkMcp.ts` local `AutoModeEnabledState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoModeEnabledState {
    Enabled,
    Disabled,
    OptIn,
}

impl AutoModeEnabledState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
            Self::OptIn => "opt-in",
        }
    }
}

/// Maps to: CC `vscodeSdkMcp.ts#readAutoModeEnabledState` value validation.
pub fn read_auto_mode_enabled_state(value: Option<&str>) -> Option<AutoModeEnabledState> {
    match value {
        Some("enabled") => Some(AutoModeEnabledState::Enabled),
        Some("disabled") => Some(AutoModeEnabledState::Disabled),
        Some("opt-in") => Some(AutoModeEnabledState::OptIn),
        _ => None,
    }
}

/// Maps to: CC `vscodeSdkMcp.ts` `logEvent(`tengu_vscode_${eventName}`, ...)`.
pub fn vscode_log_event_name(event_name: &str) -> String {
    format!("tengu_vscode_{event_name}")
}

/// Maps to: CC `setupVscodeSdkMcp(...)` `gates` payload.
/// Cometix does not implement telemetry/GrowthBook delivery; unknown VSCode
/// experiment gates fail closed as `false`, while the tri-state auto-mode value
/// is only included when already known.
pub fn vscode_experiment_gates(
    auto_mode_state: Option<AutoModeEnabledState>,
) -> BTreeMap<String, Value> {
    let mut gates = BTreeMap::from([
        ("tengu_vscode_review_upsell".to_string(), Value::Bool(false)),
        ("tengu_vscode_onboarding".to_string(), Value::Bool(false)),
        ("tengu_quiet_fern".to_string(), Value::Bool(false)),
        ("tengu_vscode_cc_auth".to_string(), Value::Bool(false)),
    ]);
    if let Some(state) = auto_mode_state {
        gates.insert(
            "tengu_auto_mode_state".to_string(),
            Value::String(state.as_str().to_string()),
        );
    }
    gates
}

pub fn file_updated_params(
    file_path: &str,
    old_content: Option<&str>,
    new_content: Option<&str>,
) -> Value {
    // Maps to: CC `notifyVscodeFileUpdated(...)` notification params.
    serde_json::json!({
        "filePath": file_path,
        "oldContent": old_content,
        "newContent": new_content,
    })
}

pub fn should_notify_vscode_file_updated_for_audience(
    audience: crate::utils::build_profile::BuildAudience,
    has_vscode_client: bool,
) -> bool {
    // Maps to CC's internal-distribution + connected-client guard.
    crate::utils::build_profile::audience_has_internal_capability(
        audience,
        crate::utils::build_profile::InternalCapability::Api,
    ) && has_vscode_client
}

pub fn handle_vscode_log_event_notification(
    server_name: &str,
    notification: &rmcp::model::CustomNotification,
) -> bool {
    // Maps to: CC `LogEventNotificationSchema` handler registered by
    // `setupVscodeSdkMcp(...)`. Telemetry is intentionally not emitted in
    // Cometix; we preserve the event tag for debugging/auditing only.
    if server_name != VSCODE_MCP_SERVER_NAME || notification.method != LOG_EVENT_METHOD {
        return false;
    }
    let Some(params) = notification.params.as_ref() else {
        return true;
    };
    let Some(event_name) = params.get("eventName").and_then(Value::as_str) else {
        return true;
    };
    tracing::debug!(
        event = %vscode_log_event_name(event_name),
        data = ?params.get("eventData"),
        "VSCode MCP log_event notification received"
    );
    true
}

/// Maps to: CC `vscodeSdkMcp.ts:32-33` `vscodeMcpClient`: the connected
/// `claude-vscode` record `setupVscodeSdkMcp` keeps for later notifications.
static VSCODE_MCP_CLIENT: std::sync::Mutex<
    Option<crate::services::mcp::types::ConnectedMcpServer>,
> = std::sync::Mutex::new(None);

/// Maps to: CC `services/mcp/vscodeSdkMcp.ts:64-112` `setupVscodeSdkMcp`:
/// keeps the connected `claude-vscode` SDK client and sends it the initial
/// `experiment_gates` notification. The `log_event` handler CC registers on
/// it is dispatched by `client.rs#on_custom_notification` for this server.
pub async fn setup_vscode_sdk_mcp(
    sdk_clients: &[crate::services::mcp::types::McpServerConnection],
) -> bool {
    let Some(client) = sdk_clients
        .iter()
        .find(|client| client.name() == VSCODE_MCP_SERVER_NAME)
        .and_then(crate::services::mcp::types::McpServerConnection::as_connected)
    else {
        return false;
    };
    *VSCODE_MCP_CLIENT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(client.clone());
    let gates = vscode_experiment_gates(None);
    client
        .client
        .notification(
            EXPERIMENT_GATES_METHOD,
            serde_json::json!({ "gates": gates }),
        )
        .await
        .is_ok()
}

/// Maps to: CC `vscodeSdkMcp.ts:39-59` `notifyVscodeFileUpdated`: a
/// `file_updated` notification to the kept `claude-vscode` client, for
/// internal builds only.
pub async fn notify_vscode_file_updated(
    file_path: &str,
    old_content: Option<&str>,
    new_content: Option<&str>,
) -> bool {
    let client = VSCODE_MCP_CLIENT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if !should_notify_vscode_file_updated_for_audience(
        crate::utils::build_profile::build_audience(),
        client.is_some(),
    ) {
        return false;
    }
    let Some(client) = client else {
        return false;
    };
    let params = file_updated_params(file_path, old_content, new_content);
    match client
        .client
        .notification(FILE_UPDATED_METHOD, params)
        .await
    {
        Ok(()) => true,
        Err(error) => {
            crate::utils::debug::log_for_debugging(&format!(
                "[VSCode] Failed to send file_updated notification: {error}"
            ));
            false
        }
    }
}
