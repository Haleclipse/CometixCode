//! MCP elicitation service boundary.
//! Maps to: CC `services/mcp/elicitationHandler.ts`.
//!
//! This module owns the data model of MCP elicitation requests, the handlers
//! `registerElicitationHandler` puts on a connection, and the elicitation
//! hooks. The terminal UI lives in `components/mcp/elicitation_dialog.rs`;
//! the SDK side (dispatch to a connection's handler, the default handler, the
//! URL-mode refusal) and the tool call's -32042 retry stay in
//! `services/mcp/client.rs`, as in CC. A queued event carries its producer's
//! callbacks (`respond`, and the retry's `onWaitingDismiss`), as CC's does.
//! The hooks run and their results are reduced in `services/hooks/elicitation.rs`
//! (CC `utils/hooks.ts`); what they mean for the request is decided here.

use super::client::McpClient;
use crate::services::hooks::HookElicitationResponse;
use rmcp::model::ElicitRequestParams as RmcpElicitRequestParams;
use serde_json::{Map, Value};
use tokio::sync::oneshot;

/// Maps to: CC `ElicitationWaitingState`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElicitationWaitingState {
    pub action_label: String,
    pub show_cancel: bool,
}

/// Maps to: CC `onWaitingDismiss` action union.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElicitationWaitingDismissAction {
    Dismiss,
    Retry,
    Cancel,
}

/// Maps to: CC `ElicitRequestParams` mode split.
#[derive(Clone, Debug, PartialEq)]
pub enum ElicitationRequestParams {
    Form {
        message: String,
        requested_schema: Value,
    },
    Url {
        message: String,
        url: String,
        elicitation_id: Option<String>,
    },
}

/// Maps to: CC `getElicitationMode(...)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElicitationMode {
    Form,
    Url,
}

impl ElicitationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Form => "form",
            Self::Url => "url",
        }
    }
}

pub fn get_elicitation_mode(params: &ElicitationRequestParams) -> ElicitationMode {
    match params {
        ElicitationRequestParams::Form { .. } => ElicitationMode::Form,
        ElicitationRequestParams::Url { .. } => ElicitationMode::Url,
    }
}

/// Maps to: CC `ElicitResult['action']`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElicitationAction {
    Accept,
    Decline,
    Cancel,
}

impl ElicitationAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::Decline => "decline",
            Self::Cancel => "cancel",
        }
    }
}

impl From<&str> for ElicitationAction {
    fn from(value: &str) -> Self {
        match value {
            "accept" => Self::Accept,
            "decline" => Self::Decline,
            _ => Self::Cancel,
        }
    }
}

/// Maps to: CC `ElicitResult`.
#[derive(Clone, Debug, PartialEq)]
pub struct ElicitationResult {
    pub action: ElicitationAction,
    pub content: Option<Value>,
}

impl ElicitationResult {
    pub fn new(action: ElicitationAction) -> Self {
        Self {
            action,
            content: None,
        }
    }
}

/// Maps to: CC `ElicitationRequestEvent` (`elicitationHandler.ts:29-47`).
#[derive(Clone)]
pub struct ElicitationRequestEvent {
    pub server_name: String,
    pub request_id: String,
    pub params: ElicitationRequestParams,
    /// CC `signal`: the request's `extra.signal` (`elicitationHandler.ts:
    /// 136`) or the tool call's (`client.ts:2973`). The dialog cancels when it
    /// aborts (`ElicitationDialog.tsx:193-209`); nothing removes the request
    /// from the queue before that.
    pub signal: crate::tool::AbortController,
    /// CC `respond`: resolves the request its producer awaits. Each producer
    /// gives its own, so a request answered or cancelled long ago cannot
    /// reach a later one that reuses its server name and request id.
    pub respond: std::sync::Arc<dyn Fn(ElicitationResult) + Send + Sync>,
    pub waiting_state: Option<ElicitationWaitingState>,
    /// CC `onWaitingDismiss`: only the tool call's -32042 retry gives one
    /// (`client.ts:2984-2991`).
    pub on_waiting_dismiss:
        Option<std::sync::Arc<dyn Fn(ElicitationWaitingDismissAction) + Send + Sync>>,
    pub completed: bool,
}

