//! The SDK control protocol over stdio — Maps to: CC `cli/structuredIO.ts`.
//!
//! CC's owner is the `StructuredIO` class (`structuredIO.ts:135-774`) plus the
//! free functions declared beside it: `serializeDecisionReason` (`:64-91`),
//! `buildRequiresActionDetails` (`:93-117`), `exitWithMessage` (`:776-781`) and
//! `executePermissionRequestHooksForSDK` (`:787-859`). `cli/print.ts`
//! constructs one instance and calls into it; here `crate::cli::print` does the
//! same through [`SdkControlBridge`], which stands in for the class's
//! `pendingRequests` map (`:137`) and — for the control legs only — the single
//! sink its `outbound` queue (`:162`) fronts. The queue itself is not
//! reproduced; [`SdkControlBridge::emit`] states what that does and does not
//! carry over.
//!
//! Ported: `createCanUseTool`'s permission race
//! ([`request_sdk_tool_permission`], CC `:533-659`) with its hook leg
//! ([`execute_permission_request_hooks_for_sdk`], CC `:787-859`), its
//! `can_use_tool` payload ([`can_use_tool_control_request`], CC `:590-602`) and
//! its response handling ([`permission_prompt_response_from_control`], CC
//! `:611-649`); `createHookCallback` ([`create_hook_callback`], CC `:661-689`);
//! `handleElicitation` ([`request_sdk_elicitation`], CC `:694-721`); and the
//! `inputClosed` pair that belongs to the class rather than to the loop —
//! `read()`'s close tail ([`SdkControlBridge::close_input`], CC `:254-260`)
//! and its only reader, `sendRequest`'s guard
//! ([`SdkControlBridge::register_pending`], CC `:480-482`).
//!
//! The stdin loop is split: `crate::cli::print` owns it, because `processLine`
//! blends with `print.ts`-owned message→history conversion (MODULE_MAP row 64).
//! Ported there: `processLine` itself
//! ([`crate::cli::print`]`#parse_stream_json_line`, CC `:333-463`) and the
//! SPLITTING half of `read()` ([`crate::cli::print`]`#next_stream_json_line`,
//! CC `:228-231` + `:248-253` — cut at `indexOf('\n')`, keep everything else
//! including a CRLF's `\r`, process an unterminated tail).
//!
//! What remains unported of `read()` is part of its BUFFERING half, and each
//! piece is now a stated reason rather than a hole:
//! - The `content` accumulator (`:216`/`:245`) needs no port. `read_until(b'\n',
//!   …)` already reassembles a line across arrival boundaries, so no
//!   chunk-boundary split can cut a message in two. What CC's version adds is a
//!   LOSSY per-chunk `Buffer`→string decode, which splices U+FFFD into
//!   undecodable input and lets `jsonParse` decide; this port reports one bad
//!   line and keeps reading. That single divergence is stated where it lives,
//!   at `crate::cli::print`'s `next_stream_json_line`.
//! - The `prependedLines` re-check inside the split loop (`:224-227`) has no
//!   producer here: `prependUserMessage` (`:204-213`) is not ported.
//! - The `cli_stdin_message_parsed` diagnostics emission (`:234-236`) has no
//!   `logForDiagnosticsNoPII` counterpart in this port.
//!
//! The close tail (`:254-260`) IS ported, as [`SdkControlBridge::close_input`]
//! — the reader thread calls it when stdin ends. It used to be missing, and
//! that was a hang rather than a gap: [`request_sdk_tool_permission`] has the
//! stream-closed branch and cites `:254-260`, but nothing produced it, so at
//! EOF the `Sender` parked in `SdkControlBridge::pending` kept its channel open
//! and `recv()` waited forever where CC terminates the request.
//!
//! The race's session-state leg is ported too ([`create_can_use_tool`]): each
//! prompt is announced to `onPermissionPrompt` with
//! [`build_requires_action_details`] (`:584-589`), and its `finally` returns the
//! session to running when [`SdkControlBridge::pending_permission_requests`]
//! (`getPendingPermissionRequests`, `:263-267`) is empty (`:650-656`).
//!
//! NOT ported, and each an explicit seam rather than a decision: the rest of the
//! class shell, `prependUserMessage` (`:204-213`),
//! `setUnexpectedResponseCallback` (`:269-273`), `injectControlResponse`
//! (`:283-309`), the `setOnControlRequestSent`/`setOnControlRequestResolved`
//! bridge callbacks (`:316-331`), `sendMcpMessage` (`:758-773`), and
//! `createSandboxAskCallback` + `SANDBOX_NETWORK_ACCESS_TOOL_NAME`
//! (`:62`/`:731-753`).

use crate::cli::print::{ControlResponseInput, json_line};

/// Applies one `update_environment_variables` stdin message to the process
/// env carrier. Used by the bridge session runner for auth-token refresh
/// (`CLAUDE_CODE_SESSION_ACCESS_TOKEN`), which must be readable by the REPL
/// process itself — `getSessionIngressAuthToken()` re-reads it per
/// `refreshHeaders` — not just by child Bash commands.
///
/// Maps to: CC `cli/structuredIO.ts:348-360` (`processLine`'s
/// `update_environment_variables` arm). The stdin loop lives in
/// `crate::cli::print` (MODULE_MAP row 64); it delegates the application here
/// so the env write stays with the StructuredIO owner.
pub(super) fn apply_environment_update(variables: &indexmap::IndexMap<String, String>) {
    let entries = crate::utils::process_env::ecmascript_object_entries(variables.iter());
    let mut update = crate::utils::process_env::begin_update();
    update.apply(entries.iter().map(|(key, value)| (*key, value.as_str())));
    update.commit();
    // Log keys only; values may carry credentials (CC `:357-359`).
    tracing::debug!(
        "[structuredIO] applied update_environment_variables: {}",
        entries
            .iter()
            .map(|(key, _)| *key)
            .collect::<Vec<_>>()
            .join(", ")
    );
}

pub(super) type PendingControlResponses = std::sync::Arc<
    std::sync::Mutex<
        std::collections::HashMap<String, async_channel::Sender<ControlResponseInput>>,
    >,
>;

#[derive(Clone)]
pub(super) struct SdkControlBridge {
    pub(super) pending: PendingControlResponses,
    /// CC `StructuredIO.inputClosed` (`cli/structuredIO.ts:144`). Exactly two
    /// sites touch it upstream — `read()`'s close tail sets it (`:254`) and
    /// `sendRequest` reads it (`:480`) — and the port has the same two, as
    /// [`SdkControlBridge::close_input`] and
    /// [`SdkControlBridge::register_pending`]:
    ///
    /// ```text
    /// $ ast-grep --lang ts -p 'this.inputClosed' src/
    /// src/cli/structuredIO.ts:254:    this.inputClosed = true
    /// src/cli/structuredIO.ts:480:    if (this.inputClosed) {
    /// ```
    ///
    /// (`cli/print.ts` has an `inputClosed` local of its own at `:1017`; that
    /// is `runHeadlessStreaming` loop state, not this flag.)
    input_closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The one sink every outbound SDK control message leaves through. What
    /// this DOES reproduce of CC `StructuredIO.outbound`
    /// (`cli/structuredIO.ts:160-162`) is the no-exceptions rule INSIDE the
    /// class: every control request is built by `sendRequest`, whose only
    /// write is `this.outbound.enqueue(message)` (`:486`), and its abort
    /// listener enqueues the cancel to the same place (`:491`). So
    /// `request_sdk_tool_permission`, `request_sdk_hook_callback` and
    /// `request_sdk_elicitation` all call `emit`, and none reaches `json_line`
    /// on its own. Tests install a capture here, which is also the only reason
    /// the three legs are observable at all. (CC's own one exception,
    /// `injectControlResponse`'s direct `void this.write(...)` at `:291`, is
    /// on the bridge path this port does not have — already booked in the
    /// module doc's not-ported list.)
    ///
    /// What it does NOT reproduce is the queue. CC buffers into a
    /// `Stream<StdoutMessage>` that `cli/print.ts:864-886` drains in a single
    /// loop, because there a direct `write()` (`:465-467`) emits bytes while
    /// earlier-`enqueue`d stream events still sit undrained — exactly the
    /// hazard `:160-162` names ("Prevents control_request from overtaking
    /// queued stream_events"). `emit` writes through `json_line`
    /// synchronously, so no undrained backlog exists to overtake: write order
    /// is call order.
    ///
    /// That is why the queue is not ported rather than merely missing. The two
    /// writers a queue would have to serialize are this `emit` and
    /// `QueryEngine::output_sink`. The second runs in the
    /// `while let Ok(event) = handle.events.recv().await` loop in
    /// `query_engine::run_query`; the first, for a permission ask, runs in the
    /// query's own `canUseTool` (the engine's dialog leg calls
    /// `request_sdk_tool_permission`). That query is a pull generator
    /// (`query::spawn_query_generator`): a yield returns only once the loop
    /// has written it and advanced, so on the serial tool path the query
    /// reaches a tool's ask only after everything it yielded before is out —
    /// CC's `for await` property, which is what keeps `:160-162`'s
    /// control_request behind the stream events. (The streaming tool path,
    /// switched off, starts an ask from a task of its own and has no such
    /// order; neither does CC's `StreamingToolExecutor`.) A FIFO in front of
    /// `json_line` would add a flush-on-exit hazard and no ordering.
    /// Genuinely unreproduced, and
    /// out of this file: the queue as a shutdown-ordered buffer, and the
    /// `runHeadless` accounting that rides the same drain
    /// (`lastMessage`/`messages`, `cli/print.ts:892-914`).
    emit: std::sync::Arc<dyn Fn(serde_json::Value) + Send + Sync>,
    /// The `can_use_tool` requests in flight, CC `getPendingPermissionRequests`
    /// (`:263-267`): `pendingRequests` filtered to that subtype. Counted by
    /// [`request_sdk_tool_permission`] from registration until it settles.
    permission_requests: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// The tool use each pending `can_use_tool` request asks about, by
    /// request id: what CC reads off the pending request
    /// (`request.request.tool_use_id`) when it settles.
    permission_tool_use_ids:
        std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    /// Maps to: CC `resolvedToolUseIds` (`:155`): the tool uses whose
    /// permission request the host answered or this process aborted, oldest
    /// first, at most [`MAX_RESOLVED_TOOL_USE_IDS`] — a late or duplicate
    /// answer for one of them is not an orphan.
    resolved_tool_use_ids: std::sync::Arc<std::sync::Mutex<indexmap::IndexSet<String>>>,
}

/// Maps to: CC `structuredIO.ts:133` `MAX_RESOLVED_TOOL_USE_IDS`.
const MAX_RESOLVED_TOOL_USE_IDS: usize = 1000;

impl Default for SdkControlBridge {
    fn default() -> Self {
        SdkControlBridge {
            pending: PendingControlResponses::default(),
            input_closed: std::sync::Arc::default(),
            emit: std::sync::Arc::new(json_line),
            permission_requests: std::sync::Arc::default(),
            permission_tool_use_ids: std::sync::Arc::default(),
            resolved_tool_use_ids: std::sync::Arc::default(),
        }
    }
}

impl SdkControlBridge {
    /// A bridge whose outbound messages go to `emit` instead of stdout.
    #[cfg(test)]
    pub(super) fn emitting_for_test(
        emit: impl Fn(serde_json::Value) + Send + Sync + 'static,
    ) -> Self {
        Self {
            emit: std::sync::Arc::new(emit),
            ..Self::default()
        }
    }

    /// Maps to: CC `cli/structuredIO.ts:480-482` + `:512-523` — the head and
    /// the tail of `sendRequest`. CC refuses to send once `read()` has closed
    /// the input, and only PAST that guard does it enqueue the outbound message
    /// (`:486`) and park the request in `pendingRequests` (`:512-523`):
    ///
    /// ```text
    /// if (this.inputClosed) {
    ///   throw new Error('Stream closed')
    /// }
    /// ```
    ///
    /// `false` is that throw. Each leg then produces what CC's caller produces
    /// for it, and — like CC — sends nothing, because the guard sits ahead of
    /// the enqueue.
    ///
    /// Without this the close tail would still leave a hang, just a narrower
    /// one: `run_stream_json` awaits a whole `ask()` turn, so a query can raise
    /// a permission request AFTER the reader thread has hit EOF and gone away,
    /// and that request would park on a map with no remaining producer.
    ///
    /// The flag is read while the map lock is held, and [`Self::close_input`]
    /// sets it while holding the same lock, so a request racing EOF either
    /// registers before the drain (and is freed by it) or observes the flag. It
    /// cannot land in an already-drained map.
    fn register_pending(
        &self,
        request_id: &str,
        sender: async_channel::Sender<ControlResponseInput>,
    ) -> bool {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.input_closed.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        pending.insert(request_id.to_string(), sender);
        true
    }

    /// Maps to: CC `cli/structuredIO.ts:254-260` — the tail of `read()`, which
    /// runs once the stdin stream is exhausted:
    ///
    /// ```text
    /// this.inputClosed = true
    /// for (const request of this.pendingRequests.values()) {
    ///   // Reject all pending requests if the input stream
    ///   request.reject(
    ///     new Error('Tool permission stream closed before response received'),
    ///   )
    /// }
    /// ```
    ///
    /// Dropping the parked `Sender` IS that rejection here: the `recv()` on the
    /// other side stops waiting and returns `Err`, which is the arm every leg
    /// already routes to CC's own catch — the `:254-260` stream-closed deny for
    /// [`request_sdk_tool_permission`], `{}` for [`request_sdk_hook_callback`]
    /// (CC `:682-686`) and `{action:'cancel'}` for [`request_sdk_elicitation`]
    /// (CC `:718-720`). Those three are the only registrants — the query
    ///
    /// ```text
    /// ast-grep --lang rust -p '$B.pending.lock().unwrap_or_else($C).insert($$$ARGS)' src/
    /// ```
    ///
    /// matches exactly three chains, one at the head of each of those
    /// functions, so draining the map frees every parked request.
    ///
    /// Three of CC's five, at that: `ast-grep --lang ts -p 'this.sendRequest'
    /// src/cli/` lists `:590` (`createCanUseTool`), `:671`
    /// (`createHookCallback`), `:704` (`handleElicitation`), `:737`
    /// (`createSandboxAskCallback`) and `:762` (`sendMcpMessage`). The last two
    /// are unported seams (module doc). When either lands it must go through
    /// [`Self::register_pending`] rather than touching `pending` directly, or
    /// it reintroduces exactly the parked-forever case this method exists to
    /// end.
    pub(super) fn close_input(&self) {
        let parked = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            self.input_closed
                .store(true, std::sync::atomic::Ordering::SeqCst);
            // The tool uses of the requests dropped here are not resolved
            // (CC's close rejects them without `trackResolvedToolUseId`); no
            // answer can come any more.
            self.permission_tool_use_ids
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clear();
            std::mem::take(&mut *pending)
        };
        // Every `Sender` goes out of scope here, outside the lock: the channels
        // close and every parked `recv()` errors.
        drop(parked);
    }

    /// Maps to: CC `getPendingPermissionRequests().length` (`:263-267`).
    pub(super) fn pending_permission_requests(&self) -> usize {
        self.permission_requests
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Maps to: CC `trackResolvedToolUseId` (`:176-186`), for the request
    /// `request_id`: a `can_use_tool` request's tool use is recorded as
    /// resolved, the oldest dropped past [`MAX_RESOLVED_TOOL_USE_IDS`].
    /// Called where CC calls it, as the request leaves the pending set: on
    /// the host's answer (`:400`) and on an abort (`:501`).
    pub(super) fn track_resolved_tool_use_id(&self, request_id: &str) {
        let tool_use_id = self
            .permission_tool_use_ids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(request_id);
        let Some(tool_use_id) = tool_use_id else {
            return;
        };
        let mut resolved = self
            .resolved_tool_use_ids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        resolved.insert(tool_use_id);
        if resolved.len() > MAX_RESOLVED_TOOL_USE_IDS {
            resolved.shift_remove_index(0);
        }
    }

    /// Maps to: CC `sendRequest`'s abort listener (`:490-504`), for the
    /// `can_use_tool` request `request_id`: the host is told with a
    /// `control_cancel_request`, so its canUseTool callback is released, and
    /// the request is rejected at once, without waiting for the host. Its
    /// tool use is resolved first (`:497-501`), so a late answer is not an
    /// orphan; dropping the `Sender` is the rejection.
    ///
    /// Does nothing once the request has settled: CC takes the listener off
    /// then (`:524-528`). The reader takes a request out under the same lock
    /// to answer it, so of an answer and an abort the first one in decides, as
    /// on CC's one thread.
    fn cancel_permission_request(&self, request_id: &str) {
        let sender = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(sender) = pending.remove(request_id) else {
                return;
            };
            self.track_resolved_tool_use_id(request_id);
            sender
        };
        (self.emit)(serde_json::json!({
            "type": "control_cancel_request",
            "request_id": request_id,
        }));
        drop(sender);
    }

    /// A `can_use_tool` request for `tool_use_id` waiting on `sender`, as
    /// [`request_sdk_tool_permission`] registers one.
    #[cfg(test)]
    pub(super) fn register_permission_request_for_test(
        &self,
        request_id: &str,
        tool_use_id: &str,
        sender: async_channel::Sender<ControlResponseInput>,
    ) {
        assert!(self.register_pending(request_id, sender));
        self.permission_tool_use_ids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(request_id.to_string(), tool_use_id.to_string());
    }

    /// Whether the tool use's permission request was answered or aborted
    /// (CC `resolvedToolUseIds.has`, `:388`).
    pub(super) fn is_resolved_tool_use_id(&self, tool_use_id: &str) -> bool {
        self.resolved_tool_use_ids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains(tool_use_id)
    }
}

