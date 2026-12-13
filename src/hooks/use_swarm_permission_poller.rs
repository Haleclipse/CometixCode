//! Maps to: CC `hooks/useSwarmPermissionPoller.ts`.
//!
//! Module-level registries for swarm-worker permission + sandbox callbacks.
//! Inbox mailbox responses invoke [`process_mailbox_permission_response`] /
//! [`process_sandbox_permission_response`]. File-poll responses use
//! [`process_permission_response`] (CC private `processResponse`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::types::permissions::PermissionUpdate;
use crate::utils::swarm::permission_sync::PermissionResponse;
#[cfg(test)]
use crate::utils::test_env::TestStateLock;

/// Maps to: CC `PermissionResponseCallback`.
pub struct PermissionResponseCallback {
    pub request_id: String,
    pub tool_use_id: String,
    pub on_allow:
        Arc<dyn Fn(Option<serde_json::Value>, Vec<PermissionUpdate>, Option<String>) + Send + Sync>,
    pub on_reject: Arc<dyn Fn(Option<String>) + Send + Sync>,
}

/// Maps to: CC `SandboxPermissionResponseCallback`.
pub struct SandboxPermissionResponseCallback {
    pub request_id: String,
    pub host: String,
    pub resolve: Arc<dyn Fn(bool) + Send + Sync>,
}

static PENDING_CALLBACKS: OnceLock<Mutex<HashMap<String, PermissionResponseCallback>>> =
    OnceLock::new();
static PENDING_SANDBOX_CALLBACKS: OnceLock<
    Mutex<HashMap<String, SandboxPermissionResponseCallback>>,
> = OnceLock::new();

fn pending_callbacks() -> &'static Mutex<HashMap<String, PermissionResponseCallback>> {
    PENDING_CALLBACKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn pending_sandbox_callbacks() -> &'static Mutex<HashMap<String, SandboxPermissionResponseCallback>>
{
    PENDING_SANDBOX_CALLBACKS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Maps to: CC `parsePermissionUpdates` — drop malformed entries.
fn parse_permission_updates(raw: Option<&serde_json::Value>) -> Vec<PermissionUpdate> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    crate::utils::permissions::permission_update_schema::permission_updates_from_official_json(raw)
}

fn parse_permission_updates_from_vec(raw: Option<&[serde_json::Value]>) -> Vec<PermissionUpdate> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    crate::utils::permissions::permission_update_schema::permission_updates_from_official_json(
        &serde_json::Value::Array(raw.to_vec()),
    )
}

/// Maps to: CC `registerPermissionCallback`.
pub fn register_permission_callback(callback: PermissionResponseCallback) {
    pending_callbacks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(callback.request_id.clone(), callback);
}

/// Maps to: CC `unregisterPermissionCallback`.
pub fn unregister_permission_callback(request_id: &str) {
    pending_callbacks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(request_id);
}

/// Maps to: CC `hasPermissionCallback`.
pub fn has_permission_callback(request_id: &str) -> bool {
    pending_callbacks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(request_id)
}

/// Maps to: CC `clearAllPendingCallbacks`.
pub fn clear_all_pending_callbacks() {
    pending_callbacks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    pending_sandbox_callbacks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// Maps to: CC `processMailboxPermissionResponse`.
pub fn process_mailbox_permission_response(
    request_id: &str,
    decision: &str,
    feedback: Option<&str>,
    updated_input: Option<serde_json::Value>,
    permission_updates: Option<&serde_json::Value>,
) -> bool {
    let callback = pending_callbacks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(request_id);
    let Some(callback) = callback else {
        return false;
    };
    if decision == "approved" {
        let updates = parse_permission_updates(permission_updates);
        // CC processMailboxPermissionResponse does not forward feedback on allow.
        let _ = feedback;
        (callback.on_allow)(updated_input, updates, None);
    } else {
        (callback.on_reject)(feedback.map(str::to_string));
    }
    true
}

/// Maps to: CC private `processResponse` (file-poll path).
pub fn process_permission_response(response: &PermissionResponse) -> bool {
    let callback = pending_callbacks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&response.request_id);
    let Some(callback) = callback else {
        return false;
    };
    if response.decision == "approved" {
        let updates = parse_permission_updates_from_vec(response.permission_updates.as_deref());
        // CC processResponse does not forward feedback on allow.
        (callback.on_allow)(response.updated_input.clone(), updates, None);
    } else {
        (callback.on_reject)(response.feedback.clone());
    }
    true
}

/// Maps to: CC `registerSandboxPermissionCallback`.
pub fn register_sandbox_permission_callback(callback: SandboxPermissionResponseCallback) {
    pending_sandbox_callbacks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(callback.request_id.clone(), callback);
}

/// Maps to: CC `hasSandboxPermissionCallback`.
pub fn has_sandbox_permission_callback(request_id: &str) -> bool {
    pending_sandbox_callbacks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(request_id)
}

/// Maps to: CC `processSandboxPermissionResponse`.
pub fn process_sandbox_permission_response(request_id: &str, _host: &str, allow: bool) -> bool {
    let callback = pending_sandbox_callbacks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(request_id);
    let Some(callback) = callback else {
        return false;
    };
    (callback.resolve)(allow);
    true
}

/// Test helper: drop all registered callbacks (permission + sandbox).
#[cfg(test)]
pub fn clear_pending_callbacks_for_test() {
    clear_all_pending_callbacks();
}

/// Serializes tests that touch the module-level callback registries.
#[cfg(test)]
pub static TEST_PENDING_CALLBACKS_LOCK: TestStateLock = TestStateLock::new();

/// Test helper retained for existing callers.
#[cfg(test)]
pub fn clear_sandbox_permission_callbacks_for_test() {
    clear_all_pending_callbacks();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn process_permission_response_from_file_poll() {
        let _lock = TEST_PENDING_CALLBACKS_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        clear_pending_callbacks_for_test();
        let seen = Arc::new(AtomicBool::new(false));
        let seen_flag = Arc::clone(&seen);
        register_permission_callback(PermissionResponseCallback {
            request_id: "perm-file".into(),
            tool_use_id: "toolu_f".into(),
            on_allow: Arc::new(move |_, _, _| {
                seen_flag.store(true, Ordering::SeqCst);
            }),
            on_reject: Arc::new(|_| panic!("should not reject")),
        });
        assert!(process_permission_response(&PermissionResponse {
            request_id: "perm-file".into(),
            decision: "approved".into(),
            timestamp: "t".into(),
            feedback: None,
            updated_input: None,
            permission_updates: None,
        }));
        assert!(seen.load(Ordering::SeqCst));
    }
}