impl std::fmt::Debug for ElicitationRequestEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ElicitationRequestEvent")
            .field("server_name", &self.server_name)
            .field("request_id", &self.request_id)
            .field("params", &self.params)
            .field("signal_aborted", &self.signal.is_aborted())
            .field("waiting_state", &self.waiting_state)
            .field("on_waiting_dismiss", &self.on_waiting_dismiss.is_some())
            .field("completed", &self.completed)
            .finish_non_exhaustive()
    }
}

/// The signal and the callbacks compare by identity, as JS objects do.
impl PartialEq for ElicitationRequestEvent {
    fn eq(&self, other: &Self) -> bool {
        self.server_name == other.server_name
            && self.request_id == other.request_id
            && self.params == other.params
            && self.signal.same_identity(&other.signal)
            && std::sync::Arc::ptr_eq(&self.respond, &other.respond)
            && self.waiting_state == other.waiting_state
            && match (&self.on_waiting_dismiss, &other.on_waiting_dismiss) {
                (Some(left), Some(right)) => std::sync::Arc::ptr_eq(left, right),
                (None, None) => true,
                _ => false,
            }
            && self.completed == other.completed
    }
}

impl ElicitationRequestEvent {
    pub fn new(
        server_name: impl Into<String>,
        request_id: impl Into<String>,
        params: ElicitationRequestParams,
        signal: crate::tool::AbortController,
        respond: std::sync::Arc<dyn Fn(ElicitationResult) + Send + Sync>,
    ) -> Self {
        let waiting_state = match &params {
            ElicitationRequestParams::Url {
                elicitation_id: Some(_),
                ..
            } => Some(ElicitationWaitingState {
                action_label: "Skip confirmation".to_string(),
                show_cancel: false,
            }),
            _ => None,
        };
        Self {
            server_name: server_name.into(),
            request_id: request_id.into(),
            params,
            signal,
            respond,
            waiting_state,
            on_waiting_dismiss: None,
            completed: false,
        }
    }
}

/// Maps to: CC `findElicitationInQueue(...)`.
pub fn find_elicitation_in_queue(
    queue: &[ElicitationRequestEvent],
    server_name: &str,
    elicitation_id: &str,
) -> Option<usize> {
    queue.iter().position(|event| {
        event.server_name == server_name
            && matches!(
                &event.params,
                ElicitationRequestParams::Url {
                    elicitation_id: Some(id),
                    ..
                } if id == elicitation_id
            )
    })
}

/// Maps to: CC completion-notification `setAppState(...)` queue update.
pub fn mark_elicitation_complete(
    queue: &[ElicitationRequestEvent],
    server_name: &str,
    elicitation_id: &str,
) -> (Vec<ElicitationRequestEvent>, bool) {
    let Some(index) = find_elicitation_in_queue(queue, server_name, elicitation_id) else {
        return (queue.to_vec(), false);
    };
    let mut next = queue.to_vec();
    if let Some(event) = next.get_mut(index) {
        event.completed = true;
    }
    (next, true)
}

fn hook_response_to_result(response: &HookElicitationResponse) -> ElicitationResult {
    ElicitationResult {
        action: ElicitationAction::from(response.action.as_str()),
        content: response.content.clone(),
    }
}

/// CC SDK `ElicitationCompleteNotificationSchema.method`.
pub(crate) const ELICITATION_COMPLETE_NOTIFICATION_METHOD: &str =
    "notifications/elicitation/complete";