/// One `can_use_tool` request counted in
/// [`SdkControlBridge::pending_permission_requests`] until it settles — CC's
/// `pendingRequests.delete(requestId)` in `sendRequest`'s `finally`
/// (`:524-530`).
pub(super) struct PendingPermissionRequest(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl PendingPermissionRequest {
    fn new(bridge: &SdkControlBridge) -> Self {
        bridge
            .permission_requests
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(bridge.permission_requests.clone())
    }
}

impl Drop for PendingPermissionRequest {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Maps to: CC `onPermissionPrompt` (`structuredIO.ts:533-535`), what
/// `createCanUseTool` tells about each permission prompt it sends.
pub(crate) type OnPermissionPrompt =
    std::sync::Arc<dyn Fn(crate::utils::session_state::RequiresActionDetails) + Send + Sync>;

/// Maps to: CC `buildRequiresActionDetails` (`structuredIO.ts:93-117`): the
/// tool's activity description, else its tool use summary, else its
/// user-facing name. An MCP tool defines neither summary method, so it shows
/// its user-facing name (`services/mcp/client.ts:1972-1975`; the
/// claude-in-chrome and computer-use overrides at `:1977-1986` are not
/// ported); a tool with no port-side implementation shows its own name.
fn build_requires_action_details(
    tool: &crate::types::tools::Tool,
    input: &serde_json::Value,
    tool_use_id: &str,
    request_id: &str,
) -> crate::utils::session_state::RequiresActionDetails {
    let action_description = match tool.mcp_user_facing_name() {
        Some(name) => name,
        None => match crate::services::tools::tool_execution::find_tool_call(&tool.name) {
            Some(implementation) => implementation
                .get_activity_description(input)
                .or_else(|| implementation.get_tool_use_summary(input))
                .unwrap_or_else(|| implementation.user_facing_name(Some(input))),
            None => tool.name.clone(),
        },
    };
    crate::utils::session_state::RequiresActionDetails {
        tool_name: tool.name.clone(),
        action_description,
        tool_use_id: tool_use_id.to_string(),
        request_id: request_id.to_string(),
        input: Some(input.clone()),
    }
}

/// Maps to: CC `structuredIO.createHookCallback(callbackId, timeout)`
/// (structuredIO.ts:661-689) — a HookCallback whose callback sends a
/// `hook_callback` control request and validates the consumer's response
/// against `hook_json_output_schema`; any failure resolves to `{}` (CC's
/// catch logs and returns the empty output).
pub(super) fn create_hook_callback(
    bridge: &SdkControlBridge,
    callback_id: String,
    timeout: Option<u64>,
) -> crate::schemas::hooks::HookCallback {
    let bridge = bridge.clone();
    crate::schemas::hooks::HookCallback {
        timeout,
        internal: false,
        callback: std::sync::Arc::new(move |input, tool_use_id| {
            let bridge = bridge.clone();
            let callback_id = callback_id.clone();
            Box::pin(async move {
                request_sdk_hook_callback(&bridge, &callback_id, input, tool_use_id).await
            })
        }),
    }
}

/// Takes a hook callback's request out of the pending map when its wait
/// ends; see [`request_sdk_hook_callback`].
struct PendingHookCallback<'a> {
    bridge: &'a SdkControlBridge,
    request_id: &'a str,
}

impl Drop for PendingHookCallback<'_> {
    fn drop(&mut self) {
        self.bridge
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(self.request_id);
    }
}

async fn request_sdk_hook_callback(
    bridge: &SdkControlBridge,
    callback_id: &str,
    input: serde_json::Value,
    tool_use_id: Option<String>,
) -> serde_json::Value {
    let request_id = uuid::Uuid::new_v4().to_string();
    let (sender, receiver) = async_channel::bounded(1);
    if !bridge.register_pending(&request_id, sender) {
        // CC `:480-482` — `sendRequest` throws `Stream closed` before it writes
        // anything, and `createHookCallback`'s catch (`:682-686`) logs and
        // returns the empty output.
        return serde_json::json!({});
    }
    // CC `sendRequest`'s `finally` (`:524-530`): the request leaves the
    // pending map however its wait ends — answered, or dropped by the hook's
    // timeout or abort — so a late answer goes to the orphan handler rather
    // than to a receiver no one reads.
    let _pending = PendingHookCallback {
        bridge,
        request_id: &request_id,
    };
    let mut request = serde_json::json!({
        "subtype": "hook_callback",
        "callback_id": callback_id,
        "input": input,
    });
    if let Some(tool_use_id) = tool_use_id {
        request["tool_use_id"] = serde_json::json!(tool_use_id);
    }
    // CC `:669-680` reaches the wire through `sendRequest`, whose only write is
    // `this.outbound.enqueue(message)` (`:486`) — one sink, no exceptions.
    (bridge.emit)(serde_json::json!({
        "type": "control_request",
        "request_id": request_id,
        "request": request,
    }));

    let Ok(response) = receiver.recv().await else {
        return serde_json::json!({});
    };
    if response.subtype != "success" {
        return serde_json::json!({});
    }
    let Some(result) = response.response else {
        return serde_json::json!({});
    };
    match crate::utils::zod::safe_parse(crate::types::hooks::hook_json_output_schema(), &result) {
        Ok(data) => data,
        Err(_) => serde_json::json!({}),
    }
}

/// Maps to: CC `structuredIO.handleElicitation(...)` (structuredIO.ts:694-721)
/// over `sendRequest(…, signal)` (`:469-530`) — sends an `elicitation`
/// control request and awaits the SDK consumer's response, for the tool
/// call's -32042 leg (print.ts:2189-2198) and print's server-request handler
/// (print.ts:1330-1338). A form request carries its `requested_schema` (the
/// -32042 leg only ever has URL params). Any failure (closed channel, an
/// aborted signal, error subtype, an answer that fails the schema) resolves
/// to `{action: 'cancel'}`, matching CC's catch.
pub(super) async fn request_sdk_elicitation(
    bridge: &SdkControlBridge,
    server_name: &str,
    params: crate::services::mcp::elicitation_handler::ElicitationRequestParams,
    signal: &crate::tool::AbortController,
) -> crate::services::mcp::elicitation_handler::ElicitationResult {
    use crate::services::mcp::elicitation_handler::{
        ElicitationAction, ElicitationRequestParams, ElicitationResult,
    };

    let request_id = uuid::Uuid::new_v4().to_string();
    let (sender, receiver) = async_channel::bounded(1);
    if !bridge.register_pending(&request_id, sender) {
        // CC `:480-482` — `sendRequest` throws `Stream closed` before it writes
        // anything, and `handleElicitation`'s catch (`:718-720`) cancels.
        return ElicitationResult::new(ElicitationAction::Cancel);
    }
    if signal.is_aborted() {
        // CC `:483-485` — an aborted signal throws `Request aborted` before
        // the write; the catch cancels.
        bridge
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&request_id);
        return ElicitationResult::new(ElicitationAction::Cancel);
    }
    let mut request = serde_json::json!({
        "subtype": "elicitation",
        "mcp_server_name": server_name,
    });
    match params {
        // CC `:704-712` sends `requested_schema` (the server request path
        // passes `request.params.requestedSchema`, `print.ts:1311-1336`).
        ElicitationRequestParams::Form {
            message,
            requested_schema,
        } => {
            request["message"] = serde_json::json!(message);
            request["mode"] = serde_json::json!("form");
            request["requested_schema"] = requested_schema;
        }
        ElicitationRequestParams::Url {
            message,
            url,
            elicitation_id,
        } => {
            request["message"] = serde_json::json!(message);
            request["mode"] = serde_json::json!("url");
            request["url"] = serde_json::json!(url);
            if let Some(elicitation_id) = elicitation_id {
                request["elicitation_id"] = serde_json::json!(elicitation_id);
            }
        }
    }
    // CC `:704-716` reaches the wire through `sendRequest`, whose only write is
    // `this.outbound.enqueue(message)` (`:486`) — one sink, no exceptions.
    (bridge.emit)(serde_json::json!({
        "type": "control_request",
        "request_id": request_id,
        "request": request,
    }));

    // CC `:490-509`: the abort listener enqueues `control_cancel_request`
    // and rejects at once, without waiting for the host; the catch cancels.
    let (aborted, on_abort) = tokio::sync::oneshot::channel::<()>();
    let aborted = std::sync::Mutex::new(Some(aborted));
    let _abort_listener = signal.add_abort_listener(move |_| {
        if let Some(aborted) = aborted
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            let _ = aborted.send(());
        }
    });
    let response = tokio::select! {
        response = receiver.recv() => response,
        _ = on_abort => {
            (bridge.emit)(serde_json::json!({
                "type": "control_cancel_request",
                "request_id": request_id,
            }));
            bridge
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&request_id);
            return ElicitationResult::new(ElicitationAction::Cancel);
        }
    };
    let Ok(response) = response else {
        return ElicitationResult::new(ElicitationAction::Cancel);
    };
    if response.subtype != "success" {
        return ElicitationResult::new(ElicitationAction::Cancel);
    }
    let Some(result) = response.response else {
        return ElicitationResult::new(ElicitationAction::Cancel);
    };
    // CC resolves with `schema.parse(result)` (`:416-420`) of
    // SDKControlElicitationResponseSchema: an action that is not one of the
    // three, or a content that is not an object, throws, and the catch
    // cancels.
    let Ok(data) = crate::utils::zod::safe_parse(
        crate::entrypoints::sdk::control_schemas::sdk_control_elicitation_response_schema(),
        &result,
    ) else {
        return ElicitationResult::new(ElicitationAction::Cancel);
    };
    ElicitationResult {
        action: ElicitationAction::from(data["action"].as_str().unwrap_or_default()),
        content: data.get("content").cloned(),
    }
}

/// Maps to: CC `cli/structuredIO.ts:590-602` — the exact `can_use_tool`
/// control-request payload:
///
/// ```text
/// { subtype: 'can_use_tool', tool_name, input,
///   permission_suggestions: mainPermissionResult.suggestions,
///   blocked_path: mainPermissionResult.blockedPath,
///   decision_reason: serializeDecisionReason(mainPermissionResult.decisionReason),
///   tool_use_id: toolUseID, agent_id: toolUseContext.agentId }
/// ```
///
/// Eight keys and no more. It has never carried a `title` (removed in #123 with
/// the fabricated `PermissionRequest.title`) nor a `description` (removed in
/// #132: `tool.description(...)` is a DIALOG string and the SDK host renders its
/// own prompt).
///
/// `undefined` values are dropped by `JSON.stringify`, so the four optional keys
/// are omitted rather than sent as `null`. One flattening remains: CC can send
/// `permission_suggestions: []` when a tool returned an empty array, while this
/// port's `PermissionRequest.suggestions` cannot distinguish `[]` from absent
/// and omits both.
fn can_use_tool_control_request(
    request: &crate::types::permissions::PermissionRequest,
    agent_id: Option<&str>,
) -> serde_json::Value {
    let mut payload = serde_json::json!({
        "subtype": "can_use_tool",
        "tool_name": request.tool_name,
        "input": request.input,
        "tool_use_id": request.tool_use_id,
    });
    if !request.suggestions.is_empty() {
        payload["permission_suggestions"] = serde_json::Value::Array(
            crate::utils::permissions::permission_update_schema::permission_updates_to_official_json(
                &request.suggestions,
            ),
        );
    }
    if let Some(blocked_path) = request.blocked_path.as_deref() {
        payload["blocked_path"] = serde_json::Value::String(blocked_path.to_string());
    }
    if let Some(decision_reason) = serialize_decision_reason(request.decision_reason.as_ref()) {
        payload["decision_reason"] = serde_json::Value::String(decision_reason);
    }
    if let Some(agent_id) = agent_id {
        payload["agent_id"] = serde_json::Value::String(agent_id.to_string());
    }
    payload
}

/// Maps to: CC `cli/structuredIO.ts:64-91#serializeDecisionReason` — the
/// projection that turns a `PermissionDecisionReason` into the flat
/// `decision_reason` string the `can_use_tool` control request carries.
///
/// It is deliberately lossy, and the losses are the contract: `rule`, `mode`,
/// `subcommandResults` and `permissionPromptTool` return `undefined` (they carry
/// no prose), while `hook` / `asyncAgent` / `sandboxOverride` / `workingDir` /
/// `safetyCheck` / `other` return their own `reason`. `hook.reason` is optional
/// upstream (`types/permissions.ts:293`), so it can still be `undefined`.
///
/// The `classifier` arm sits ahead of the switch behind
/// `feature('BASH_CLASSIFIER') || feature('TRANSCRIPT_CLASSIFIER')`; with both
/// off the switch has no `classifier` case, so control falls off the end and the
/// function returns `undefined`. The port keeps the guard rather than its
/// outcome (`source-of-truth.md` § build-time constants).
fn serialize_decision_reason(
    reason: Option<&crate::utils::permissions::permission_result::PermissionDecisionReason>,
) -> Option<String> {
    use crate::utils::permissions::permission_result::{
        PermissionDecisionReason, SandboxOverrideReason,
    };

    let reason = reason?;
    if matches!(reason, PermissionDecisionReason::Classifier { .. })
        && (crate::utils::feature_flags::feature_enabled(
            crate::utils::feature_flags::FeatureFlag::BashClassifier,
        ) || crate::utils::feature_flags::feature_enabled(
            crate::utils::feature_flags::FeatureFlag::TranscriptClassifier,
        ))
    {
        if let PermissionDecisionReason::Classifier { reason, .. } = reason {
            return Some(reason.clone());
        }
    }
    match reason {
        PermissionDecisionReason::Rule { .. }
        | PermissionDecisionReason::Mode { .. }
        | PermissionDecisionReason::SubcommandResults { .. }
        | PermissionDecisionReason::PermissionPromptTool { .. }
        // No `classifier` case in CC's switch: an unguarded classifier reason
        // reaches the end of the function and yields `undefined`.
        | PermissionDecisionReason::Classifier { .. } => None,
        PermissionDecisionReason::Hook { reason, .. } => reason.clone(),
        PermissionDecisionReason::AsyncAgent { reason }
        | PermissionDecisionReason::WorkingDir { reason }
        | PermissionDecisionReason::SafetyCheck { reason, .. }
        | PermissionDecisionReason::Other { reason } => Some(reason.clone()),
        PermissionDecisionReason::SandboxOverride { reason } => Some(
            match reason {
                SandboxOverrideReason::ExcludedCommand => "excludedCommand",
                SandboxOverrideReason::DangerouslyDisableSandbox => "dangerouslyDisableSandbox",
            }
            .to_string(),
        ),
    }
}

/// Maps to: CC `cli/structuredIO.ts:533-657` `StructuredIO.createCanUseTool` —
/// print's `canUseTool` with `--permission-prompt-tool stdio`
/// (`print.ts:4273-4275`).
///
/// `forceDecision ?? hasPermissionsToUseTool` decides, and allow and deny pass
/// through (`:545-559`); an `ask` goes to the SDK as a `can_use_tool` control
/// request under the asker's own `agent_id` and abort signal (`:570-601`),
/// raced against the PermissionRequest hooks
/// ([`request_sdk_tool_permission`]). A subagent runs on its parent's
/// `canUseTool` (`runAgent.ts:753`), so its ask reaches the SDK the same way.
///
/// Each prompt is announced to `on_permission_prompt` before it is sent
/// (`:584-589`), and once it settles with no other prompt pending the
/// session is running again (`:650-656`).
pub(crate) fn create_can_use_tool(
    bridge: SdkControlBridge,
    on_permission_prompt: Option<OnPermissionPrompt>,
) -> crate::tool::CanUseToolCallback {
    crate::tool::CanUseToolCallback::new_async_fallible(
        move |tool, input, context, assistant_message, tool_use_id, force_decision| {
            let bridge = bridge.clone();
            let on_permission_prompt = on_permission_prompt.clone();
            Box::pin(async move {
                let result = crate::hooks::use_can_use_tool::has_permissions_or_forced(
                    tool,
                    input,
                    context,
                    assistant_message,
                    tool_use_id,
                    force_decision,
                )
                .await;
                let crate::hooks::use_can_use_tool::CanUseToolResult::Ask(request) = result else {
                    return result.into_decision();
                };
                // CC `:584-589`.
                let request_id = uuid::Uuid::new_v4().to_string();
                if let Some(on_permission_prompt) = &on_permission_prompt {
                    on_permission_prompt(build_requires_action_details(
                        tool,
                        input,
                        tool_use_id,
                        &request_id,
                    ));
                }
                // CC `:650-656`, the `finally`: with no other prompt pending,
                // the session runs again — never after a hook's decision,
                // whose request is still counted when it runs. A guard, so it
                // runs when the asker drops this future too, as an abort in
                // CC always reaches it: the request's own future, holding
                // its count, is dropped first.
                struct Finally<'a>(&'a SdkControlBridge);
                impl Drop for Finally<'_> {
                    fn drop(&mut self) {
                        if self.0.pending_permission_requests() == 0 {
                            crate::utils::session_state::notify_session_state_changed(
                                crate::utils::session_state::SessionState::Running,
                                None,
                            );
                        }
                    }
                }
                let finally = Finally(&bridge);
                let SdkToolPermission {
                    mut response,
                    still_pending,
                } = request_sdk_tool_permission(
                    &bridge,
                    &request,
                    request_id,
                    &context.abort_controller,
                    Some(&context),
                    &context.app_store,
                )
                .await;
                drop(finally);
                drop(still_pending);
                // The SDK's allow carries no `userModified`
                // (`PermissionPromptToolResultSchema.ts:43-60`), and a hook
                // allow raced against it pins `false` (`:834-838`):
                // `toolExecution.ts:1212` reads `?? false`.
                response.user_modified = Some(response.user_modified.unwrap_or(false));
                Ok(crate::hooks::use_can_use_tool::decision_for_dialog_answer(
                    response, &request, input, context,
                ))
            })
        },
    )
}

/// Maps to: CC `cli/structuredIO.ts:533-659` — the `can_use_tool` control
/// request raced against the PermissionRequest hooks, and the
/// `PermissionToolOutput` response it awaits.
///
/// `tool_use_context` is CC's: the PermissionRequest hooks read its `agentId`
/// (`Tool.ts:245`, "Only set for subagents"), and prompt hooks query with it.
///
/// Race shape (CC `:561-638`): the SDK prompt is sent immediately and the
/// hook evaluation starts in parallel. The hook leg always resolves — CC's
/// "The hook promise always resolves (never rejects), returning undefined if
/// no hook made a decision" (`:608-610`); hook command failures surface as
/// decision-less results inside `executePermissionRequestHooks`, never as a
/// race rejection. Hook wins WITH a decision → the pending SDK request is
/// aborted (`sdkPromise.catch(() => {}); hookAbortController.abort()`,
/// `:613-619`), which enqueues the outbound `control_cancel_request` and
/// rejects the local promise (`:490-504`). Hook wins WITHOUT a decision →
/// keep awaiting the SDK prompt (`:620-628`). SDK wins → its result is used
/// while the hooks keep running in the background, result ignored (`:631-638`).
pub(super) async fn request_sdk_tool_permission(
    bridge: &SdkControlBridge,
    request: &crate::types::permissions::PermissionRequest,
    request_id: String,
    abort: &crate::tool::AbortController,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
    app_store: &crate::tool::AppStoreRef,
) -> SdkToolPermission {
    let mut still_pending = None;
    let response = sdk_tool_permission_response(
        bridge,
        request,
        request_id,
        abort,
        tool_use_context,
        app_store,
        &mut still_pending,
    )
    .await;
    SdkToolPermission {
        response,
        still_pending,
    }
}

/// What [`request_sdk_tool_permission`] settles with.
pub(super) struct SdkToolPermission {
    pub(super) response: crate::types::permissions::PermissionPromptResponse,
    /// The request, still counted as pending, when a hook decided: CC's
    /// abort rejects it (`:490-504`) and `sendRequest`'s `finally` deletes it
    /// a microtask later (`:524-530`), after `createCanUseTool`'s `finally`
    /// has counted it (`:650-656`). The caller drops it after its count.
    pub(super) still_pending: Option<PendingPermissionRequest>,
}

async fn sdk_tool_permission_response(
    bridge: &SdkControlBridge,
    request: &crate::types::permissions::PermissionRequest,
    request_id: String,
    abort: &crate::tool::AbortController,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
    app_store: &crate::tool::AppStoreRef,
    still_pending: &mut Option<PendingPermissionRequest>,
) -> crate::types::permissions::PermissionPromptResponse {
    let agent_id = tool_use_context.and_then(|context| context.agent_id.as_deref());
    let (sender, receiver) = async_channel::bounded(1);
    if !bridge.register_pending(&request_id, sender) {
        // CC `:480-482` — `sendRequest` throws `new Error('Stream closed')`
        // BEFORE `outbound.enqueue` (`:486`) and before the pending entry
        // exists (`:512`), so a request raised after stdin EOF sends nothing
        // and resolves at once; `createCanUseTool`'s catch (`:639-649`) turns
        // the throw into the synthetic deny.
        //
        // One outcome-identical divergence: CC starts `hookPromise` BEFORE
        // `sendRequest` (`:577-590`), so a closed stream still leaves the hook
        // running in the background and its side effects (a persisted "always
        // allow") still land. This port emits before it spawns the hook, so
        // the guard sits ahead of the spawn and no hook runs. The DECISION is
        // the same either way: a `sendRequest` that throws settles CC's race
        // many ticks before any hook can, so the hook's decision is discarded
        // upstream too.
        return normalized_sdk_permission_response(
            sdk_permission_request_failed(request, "Error: Stream closed"),
            request,
            abort,
            app_store,
        );
    }
    // Pending from here until this request settles, however it does.
    let mut counted = Some(PendingPermissionRequest::new(bridge));
    // What `trackResolvedToolUseId` reads off the request when it settles.
    bridge
        .permission_tool_use_ids
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(request_id.clone(), request.tool_use_id.clone());
    (bridge.emit)(serde_json::json!({
        "type": "control_request",
        "request_id": request_id,
        "request": can_use_tool_control_request(request, agent_id),
    }));

    // CC `:573`, `:505-509`: the asker's abort cancels the request there and
    // then, so an answer that comes after the abort settles nothing.
    let _abort_listener = abort.add_abort_listener({
        let bridge = bridge.clone();
        let request_id = request_id.clone();
        move |_: &str| bridge.cancel_permission_request(&request_id)
    });
    // An abort that came before that did not run the listener, and an answer
    // may have followed it already: the request ends here, whatever the host
    // says. CC registers the same way and leaves a signal aborted beforehand
    // to the host's answer, but nothing can abort between its sending and
    // listening. No hook starts: an aborted signal runs none
    // (`hooks.ts:2015-2017`).
    if abort.is_aborted() {
        bridge.cancel_permission_request(&request_id);
        return normalized_sdk_permission_response(
            sdk_permission_request_failed(request, "AbortError"),
            request,
            abort,
            app_store,
        );
    }

    // CC `:576-583` — start the hook evaluation in the background. Spawned
    // (not merely selected) so an SDK win leaves it running to completion
    // exactly like CC's un-awaited promise: the losing hook's side effects
    // (persisted "always allow" updates) still land, its decision is ignored.
    let hook_future = {
        let request = request.clone();
        let abort = abort.clone();
        let app_store = app_store.clone();
        // CC hands `executePermissionRequestHooksForSDK` the `toolUseContext`
        // (`:580`). The hooks outlive this request and read no conversation,
        // so their copy carries none.
        let tool_use_context = tool_use_context.map(|context| {
            let mut context = context.clone();
            context.messages = Vec::new();
            context
        });
        let hooks = async move {
            execute_permission_request_hooks_for_sdk(
                &request,
                &abort,
                tool_use_context.as_ref(),
                &app_store,
            )
            .await
        };
        // The caller may be a query actor on its own per-query runtime, which
        // cancels whatever it still holds when the query ends; the hook must
        // outlive this request, so it goes on the process runtime with the
        // asker's async context (PORTING A3/A5).
        match crate::utils::process_runtime::runtime_handle_for_detached_work() {
            Some(handle) => handle
                .spawn(crate::utils::process_runtime::AsyncContextSnapshot::capture().scope(hooks)),
            None => tokio::spawn(hooks),
        }
    };
    let mut hook_task = Some(hook_future);

    // An asker that stops waiting drops this future: CC's abort listener
    // (`:490-504`) is how that ends there, so the request is cancelled the
    // same way rather than left open on the host. A request that has settled
    // is no longer pending, and nothing is sent for it.
    struct CancelOnDrop<'a> {
        bridge: &'a SdkControlBridge,
        request_id: &'a str,
        armed: bool,
    }
    impl Drop for CancelOnDrop<'_> {
        fn drop(&mut self) {
            if self.armed {
                self.bridge.cancel_permission_request(self.request_id);
            }
        }
    }
    let mut cancel_on_drop = CancelOnDrop {
        bridge,
        request_id: &request_id,
        armed: true,
    };

    let response = loop {
        tokio::select! {
            // CC `Promise.race([hookPromise, sdkPromise])` lists the hook
            // first; `biased` keeps that ordering when both are ready.
            biased;
            hook = async { hook_task.as_mut().expect("guarded by if").await }, if hook_task.is_some() => {
                // An answer, an abort or the end of the input that came before
                // the hooks' outcome is read here has settled the request, and
                // the race with it (`:611`): the outcome is dropped, and
                // `recv()` below ends the wait.
                if abort.is_aborted()
                    || !bridge
                        .pending
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .contains_key(&request_id)
                {
                    hook_task = None;
                    continue;
                }
                // A JoinError (panicked hook task) maps to CC's always-resolves
                // contract: no decision, keep awaiting the SDK prompt.
                match hook.unwrap_or(SdkPermissionHooks::PassedThrough) {
                    SdkPermissionHooks::Decided(decision) => {
                        // CC `:613-619` — hook decided: suppress and abort the
                        // pending SDK request, return the hook decision.
                        bridge.cancel_permission_request(&request_id);
                        *still_pending = counted.take();
                        return decision;
                    }
                    SdkPermissionHooks::PassedThrough => {
                        // CC `:620-628` — hook passed through: wait for the
                        // SDK prompt response.
                        hook_task = None;
                    }
                    SdkPermissionHooks::Rejected(deny) => {
                        // CC `:638-648` — the catch answers; nothing aborts
                        // the SDK request. It stays open on the host and in
                        // `pendingRequests` until the host's answer or the
                        // stream's close settles it (`sendRequest`'s
                        // `finally`, `:524-530`), so the `finally` at
                        // `:650-656` still counts it.
                        cancel_on_drop.armed = false;
                        let counted = counted.take();
                        let receiver = receiver.clone();
                        let settled = async move {
                            let _ = receiver.recv().await;
                            drop(counted);
                        };
                        match crate::utils::process_runtime::runtime_handle_for_detached_work() {
                            Some(handle) => drop(handle.spawn(settled)),
                            None => drop(tokio::spawn(settled)),
                        }
                        return deny;
                    }
                }
            }
            response = receiver.recv() => break response.ok(),
        }
    };
    let Some(response) = response else {
        // The request was rejected: its `Sender` is gone with no answer sent.
        // `createCanUseTool`'s catch (`:639-649`) stringifies the error into a
        // deny. Two things reject:
        //
        // - the asker's abort, with `AbortError` (`:490-504`; it stringifies
        //   as "AbortError", `utils/errors.ts:12-17`), which resolves the tool
        //   use first ([`SdkControlBridge::cancel_permission_request`]);
        // - the end of the input (`:254-260`), which resolves none. The
        //   `sdk-stdin-reader` thread calls [`SdkControlBridge::close_input`]
        //   when stdin ends.
        let error = if abort.is_aborted() && bridge.is_resolved_tool_use_id(&request.tool_use_id) {
            "AbortError"
        } else {
            "Error: Tool permission stream closed before response received"
        };
        return normalized_sdk_permission_response(
            sdk_permission_request_failed(request, error),
            request,
            abort,
            app_store,
        );
    };
    permission_prompt_response_from_control(response, request, abort, app_store)
}

/// Maps to: CC `cli/structuredIO.ts:783-859#executePermissionRequestHooksForSDK`
/// — execute PermissionRequest hooks and return a decision if one is made;
/// [`SdkPermissionHooks::PassedThrough`] when no hook decided (or no hooks are
/// registered), [`SdkPermissionHooks::Rejected`] where CC's promise rejects.
///
/// The first allow/deny `permissionRequestResult` wins (`:808-813` — the
/// decision object, NOT the flattened permissionBehavior). An allow applies
/// `updatedPermissions` with `persistPermissionUpdates` FIRST and the
/// `setAppState` projection after (`:819-831`), the #159 fail-closed order;
/// a persist failure takes the whole decision to `createCanUseTool`'s catch
/// (`:639-649`), i.e. the synthetic `Tool permission request failed: …` deny.
/// The allow decision carries `finalInput = decision.updatedInput || input`
/// (`:816`) and `decisionReason {type:'hook', hookName:'PermissionRequest'}`
/// (`:838-841`); the deny carries
/// `decision.message || 'Permission denied by PermissionRequest hook'`
/// (`:843-853`, JS `||`: an empty message takes the fallback).
///
/// Hook SET (`:798-806` → `hooks.ts:4182-4191#executeHooks` →
/// `:2003-2010#getMatchingHooks` → `:1491-1565#getHooksConfig`): CC assembles
/// FOUR sources, in this order — the settings snapshot
/// (`getHooksConfigFromSnapshot()?.[hookEvent]`), the registered SDK/plugin
/// hooks (`getRegisteredHooks()`, plugin entries filtered out under
/// `shouldAllowManagedHooksOnly()`), then, unless managed-only, the current
/// session's `appState.sessionHooks` and its function hooks. The session id is
/// `toolUseContext?.agentId ?? getSessionId()` (`:2003`), so a subagent's own
/// registrations are what it reads.
///
/// `load_hooks_config()` covers only the first two ("Session-derived hooks
/// remain scoped and merged by their callers", its own doc comment), so this
/// race merged nothing an agent registered at runtime through
/// `registerFrontmatterHooks` (CC `runAgent.ts:568`, ported as
/// `run_agent.rs#register_agent_frontmatter_hooks_for_run`) — the same gap
/// `tool_execution.rs#load_tool_hooks_config_and_env`,
/// `run_agent.rs#subagent_hook_config_and_env` and
/// `process_user_input/mod.rs` already close with the shared
/// `session_hooks::merge_session_hooks_into_config`, including its
/// `allow_managed_hooks_only` gate (CC `:1515` + `:1541`). The merge brings
/// the session function hooks too; PermissionRequest passes no `messages`, so
/// one would report `Messages not provided for function hook`
/// (`hooks.ts:2165-2179`), as in CC.
async fn execute_permission_request_hooks_for_sdk(
    request: &crate::types::permissions::PermissionRequest,
    abort: &crate::tool::AbortController,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
    app_store: &crate::tool::AppStoreRef,
) -> SdkPermissionHooks {
    use crate::types::permissions::{
        PermissionDecisionReason, PermissionPromptChoice, PermissionPromptResponse,
    };
    use SdkPermissionHooks::{Decided, PassedThrough, Rejected};

    // `executeHooks` reads `toolUseContext?.agentId ?? getSessionId()`
    // (`hooks.ts:2003`).
    let agent_id = tool_use_context.and_then(|context| context.agent_id.as_deref());

    let loaded = crate::services::hooks::load_hooks_config();
    let mut config = loaded.config;
    if !loaded.allow_managed_hooks_only {
        let session_id = agent_id
            .map(str::to_string)
            .unwrap_or_else(crate::bootstrap::state::get_session_id);
        crate::utils::hooks::session_hooks::merge_session_hooks_into_config(
            &mut config,
            &session_id,
        );
    }
    // CC has no early return here; `getMatchingHooks` simply yields nothing and
    // the generator completes. The port keeps the cheap guard, but it has to be
    // read off the MERGED set or a session-only hook is skipped before it runs.
    let has_hooks = config
        .get("PermissionRequest")
        .is_some_and(|entries| !entries.is_empty());
    if !has_hooks {
        return PassedThrough;
    }
    // The QueryEngine hands the resolver its own context's `agent_id` and no
    // `agent_type` (`query_engine.rs`), so the base carries the main
    // thread's type; a subagent's request is not told apart here.
    let results = crate::services::hooks::permission_request::execute_permission_request_hooks(
        &config,
        request,
        agent_id,
        None,
        Vec::new(),
        Some(abort),
        tool_use_context,
    )
    .await;
    for result in &results {
        let Some(decision) = result.permission_request_result.as_ref() else {
            continue;
        };
        match decision {
            crate::types::hooks::PermissionRequestResult::Allow {
                updated_input,
                updated_permissions,
            } => {
                // CC `:816` — `decision.updatedInput || input`.
                let final_input = updated_input
                    .clone()
                    .unwrap_or_else(|| request.input.clone());
                // CC `:818-831` — persist FIRST, project after (#159
                // fail-closed: never project what failed to persist).
                if !updated_permissions.is_empty() {
                    match crate::utils::permissions::permission_update::persist_permission_updates(
                        updated_permissions,
                    ) {
                        Ok(()) => app_store.set_app_state(|state| {
                            state.tool_permission_context = std::sync::Arc::new(
                                crate::utils::permissions::permission_update::apply_permission_updates(
                                    &state.tool_permission_context,
                                    updated_permissions,
                                ),
                            );
                        }),
                        Err(error) => {
                            // CC: `persistPermissionUpdates` throwing rejects
                            // the hook promise, and `createCanUseTool`'s catch
                            // (`:639-649`) feeds the synthetic deny through
                            // the canonical normalizer.
                            return Rejected(normalized_sdk_permission_response(
                                sdk_permission_request_failed(
                                    request,
                                    &format!("Error: {error}"),
                                ),
                                request,
                                abort,
                                app_store,
                            ));
                        }
                    }
                }
                return Decided(
                    PermissionPromptResponse::allow_once_with_input(final_input)
                        // CC's decision has no updatedPermissions field
                        // (`:834-842`). The response carries them as a record
                        // of what this producer applied above; the query that
                        // receives it only re-reads the store.
                        .with_permission_updates(updated_permissions.clone())
                        .with_decision_reason(Some(PermissionDecisionReason::Hook {
                            hook_name: "PermissionRequest".to_string(),
                            hook_source: None,
                            reason: None,
                        })),
                );
            }
            crate::types::hooks::PermissionRequestResult::Deny { message, .. } => {
                return Decided(
                    PermissionPromptResponse::new(PermissionPromptChoice::Deny)
                        .with_decision_message(
                            message
                                .clone()
                                .filter(|message| !message.is_empty())
                                .unwrap_or_else(|| {
                                    "Permission denied by PermissionRequest hook".to_string()
                                }),
                        )
                        .with_decision_reason(Some(PermissionDecisionReason::Hook {
                            hook_name: "PermissionRequest".to_string(),
                            hook_source: None,
                            reason: None,
                        })),
                );
            }
        }
    }
    // CC `:798-806` has no catch: a batch that throws before any decision
    // rejects the hook promise, which `createCanUseTool`'s catch (`:638-648`)
    // turns into the synthetic deny, logging nothing. (When the host answers
    // first, `Promise.race` absorbs the rejection; here the race has already
    // taken the answer.)
    if let Some(thrown) = results.thrown.as_ref() {
        return Rejected(normalized_sdk_permission_response(
            sdk_permission_request_failed(request, &format!("Error: {thrown}")),
            request,
            abort,
            app_store,
        ));
    }
    PassedThrough
}