/// CC `ElicitationRequestEvent.params`, which is the SDK request params.
pub(crate) fn rmcp_elicitation_params_to_event_params(
    params: &RmcpElicitRequestParams,
) -> ElicitationRequestParams {
    match params {
        RmcpElicitRequestParams::FormElicitationParams {
            message,
            requested_schema,
            ..
        } => ElicitationRequestParams::Form {
            message: message.clone(),
            requested_schema: serde_json::to_value(requested_schema)
                .unwrap_or_else(|_| Value::Object(Map::new())),
        },
        RmcpElicitRequestParams::UrlElicitationParams {
            message,
            url,
            elicitation_id,
            ..
        } => ElicitationRequestParams::Url {
            message: message.clone(),
            url: url.clone(),
            elicitation_id: Some(elicitation_id.clone()),
        },
        _ => ElicitationRequestParams::Form {
            // Safe fallback for future rmcp variants; current MCP variants
            // map above and match CC `getElicitationMode(...)`.
            message: "Unsupported MCP elicitation request".to_string(),
            requested_schema: Value::Object(Map::new()),
        },
    }
}

/// Maps to: CC `registerElicitationHandler(client, serverName,
/// setAppState)` (`elicitationHandler.ts:68-212`), which
/// `onConnectionAttempt` calls in place of the default handler
/// `connectToServer` registered. The request handler lets the elicitation
/// hooks answer first, else queues the request for the dialog and waits
/// for its answer or the request's cancellation, then runs the result
/// hooks. The completion handler marks the queued request complete.
pub(super) fn register_elicitation_handler(
    client: &McpClient,
    server_name: &str,
    store: &crate::state::store::AppStore,
) {
    use futures::FutureExt as _;
    {
        let (server_name, store) = (server_name.to_owned(), store.clone());
        client.set_elicitation_handler(move |request, request_id, signal| {
            queue_elicitation_request(
                server_name.clone(),
                request,
                request_id,
                signal,
                store.clone(),
            )
            .boxed()
        });
    }
    // `:175-207`. rmcp has no typed variant for
    // `notifications/elicitation/complete`, so it arrives as a custom
    // notification. A payload without a string `elicitationId` fails the
    // SDK schema and never reaches CC's handler; it is dropped the same
    // way.
    let (server_name, store) = (server_name.to_owned(), store.clone());
    client.set_notification_handler(ELICITATION_COMPLETE_NOTIFICATION_METHOD, move |params| {
        if let Some(elicitation_id) = params
            .as_ref()
            .and_then(|params| params.get("elicitationId"))
            .and_then(Value::as_str)
        {
            crate::utils::log::log_mcp_debug(
                &server_name,
                &format!("Received elicitation completion notification: {elicitation_id}"),
            );
            spawn_elicitation_notification_hooks(
                elicitation_complete_notification_message(&server_name, elicitation_id),
                "elicitation_complete",
            );
            // `:188-199`: mark the queued request complete, `return prev`
            // when it is not in the queue.
            let found = store.set_state(|prev| {
                let (queue, found) = mark_elicitation_complete(
                    &prev.elicitation.queue,
                    &server_name,
                    elicitation_id,
                );
                if !found {
                    return crate::state::store::UpdateDecision::Same(false);
                }
                let mut next = (**prev).clone();
                next.elicitation =
                    std::sync::Arc::new(crate::state::app_state_store::ElicitationState { queue });
                crate::state::store::UpdateDecision::Replace {
                    next: std::sync::Arc::new(next),
                    result: true,
                }
            });
            // `:200-205`.
            if !found {
                crate::utils::log::log_mcp_debug(
                    &server_name,
                    &format!(
                        "Ignoring completion notification for unknown elicitation: {elicitation_id}"
                    ),
                );
            }
        }
        futures::future::ready(()).boxed()
    });
}

/// The request handler of [`register_elicitation_handler`]
/// (`elicitationHandler.ts:77-171`).
async fn queue_elicitation_request(
    server_name: String,
    request: RmcpElicitRequestParams,
    request_id: String,
    signal: crate::tool::AbortController,
    store: crate::state::store::AppStore,
) -> ElicitationResult {
    crate::utils::log::log_mcp_debug(
        &server_name,
        &format!(
            "Received elicitation request: {}",
            elicitation_request_json(&request)
        ),
    );
    // `:91-95`: the hooks run under the request's `extra.signal`.
    if let Some(hook_response) = run_elicitation_hooks(&server_name, &request, &signal).await {
        crate::utils::log::log_mcp_debug(
            &server_name,
            &format!(
                "Elicitation resolved by hook: {}",
                elicitation_result_json(&hook_response)
            ),
        );
        return hook_response;
    }

    let params = rmcp_elicitation_params_to_event_params(&request);
    // `:83` and `:109-112`.
    let mode = get_elicitation_mode(&params);
    let elicitation_id = match &params {
        ElicitationRequestParams::Url { elicitation_id, .. } => elicitation_id.clone(),
        ElicitationRequestParams::Form { .. } => None,
    };

    // `:119-122`: a request already cancelled is not queued.
    if signal.is_aborted() {
        return ElicitationResult::new(ElicitationAction::Cancel);
    }
    // `:114` `new Promise(resolve => …)`: `respond` (`:138-146`) resolves it;
    // once settled, later calls do nothing.
    let (resolve, receiver) = oneshot::channel::<ElicitationResult>();
    let resolve = std::sync::Mutex::new(Some(resolve));
    let respond = std::sync::Arc::new(move |result: ElicitationResult| {
        let resolve = resolve
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(resolve) = resolve {
            let _ = resolve.send(result);
        }
    });
    // `:127-150`: `setAppState(prev => ({ ...prev, elicitation: { queue:
    // [...prev.elicitation.queue, event] } }))`.
    let event = ElicitationRequestEvent::new(
        server_name.clone(),
        request_id,
        params,
        signal.clone(),
        respond,
    );
    store.replace_with(move |app| {
        let mut queue = app.elicitation.queue.clone();
        queue.push(event);
        app.elicitation =
            std::sync::Arc::new(crate::state::app_state_store::ElicitationState { queue });
    });
    // `:152` `extra.signal.addEventListener('abort', onAbort, { once: true })`.
    // A signal that aborted before the listener went in drops the sender,
    // which resolves the receiver all the same.
    let (on_abort, aborted) = oneshot::channel::<()>();
    let on_abort = std::sync::Mutex::new(Some(on_abort));
    let _abort_listener = signal.add_abort_listener(move |_| {
        if let Some(on_abort) = on_abort
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = on_abort.send(());
        }
    });
    let raw_result = tokio::select! {
        // `:113-117` `onAbort` resolves the request with a cancel and leaves
        // the queue alone: the dialog sees the aborted signal and cancels it
        // out of the queue (`ElicitationDialog.tsx:193-209`), its `respond`
        // reaching a promise already settled.
        _ = aborted => ElicitationResult::new(ElicitationAction::Cancel),
        response = receiver => {
            response.unwrap_or_else(|_| ElicitationResult::new(ElicitationAction::Cancel))
        }
    };
    crate::utils::log::log_mcp_debug(
        &server_name,
        &format!(
            "Elicitation response: {}",
            elicitation_result_json(&raw_result)
        ),
    );
    // `:159-165`.
    run_elicitation_result_hooks(
        &server_name,
        raw_result,
        &signal,
        Some(mode),
        elicitation_id.as_deref(),
    )
    .await
}

/// CC `jsonStringify(request)` of an `elicitation/create` request; the
/// default handler in client.rs logs the same.
pub(crate) fn elicitation_request_json(request: &RmcpElicitRequestParams) -> Value {
    serde_json::json!({ "method": "elicitation/create", "params": request })
}

/// CC `jsonStringify(result)` of an `ElicitResult`.
pub(crate) fn elicitation_result_json(result: &ElicitationResult) -> Value {
    let mut json = serde_json::json!({ "action": result.action.as_str() });
    if let Some(content) = &result.content {
        json["content"] = content.clone();
    }
    json
}