/// How CC's `hookPromise` (`structuredIO.ts:576-583`) settles.
enum SdkPermissionHooks {
    /// Resolved with a decision: the race aborts the SDK request (`:613-619`).
    Decided(crate::types::permissions::PermissionPromptResponse),
    /// Resolved with `undefined`: the race waits for the host (`:620-628`).
    PassedThrough,
    /// Rejected: the race rejects with it, and `createCanUseTool`'s catch
    /// (`:638-648`) answers with the synthetic deny carried here. Nothing
    /// aborts the SDK request.
    Rejected(crate::types::permissions::PermissionPromptResponse),
}

/// Maps to: CC `cli/structuredIO.ts:611-649` — every control_response outcome
/// funnels through the canonical `PermissionPromptToolResultSchema` pair.
///
/// A success payload is parsed by `outputSchema` and normalized by
/// `permissionPromptToolResultToPermissionDecision`. Every failure — error
/// subtype (`:411-413` `request.reject(new Error(...))`), missing payload, or
/// schema mismatch (`:417-421` `request.schema.parse` throwing) — lands in
/// `createCanUseTool`'s catch (`:639-649`), which feeds a synthetic
/// `{behavior:'deny', message:`Tool permission request failed: ${error}`}`
/// through the SAME normalizer.
fn permission_prompt_response_from_control(
    response: ControlResponseInput,
    request: &crate::types::permissions::PermissionRequest,
    abort: &crate::tool::AbortController,
    app_store: &crate::tool::AppStoreRef,
) -> crate::types::permissions::PermissionPromptResponse {
    let output = match control_permission_tool_output(response) {
        Ok(output) => output,
        Err(detail) => sdk_permission_request_failed(request, &detail),
    };
    normalized_sdk_permission_response(output, request, abort, app_store)
}

/// The parse phase of CC `structuredIO.ts`' control_response handling.
/// `Err` is a rejection reason as `createCanUseTool`'s catch would stringify
/// it (`${error}`); the caller wraps it in the catch's synthetic deny.
fn control_permission_tool_output(
    response: ControlResponseInput,
) -> Result<
    crate::utils::permissions::permission_prompt_tool_result_schema::PermissionPromptToolOutput,
    String,
> {
    if response.subtype != "success" {
        // CC `:411-413`: `request.reject(new Error(message.response.error))`.
        return Err(format!(
            "Error: {}",
            response
                .error
                .unwrap_or_else(|| "SDK permission request failed".to_string())
        ));
    }
    let Some(result) = response.response else {
        // CC: `request.schema.parse(undefined)` throws.
        return Err("Error: SDK permission response had no result".to_string());
    };
    // CC: `permissionToolOutputSchema()` — a mismatch throws a ZodError. The
    // Rust parser has no issue list to stringify; the prefix contract
    // (`Tool permission request failed: `) is what the model-facing text keys on.
    crate::utils::permissions::permission_prompt_tool_result_schema::permission_prompt_tool_output_from_official_json(&result)
        .ok_or_else(|| {
            "Error: SDK permission response did not match the permission tool output schema"
                .to_string()
        })
}

/// CC `cli/structuredIO.ts:639-649` — the catch's synthetic deny, fed through
/// the canonical normalizer like any SDK deny.
fn sdk_permission_request_failed(
    request: &crate::types::permissions::PermissionRequest,
    detail: &str,
) -> crate::utils::permissions::permission_prompt_tool_result_schema::PermissionPromptToolOutput {
    crate::utils::permissions::permission_prompt_tool_result_schema::PermissionPromptToolOutput::Deny {
        message: format!("Tool permission request failed: {detail}"),
        interrupt: false,
        tool_use_id: Some(request.tool_use_id.clone()),
        decision_classification: None,
    }
}