/// The hook inputs CC reads off the request params inline: message, schema,
/// mode, URL and elicitation id (`elicitationHandler.ts:220-234`).
fn rmcp_elicitation_hook_details(
    params: &RmcpElicitRequestParams,
) -> (
    String,
    Option<Value>,
    &'static str,
    Option<String>,
    Option<String>,
) {
    match params {
        RmcpElicitRequestParams::FormElicitationParams {
            message,
            requested_schema,
            ..
        } => (
            message.clone(),
            Some(
                serde_json::to_value(requested_schema)
                    .unwrap_or_else(|_| Value::Object(Map::new())),
            ),
            "form",
            None,
            None,
        ),
        RmcpElicitRequestParams::UrlElicitationParams {
            message,
            url,
            elicitation_id,
            ..
        } => (
            message.clone(),
            None,
            "url",
            Some(url.clone()),
            Some(elicitation_id.clone()),
        ),
        _ => (
            "Unsupported MCP elicitation request".to_string(),
            None,
            "form",
            None,
            None,
        ),
    }
}

/// Stands in for the hook lookup `executeHooksOutsideREPL` does
/// (`utils/hooks.ts:3003-3046`), with a narrower source: settings only, no
/// plugin or session hooks, and a `permission_mode` CC does not send.
fn load_mcp_elicitation_hooks_config_and_env() -> Option<(
    crate::services::hooks::RegisteredHooks,
    crate::services::hooks::HookContext,
    Vec<(String, String)>,
)> {
    let loaded_hooks =
        crate::utils::hooks::hooks_config_snapshot::load_hooks_config_from_settings_sources();
    let config = loaded_hooks.config;
    if config.is_empty() {
        return None;
    }
    // CC `hooks.ts:4492/4545` → `createBaseHookInput` `:323`: `getCwd()`.
    let hook_context = crate::services::hooks::HookContext {
        cwd: crate::utils::cwd::get_cwd().display().to_string(),
        permission_mode: loaded_hooks.merged_settings.default_permission_mode,
        ..Default::default()
    };
    Some((config, hook_context, Vec::new()))
}

/// Maps to: CC `runElicitationHooks(serverName, params, signal)`
/// (`elicitationHandler.ts:214-257`): the hooks run under the request's
/// signal; a blocking error is a decline, a hook's response the answer.
pub(crate) async fn run_elicitation_hooks(
    server_name: &str,
    request: &RmcpElicitRequestParams,
    signal: &crate::tool::AbortController,
) -> Option<ElicitationResult> {
    let (config, hook_context, base_env) = load_mcp_elicitation_hooks_config_and_env()?;
    let (message, requested_schema, mode, url, elicitation_id) =
        rmcp_elicitation_hook_details(request);
    let hook_result = crate::services::hooks::elicitation::execute_elicitation_hooks(
        &config,
        &hook_context,
        server_name,
        &message,
        requested_schema,
        Some(mode),
        url.as_deref(),
        elicitation_id.as_deref(),
        base_env,
        Some(signal),
    )
    .await;
    if hook_result.blocking_error.is_some() {
        return Some(ElicitationResult::new(ElicitationAction::Decline));
    }
    hook_result
        .elicitation_response
        .as_ref()
        .map(hook_response_to_result)
}

pub(crate) fn elicitation_complete_notification_message(
    server_name: &str,
    elicitation_id: &str,
) -> String {
    // Maps to: CC `registerElicitationHandler(...)` completion
    // notification hook message.
    format!("MCP server \"{server_name}\" confirmed elicitation {elicitation_id} complete")
}

fn elicitation_response_notification_message(server_name: &str, action: &str) -> String {
    // Maps to: CC `runElicitationResultHooks(...)` response
    // notification hook message.
    format!("Elicitation response for server \"{server_name}\": {action}")
}