/// The normalize phase: CC `permissionPromptToolResultToPermissionDecision`
/// plus its side effects, projected onto the resolver's transport type.
///
/// Persist-vs-state ordering (#170): TWO CC sites govern TWO different Rust
/// paths, deliberately NOT unified —
/// - THIS path (SDK `can_use_tool` normalizer) follows
///   `PermissionPromptToolResultSchema.ts:95-106`: `setAppState` projects the
///   allow's `updatedPermissions` into the live AppState FIRST (`:98-104`),
///   `persistPermissionUpdates` runs AFTER (`:105`); a persist throw lands in
///   `createCanUseTool`'s catch (`cli/structuredIO.ts:639-649`), which turns
///   the WHOLE decision into a synthetic deny while the state projection
///   stands.
/// - The headless PermissionRequest-hook path
///   (`utils/permissions/permissions.rs#resolve_headless_ask_owned`) follows
///   `utils/permissions/permissions.ts:425-433` — `persistPermissionUpdates`
///   FIRST (`:426`), `setAppState` after (`:427-433`); its SDK-side sibling
///   `cli/structuredIO.ts:819-831` has the same order. That is the #159
///   fail-closed rule: project only after a successful persist.
fn normalized_sdk_permission_response(
    output: crate::utils::permissions::permission_prompt_tool_result_schema::PermissionPromptToolOutput,
    request: &crate::types::permissions::PermissionRequest,
    abort: &crate::tool::AbortController,
    app_store: &crate::tool::AppStoreRef,
) -> crate::types::permissions::PermissionPromptResponse {
    use crate::types::permissions::{
        PermissionDecision, PermissionPromptChoice, PermissionPromptResponse,
    };

    // The normalizer only reads `tool.name` (`PermissionPromptToolResultSchema.ts:93`).
    // CC's closure holds the real Tool object; this resolver boundary only has
    // the wire name, so a name-only Tool is behaviorally identical here.
    let tool = crate::types::tools::Tool {
        name: request.tool_name.clone(),
        ..Default::default()
    };
    let normalization = crate::utils::permissions::permission_prompt_tool_result_schema::
        permission_prompt_tool_result_to_permission_decision(output, &tool, &request.input);
    // CC `:117-122` — a deny with `interrupt` aborts the tool-use controller.
    if normalization.abort_requested {
        abort.abort();
    }
    // CC `:96-106` — an allow's `updatedPermissions` is projected into the
    // live AppState FIRST (`:98-104` `toolUseContext.setAppState`), then
    // persisted (`:105`). This is the only place they are applied: the query
    // that receives the response re-reads the store.
    if !normalization.updated_permissions.is_empty() {
        app_store.set_app_state(|state| {
            state.tool_permission_context = std::sync::Arc::new(
                crate::utils::permissions::permission_update::apply_permission_updates(
                    &state.tool_permission_context,
                    &normalization.updated_permissions,
                ),
            );
        });
        if let Err(error) = crate::utils::permissions::permission_update::persist_permission_updates(
            &normalization.updated_permissions,
        ) {
            // CC `persistPermissionUpdates` throwing takes the whole allow to
            // `createCanUseTool`'s catch (`cli/structuredIO.ts:639-649`),
            // which feeds a synthetic `Tool permission request failed: …`
            // deny back through this same normalizer. The state projection
            // above is NOT rolled back — CC's `setAppState` already ran.
            return normalized_sdk_permission_response(
                sdk_permission_request_failed(request, &format!("Error: {error}")),
                request,
                abort,
                app_store,
            );
        }
    }
    match normalization.decision {
        PermissionDecision::Allow {
            updated_input,
            decision_reason,
            tool_use_id,
            ..
        } => PermissionPromptResponse::allow_once_with_input(
            updated_input.unwrap_or_else(|| request.input.clone()),
        )
        .with_permission_updates(normalization.updated_permissions)
        .with_decision_reason(decision_reason)
        .with_tool_use_id(tool_use_id),
        PermissionDecision::Deny {
            message,
            decision_reason,
            tool_use_id,
        } => {
            // CC returns the deny's raw `message` as the decision that resolves
            // `canUseTool` (`toolExecution.ts:1023`) — a SYSTEM decision
            // message. Routing it through `feedback` would prepend
            // REJECT_MESSAGE_WITH_REASON_PREFIX, which CC does not do here.
            PermissionPromptResponse::new(PermissionPromptChoice::Deny)
                .with_decision_message(message)
                .with_decision_reason(Some(decision_reason))
                .with_tool_use_id(tool_use_id)
        }
        // The normalizer only produces allow/deny (CC returns the schema's
        // union, which has no ask arm). Deny is the safe projection if that
        // ever changes.
        PermissionDecision::Ask { .. } => {
            PermissionPromptResponse::new(PermissionPromptChoice::Deny)
                .with_decision_message(request.message.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    /// CC `trackResolvedToolUseId` (`structuredIO.ts:176-186`): only a
    /// `can_use_tool` request's tool use is recorded, once it settles, and
    /// past 1000 the oldest goes first.
    #[test]
    fn resolved_tool_uses_are_tracked_and_capped_like_official() {
        let bridge = SdkControlBridge::default();
        // A request that is not a `can_use_tool` one records nothing.
        bridge.track_resolved_tool_use_id("hook-callback-1");
        assert!(bridge.resolved_tool_use_ids.lock().unwrap().is_empty());

        let register = |request_id: &str, tool_use_id: &str| {
            bridge
                .permission_tool_use_ids
                .lock()
                .unwrap()
                .insert(request_id.to_string(), tool_use_id.to_string());
        };
        register("req-0", "toolu_0");
        assert!(!bridge.is_resolved_tool_use_id("toolu_0"));
        bridge.track_resolved_tool_use_id("req-0");
        assert!(bridge.is_resolved_tool_use_id("toolu_0"));
        assert!(bridge.permission_tool_use_ids.lock().unwrap().is_empty());

        for index in 1..=MAX_RESOLVED_TOOL_USE_IDS {
            register(&format!("req-{index}"), &format!("toolu_{index}"));
            bridge.track_resolved_tool_use_id(&format!("req-{index}"));
        }
        assert_eq!(
            bridge.resolved_tool_use_ids.lock().unwrap().len(),
            MAX_RESOLVED_TOOL_USE_IDS
        );
        assert!(
            !bridge.is_resolved_tool_use_id("toolu_0"),
            "the oldest went"
        );
        assert!(bridge.is_resolved_tool_use_id("toolu_1"));
        assert!(bridge.is_resolved_tool_use_id(&format!("toolu_{MAX_RESOLVED_TOOL_USE_IDS}")));
    }

    /// CC `cli/structuredIO.ts:348-360` enumerates the variables object and
    /// performs its assignments in that official own-key order.
    #[test]
    fn environment_updates_match_official_structured_io_process_env_order() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let keys = ["COMETIX_STRUCTURED_ENV_B", "COMETIX_STRUCTURED_ENV_A"];
        let _guards = keys.map(EnvVarGuard::unset);
        let _numeric = EnvVarGuard::unset("1");
        let variables = indexmap::IndexMap::from([
            (keys[0].to_string(), "second".to_string()),
            (keys[1].to_string(), "first".to_string()),
        ]);

        apply_environment_update(&variables);

        let actual = crate::utils::process_env::snapshot()
            .iter()
            .filter_map(|(key, value)| {
                let key = key.to_str()?;
                keys.contains(&key)
                    .then(|| (key.to_string(), value.to_string_lossy().into_owned()))
            })
            .collect::<Vec<_>>();
        assert_eq!(
            actual,
            vec![
                (keys[0].to_string(), "second".to_string()),
                (keys[1].to_string(), "first".to_string()),
            ]
        );

        // Object.entries enumerates the exact integer index before the earlier
        // ordinary NUL-bearing key; carrier normalization then makes the latter
        // assignment replace the former.
        apply_environment_update(&indexmap::IndexMap::from([
            ("1\0tail".to_string(), "malformed".to_string()),
            ("1".to_string(), "exact".to_string()),
        ]));
        assert_eq!(
            crate::utils::process_env::var("1").as_deref(),
            Some("malformed")
        );
    }

    /// Maps to: CC `cli/structuredIO.ts:590-602` — the `can_use_tool` control
    /// request's exact payload. Eight keys, no others; the optional four are
    /// dropped by `JSON.stringify` when `undefined`.
    ///
    /// The absence assertions are the point: `title` (removed #123) and
    /// `description` (removed #132) both once rode on this wire and neither
    /// exists in CC's object literal.
    #[test]
    fn can_use_tool_control_request_matches_official_key_set() {
        use crate::types::permissions::{
            PermissionBehavior, PermissionRuleValue, PermissionUpdate, PermissionUpdateDestination,
        };
        use crate::utils::permissions::permission_result::PermissionDecisionReason;

        let mut request =
            crate::utils::permissions::permissions::mock_permission_request_with_input(
                "perm-sdk",
                "toolu_sdk",
                "Bash",
                "rm -rf /outside",
                serde_json::json!({ "command": "rm -rf /outside" }),
                crate::types::permissions::PermissionMode::Default,
            );
        // The dialog-only strings CC never sends. Both are populated so a
        // re-added key would show up rather than serialize as empty.
        request.description = "Run rm -rf /outside".to_string();
        request.message = "Claude requested permissions to use Bash".to_string();
        request.suggestions = vec![PermissionUpdate::AddRules {
            destination: PermissionUpdateDestination::LocalSettings,
            behavior: PermissionBehavior::Allow,
            rules: vec![PermissionRuleValue::new("Bash", Some("rm:*".to_string()))],
        }];
        request.blocked_path = Some("/outside".to_string());
        request.decision_reason = Some(PermissionDecisionReason::WorkingDir {
            reason: "path is outside the workspace".to_string(),
        });

        let payload = can_use_tool_control_request(&request, Some("agent-7"));
        let mut keys = payload
            .as_object()
            .expect("control request is an object")
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        keys.sort();
        assert_eq!(
            keys,
            vec![
                "agent_id".to_string(),
                "blocked_path".to_string(),
                "decision_reason".to_string(),
                "input".to_string(),
                "permission_suggestions".to_string(),
                "subtype".to_string(),
                "tool_name".to_string(),
                "tool_use_id".to_string(),
            ],
            "payload={payload}",
        );
        assert_eq!(payload["subtype"], "can_use_tool");
        assert_eq!(payload["tool_name"], "Bash");
        assert_eq!(payload["input"], request.input);
        assert_eq!(payload["tool_use_id"], "toolu_sdk");
        assert_eq!(payload["blocked_path"], "/outside");
        // `serializeDecisionReason` (`structuredIO.ts:64-91`) flattens the
        // union to `reason.reason` for `workingDir`.
        assert_eq!(payload["decision_reason"], "path is outside the workspace");
        assert_eq!(payload["agent_id"], "agent-7");
        assert_eq!(
            payload["permission_suggestions"],
            serde_json::json!([{
                "type": "addRules",
                "destination": "localSettings",
                "behavior": "allow",
                "rules": [{ "toolName": "Bash", "ruleContent": "rm:*" }],
            }]),
        );

        // A main-loop request with nothing optional set: `undefined` values are
        // omitted by `JSON.stringify`, so only the four required keys remain.
        let bare = crate::utils::permissions::permissions::mock_permission_request_with_input(
            "perm-bare",
            "toolu_bare",
            "Bash",
            "ls",
            serde_json::json!({ "command": "ls" }),
            crate::types::permissions::PermissionMode::Default,
        );
        let bare_payload = can_use_tool_control_request(&bare, None);
        let mut bare_keys = bare_payload
            .as_object()
            .expect("control request is an object")
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        bare_keys.sort();
        assert_eq!(
            bare_keys,
            vec![
                "input".to_string(),
                "subtype".to_string(),
                "tool_name".to_string(),
                "tool_use_id".to_string(),
            ],
            "payload={bare_payload}",
        );
    }

    /// Maps to: CC `cli/structuredIO.ts:64-91#serializeDecisionReason`.
    #[test]
    fn serialize_decision_reason_matches_official_switch() {
        use crate::utils::permissions::permission_result::{
            PermissionDecisionReason, SandboxOverrideReason,
        };

        // `sandboxOverride` returns `reason.reason` (`:83-89`), which upstream
        // is the string literal the Rust enum stands for.
        assert_eq!(
            serialize_decision_reason(Some(&PermissionDecisionReason::SandboxOverride {
                reason: SandboxOverrideReason::DangerouslyDisableSandbox,
            })),
            Some("dangerouslyDisableSandbox".to_string()),
        );
    }

    /// #170 I4 ordering: the SDK normalizer projects an allow's
    /// `updatedPermissions` into the live AppState ITSELF, before persistence
    /// (`PermissionPromptToolResultSchema.ts:98-105` — `setAppState` at
    /// `:98-104`, `persistPermissionUpdates` at `:105`). Fails on the old
    /// shape: the normalizer only persisted and left the state projection to
    /// the query actor, so the store's `tool_permission_context` stayed
    /// untouched here. A `session` destination keeps `persist` a disk no-op
    /// (`supports_persistence`), isolating the state half.
    #[test]
    fn sdk_permission_allow_projects_updates_into_app_state_in_the_normalizer() {
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let app_store = crate::tool::AppStoreRef::new(store.clone());
        let response = permission_prompt_response_from_control(
            ControlResponseInput {
                request_id: "permission-1".to_string(),
                subtype: "success".to_string(),
                response: Some(serde_json::json!({
                    "behavior":"allow",
                    "updatedInput":{"command":"echo updated"},
                    "updatedPermissions":[{
                        "type":"addRules",
                        "behavior":"allow",
                        "destination":"session",
                        "rules":[{"toolName":"Bash","ruleContent":"echo updated"}],
                    }],
                })),
                error: None,
            },
            &sdk_test_request(),
            &crate::tool::AbortController::default(),
            &app_store,
        );
        assert_eq!(
            response.choice,
            crate::types::permissions::PermissionPromptChoice::AllowOnce
        );
        let projected = store.get().tool_permission_context.clone();
        let session_rules = projected
            .always_allow_rules
            .get(&crate::types::permissions::PermissionRuleSource::Session)
            .cloned()
            .unwrap_or_default();
        assert!(
            session_rules.iter().any(|rule| rule.tool_name == "Bash"
                && rule.rule_content.as_deref() == Some("echo updated")),
            "the normalizer must project updatedPermissions into AppState (CC :98-104); got {session_rules:?}"
        );
        // The response still carries the updates, explicitly, so the choice's
        // own defaults are not substituted for them.
        assert!(response.permission_updates_explicit);
        assert_eq!(response.permission_updates.len(), 1);
    }

    /// #170 I4: the normalize match used to destructure with `..`, dropping
    /// the `permissionPromptTool` decisionReason the normalizer installs
    /// (`PermissionPromptToolResultSchema.ts:90-94`) and the SDK `toolUseID`
    /// (`:60`/`:70`, preserved by CC's `{...result}` spread at `:112-116` /
    /// `:123-126`). Fails on the old shape: the response had no such fields.
    #[test]
    fn sdk_permission_responses_carry_decision_reason_and_tool_use_id() {
        let allow = permission_prompt_response_from_control(
            ControlResponseInput {
                request_id: "permission-1".to_string(),
                subtype: "success".to_string(),
                response: Some(serde_json::json!({
                    "behavior":"allow",
                    "updatedInput":{"command":"echo updated"},
                    "toolUseID":"toolu_sdk_allow",
                })),
                error: None,
            },
            &sdk_test_request(),
            &crate::tool::AbortController::default(),
            &crate::tool::AppStoreRef::default(),
        );
        assert_eq!(allow.tool_use_id.as_deref(), Some("toolu_sdk_allow"));
        assert!(matches!(
            allow.decision_reason,
            Some(
                crate::types::permissions::PermissionDecisionReason::PermissionPromptTool {
                    ref permission_prompt_tool_name,
                    ..
                }
            ) if permission_prompt_tool_name == "Bash"
        ));

        let deny = permission_prompt_response_from_control(
            ControlResponseInput {
                request_id: "permission-2".to_string(),
                subtype: "success".to_string(),
                response: Some(serde_json::json!({
                    "behavior":"deny",
                    "message":"blocked by host policy",
                    "toolUseID":"toolu_sdk_deny",
                })),
                error: None,
            },
            &sdk_test_request(),
            &crate::tool::AbortController::default(),
            &crate::tool::AppStoreRef::default(),
        );
        assert_eq!(deny.tool_use_id.as_deref(), Some("toolu_sdk_deny"));
        assert!(matches!(
            deny.decision_reason,
            Some(crate::types::permissions::PermissionDecisionReason::PermissionPromptTool { .. })
        ));
    }

    fn sdk_test_request() -> crate::types::permissions::PermissionRequest {
        crate::types::permissions::PermissionRequest {
            permission_result: None,
            id: "request-1".to_string(),
            tool_use_id: "tool-1".to_string(),
            tool_name: "Bash".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: "Runs a command".to_string(),
            message: String::new(),
            input_summary: "echo old".to_string(),
            input: serde_json::json!({"command":"echo old"}),
            call_input: None,
            rule: crate::types::permissions::PermissionRuleValue::new("Bash", None),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: crate::types::permissions::PermissionMode::Default,
        }
    }

    /// CC returns the SDK deny's raw `message` as the decision that resolves
    /// `canUseTool` (`toolExecution.ts:1023`). Routing it through `feedback`
    /// instead would prepend REJECT_MESSAGE_WITH_REASON_PREFIX to the
    /// model-facing text — the divergence this test pins.
    #[test]
    fn sdk_permission_deny_message_is_a_system_decision_not_feedback() {
        let response = permission_prompt_response_from_control(
            ControlResponseInput {
                request_id: "permission-1".to_string(),
                subtype: "success".to_string(),
                response: Some(serde_json::json!({
                    "behavior":"deny",
                    "message":"blocked by host policy",
                })),
                error: None,
            },
            &sdk_test_request(),
            &crate::tool::AbortController::default(),
            &crate::tool::AppStoreRef::default(),
        );
        assert_eq!(
            response.choice,
            crate::types::permissions::PermissionPromptChoice::Deny
        );
        assert_eq!(
            response.decision_message.as_deref(),
            Some("blocked by host policy")
        );
        assert_eq!(response.feedback, None);
    }

    /// CC `PermissionPromptToolResultSchema.ts:117-122` — deny + interrupt
    /// aborts the tool-use controller. CC aborts inside the normalizer; this
    /// port returns `abort_requested` and aborts at the caller, so the two
    /// halves only meet here.
    #[test]
    fn sdk_permission_deny_interrupt_aborts_the_controller() {
        let abort = crate::tool::AbortController::default();
        let response = permission_prompt_response_from_control(
            ControlResponseInput {
                request_id: "permission-1".to_string(),
                subtype: "success".to_string(),
                response: Some(serde_json::json!({
                    "behavior":"deny",
                    "message":"stop",
                    "interrupt":true,
                })),
                error: None,
            },
            &sdk_test_request(),
            &abort,
            &crate::tool::AppStoreRef::default(),
        );
        assert!(abort.is_aborted());
        assert_eq!(
            response.choice,
            crate::types::permissions::PermissionPromptChoice::Deny
        );
    }

    /// CC's `updatedInput` is REQUIRED on an allow (`z.record`, no
    /// `.optional()`): a missing value fails `schema.parse`, and the catch
    /// converts it into a `Tool permission request failed: …` deny. The old
    /// hand-written parser silently fell back to the original input and ran
    /// the tool.
    #[test]
    fn sdk_permission_allow_without_updated_input_is_a_parse_failure_deny() {
        let response = permission_prompt_response_from_control(
            ControlResponseInput {
                request_id: "permission-1".to_string(),
                subtype: "success".to_string(),
                response: Some(serde_json::json!({"behavior":"allow"})),
                error: None,
            },
            &sdk_test_request(),
            &crate::tool::AbortController::default(),
            &crate::tool::AppStoreRef::default(),
        );
        assert_eq!(
            response.choice,
            crate::types::permissions::PermissionPromptChoice::Deny
        );
        let message = response
            .decision_message
            .expect("catch produces a system deny");
        assert!(
            message.starts_with("Tool permission request failed: "),
            "unexpected message: {message}"
        );
    }

    /// Regression (T5 #157): `toolUseID: 7` on an SDK allow used to read as
    /// an ABSENT toolUseID, so the malformed allow proceeded to execution.
    /// CC's `z.string().optional()`
    /// (`PermissionPromptToolResultSchema.ts:60`) rejects the WHOLE response
    /// — `.optional()` admits absence, not a wrong type — and the catch
    /// (`structuredIO.ts:639-649`) turns it into a synthetic deny.
    #[test]
    fn sdk_permission_allow_with_wrong_typed_tool_use_id_is_a_parse_failure_deny() {
        let response = permission_prompt_response_from_control(
            ControlResponseInput {
                request_id: "permission-1".to_string(),
                subtype: "success".to_string(),
                response: Some(serde_json::json!({
                    "behavior":"allow",
                    "updatedInput":{"command":"echo updated"},
                    "toolUseID":7,
                })),
                error: None,
            },
            &sdk_test_request(),
            &crate::tool::AbortController::default(),
            &crate::tool::AppStoreRef::default(),
        );
        assert_eq!(
            response.choice,
            crate::types::permissions::PermissionPromptChoice::Deny,
            "a malformed allow must not run the tool"
        );
        let message = response
            .decision_message
            .expect("catch produces a system deny");
        assert!(
            message.starts_with("Tool permission request failed: "),
            "unexpected message: {message}"
        );
    }

    /// Regression (T5 #157): `interrupt: "yes"` on an SDK deny used to
    /// coerce to false. CC's `z.boolean().optional()`
    /// (`PermissionPromptToolResultSchema.ts:69`) rejects the WHOLE
    /// response; the catch denies with the synthetic message (not the SDK's
    /// own message) and the never-parsed interrupt must NOT abort the
    /// controller.
    #[test]
    fn sdk_permission_deny_with_wrong_typed_interrupt_is_a_parse_failure_deny() {
        let abort = crate::tool::AbortController::default();
        let response = permission_prompt_response_from_control(
            ControlResponseInput {
                request_id: "permission-1".to_string(),
                subtype: "success".to_string(),
                response: Some(serde_json::json!({
                    "behavior":"deny",
                    "message":"blocked by host policy",
                    "interrupt":"yes",
                })),
                error: None,
            },
            &sdk_test_request(),
            &abort,
            &crate::tool::AppStoreRef::default(),
        );
        assert!(
            !abort.is_aborted(),
            "an interrupt that never parsed must not abort the controller"
        );
        assert_eq!(
            response.choice,
            crate::types::permissions::PermissionPromptChoice::Deny
        );
        let message = response
            .decision_message
            .expect("catch produces a system deny");
        assert!(
            message.starts_with("Tool permission request failed: "),
            "unexpected message: {message}"
        );
    }

    /// CC `structuredIO.ts:411-413` — an error-subtype control_response
    /// rejects with `new Error(...)`; the catch stringifies it and denies.
    #[test]
    fn sdk_permission_error_subtype_is_a_request_failed_deny() {
        let response = permission_prompt_response_from_control(
            ControlResponseInput {
                request_id: "permission-1".to_string(),
                subtype: "error".to_string(),
                response: None,
                error: Some("host went away".to_string()),
            },
            &sdk_test_request(),
            &crate::tool::AbortController::default(),
            &crate::tool::AppStoreRef::default(),
        );
        assert_eq!(
            response.choice,
            crate::types::permissions::PermissionPromptChoice::Deny
        );
        assert_eq!(
            response.decision_message.as_deref(),
            Some("Tool permission request failed: Error: host went away")
        );
    }

    /// A bridge whose outbound leg (CC `StructuredIO.outbound`) is captured
    /// so tests can observe the `control_request`/`control_cancel_request`
    /// messages instead of them going to stdout.
    fn bridge_with_captured_outbound() -> (
        SdkControlBridge,
        std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    ) {
        let (bridge, captured, _emitted) = bridge_with_observed_outbound();
        (bridge, captured)
    }

    /// [`bridge_with_captured_outbound`] that also hands every outbound
    /// message to a channel, so a test standing in for the SDK host waits for
    /// a request to go out, as the host does, instead of polling `pending`.
    /// Every request parks its entry before it is emitted
    /// ([`SdkControlBridge::register_pending`], then `emit`), so the entry is
    /// there when the message arrives.
    fn bridge_with_observed_outbound() -> (
        SdkControlBridge,
        std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
        async_channel::Receiver<serde_json::Value>,
    ) {
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = captured.clone();
        let (emitted, observed) = async_channel::unbounded();
        let bridge = SdkControlBridge {
            pending: PendingControlResponses::default(),
            input_closed: std::sync::Arc::default(),
            emit: std::sync::Arc::new(move |value: serde_json::Value| {
                let _ = emitted.try_send(value.clone());
                sink.lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(value);
            }),
            permission_requests: std::sync::Arc::default(),
            permission_tool_use_ids: std::sync::Arc::default(),
            resolved_tool_use_ids: std::sync::Arc::default(),
        };
        (bridge, captured, observed)
    }

    /// The next outbound `control_request`, skipping anything else the bridge
    /// emits (`control_cancel_request`). A request that never reaches `emit`
    /// leaves the test to the harness timeout, after this line.
    async fn next_outbound_control_request(
        observed: &async_channel::Receiver<serde_json::Value>,
    ) -> serde_json::Value {
        eprintln!("structured io: waiting for the next outbound control_request");
        loop {
            let message = observed
                .recv()
                .await
                .expect("the bridge's emit channel closed");
            if message["type"] == "control_request" {
                return message;
            }
        }
    }

    /// Takes the pending entry of the next outbound `control_request`, as the
    /// SDK host does on reading it, so the test can answer it.
    async fn next_control_request(
        observed: &async_channel::Receiver<serde_json::Value>,
        pending: &PendingControlResponses,
    ) -> (String, async_channel::Sender<ControlResponseInput>) {
        let message = next_outbound_control_request(observed).await;
        let request_id = message["request_id"]
            .as_str()
            .expect("a control_request carries its request_id")
            .to_string();
        let sender = pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&request_id)
            .unwrap_or_else(|| panic!("{request_id} went out without a pending entry"));
        (request_id, sender)
    }

    /// Awaits a race that is supposed to be resolved by a hook. With no SDK
    /// response in flight the loop in `request_sdk_tool_permission` waits
    /// forever, so a hook that never runs leaves the test to the harness
    /// timeout, after this line.
    async fn hook_race<F>(future: F) -> F::Output
    where
        F: std::future::Future,
    {
        eprintln!("structured io: waiting for a hook decision to resolve the race");
        future.await
    }

    /// Awaits a control request that stdin EOF is supposed to resolve (CC
    /// `cli/structuredIO.ts:254-260` / `:480-482`). On the shape the
    /// close-tail tests below pin (no `close_input`, no `inputClosed` guard)
    /// the parked `recv()` never wakes, which leaves the test to the harness
    /// timeout, after this line. The assertions that follow each call are
    /// about the decision CC produces, not about the await having returned.
    async fn after_eof<F>(future: F) -> F::Output
    where
        F: std::future::Future,
    {
        eprintln!("structured io: waiting for stdin EOF to resolve the parked control request");
        future.await
    }

    /// Register a single Callback-type PermissionRequest hook returning the
    /// given HookJSONOutput value (CC SDK hosts register these through the
    /// initialize request; the race consumes them like any registered hook).
    fn register_permission_request_hook(output: serde_json::Value) {
        let mut hooks = std::collections::HashMap::new();
        hooks.insert(
            "PermissionRequest".to_string(),
            vec![crate::schemas::hooks::RegisteredHookMatcher {
                matcher: None,
                hooks: vec![crate::schemas::hooks::RegisteredHook::Callback(
                    crate::schemas::hooks::HookCallback {
                        callback: std::sync::Arc::new(move |_input, _tool_use_id| {
                            let output = output.clone();
                            Box::pin(async move { output })
                        }),
                        timeout: Some(5),
                        internal: false,
                    },
                )],
                plugin_root: None,
                plugin_name: None,
                plugin_id: None,
            }],
        );
        crate::bootstrap::state::clear_registered_hooks();
        crate::bootstrap::state::register_hook_callbacks(hooks);
    }

    /// CC `structuredIO.ts:490-504` — an abort during the SDK prompt first
    /// enqueues an outbound `control_cancel_request` (releasing the host's
    /// hanging canUseTool callback), then rejects with `AbortError`, and the
    /// catch denies. The port used to only remove the local pending entry —
    /// no cancel message ever reached the host.
    #[test]
    fn sdk_permission_abort_during_prompt_is_a_request_failed_deny() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            crate::bootstrap::state::clear_registered_hooks();
            let (bridge, outbound) = bridge_with_captured_outbound();
            let abort = crate::tool::AbortController::default();
            abort.abort();
            let SdkToolPermission {
                response,
                still_pending,
            } = request_sdk_tool_permission(
                &bridge,
                &sdk_test_request(),
                uuid::Uuid::new_v4().to_string(),
                &abort,
                None,
                &crate::tool::AppStoreRef::default(),
            )
            .await;
            // CC `:524-530`: the abort's request leaves the count before
            // the caller's `finally` reads it.
            assert!(still_pending.is_none());
            assert_eq!(bridge.pending_permission_requests(), 0);
            // CC `:497-501`: its tool use is resolved, so a late answer from
            // the host is not an orphan.
            assert!(bridge.is_resolved_tool_use_id(&sdk_test_request().tool_use_id));
            assert_eq!(
                response.choice,
                crate::types::permissions::PermissionPromptChoice::Deny
            );
            assert_eq!(
                response.decision_message.as_deref(),
                Some("Tool permission request failed: AbortError")
            );
            let outbound = outbound
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let request_id = outbound[0]["request_id"]
                .as_str()
                .expect("first outbound message is the control_request")
                .to_string();
            assert!(
                outbound.iter().any(|message| {
                    message["type"] == "control_cancel_request"
                        && message["request_id"] == serde_json::json!(request_id)
                }),
                "abort must enqueue an outbound control_cancel_request: {outbound:?}"
            );
            assert!(
                bridge
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .is_empty(),
                "the local pending entry is dropped immediately"
            );
        });
    }

    /// What the stdin reader does with the host's answer: it takes the
    /// request out of the pending ones, and settles it on the way out.
    fn answer_permission_request(
        bridge: &SdkControlBridge,
        request_id: &str,
        payload: serde_json::Value,
    ) {
        let sender = bridge.pending.lock().unwrap().remove(request_id);
        if let Some(sender) = sender {
            bridge.track_resolved_tool_use_id(request_id);
            sender
                .try_send(ControlResponseInput {
                    request_id: request_id.to_string(),
                    subtype: "success".to_string(),
                    response: Some(payload),
                    error: None,
                })
                .unwrap();
        }
    }

    /// CC `structuredIO.ts:254-260`, `:400`, `:490-530`, all on one thread:
    /// of the host's answer, the asker's abort and the end of the input, the
    /// first settles the request and what follows finds nothing to settle.
    /// Here the reader thread runs both steps before the asker is polled.
    #[test]
    fn the_first_of_an_answer_an_abort_and_a_closed_input_decides_like_official() {
        use crate::types::permissions::PermissionPromptChoice;

        type Step = fn(&SdkControlBridge, &str, &crate::tool::AbortController);
        let abort: Step = |_, _, abort| abort.abort();
        let close: Step = |bridge, _, _| bridge.close_input();
        let allow: Step = |bridge, request_id, _| {
            answer_permission_request(
                bridge,
                request_id,
                serde_json::json!({"behavior": "allow", "updatedInput": {"command": "echo old"}}),
            );
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        crate::bootstrap::state::clear_registered_hooks();
        for (case, steps, expected) in [
            (
                "abort, then allow",
                [abort, allow],
                (
                    PermissionPromptChoice::Deny,
                    Some("Tool permission request failed: AbortError"),
                    1,
                ),
            ),
            (
                "allow, then abort",
                [allow, abort],
                (PermissionPromptChoice::AllowOnce, None, 0),
            ),
            (
                "closed input, then abort",
                [close, abort],
                (
                    PermissionPromptChoice::Deny,
                    Some(
                        "Tool permission request failed: Error: Tool permission stream closed \
                         before response received",
                    ),
                    0,
                ),
            ),
        ] {
            let (bridge, outbound, observed) = bridge_with_observed_outbound();
            let controller = crate::tool::AbortController::default();
            let request = sdk_test_request();
            let app_store = crate::tool::AppStoreRef::default();
            let (settled, ()) = runtime.block_on(async {
                tokio::join!(
                    request_sdk_tool_permission(
                        &bridge,
                        &request,
                        uuid::Uuid::new_v4().to_string(),
                        &controller,
                        None,
                        &app_store,
                    ),
                    async {
                        let sent = next_outbound_control_request(&observed).await;
                        let request_id = sent["request_id"].as_str().unwrap();
                        for step in steps {
                            step(&bridge, request_id, &controller);
                        }
                    }
                )
            });
            let cancels = outbound
                .lock()
                .unwrap()
                .iter()
                .filter(|message| message["type"] == "control_cancel_request")
                .count();
            assert_eq!(
                (
                    settled.response.choice,
                    settled.response.decision_message.as_deref(),
                    cancels
                ),
                expected,
                "{case}"
            );
        }
    }

    /// CC `structuredIO.ts:611`: the race is over once the host's answer is
    /// in, so a hook that allows afterwards changes nothing, even when its
    /// outcome is read first.
    #[test]
    fn a_hook_allow_after_the_host_took_the_request_changes_nothing_like_official() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (release_hook, held) = async_channel::bounded::<()>(1);
            let (hook_done, hook_returned) = async_channel::bounded::<()>(1);
            crate::bootstrap::state::clear_registered_hooks();
            crate::bootstrap::state::register_hook_callbacks(std::collections::HashMap::from([(
                "PermissionRequest".to_string(),
                vec![crate::schemas::hooks::RegisteredHookMatcher {
                    matcher: None,
                    hooks: vec![crate::schemas::hooks::RegisteredHook::Callback(
                        crate::schemas::hooks::HookCallback {
                            callback: std::sync::Arc::new(move |_input, _tool_use_id| {
                                let (held, hook_done) = (held.clone(), hook_done.clone());
                                Box::pin(async move {
                                    let _ = held.recv().await;
                                    let _ = hook_done.send(()).await;
                                    serde_json::json!({"hookSpecificOutput": {
                                        "hookEventName": "PermissionRequest",
                                        "decision": {"behavior": "allow"}}})
                                })
                            }),
                            timeout: None,
                            internal: false,
                        },
                    )],
                    plugin_root: None,
                    plugin_name: None,
                    plugin_id: None,
                }],
            )]));
            let (bridge, _outbound, observed) = bridge_with_observed_outbound();
            let controller = crate::tool::AbortController::default();
            let request = sdk_test_request();
            let app_store = crate::tool::AppStoreRef::default();
            let (settled, ()) = tokio::join!(
                request_sdk_tool_permission(
                    &bridge,
                    &request,
                    uuid::Uuid::new_v4().to_string(),
                    &controller,
                    None,
                    &app_store,
                ),
                async {
                    let (request_id, sender) =
                        next_control_request(&observed, &bridge.pending).await;
                    release_hook.send(()).await.unwrap();
                    eprintln!("structured io: waiting for the held hook to return");
                    hook_returned.recv().await.unwrap();
                    // The hook run's end has no event of its own. These polls
                    // let the asker read the outcome before the answer; what
                    // it settles with does not depend on their number.
                    for _ in 0..64 {
                        tokio::task::yield_now().await;
                    }
                    sender
                        .try_send(ControlResponseInput {
                            request_id,
                            subtype: "success".to_string(),
                            response: Some(serde_json::json!({
                                "behavior": "deny", "message": "blocked by host policy"})),
                            error: None,
                        })
                        .unwrap();
                }
            );
            crate::bootstrap::state::clear_registered_hooks();
            assert_eq!(
                settled.response.decision_message.as_deref(),
                Some("blocked by host policy")
            );
        });
    }

    /// CC `structuredIO.ts:561-619` — the PermissionRequest hooks race the
    /// SDK prompt; a hook decision wins, the pending SDK request is aborted
    /// (outbound `control_cancel_request` + local entry dropped), and the
    /// hook decision resolves the callback. The port used to await the SDK
    /// response alone — a hook decision could never win.
    #[test]
    fn sdk_permission_hook_decision_wins_race_and_cancels_sdk_request() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            register_permission_request_hook(serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PermissionRequest",
                    "decision": {
                        "behavior": "allow",
                        "updatedInput": {"command": "echo hooked"}
                    }
                }
            }));
            let (bridge, outbound) = bridge_with_captured_outbound();
            let abort = crate::tool::AbortController::default();
            // No SDK response is ever delivered: only the hook can resolve.
            let SdkToolPermission {
                response,
                still_pending,
            } = request_sdk_tool_permission(
                &bridge,
                &sdk_test_request(),
                uuid::Uuid::new_v4().to_string(),
                &abort,
                None,
                &crate::tool::AppStoreRef::default(),
            )
            .await;
            crate::bootstrap::state::clear_registered_hooks();
            // CC `:524-530`: the aborted request leaves the count only after
            // the caller's `finally` has read it.
            assert_eq!(bridge.pending_permission_requests(), 1);
            drop(still_pending);
            assert_eq!(bridge.pending_permission_requests(), 0);
            assert_eq!(
                response.choice,
                crate::types::permissions::PermissionPromptChoice::AllowOnce
            );
            assert_eq!(
                response.updated_input,
                Some(serde_json::json!({"command": "echo hooked"})),
                "the hook decision carries finalInput = updatedInput || input"
            );
            assert!(matches!(
                response.decision_reason,
                Some(crate::types::permissions::PermissionDecisionReason::Hook { ref hook_name, .. })
                    if hook_name == "PermissionRequest"
            ));
            let outbound = outbound
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert_eq!(
                outbound[0]["type"], "control_request",
                "the SDK prompt is sent immediately, before the hooks resolve"
            );
            let request_id = outbound[0]["request_id"].as_str().unwrap().to_string();
            assert!(
                outbound.iter().any(|message| {
                    message["type"] == "control_cancel_request"
                        && message["request_id"] == serde_json::json!(request_id)
                }),
                "a winning hook decision must cancel the pending SDK request: {outbound:?}"
            );
            assert!(
                bridge
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .is_empty()
            );
        });
    }

    /// CC `structuredIO.ts:620-628` — a hook that passes through (no
    /// decision) leaves the SDK prompt as the resolver; its response is
    /// honored and no cancel is sent.
    #[test]
    fn sdk_permission_hook_passthrough_honors_sdk_response() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            // A hook with no decision: executePermissionRequestHooksForSDK
            // resolves undefined and the race keeps awaiting the SDK.
            register_permission_request_hook(serde_json::json!({}));
            let (bridge, outbound, observed) = bridge_with_observed_outbound();
            let abort = crate::tool::AbortController::default();
            let pending = bridge.pending.clone();
            let responder = tokio::spawn(async move {
                let (request_id, sender) = next_control_request(&observed, &pending).await;
                let _ = sender
                    .send(ControlResponseInput {
                        request_id,
                        subtype: "success".to_string(),
                        response: Some(serde_json::json!({
                            "behavior": "allow",
                            "updatedInput": {"command": "echo from-sdk"},
                        })),
                        error: None,
                    })
                    .await;
            });
            let SdkToolPermission {
                response,
                still_pending,
            } = request_sdk_tool_permission(
                &bridge,
                &sdk_test_request(),
                uuid::Uuid::new_v4().to_string(),
                &abort,
                None,
                &crate::tool::AppStoreRef::default(),
            )
            .await;
            // The SDK's answer settled the request before the caller counts.
            assert!(still_pending.is_none());
            assert_eq!(bridge.pending_permission_requests(), 0);
            responder.await.unwrap();
            crate::bootstrap::state::clear_registered_hooks();
            assert_eq!(
                response.choice,
                crate::types::permissions::PermissionPromptChoice::AllowOnce
            );
            assert_eq!(
                response.updated_input,
                Some(serde_json::json!({"command": "echo from-sdk"})),
                "hook pass-through must honor the SDK response"
            );
            let outbound = outbound
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert!(
                !outbound
                    .iter()
                    .any(|message| message["type"] == "control_cancel_request"),
                "no cancel when the SDK response resolves the race: {outbound:?}"
            );
        });
    }

    /// CC `structuredIO.ts:584-589`, `:650-656` (Node and Bun probes of the
    /// promise chain agree): each ask is announced under the request id it
    /// goes out with, and the session runs again however the ask ends —
    /// answered, aborted while it waits, or, the port's way of ending it,
    /// dropped by its asker, which cancels the request as CC's abort does.
    #[test]
    fn an_ask_returns_the_session_to_running_however_it_ends_like_official() {
        use crate::utils::session_state::set_session_state_changed_listener;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        set_session_state_changed_listener(Some(std::sync::Arc::new({
            let heard = heard.clone();
            move |state, _| heard.lock().unwrap().push(format!("{state:?}"))
        })));
        let on_permission_prompt: OnPermissionPrompt = std::sync::Arc::new({
            let heard = heard.clone();
            move |details| {
                heard
                    .lock()
                    .unwrap()
                    .push(format!("prompt {}", details.request_id))
            }
        });
        let tool = crate::tools::todo_write_tool::todo_write_tool_schema();
        let input = serde_json::json!({"todos": []});
        let assistant = crate::types::message::AssistantMessage {
            uuid: "assistant".into(),
            timestamp: chrono::Utc::now(),
            content: Vec::new(),
            model: None,
            stop_reason: None,
            usage: None,
        };
        let ask = || crate::types::permissions::PermissionDecision::Ask {
            message: "ask".to_string(),
            updated_input: None,
            decision_reason: None,
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_bash_security_check_for_misparsing: false,
            pending_classifier_check: None,
            content_blocks: Vec::new(),
        };
        let take = || std::mem::take(&mut *heard.lock().unwrap());
        runtime.block_on(async {
            crate::bootstrap::state::clear_registered_hooks();
            crate::utils::hooks::session_hooks::clear_all_session_hooks();

            // Answered.
            let (bridge, outbound, observed) = bridge_with_observed_outbound();
            let callback = create_can_use_tool(bridge.clone(), Some(on_permission_prompt.clone()));
            let context = crate::tool::ToolUseContext::default();
            let pending = bridge.pending.clone();
            let responder = tokio::spawn(async move {
                let (request_id, sender) = next_control_request(&observed, &pending).await;
                let _ = sender
                    .send(ControlResponseInput {
                        request_id,
                        subtype: "success".to_string(),
                        response: Some(serde_json::json!({"behavior": "allow"})),
                        error: None,
                    })
                    .await;
            });
            callback
                .decide_async(&tool, &input, &context, &assistant, "toolu_1", Some(ask()))
                .await
                .unwrap();
            responder.await.unwrap();
            let sent = outbound.lock().unwrap()[0]["request_id"]
                .as_str()
                .unwrap()
                .to_string();
            assert_eq!(take(), [format!("prompt {sent}"), "Running".to_string()]);

            // Aborted while it waits.
            let (bridge, outbound, observed) = bridge_with_observed_outbound();
            let callback = create_can_use_tool(bridge.clone(), Some(on_permission_prompt.clone()));
            let context = crate::tool::ToolUseContext::default();
            let aborter = {
                let abort = context.abort_controller.clone();
                tokio::spawn(async move {
                    next_outbound_control_request(&observed).await;
                    abort.abort();
                })
            };
            callback
                .decide_async(&tool, &input, &context, &assistant, "toolu_2", Some(ask()))
                .await
                .unwrap();
            aborter.await.unwrap();
            let sent = outbound.lock().unwrap()[0]["request_id"]
                .as_str()
                .unwrap()
                .to_string();
            assert_eq!(take(), [format!("prompt {sent}"), "Running".to_string()]);

            // Dropped while it waits.
            let (bridge, outbound, observed) = bridge_with_observed_outbound();
            let callback = create_can_use_tool(bridge.clone(), Some(on_permission_prompt.clone()));
            let context = crate::tool::ToolUseContext::default();
            {
                let decide = callback.decide_async(
                    &tool,
                    &input,
                    &context,
                    &assistant,
                    "toolu_3",
                    Some(ask()),
                );
                tokio::pin!(decide);
                tokio::select! {
                    biased;
                    _ = &mut decide => panic!("nothing answers this ask"),
                    _ = next_outbound_control_request(&observed) => {}
                }
            }
            let outbound = outbound.lock().unwrap().clone();
            let sent = outbound[0]["request_id"].as_str().unwrap().to_string();
            assert!(
                outbound.iter().any(|message| {
                    message["type"] == "control_cancel_request" && message["request_id"] == sent
                }),
                "{outbound:#?}"
            );
            assert_eq!(bridge.pending_permission_requests(), 0);
            assert_eq!(take(), [format!("prompt {sent}"), "Running".to_string()]);
        });
        set_session_state_changed_listener(None);
    }

    /// CC assembles the race's hook set through
    /// `executeHooks` → `getMatchingHooks(appState, toolUseContext?.agentId ??
    /// getSessionId(), …)` → `getHooksConfig` (`hooks.ts:2003-2010`,
    /// `:1491-1565`), which merges `appState.sessionHooks` for that session on
    /// top of the settings snapshot and the registered hooks. An agent's
    /// frontmatter registrations (CC `runAgent.ts:568`
    /// `registerFrontmatterHooks`) therefore race like any other hook.
    ///
    /// Old shape (verified by reverting the merge, 2026-08-29):
    /// `execute_permission_request_hooks_for_sdk` read `load_hooks_config()`
    /// alone — the two process-level sources — so with no settings/registered
    /// PermissionRequest hook the `has_hooks` guard returned `None` at once and
    /// this deny never ran. The race then had no resolver left (the test sends
    /// no SDK response), so it waited forever, which fails at the harness
    /// timeout after `hook_race`'s line.
    #[test]
    fn sdk_permission_race_runs_session_registered_hooks() {
        use crate::services::hooks::{BashCommandHook, HookCommand, HookEvent};
        use crate::utils::hooks::session_hooks;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            crate::bootstrap::state::clear_registered_hooks();
            session_hooks::clear_all_session_hooks();
            // Registered under the AGENT id: CC's session id for a subagent's
            // hooks is `toolUseContext.agentId` (`hooks.ts:2003`).
            session_hooks::add_session_hook(
                "agent-7",
                HookEvent::PermissionRequest,
                "Bash",
                HookCommand::Command(BashCommandHook {
                    command: r#"printf '%s\n' '{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"deny","message":"denied by session hook"}}}'"#
                        .to_string(),
                    shell: None,
                    timeout: Some(5.0),
                    condition: None,
                    status_message: None,
                    once: None,
                    is_async: None,
                    async_rewake: None,
                }),
            );
            let (bridge, outbound) = bridge_with_captured_outbound();
            let abort = crate::tool::AbortController::default();
            // No SDK response is ever delivered: only the hook can resolve.
            let subagent = crate::tool::ToolUseContext {
                agent_id: Some("agent-7".to_string()),
                ..Default::default()
            };
            let response = hook_race(request_sdk_tool_permission(
                &bridge,
                &sdk_test_request(),
                uuid::Uuid::new_v4().to_string(),
                &abort,
                Some(&subagent),
                &crate::tool::AppStoreRef::default(),
            ))
            .await
            .response;
            session_hooks::clear_all_session_hooks();
            assert_eq!(
                response.choice,
                crate::types::permissions::PermissionPromptChoice::Deny
            );
            assert_eq!(
                response.decision_message.as_deref(),
                Some("denied by session hook"),
                "a session-registered hook must join the race, not be skipped"
            );
            let outbound = outbound
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let request_id = outbound[0]["request_id"].as_str().unwrap().to_string();
            assert!(
                outbound.iter().any(|message| {
                    message["type"] == "control_cancel_request"
                        && message["request_id"] == serde_json::json!(request_id)
                }),
                "the winning session hook cancels the pending SDK request: {outbound:?}"
            );
        });
    }

    /// Maps to: CC `structuredIO.handleElicitation` (`:694-721`) over
    /// `sendRequest(…, signal)` (`:469-530`): the request carries
    /// `requested_schema`; an aborted signal throws before anything goes out;
    /// an abort while waiting sends `control_cancel_request` and resolves at
    /// once; the catch turns both into a cancel.
    #[test]
    fn sdk_elicitation_sends_the_schema_and_cancels_on_abort() {
        use crate::services::mcp::elicitation_handler::{
            ElicitationAction, ElicitationRequestParams,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (bridge, _outbound, observed) = bridge_with_observed_outbound();
            let schema = serde_json::json!({
                "type": "object",
                "properties": {"email": {"type": "string"}},
            });
            let form = || ElicitationRequestParams::Form {
                message: "Fill in".to_string(),
                requested_schema: schema.clone(),
            };

            let aborted = crate::tool::AbortController::default();
            aborted.abort();
            let result = request_sdk_elicitation(&bridge, "docs-server", form(), &aborted).await;
            assert_eq!(result.action, ElicitationAction::Cancel);
            assert!(observed.try_recv().is_err(), "nothing went out");
            assert!(
                bridge
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .is_empty()
            );

            let signal = crate::tool::AbortController::default();
            let aborter = tokio::spawn({
                let (observed, signal) = (observed.clone(), signal.clone());
                async move {
                    let request = next_outbound_control_request(&observed).await;
                    signal.abort();
                    request
                }
            });
            let result = request_sdk_elicitation(&bridge, "docs-server", form(), &signal).await;
            assert_eq!(result.action, ElicitationAction::Cancel);
            let request = aborter.await.unwrap();
            assert_eq!(request["request"]["requested_schema"], schema);
            assert_eq!(request["request"]["mode"], "form");
            let cancel = observed.try_recv().expect("a control_cancel_request");
            assert_eq!(cancel["type"], "control_cancel_request");
            assert_eq!(cancel["request_id"], request["request_id"]);
            assert!(
                bridge
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .is_empty(),
                "the pending entry goes with the cancel"
            );
        });
    }

    /// Maps to: CC `structuredIO.handleElicitation` (`:694-721`) under
    /// `SDKControlElicitationResponseSchema` (`controlSchemas.ts:538-545`),
    /// per CC's own run (`tests/fixtures/oracles/generators/
    /// r10b_elicit_result_oracle.mjs`): a content that is not an object —
    /// a string, an array, `null`, a number — fails the whole answer, which
    /// is a cancel; stray top-level fields are dropped.
    #[test]
    fn sdk_elicitation_answers_follow_the_official_schema() {
        use crate::services::mcp::elicitation_handler::{
            ElicitationRequestParams, elicitation_result_json,
        };
        let records = include_str!("../../tests/fixtures/oracles/elicit-result-2.1.88/cases.jsonl")
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|record| record.get("control").is_some())
            .collect::<Vec<_>>();
        assert_eq!(records.len(), 12);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (bridge, _outbound, observed) = bridge_with_observed_outbound();
            for record in &records {
                let pending = bridge.pending.clone();
                let observed = observed.clone();
                let response = record.get("response").cloned();
                let responder = tokio::spawn(async move {
                    let (request_id, sender) = next_control_request(&observed, &pending).await;
                    let _ = sender
                        .send(ControlResponseInput {
                            request_id,
                            subtype: "success".to_string(),
                            response,
                            error: None,
                        })
                        .await;
                });
                let result = request_sdk_elicitation(
                    &bridge,
                    "docs-server",
                    ElicitationRequestParams::Form {
                        message: "Fill in".to_string(),
                        requested_schema: serde_json::json!({
                            "type": "object",
                            "properties": {"choice": {"type": "string"}},
                        }),
                    },
                    &crate::tool::AbortController::default(),
                )
                .await;
                responder.await.unwrap();
                assert_eq!(
                    elicitation_result_json(&result),
                    record["result"],
                    "{record}"
                );
            }
        });
    }

    /// Maps to: CC `structuredIO.createHookCallback` — a success response
    /// passes hookJSONOutputSchema and comes back verbatim; error subtype,
    /// closed channel, and schema-invalid responses all resolve to `{}`.
    #[test]
    fn sdk_hook_callback_validates_responses_like_official() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (bridge, _outbound, observed) = bridge_with_observed_outbound();
            let respond_with = |bridge: &SdkControlBridge, response: ControlResponseInput| {
                let pending = bridge.pending.clone();
                let observed = observed.clone();
                tokio::spawn(async move {
                    let (_, sender) = next_control_request(&observed, &pending).await;
                    let _ = sender.send(response).await;
                })
            };

            // The callback wrapper threads input/tool_use_id through.
            let callback = create_hook_callback(&bridge, "cb-1".to_string(), Some(30));
            let responder = respond_with(
                &bridge,
                ControlResponseInput {
                    request_id: "hook-1".to_string(),
                    subtype: "success".to_string(),
                    response: Some(serde_json::json!({
                        "decision": "block",
                        "reason": "not now",
                    })),
                    error: None,
                },
            );
            let value = (callback.callback)(
                serde_json::json!({"hook_event_name": "PreToolUse"}),
                Some("tool-1".to_string()),
            )
            .await;
            responder.await.unwrap();
            assert_eq!(value["decision"], "block");
            assert_eq!(value["reason"], "not now");

            // A schema-invalid response resolves to {} (CC's catch).
            let responder = respond_with(
                &bridge,
                ControlResponseInput {
                    request_id: "hook-2".to_string(),
                    subtype: "success".to_string(),
                    response: Some(serde_json::json!({"decision": "maybe"})),
                    error: None,
                },
            );
            let value =
                request_sdk_hook_callback(&bridge, "cb-1", serde_json::json!({}), None).await;
            responder.await.unwrap();
            assert_eq!(value, serde_json::json!({}));
        });
    }

    /// CC has exactly one producer for outbound control requests: every
    /// `subtype` — `can_use_tool` (`:590-602`), `hook_callback` (`:671-680`)
    /// and `elicitation` (`:704-716`) — is built and handed to `sendRequest`,
    /// whose only write is `this.outbound.enqueue(message)` (`:486`).
    ///
    /// Old shape: `request_sdk_hook_callback` and `request_sdk_elicitation`
    /// called `json_line` directly. Production was identical (the default
    /// `emit` IS `json_line`), so nothing was observably wrong — but the two
    /// legs escaped the capture seam, which is why only the permission leg had
    /// wire-level coverage. On the old shape the request never reaches the
    /// sink the responder waits on, so this test hangs to the harness timeout
    /// after `next_outbound_control_request`'s line.
    #[test]
    fn every_sdk_control_request_leaves_through_the_outbound_sink() {
        use crate::services::mcp::elicitation_handler::ElicitationRequestParams;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (bridge, outbound, observed) = bridge_with_observed_outbound();
            let respond_with = |bridge: &SdkControlBridge, response: serde_json::Value| {
                let pending = bridge.pending.clone();
                let observed = observed.clone();
                tokio::spawn(async move {
                    let (request_id, sender) = next_control_request(&observed, &pending).await;
                    let _ = sender
                        .send(ControlResponseInput {
                            request_id,
                            subtype: "success".to_string(),
                            response: Some(response),
                            error: None,
                        })
                        .await;
                })
            };

            let responder = respond_with(&bridge, serde_json::json!({}));
            request_sdk_hook_callback(
                &bridge,
                "cb-1",
                serde_json::json!({"hook_event_name": "PreToolUse"}),
                Some("toolu_1".to_string()),
            )
            .await;
            responder.await.unwrap();

            let responder = respond_with(&bridge, serde_json::json!({"action": "cancel"}));
            request_sdk_elicitation(
                &bridge,
                "docs-server",
                ElicitationRequestParams::Url {
                    message: "Authorize".to_string(),
                    url: "https://example.com/auth".to_string(),
                    elicitation_id: Some("elicit-1".to_string()),
                },
                &crate::tool::AbortController::default(),
            )
            .await;
            responder.await.unwrap();

            let outbound = outbound
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let subtypes = outbound
                .iter()
                .map(|message| {
                    (
                        message["type"].as_str().unwrap_or_default().to_string(),
                        message["request"]["subtype"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string(),
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(
                subtypes,
                vec![
                    ("control_request".to_string(), "hook_callback".to_string()),
                    ("control_request".to_string(), "elicitation".to_string()),
                ],
                "both legs must ride the same sink as can_use_tool: {outbound:?}"
            );
            assert_eq!(outbound[0]["request"]["callback_id"], "cb-1");
            assert_eq!(outbound[0]["request"]["tool_use_id"], "toolu_1");
            assert_eq!(outbound[1]["request"]["mcp_server_name"], "docs-server");
            assert_eq!(outbound[1]["request"]["mode"], "url");
            // `request_id` is the correlation key `sendRequest` keys
            // `pendingRequests` on (`:512`); each request carries its own.
            for message in outbound.iter() {
                let request_id = message["request_id"].as_str().unwrap_or_default();
                assert!(!request_id.is_empty(), "no request_id on {message}");
            }
            assert_ne!(outbound[0]["request_id"], outbound[1]["request_id"]);
        });
    }

    /// Maps to: CC `cli/structuredIO.ts:254-260` — `read()`'s close tail
    /// rejects EVERY entry of `pendingRequests`, so all three registrants are
    /// freed at stdin EOF, each with the value its own caller's catch produces:
    /// the stream-closed deny for `can_use_tool` (`:639-649`), `{}` for
    /// `hook_callback` (`:682-686`) and `{action:'cancel'}` for `elicitation`
    /// (`:718-720`).
    ///
    /// Old shape: nothing called the close tail — the `sdk-stdin-reader` thread
    /// just returned at EOF — so each parked `Sender` kept its channel open and
    /// all three `recv()`s waited FOREVER. An SDK host that closed stdin with a
    /// permission request in flight hung the port where CC terminates it.
    /// That failure mode is a hang: with `close_input`'s body emptied this
    /// test fails at the harness timeout, after `after_eof`'s line.
    #[test]
    fn stdin_eof_frees_every_parked_control_request() {
        use crate::services::mcp::elicitation_handler::{
            ElicitationAction, ElicitationRequestParams,
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            crate::bootstrap::state::clear_registered_hooks();
            crate::utils::hooks::session_hooks::clear_all_session_hooks();
            let (bridge, outbound, observed) = bridge_with_observed_outbound();
            let abort = crate::tool::AbortController::default();

            // Stands in for the reader thread: close once all three requests
            // have gone out (each parks before it is emitted), which is what
            // `run_stream_json`'s `sdk-stdin-reader` does when
            // `next_stream_json_line` returns `None`.
            let closer = {
                let bridge = bridge.clone();
                tokio::spawn(async move {
                    for _ in 0..3 {
                        next_outbound_control_request(&observed).await;
                    }
                    bridge.close_input();
                })
            };

            let request = sdk_test_request();
            let app_store = crate::tool::AppStoreRef::default();
            let elicitation_signal = crate::tool::AbortController::default();
            let (permission, hook, elicitation) = after_eof(async {
                tokio::join!(
                    request_sdk_tool_permission(
                        &bridge,
                        &request,
                        uuid::Uuid::new_v4().to_string(),
                        &abort,
                        None,
                        &app_store,
                    ),
                    request_sdk_hook_callback(
                        &bridge,
                        "cb-1",
                        serde_json::json!({"hook_event_name": "PreToolUse"}),
                        None,
                    ),
                    request_sdk_elicitation(
                        &bridge,
                        "docs-server",
                        ElicitationRequestParams::Form {
                            message: "Fill in".to_string(),
                            requested_schema: serde_json::json!({}),
                        },
                        &elicitation_signal,
                    ),
                )
            })
            .await;
            closer.await.unwrap();
            // CC `:254-260` rejects without deleting; `sendRequest`'s
            // `finally` deletes before the caller's `finally` counts.
            assert!(permission.still_pending.is_none());
            assert_eq!(bridge.pending_permission_requests(), 0);
            let permission = permission.response;

            assert_eq!(
                permission.choice,
                crate::types::permissions::PermissionPromptChoice::Deny
            );
            assert_eq!(
                permission.decision_message.as_deref(),
                Some(
                    "Tool permission request failed: Error: Tool permission stream closed \
                     before response received"
                ),
                "the close tail rejects with that Error and `createCanUseTool`'s catch \
                 (`:639-649`) stringifies it"
            );
            assert_eq!(hook, serde_json::json!({}));
            assert_eq!(elicitation.action, ElicitationAction::Cancel);

            let outbound = outbound
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert_eq!(
                outbound.len(),
                3,
                "all three were sent before the close; the close tail adds no traffic \
                 of its own — CC rejects the promises directly, it does not enqueue \
                 `control_cancel_request`s: {outbound:?}"
            );
            assert!(
                !outbound
                    .iter()
                    .any(|message| message["type"] == "control_cancel_request"),
                "{outbound:?}"
            );
            assert!(
                bridge
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .is_empty()
            );
        });
    }

    /// Maps to: CC `cli/structuredIO.ts:480-482` — past EOF `sendRequest`
    /// throws `new Error('Stream closed')` BEFORE `outbound.enqueue` (`:486`),
    /// so a request raised after the close sends nothing and resolves at once
    /// through the same three catches.
    ///
    /// This is the half of the hang the close tail alone would not reach:
    /// `run_stream_json` awaits a whole `ask()` turn, so a query keeps running
    /// — and keeps asking for permissions — after the reader thread has hit EOF
    /// and gone away. Old shape: each of these three parks on a map with no
    /// remaining producer and never returns, which fails at the harness
    /// timeout after `after_eof`'s line.
    #[test]
    fn control_requests_raised_after_stdin_eof_resolve_without_parking() {
        use crate::services::mcp::elicitation_handler::{
            ElicitationAction, ElicitationRequestParams,
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            crate::bootstrap::state::clear_registered_hooks();
            crate::utils::hooks::session_hooks::clear_all_session_hooks();
            let (bridge, outbound) = bridge_with_captured_outbound();
            bridge.close_input();

            let permission = after_eof(request_sdk_tool_permission(
                &bridge,
                &sdk_test_request(),
                uuid::Uuid::new_v4().to_string(),
                &crate::tool::AbortController::default(),
                None,
                &crate::tool::AppStoreRef::default(),
            ))
            .await
            .response;
            assert_eq!(
                permission.choice,
                crate::types::permissions::PermissionPromptChoice::Deny
            );
            assert_eq!(
                permission.decision_message.as_deref(),
                Some("Tool permission request failed: Error: Stream closed"),
                "CC's guard throws `Stream closed`, not the close tail's message"
            );

            let hook = after_eof(request_sdk_hook_callback(
                &bridge,
                "cb-1",
                serde_json::json!({}),
                None,
            ))
            .await;
            assert_eq!(hook, serde_json::json!({}));

            let elicitation = after_eof(request_sdk_elicitation(
                &bridge,
                "docs-server",
                ElicitationRequestParams::Url {
                    message: "Authorize".to_string(),
                    url: "https://example.com/auth".to_string(),
                    elicitation_id: None,
                },
                &crate::tool::AbortController::default(),
            ))
            .await;
            assert_eq!(elicitation.action, ElicitationAction::Cancel);

            assert!(
                outbound
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .is_empty(),
                "CC's `:480-482` guard sits ahead of `outbound.enqueue` (`:486`), so a \
                 closed stream is never written to"
            );
            assert!(
                bridge
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .is_empty(),
                "and ahead of `pendingRequests.set` (`:512`), so nothing parks"
            );
        });
    }

    /// `callback` as the one PreToolUse hook for Bash, the shape an SDK
    /// host's `initialize` registers it in.
    fn pre_tool_use_callback_config(
        callback: crate::schemas::hooks::HookCallback,
    ) -> crate::schemas::hooks::RegisteredHooks {
        std::collections::HashMap::from([(
            "PreToolUse".to_string(),
            vec![crate::schemas::hooks::RegisteredHookMatcher {
                matcher: Some("Bash".to_string()),
                hooks: vec![crate::schemas::hooks::RegisteredHook::Callback(callback)],
                ..Default::default()
            }],
        )])
    }

    /// The wire form of every attachment among `messages`.
    fn attachment_wires(messages: &[crate::types::message::Message]) -> Vec<serde_json::Value> {
        messages
            .iter()
            .filter_map(|message| match message {
                crate::types::message::Message::Attachment(attachment) => {
                    Some(attachment.attachment.to_wire())
                }
                _ => None,
            })
            .collect()
    }

    fn is_pending(bridge: &SdkControlBridge, request_id: &str) -> bool {
        bridge
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains_key(request_id)
    }

    /// CC `hooks.ts:2147-2161`: on the tool path an SDK callback hook runs
    /// under `createCombinedAbortSignal(signal, { timeoutMs: hook.timeout *
    /// 1000 })`. When that fires, the callback's `sendRequest` rejects and
    /// `createHookCallback`'s catch answers `{}` (`structuredIO.ts:661-689`),
    /// which decides nothing: no stop, no permission result, so the tool goes
    /// on to its permission check. The request leaves `pendingRequests` in
    /// `sendRequest`'s `finally` (`:524-530`), so a host answer that comes
    /// later finds no waiter and goes to the orphan handler (`:376-398`)
    /// instead of failing anything.
    #[test]
    fn an_unanswered_pre_tool_use_callback_settles_empty_at_its_own_timeout_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (bridge, _outbound, observed) = bridge_with_observed_outbound();
            let config = pre_tool_use_callback_config(create_hook_callback(
                &bridge,
                "cb-pre".to_string(),
                Some(1),
            ));
            let request = sdk_test_request();
            let context = crate::tool::ToolUseContext::default();
            // The host reads the request and never answers it.
            let host = tokio::spawn(async move { next_outbound_control_request(&observed).await });
            // A callback that ignored its own timeout would hold this past
            // the harness timeout: nothing else ever answers it.
            eprintln!("structured io: waiting for the callback's own 1-second timeout");
            let prepared =
                crate::services::tools::tool_execution::prepare_permission_request_before_prompt_with_config(
                    &request,
                    &context,
                    Some(&config),
                    Vec::new(),
                    Some(&context.abort_controller),
                )
                .await;
            let sent = host.await.unwrap();

            assert_eq!(sent["request"]["subtype"], "hook_callback");
            assert_eq!(sent["request"]["callback_id"], "cb-pre");
            assert_eq!(sent["request"]["tool_use_id"], "tool-1");
            assert!(
                !prepared.stop_execution,
                "a hook's own timeout aborts only its own signal (`hooks.ts:2196`)"
            );
            assert_eq!(prepared.forced_choice, None);
            assert!(!prepared.force_ask);
            assert_eq!(prepared.request.input, request.input);
            // `{}` is a `hook_success` with no content (`hooks.ts:4874-4893`,
            // `:710-735`): kept in the history, nothing for the model
            // (`messages.ts:4099-4105`).
            let wires = attachment_wires(&prepared.hook_model_messages);
            assert_eq!(wires.len(), 1, "{wires:?}");
            assert_eq!(wires[0]["type"], "hook_success");
            assert_eq!(wires[0]["content"], "");
            assert!(
                prepared.hook_model_messages.iter().all(|message| match message {
                    crate::types::message::Message::Attachment(attachment) =>
                        crate::utils::messages::normalize_attachment_for_api(attachment, None)
                            .is_empty(),
                    _ => false,
                }),
                "`{{}}` yields nothing for the model: {:?}",
                prepared.hook_model_messages
            );
            assert!(
                !is_pending(&bridge, sent["request_id"].as_str().unwrap()),
                "a late answer must find no waiter, so the reader routes it as an orphan"
            );
            assert!(!context.abort_controller.is_aborted());
        });
    }

    /// CC `hooks.ts:2147-2152`: the same combined signal carries the call's
    /// abort, so Escape settles a callback still waiting on its host at once
    /// as `{}` — not at the executor's ten-minute timeout, which is all this
    /// callback has (`TOOL_HOOK_EXECUTION_TIMEOUT_MS`) — and the run, its
    /// signal now aborted, ends the call with `hook_cancelled` and the `stop`
    /// (`toolHooks.ts:581-601`).
    #[test]
    fn escape_settles_a_waiting_pre_tool_use_callback_at_once_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (bridge, _outbound, observed) = bridge_with_observed_outbound();
            let config = pre_tool_use_callback_config(create_hook_callback(
                &bridge,
                "cb-pre".to_string(),
                None,
            ));
            let request = sdk_test_request();
            let context = crate::tool::ToolUseContext::default();
            // The user presses Escape once the host has the request.
            let escape = {
                let abort = context.abort_controller.clone();
                tokio::spawn(async move {
                    let sent = next_outbound_control_request(&observed).await;
                    abort.abort();
                    sent
                })
            };
            // A callback deaf to the abort waits out ten minutes here, past
            // the harness timeout.
            eprintln!("structured io: waiting for Escape to settle the callback");
            let prepared =
                crate::services::tools::tool_execution::prepare_permission_request_before_prompt_with_config(
                    &request,
                    &context,
                    Some(&config),
                    Vec::new(),
                    Some(&context.abort_controller),
                )
                .await;
            let sent = escape.await.unwrap();

            assert!(prepared.stop_execution);
            let wires = attachment_wires(&prepared.hook_model_messages);
            assert_eq!(wires.len(), 2, "{wires:?}");
            assert_eq!(
                wires[0]["type"], "hook_success",
                "the callback itself settled `{{}}` (`hooks.ts:4874-4893`)"
            );
            assert_eq!(
                wires[1],
                serde_json::json!({
                    "type": "hook_cancelled",
                    "hookName": "PreToolUse:Bash",
                    "toolUseID": "tool-1",
                    "hookEvent": "PreToolUse",
                }),
                "the one `hook_cancelled` is the run's (`toolHooks.ts:581-601`)"
            );
            assert!(!is_pending(&bridge, sent["request_id"].as_str().unwrap()));
        });
    }

    /// CC `structuredIO.ts:483-485`: `sendRequest` throws `Request aborted`
    /// before it writes anything when the signal has already aborted, and
    /// ahead of that `executeHooks` returns before running a hook
    /// (`hooks.ts:2015-2017`). Either way the host is sent no
    /// `hook_callback`, and with nothing yielded there is no `stop` either.
    #[test]
    fn an_aborted_call_sends_the_host_no_hook_callback_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (bridge, outbound) = bridge_with_captured_outbound();
            let config = pre_tool_use_callback_config(create_hook_callback(
                &bridge,
                "cb-pre".to_string(),
                None,
            ));
            let context = crate::tool::ToolUseContext::default();
            context.abort_controller.abort();
            let prepared =
                crate::services::tools::tool_execution::prepare_permission_request_before_prompt_with_config(
                    &sdk_test_request(),
                    &context,
                    Some(&config),
                    Vec::new(),
                    Some(&context.abort_controller),
                )
                .await;

            assert!(
                outbound
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .is_empty(),
                "no control_request reaches the host"
            );
            assert!(
                bridge
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .is_empty()
            );
            assert!(!prepared.stop_execution);
            assert!(prepared.hook_model_messages.is_empty());
        });
    }

    /// The deny `createCanUseTool`'s catch makes of a PermissionRequest batch
    /// that threw because a callback answered for `PreToolUse`.
    const WRONG_EVENT_DENY: &str = "Tool permission request failed: Error: Hook returned incorrect event name: expected 'PermissionRequest' but got 'PreToolUse'. Full stdout: {\n  \"hookSpecificOutput\": {\n    \"hookEventName\": \"PreToolUse\"\n  }\n}";

    /// Lets the detached settling of a request the hooks rejected run until
    /// the request leaves the count. A request that never settles leaves the
    /// test to the harness timeout, after this line.
    async fn until_no_permission_request_is_pending(bridge: &SdkControlBridge) {
        eprintln!("structured io: waiting for the rejected request to settle");
        while bridge.pending_permission_requests() != 0 {
            tokio::task::yield_now().await;
        }
    }

    /// CC `structuredIO.ts:798-806` has no catch around the hooks, so a batch
    /// that throws (`hooks.ts:582-590`, a callback naming another event)
    /// rejects `hookPromise` and the race rejects with it: the catch answers
    /// with `Tool permission request failed: Error: …` (`:638-648`). Nothing
    /// aborts the SDK request — there is no `control_cancel_request` — so it
    /// stays in `pendingRequests` until the host answers it or the input
    /// closes (`sendRequest`'s `finally`, `:524-530`).
    #[test]
    fn a_throwing_permission_request_batch_leaves_the_host_request_open_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        crate::services::hooks::test_support::capture_no_settings_hooks();
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            register_permission_request_hook(serde_json::json!({
                "hookSpecificOutput": {"hookEventName": "PreToolUse"}
            }));

            // The host answers once the hooks have rejected.
            let (bridge, outbound, observed) = bridge_with_observed_outbound();
            let SdkToolPermission {
                response,
                still_pending,
            } = request_sdk_tool_permission(
                &bridge,
                &sdk_test_request(),
                uuid::Uuid::new_v4().to_string(),
                &crate::tool::AbortController::default(),
                None,
                &crate::tool::AppStoreRef::default(),
            )
            .await;
            assert_eq!(
                response.choice,
                crate::types::permissions::PermissionPromptChoice::Deny
            );
            assert_eq!(response.decision_message.as_deref(), Some(WRONG_EVENT_DENY));
            assert!(still_pending.is_none());
            assert_eq!(
                bridge.pending_permission_requests(),
                1,
                "the request is still open on the host"
            );
            assert!(
                !outbound
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .iter()
                    .any(|message| message["type"] == "control_cancel_request"),
                "a rejected hook leg aborts nothing"
            );
            let (request_id, sender) = next_control_request(&observed, &bridge.pending).await;
            let _ = sender
                .send(ControlResponseInput {
                    request_id,
                    subtype: "success".to_string(),
                    response: Some(serde_json::json!({"behavior": "allow", "updatedInput": {}})),
                    error: None,
                })
                .await;
            until_no_permission_request_is_pending(&bridge).await;

            // Or the input closes first.
            let (bridge, outbound) = bridge_with_captured_outbound();
            let response = request_sdk_tool_permission(
                &bridge,
                &sdk_test_request(),
                uuid::Uuid::new_v4().to_string(),
                &crate::tool::AbortController::default(),
                None,
                &crate::tool::AppStoreRef::default(),
            )
            .await
            .response;
            assert_eq!(response.decision_message.as_deref(), Some(WRONG_EVENT_DENY));
            assert_eq!(bridge.pending_permission_requests(), 1);
            bridge.close_input();
            until_no_permission_request_is_pending(&bridge).await;
            assert!(
                !outbound
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .iter()
                    .any(|message| message["type"] == "control_cancel_request")
            );
            crate::bootstrap::state::clear_registered_hooks();
        });
    }

    /// CC `structuredIO.ts:818-831`: a hook's "always allow" is persisted
    /// before it is applied, and a persist that throws rejects the hook
    /// promise like a throwing batch does — the same catch deny (`:638-648`),
    /// and again nothing cancels the SDK request.
    #[test]
    fn a_hook_allow_that_fails_to_persist_leaves_the_host_request_open_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        // Test builds write nothing unless told to, so the persist fails.
        let _writes = EnvVarGuard::unset("COMETIX_WRITE_ENABLED");
        crate::services::hooks::test_support::capture_no_settings_hooks();
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            register_permission_request_hook(serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PermissionRequest",
                    "decision": {
                        "behavior": "allow",
                        "updatedPermissions": [{
                            "type": "addRules",
                            "destination": "localSettings",
                            "behavior": "allow",
                            "rules": [{"toolName": "Bash"}]
                        }]
                    }
                }
            }));
            let (bridge, outbound) = bridge_with_captured_outbound();
            let SdkToolPermission {
                response,
                still_pending,
            } = request_sdk_tool_permission(
                &bridge,
                &sdk_test_request(),
                uuid::Uuid::new_v4().to_string(),
                &crate::tool::AbortController::default(),
                None,
                &crate::tool::AppStoreRef::default(),
            )
            .await;
            assert_eq!(
                response.choice,
                crate::types::permissions::PermissionPromptChoice::Deny
            );
            assert_eq!(
                response.decision_message,
                Some(format!(
                    "Tool permission request failed: Error: {}",
                    crate::tools::shared::write_gate::PERMISSION_PERSISTENCE_DISABLED_ERROR
                ))
            );
            assert!(still_pending.is_none());
            assert_eq!(bridge.pending_permission_requests(), 1);
            assert!(
                !outbound
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .iter()
                    .any(|message| message["type"] == "control_cancel_request")
            );
            bridge.close_input();
            until_no_permission_request_is_pending(&bridge).await;
            crate::bootstrap::state::clear_registered_hooks();
        });
    }

    /// CC `structuredIO.ts:650-656`: the session runs again only when no
    /// permission prompt is pending as `canUseTool` settles. After a throwing
    /// batch the SDK request is still pending, so that `finally` sends no
    /// `running` — and its later settling sends none either.
    #[test]
    fn a_rejected_hook_leg_does_not_return_the_session_to_running_like_official() {
        use crate::utils::session_state::set_session_state_changed_listener;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        crate::services::hooks::test_support::capture_no_settings_hooks();
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        set_session_state_changed_listener(Some(std::sync::Arc::new({
            let heard = heard.clone();
            move |state, _| heard.lock().unwrap().push(format!("{state:?}"))
        })));
        let on_permission_prompt: OnPermissionPrompt = std::sync::Arc::new({
            let heard = heard.clone();
            move |details| {
                heard
                    .lock()
                    .unwrap()
                    .push(format!("prompt {}", details.request_id))
            }
        });
        let tool = crate::tools::todo_write_tool::todo_write_tool_schema();
        let input = serde_json::json!({"todos": []});
        let assistant = crate::types::message::AssistantMessage {
            uuid: "assistant".into(),
            timestamp: chrono::Utc::now(),
            content: Vec::new(),
            model: None,
            stop_reason: None,
            usage: None,
        };
        let ask = crate::types::permissions::PermissionDecision::Ask {
            message: "ask".to_string(),
            updated_input: None,
            decision_reason: None,
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_bash_security_check_for_misparsing: false,
            pending_classifier_check: None,
            content_blocks: Vec::new(),
        };
        runtime.block_on(async {
            register_permission_request_hook(serde_json::json!({
                "hookSpecificOutput": {"hookEventName": "PreToolUse"}
            }));
            let (bridge, outbound, observed) = bridge_with_observed_outbound();
            let callback = create_can_use_tool(bridge.clone(), Some(on_permission_prompt));
            let context = crate::tool::ToolUseContext::default();
            callback
                .decide_async(&tool, &input, &context, &assistant, "toolu_1", Some(ask))
                .await
                .unwrap();
            let sent = outbound.lock().unwrap()[0]["request_id"]
                .as_str()
                .unwrap()
                .to_string();
            assert_eq!(
                *heard.lock().unwrap(),
                [format!("prompt {sent}")],
                "no `running` while the request is still pending"
            );
            let (request_id, sender) = next_control_request(&observed, &bridge.pending).await;
            let _ = sender
                .send(ControlResponseInput {
                    request_id,
                    subtype: "success".to_string(),
                    response: Some(serde_json::json!({"behavior": "allow", "updatedInput": {}})),
                    error: None,
                })
                .await;
            until_no_permission_request_is_pending(&bridge).await;
            assert_eq!(*heard.lock().unwrap(), [format!("prompt {sent}")]);
            crate::bootstrap::state::clear_registered_hooks();
        });
        set_session_state_changed_listener(None);
    }
}