/// CC `void executeNotificationHooks({message, notificationType})`: detached
/// for the life of the process. A -32042 retry runs this on a query's private
/// runtime, which the turn's end would tear down (PORTING.md A2/A3).
pub(crate) fn spawn_elicitation_notification_hooks(
    message: String,
    notification_type: &'static str,
) {
    let Some((config, _, base_env)) = load_mcp_elicitation_hooks_config_and_env() else {
        return;
    };
    let runtime = crate::utils::process_runtime::runtime_handle_for_detached_work()
        .expect("elicitation notification hooks require the process runtime");
    // The `void` keeps the caller's ALS stores (an agent's tool call on the
    // -32042 retry path); carry them to the detached task (PORTING A5).
    runtime.spawn(
        crate::utils::process_runtime::AsyncContextSnapshot::capture().scope(async move {
            crate::services::hooks::lifecycle::execute_notification_hooks(
                &config,
                &message,
                notification_type,
                None,
                base_env,
            )
            .await;
        }),
    );
}

/// Maps to: CC `runElicitationResultHooks(serverName, result, signal, mode?,
/// elicitationId?)` (`elicitationHandler.ts:264-313`): the hooks run under
/// the request's signal (an aborted one runs none); a blocking error is a
/// decline, a hook's response overrides the action and, when it carries
/// one, the content; either way the response notification fires.
pub(crate) async fn run_elicitation_result_hooks(
    server_name: &str,
    result: ElicitationResult,
    signal: &crate::tool::AbortController,
    mode: Option<ElicitationMode>,
    elicitation_id: Option<&str>,
) -> ElicitationResult {
    let Some((config, hook_context, base_env)) = load_mcp_elicitation_hooks_config_and_env() else {
        return result;
    };
    let hook_result = crate::services::hooks::elicitation::execute_elicitation_result_hooks(
        &config,
        &hook_context,
        server_name,
        result.action.as_str(),
        result.content.clone(),
        mode.map(ElicitationMode::as_str),
        elicitation_id,
        base_env,
        Some(signal),
    )
    .await;
    let final_result = if hook_result.blocking_error.is_some() {
        ElicitationResult::new(ElicitationAction::Decline)
    } else {
        match &hook_result.elicitation_result_response {
            Some(response) => ElicitationResult {
                action: ElicitationAction::from(response.action.as_str()),
                content: response.content.clone().or(result.content),
            },
            None => result,
        }
    };
    spawn_elicitation_notification_hooks(
        elicitation_response_notification_message(server_name, final_result.action.as_str()),
        "elicitation_response",
    );
    final_result
}

#[cfg(test)]
pub(crate) mod test_support {
    /// The session's hooks: one command on Elicitation, one on
    /// ElicitationResult, under workspace trust, for the length of `test`.
    /// The caller holds `TEST_ENV_LOCK`: the hooks snapshot is the process's.
    /// The hooks keep CC's default timeout, ten minutes: past the test
    /// harness's limit, so only a signal ends a hook that blocks.
    #[cfg(unix)]
    pub(crate) fn with_elicitation_hooks(elicitation: &str, result: &str, test: impl FnOnce()) {
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        // The response notification hooks are detached onto it.
        crate::utils::process_runtime::initialize_test_process_runtime();
        let settings: crate::utils::settings::SettingsJson =
            serde_json::from_value(serde_json::json!({ "hooks": {
                "Elicitation": [{ "hooks": [{ "type": "command", "command": elicitation }] }],
                "ElicitationResult": [{ "hooks": [{ "type": "command", "command": result }] }],
            }}))
            .unwrap();
        crate::utils::hooks::hooks_config_snapshot::capture_hooks_config_snapshot(
            &settings, None, false,
        );
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(test));
        crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();
        if let Err(panic) = outcome {
            std::panic::resume_unwind(panic);
        }
    }

    /// An Elicitation and an ElicitationResult hook that leave
    /// `elicitation-ran` and `result-ran` in `dir` when they run.
    #[cfg(unix)]
    pub(crate) fn marker_hooks(dir: &std::path::Path) -> (String, String) {
        (
            format!("touch '{}'", dir.join("elicitation-ran").display()),
            format!("touch '{}'", dir.join("result-ran").display()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_and_mark_elicitation_completion_matches_official_queue_lookup() {
        let form = ElicitationRequestEvent::new(
            "docs",
            "1",
            ElicitationRequestParams::Form {
                message: "form".to_string(),
                requested_schema: serde_json::json!({"type":"object"}),
            },
            crate::tool::AbortController::default(),
            std::sync::Arc::new(|_| {}),
        );
        let url = ElicitationRequestEvent::new(
            "docs",
            "2",
            ElicitationRequestParams::Url {
                message: "open".to_string(),
                url: "https://example.com/auth".to_string(),
                elicitation_id: Some("elicit-1".to_string()),
            },
            crate::tool::AbortController::default(),
            std::sync::Arc::new(|_| {}),
        );
        let queue = vec![form, url];

        assert_eq!(
            find_elicitation_in_queue(&queue, "docs", "elicit-1"),
            Some(1)
        );
        assert_eq!(find_elicitation_in_queue(&queue, "other", "elicit-1"), None);

        let (updated, found) = mark_elicitation_complete(&queue, "docs", "elicit-1");
        assert!(found);
        assert!(!queue[1].completed);
        assert!(updated[1].completed);
    }

    #[test]
    fn url_event_with_elicitation_id_gets_official_waiting_state_default() {
        let event = ElicitationRequestEvent::new(
            "docs",
            "2",
            ElicitationRequestParams::Url {
                message: "open".to_string(),
                url: "https://example.com/auth".to_string(),
                elicitation_id: Some("elicit-1".to_string()),
            },
            crate::tool::AbortController::default(),
            std::sync::Arc::new(|_| {}),
        );
        assert_eq!(get_elicitation_mode(&event.params), ElicitationMode::Url);
        assert_eq!(
            event.waiting_state,
            Some(ElicitationWaitingState {
                action_label: "Skip confirmation".to_string(),
                show_cancel: false,
            })
        );
        assert!(event.on_waiting_dismiss.is_none());
    }

    /// CC `elicitationHandler.ts:119-122`: a request already cancelled when
    /// the handler reaches it is answered with a cancel and never queued.
    #[test]
    fn a_request_cancelled_before_it_is_queued_is_answered_cancel_and_never_queued() {
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let request: RmcpElicitRequestParams = serde_json::from_value(serde_json::json!({
            "mode": "form",
            "message": "Pick one",
            "requestedSchema": {"type": "object", "properties": {}}
        }))
        .expect("form params");
        let before = store.get();
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(queue_elicitation_request(
                "docs".to_string(),
                request,
                "1".to_string(),
                {
                    let signal = crate::tool::AbortController::default();
                    signal.abort();
                    signal
                },
                store.clone(),
            ));
        assert_eq!(result, ElicitationResult::new(ElicitationAction::Cancel));
        assert!(
            std::sync::Arc::ptr_eq(&before, &store.get()),
            "nothing queued"
        );
    }

    use test_support::with_elicitation_hooks;

    fn form_request() -> RmcpElicitRequestParams {
        serde_json::from_value(serde_json::json!({
            "mode": "form",
            "message": "Pick one",
            "requestedSchema": {"type": "object", "properties": {}}
        }))
        .unwrap()
    }

    /// CC `elicitationHandler.ts:91-95`, `:159-165`, over
    /// `executeHooksOutsideREPL` (`utils/hooks.ts:3051-3053`, `:3281-3284`):
    /// the hooks run under the request's `extra.signal`. A cancel while a
    /// hook runs ends the hook, the request is answered with a cancel, and
    /// the result hooks, under the signal already aborted, do not run.
    #[cfg(unix)]
    #[test]
    fn a_request_cancelled_while_its_hook_runs_ends_the_hook() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!(
            "cometix-elicitation-hook-signal-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = |name: &str| dir.join(name).display().to_string();
        // The hook blocks opening a FIFO nobody writes: in the shell itself,
        // so killing the shell leaves nothing behind. Only the cancel can end
        // it within the test harness's time limit.
        let fifo = marker("never-written");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let elicitation = format!(
            "touch '{}'; read line < '{fifo}'; touch '{}'",
            marker("started"),
            marker("finished")
        );
        let result = format!("touch '{}'", marker("result-ran"));
        with_elicitation_hooks(&elicitation, &result, || {
            let store = crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            );
            let signal = crate::tool::AbortController::default();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let answer = runtime.block_on(async {
                let answered = queue_elicitation_request(
                    "docs".to_string(),
                    form_request(),
                    "1".to_string(),
                    signal.clone(),
                    store.clone(),
                );
                let cancel = async {
                    // The hook has started once its marker exists; a request
                    // queued instead means it never ran.
                    while !dir.join("started").exists() {
                        assert!(
                            store.get().elicitation.queue.is_empty(),
                            "the request was queued: its hook never ran"
                        );
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                    signal.abort();
                };
                let (answer, ()) = tokio::join!(answered, cancel);
                answer
            });
            assert_eq!(answer, ElicitationResult::new(ElicitationAction::Cancel));
            assert!(
                !dir.join("finished").exists(),
                "the hook ran to its end instead of being cancelled"
            );
            assert!(
                !dir.join("result-ran").exists(),
                "a result hook ran under the aborted signal"
            );
            assert!(store.get().elicitation.queue.is_empty(), "nothing queued");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CC `executeHooksOutsideREPL`'s command result (`utils/hooks.ts:3318-3357`)
    /// read by `parseElicitationHookOutput` (`:4388-4468`) and
    /// `runElicitationHooks` / `runElicitationResultHooks`
    /// (`elicitationHandler.ts:214-313`): exit code 2 is a decline whatever
    /// stdout says; exit code 1 is read from stderr, so an answer on stdout
    /// is not one; a result hook that accepts without content keeps the
    /// answer's content.
    #[cfg(unix)]
    #[test]
    fn elicitation_hooks_are_read_by_their_exit_code_as_official() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let accept = r#"{"hookSpecificOutput":{"hookEventName":"Elicitation","action":"accept","content":{"a":1}}}"#;
        let result_accept =
            r#"{"hookSpecificOutput":{"hookEventName":"ElicitationResult","action":"accept"}}"#;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let signal = crate::tool::AbortController::default();
        let answered = ElicitationResult {
            action: ElicitationAction::Accept,
            content: Some(serde_json::json!({"email": "user@example.com"})),
        };
        for (elicitation, result, hook_answer, final_answer) in [
            (
                format!("printf '%s' '{accept}'; exit 2"),
                format!("printf '%s' '{result_accept}'; exit 2"),
                Some(ElicitationResult::new(ElicitationAction::Decline)),
                ElicitationResult::new(ElicitationAction::Decline),
            ),
            (
                format!("printf '%s' '{accept}'; exit 1"),
                format!("printf '%s' '{result_accept}'; exit 1"),
                None,
                answered.clone(),
            ),
            (
                format!("printf '%s' '{accept}'"),
                format!("printf '%s' '{result_accept}'"),
                Some(ElicitationResult {
                    action: ElicitationAction::Accept,
                    content: Some(serde_json::json!({"a": 1})),
                }),
                answered.clone(),
            ),
        ] {
            with_elicitation_hooks(&elicitation, &result, || {
                let got = runtime.block_on(async {
                    (
                        run_elicitation_hooks("docs", &form_request(), &signal).await,
                        run_elicitation_result_hooks(
                            "docs",
                            answered.clone(),
                            &signal,
                            Some(ElicitationMode::Form),
                            None,
                        )
                        .await,
                    )
                });
                assert_eq!(
                    got,
                    (hook_answer.clone(), final_answer.clone()),
                    "{elicitation}"
                );
            });
        }
    }

    #[test]
    fn elicitation_notification_messages_match_official_hooks() {
        assert_eq!(
            elicitation_complete_notification_message("docs", "elicit-1"),
            "MCP server \"docs\" confirmed elicitation elicit-1 complete"
        );
        assert_eq!(
            elicitation_response_notification_message("docs", "decline"),
            "Elicitation response for server \"docs\": decline"
        );
    }
}
