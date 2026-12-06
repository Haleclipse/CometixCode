//! Official teammate inbox polling helper.
//!
//! Maps to: CC `hooks/useInboxPoller.ts`.
//!
//! The TypeScript implementation is a React hook with three responsibilities:
//! polling unread mailbox messages, routing structured swarm protocol messages,
//! and delivering/queuing regular teammate messages. [`use_inbox_poller`] is
//! that hook (its interval, mount poll and delivery effect); the REPL calls it
//! with `handleIncomingPrompt`. A poll reads the mailbox off the render
//! thread and processes what it read on it ([`process_unread_messages`]);
//! that and `deliver_*` read `AppState` once and write it through updaters on
//! `prev` at the points CC calls `setAppState`, so a write another writer
//! makes in between — a mode change, the mailbox attachment marking a message
//! processed, the sandbox ask's pending indicator — survives.

use crate::constants::xml::TEAMMATE_MESSAGE_TAG;
use crate::state::app_state_store::AppState;
use crate::state::store::AppStore;
use crate::types::permissions::{
    MailboxPermissionResponseTarget, PermissionBehavior, PermissionMode, PermissionRuleValue,
    PermissionUpdate, PermissionUpdateDestination, PermissionWorkerBadge, ToolUseConfirm,
};
use crate::utils::permissions::permission_mode::{
    external_permission_mode_from_string, permission_mode_from_string, to_external_permission_mode,
};
use crate::utils::permissions::permission_update::apply_permission_update;
use crate::utils::swarm::constants::TEAM_LEAD_NAME;
use crate::utils::teammate_mailbox::{
    TeammateMessage, TeammateMessageInput, create_plan_approval_response_message,
    is_mode_set_request, is_permission_request, is_permission_response, is_plan_approval_request,
    is_plan_approval_response, is_sandbox_permission_request, is_sandbox_permission_response,
    is_shutdown_approved, is_shutdown_request, is_team_permission_update, mark_messages_as_read,
    read_unread_messages, write_to_mailbox,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Maps to: CC `hooks/useInboxPoller.ts#INBOX_POLL_INTERVAL_MS`.
pub const INBOX_POLL_INTERVAL_MS: u64 = 1000;

/// Maps to: CC `AppState.teamContext.teammates[teammateId]` fields consumed by
/// `useInboxPoller.ts`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxPollerTeammateInfo {
    pub name: String,
    pub agent_type: Option<String>,
    pub color: Option<String>,
    pub tmux_session_name: Option<String>,
    pub tmux_pane_id: Option<String>,
    pub cwd: Option<String>,
    pub worktree_path: Option<String>,
    pub spawned_at: Option<u64>,
}

/// Maps to: CC `AppState.teamContext` consumed by `useInboxPoller.ts`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxPollerTeamContext {
    pub team_name: String,
    pub team_file_path: String,
    pub lead_agent_id: String,
    pub self_agent_id: Option<String>,
    pub self_agent_name: Option<String>,
    pub is_leader: Option<bool>,
    pub self_agent_color: Option<String>,
    pub teammates: BTreeMap<String, InboxPollerTeammateInfo>,
}

/// Maps to: CC `AppState.inbox.messages[number].status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InboxMessageStatus {
    Pending,
    Processing,
    Processed,
}

/// Maps to: CC `AppState.inbox.messages[number]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxQueuedMessage {
    pub id: String,
    pub from: String,
    pub text: String,
    pub timestamp: String,
    pub status: InboxMessageStatus,
    pub color: Option<String>,
    pub summary: Option<String>,
}

/// Maps to: CC `AppState.workerSandboxPermissions.queue[number]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerSandboxPermissionRequest {
    pub request_id: String,
    pub worker_id: String,
    pub worker_name: String,
    pub worker_color: Option<String>,
    pub host: String,
    pub created_at: i64,
}

/// Pane kill side effect requested by leader shutdown approval handling.
/// Maps to: CC `useInboxPoller.ts` shutdown-approved branch calling
/// `backend.killPane(paneId)` after `ensureBackendsRegistered()`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneKillRequest {
    pub agent_id: String,
    pub pane_id: String,
    pub backend_type: Option<String>,
    pub team_name: String,
}

/// Maps to: CC `AppState.inbox`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxState {
    pub messages: Vec<InboxQueuedMessage>,
}

/// Maps to: CC `AppState.workerSandboxPermissions`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerSandboxPermissionsState {
    pub queue: Vec<WorkerSandboxPermissionRequest>,
    pub selected_index: usize,
}

/// Maps to: CC `AppState.pendingWorkerRequest`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingWorkerRequest {
    pub tool_name: String,
    pub tool_use_id: String,
    pub description: String,
}

/// Maps to: CC `AppState.pendingSandboxRequest`. The REPL's sandbox ask
/// callback sets it (`REPL.tsx:2966-2973`); this poller clears it
/// (`useInboxPoller.ts:489-492`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingSandboxRequest {
    pub request_id: String,
    pub host: String,
}

/// Maps to: CC `useInboxPoller.ts:743-790` — what the shutdown-approval
/// `setAppState(prev => …)` closes over: the teammate found in the poll's
/// `teamContext` snapshot and the notice `unassignTeammateTasks` built for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeammateTermination {
    pub teammate_id: String,
    pub notification_message: String,
}

/// Maps to: CC `useInboxPoller.ts:743-790`, the shutdown-approval updater,
/// applied to a copy of `prev`: when `prev`
/// has no teammates or no longer has this one (`:744-745`), nothing — not the
/// task, not the notice; otherwise the teammate leaves `teamContext`, its
/// in-process tasks are marked completed (`:749-765`), and the leader's inbox
/// gets the `teammate_terminated` notice (`:774-788`). Returns whether it
/// applied.
pub fn apply_teammate_termination(
    state: &mut crate::state::app_state_store::AppState,
    termination: &TeammateTermination,
) -> bool {
    let Some(team_context) = state.team_context.as_mut() else {
        return false;
    };
    if !team_context
        .teammates
        .contains_key(&termination.teammate_id)
    {
        return false;
    }
    std::sync::Arc::make_mut(team_context)
        .teammates
        .remove(&termination.teammate_id);
    crate::tasks::in_process_teammate_task::complete_in_process_teammate_tasks_for_agent(
        state,
        &termination.teammate_id,
    );
    std::sync::Arc::make_mut(&mut state.inbox)
        .messages
        .push(InboxQueuedMessage {
            id: uuid::Uuid::new_v4().to_string(),
            from: "system".to_string(),
            text: serde_json::json!({
                "type": "teammate_terminated",
                "message": termination.notification_message,
            })
            .to_string(),
            timestamp: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            status: InboxMessageStatus::Pending,
            color: None,
            summary: None,
        });
    true
}

/// Maps to: CC `useInboxPoller.ts#getAgentNameToPoll` (`:81-105`). An
/// in-process teammate has its own polling (`waitForNextPromptOrShutdown`,
/// `utils/swarm/inProcessRunner.ts`) and never uses this one.
///
/// CC's callers test the name for truthiness (`:145`, `:887`, `:953`,
/// `:962`), so an empty one counts as none here; the lead's empty name falls
/// back to `team-lead` (`leadName || 'team-lead'`, `:102`).
pub fn get_agent_name_to_poll(team_context: Option<&InboxPollerTeamContext>) -> Option<String> {
    if crate::utils::teammate_context::is_in_process_teammate() {
        return None;
    }
    if crate::utils::teammate::is_teammate() {
        return crate::utils::teammate::get_agent_name().filter(|name| !name.is_empty());
    }
    if let Some(team_context) = team_context {
        if crate::utils::teammate::is_team_lead(Some(&team_context.lead_agent_id)) {
            return team_context
                .teammates
                .get(&team_context.lead_agent_id)
                .map(|teammate| teammate.name.clone())
                .filter(|name| !name.is_empty())
                .or_else(|| Some(TEAM_LEAD_NAME.to_string()));
        }
    }
    None
}

/// Maps to: CC local arrays in `useInboxPoller.ts#poll` that separate mailbox
/// protocol messages from regular teammate messages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InboxMessageGroups {
    pub permission_requests: Vec<TeammateMessage>,
    pub permission_responses: Vec<TeammateMessage>,
    pub sandbox_permission_requests: Vec<TeammateMessage>,
    pub sandbox_permission_responses: Vec<TeammateMessage>,
    pub shutdown_requests: Vec<TeammateMessage>,
    pub shutdown_approvals: Vec<TeammateMessage>,
    pub team_permission_updates: Vec<TeammateMessage>,
    pub mode_set_requests: Vec<TeammateMessage>,
    pub plan_approval_requests: Vec<TeammateMessage>,
    pub regular_messages: Vec<TeammateMessage>,
}

/// Maps to: CC `useInboxPoller.ts#poll` message classification loop
/// (`:205-248`). A plan approval response has no bucket: CC handles it before
/// classifying (`:158-195`) and it goes on as a regular message.
pub fn classify_inbox_messages(unread: &[TeammateMessage]) -> InboxMessageGroups {
    let mut groups = InboxMessageGroups::default();
    for message in unread {
        if is_permission_request(&message.text).is_some() {
            groups.permission_requests.push(message.clone());
        } else if is_permission_response(&message.text).is_some() {
            groups.permission_responses.push(message.clone());
        } else if is_sandbox_permission_request(&message.text).is_some() {
            groups.sandbox_permission_requests.push(message.clone());
        } else if is_sandbox_permission_response(&message.text).is_some() {
            groups.sandbox_permission_responses.push(message.clone());
        } else if is_shutdown_request(&message.text).is_some() {
            groups.shutdown_requests.push(message.clone());
        } else if is_shutdown_approved(&message.text).is_some() {
            groups.shutdown_approvals.push(message.clone());
        } else if is_team_permission_update(&message.text).is_some() {
            groups.team_permission_updates.push(message.clone());
        } else if is_mode_set_request(&message.text).is_some() {
            groups.mode_set_requests.push(message.clone());
        } else if is_plan_approval_request(&message.text).is_some() {
            groups.plan_approval_requests.push(message.clone());
        } else {
            groups.regular_messages.push(message.clone());
        }
    }
    groups
}

/// Maps to: CC `useInboxPoller.ts` regular-message XML wrapper.
pub fn format_teammate_messages(messages: &[InboxQueuedMessage]) -> String {
    messages
        .iter()
        .map(|message| {
            let color_attr = message
                .color
                .as_ref()
                .map(|color| format!(" color=\"{}\"", escape_xml_attr(color)))
                .unwrap_or_default();
            let summary_attr = message
                .summary
                .as_ref()
                .map(|summary| format!(" summary=\"{}\"", escape_xml_attr(summary)))
                .unwrap_or_default();
            format!(
                "<{TEAMMATE_MESSAGE_TAG} teammate_id=\"{}\"{color_attr}{summary_attr}>\n{}\n</{TEAMMATE_MESSAGE_TAG}>",
                escape_xml_attr(&message.from),
                message.text
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn escape_xml_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn queued_from_teammate_message(message: &TeammateMessage) -> InboxQueuedMessage {
    InboxQueuedMessage {
        id: uuid::Uuid::new_v4().to_string(),
        from: message.from.clone(),
        text: message.text.clone(),
        timestamp: message.timestamp.clone(),
        status: InboxMessageStatus::Pending,
        color: message.color.clone(),
        summary: message.summary.clone(),
    }
}

/// Maps to: CC `useInboxPoller.ts#poll` props that affect delivery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxPollerConfig {
    pub enabled: bool,
    pub is_loading: bool,
    pub focused_input_dialog: Option<String>,
}

impl Default for InboxPollerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            is_loading: false,
            focused_input_dialog: None,
        }
    }
}

/// Evidence/debug result for one poll.  Maps to the side effects performed in
/// `useInboxPoller.ts#poll`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InboxPollOutcome {
    pub unread_count: usize,
    /// Whether [`poll_inbox_once`] marked anything read.
    #[cfg(test)]
    pub marked_read: bool,
    pub queued_count: usize,
    /// The shutdown approvals' pane kills, for the caller to spawn (CC
    /// `void`s them inline, `:689-713`): spawning them here would run tmux in
    /// unit tests.
    pub pane_kills: Vec<PaneKillRequest>,
    pub permission_request_count: usize,
    pub permission_response_count: usize,
    pub sandbox_permission_request_count: usize,
    pub sandbox_permission_response_count: usize,
    pub shutdown_request_count: usize,
    pub shutdown_approval_count: usize,
    pub plan_approval_request_count: usize,
    pub team_permission_update_count: usize,
    pub mode_set_request_count: usize,
    /// The mailbox writes CC `void`s (`:201` marking the messages read,
    /// `:628` a plan approval's response), for the caller to run off the
    /// render thread; [`poll_inbox_once`] runs them in place.
    pub deferred_writes: Vec<DeferredMailboxWrite>,
}

/// A mailbox write [`process_unread_messages`] leaves to its caller, as CC
/// leaves it to a promise nobody awaits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeferredMailboxWrite {
    /// `markMessagesAsRead(agentName, teamName)`.
    MarkRead {
        agent_name: String,
        team_name: Option<String>,
    },
    /// `writeToMailbox(recipient, message, teamName)`.
    Message {
        recipient: String,
        message: TeammateMessageInput,
        team_name: Option<String>,
    },
}

impl DeferredMailboxWrite {
    /// Runs the write: whether a mark changed anything, or whether a message
    /// was delivered (a failure logged, as CC's `writeToMailbox` logs it).
    pub fn run(self) -> bool {
        match self {
            Self::MarkRead {
                agent_name,
                team_name,
            } => mark_messages_as_read(&agent_name, team_name.as_deref()),
            Self::Message {
                recipient,
                message,
                team_name,
            } => match write_to_mailbox(&recipient, message, team_name.as_deref()) {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!(%error, %recipient, "failed to deliver a mailbox message");
                    false
                }
            },
        }
    }
}

/// What a poll reads the mailbox for, taken before the read: CC's
/// `store.getState()` and `getAgentNameToPoll` (`:143-145`), which the rest of
/// the poll goes on using after its `await`.
#[derive(Clone)]
pub struct InboxRead {
    pub current_app_state: std::sync::Arc<AppState>,
    pub agent_name: String,
    pub team_name: Option<String>,
}

/// Maps to: CC `useInboxPoller.ts#poll` up to its read (`:139-150`): the
/// state and the agent to read the mailbox for, `None` when disabled or with
/// no agent to poll for.
pub fn begin_inbox_read(store: &AppStore, config: &InboxPollerConfig) -> Option<InboxRead> {
    if !config.enabled {
        return None;
    }
    let current_app_state = store.get();
    let team_context = current_app_state.team_context.as_deref();
    let agent_name = get_agent_name_to_poll(team_context)?;
    let team_name = team_context.map(|context| context.team_name.clone());
    Some(InboxRead {
        current_app_state,
        agent_name,
        team_name,
    })
}

/// Maps to: CC `useInboxPoller.ts#poll` (`:139-874`) in one call, for the
/// tests of its processing: the read, the processing and, in place, the
/// writes CC voids — the hook reads off the render thread and runs the
/// writes detached.
#[cfg(test)]
pub fn poll_inbox_once(
    store: &AppStore,
    config: &InboxPollerConfig,
    on_submit_message: &dyn Fn(String) -> bool,
) -> InboxPollOutcome {
    let Some(read) = begin_inbox_read(store, config) else {
        return InboxPollOutcome::default();
    };
    let unread = read_unread_messages(&read.agent_name, read.team_name.as_deref());
    let mut outcome = process_unread_messages(store, config, on_submit_message, &read, unread);
    for write in std::mem::take(&mut outcome.deferred_writes) {
        let mark = matches!(write, DeferredMailboxWrite::MarkRead { .. });
        let changed = write.run();
        if mark {
            outcome.marked_read = changed;
        }
    }
    outcome
}

/// Maps to: CC `useInboxPoller.ts#poll` after its `await readUnreadMessages`
/// (`:150-874`), on the render thread as CC's continuation runs on its event
/// loop. `AppState` is the one read before the read (`:143`), written
/// through updaters on `prev` where CC calls `setAppState`; worker permission
/// requests go to the leader's dialog queue through its bridge (`:259`,
/// `:338-345`). Regular messages go to `on_submit_message` when the session
/// is idle, and are queued when it refuses or the session is busy
/// (`:843-858`). Pane kills and the writes CC voids come back in the outcome
/// for the caller to spawn.
pub fn process_unread_messages(
    store: &AppStore,
    config: &InboxPollerConfig,
    on_submit_message: &dyn Fn(String) -> bool,
    read: &InboxRead,
    unread: Vec<TeammateMessage>,
) -> InboxPollOutcome {
    if unread.is_empty() {
        return InboxPollOutcome::default();
    }
    let current_app_state = &read.current_app_state;
    let agent_name = read.agent_name.as_str();
    let team_context = current_app_state.team_context.as_deref();
    let team_name = read.team_name.as_deref();
    let mark_read = || DeferredMailboxWrite::MarkRead {
        agent_name: agent_name.to_string(),
        team_name: read.team_name.clone(),
    };

    let is_teammate = crate::utils::teammate::is_teammate();
    // `:158-195`: before classifying, over every unread message.
    handle_plan_approval_responses(store, &unread, is_teammate);
    let mut groups = classify_inbox_messages(&unread);
    let is_team_lead = team_context
        .is_some_and(|context| crate::utils::teammate::is_team_lead(Some(&context.lead_agent_id)));

    handle_permission_requests(
        &current_app_state,
        &groups.permission_requests,
        is_team_lead,
    );
    handle_permission_responses(&groups.permission_responses, is_teammate);
    handle_sandbox_permission_requests(store, &groups.sandbox_permission_requests, is_team_lead);
    handle_sandbox_permission_responses(store, &groups.sandbox_permission_responses, is_teammate);
    handle_team_permission_updates(store, &groups.team_permission_updates, is_teammate);
    handle_mode_set_requests(store, team_name, &groups.mode_set_requests, is_teammate);
    let mut deferred_writes = Vec::new();
    handle_plan_approval_requests(
        store,
        &current_app_state,
        &groups.plan_approval_requests,
        is_team_lead,
        &mut groups.regular_messages,
        &mut deferred_writes,
    );
    handle_shutdown_requests(
        &groups.shutdown_requests,
        is_teammate,
        &mut groups.regular_messages,
    );
    let mut pane_kills = Vec::new();
    handle_shutdown_approvals(
        store,
        &mut pane_kills,
        &current_app_state,
        &groups.shutdown_approvals,
        is_team_lead,
        &mut groups.regular_messages,
    );

    let mut outcome = InboxPollOutcome {
        pane_kills,
        unread_count: unread.len(),
        permission_request_count: groups.permission_requests.len(),
        permission_response_count: groups.permission_responses.len(),
        sandbox_permission_request_count: groups.sandbox_permission_requests.len(),
        sandbox_permission_response_count: groups.sandbox_permission_responses.len(),
        shutdown_request_count: groups.shutdown_requests.len(),
        shutdown_approval_count: groups.shutdown_approvals.len(),
        plan_approval_request_count: groups.plan_approval_requests.len(),
        team_permission_update_count: groups.team_permission_updates.len(),
        mode_set_request_count: groups.mode_set_requests.len(),
        deferred_writes,
        ..InboxPollOutcome::default()
    };

    if groups.regular_messages.is_empty() {
        outcome.deferred_writes.push(mark_read());
        return outcome;
    }

    let queued_messages = groups
        .regular_messages
        .iter()
        .map(queued_from_teammate_message)
        .collect::<Vec<_>>();
    let formatted = format_teammate_messages(&queued_messages);
    // `:823-841` `queueMessages`: appended to `prev.inbox`.
    let queue_messages = |messages: Vec<InboxQueuedMessage>| {
        store.replace_with(|state| {
            std::sync::Arc::make_mut(&mut state.inbox)
                .messages
                .extend(messages);
        });
    };
    // `:843-858`: idle, the message is submitted as a new turn, and queued
    // if that is refused (a query already running); busy, it is queued.
    if config.is_loading || config.focused_input_dialog.is_some() || !on_submit_message(formatted) {
        outcome.queued_count = queued_messages.len();
        queue_messages(queued_messages);
    }
    outcome.deferred_writes.push(mark_read());
    outcome
}

/// Maps to: CC `useInboxPoller.ts:876-950`, the effect that delivers pending
/// messages once the session is idle. It reads `AppState` once (`:885`),
/// drops the messages already delivered mid-turn as attachments by id from
/// `prev` (`:897-907`), and once the submit is accepted drops the submitted
/// ones by id from `prev` (`:927-936`) — so a message another writer adds or
/// marks in between keeps its state.
pub fn deliver_pending_messages_when_idle(
    store: &AppStore,
    enabled: bool,
    is_loading: bool,
    focused_input_dialog: Option<&str>,
    on_submit_message: &dyn Fn(String) -> bool,
) {
    if !enabled || is_loading || focused_input_dialog.is_some() {
        return;
    }
    let current_app_state = store.get();
    if get_agent_name_to_poll(current_app_state.team_context.as_deref()).is_none() {
        return;
    }

    let pending = current_app_state
        .inbox
        .messages
        .iter()
        .filter(|message| message.status == InboxMessageStatus::Pending)
        .cloned()
        .collect::<Vec<_>>();
    let processed_ids = current_app_state
        .inbox
        .messages
        .iter()
        .filter(|message| message.status == InboxMessageStatus::Processed)
        .map(|message| message.id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let drop_ids = |ids: std::collections::BTreeSet<String>| {
        store.replace_with(|state| {
            std::sync::Arc::make_mut(&mut state.inbox)
                .messages
                .retain(|message| !ids.contains(&message.id));
        });
    };
    if !processed_ids.is_empty() {
        drop_ids(processed_ids);
    }
    if pending.is_empty() {
        return;
    }
    let formatted = format_teammate_messages(&pending);
    // `:926-941`: only the submitted messages are dropped, and only once
    // the submit is accepted.
    if on_submit_message(formatted) {
        drop_ids(pending.iter().map(|message| message.id.clone()).collect());
    }
}

/// Maps to: CC `useInboxPoller` `Props` (`:109-116`).
#[derive(Clone)]
pub struct UseInboxPollerProps {
    pub enabled: bool,
    pub is_loading: bool,
    pub focused_input_dialog: Option<String>,
    /// CC `onSubmitMessage`: submits a message as a new turn, false when it
    /// is refused (a query already running).
    pub on_submit_message: std::sync::Arc<dyn Fn(String) -> bool + Send + Sync>,
}

/// Test seam: while set, each read the hook starts tells `started` and waits
/// until `released` holds true.
#[cfg(test)]
static READ_HOLD_FOR_TEST: std::sync::Mutex<Option<ReadHold>> = std::sync::Mutex::new(None);

#[cfg(test)]
#[derive(Clone)]
struct ReadHold {
    started: std::sync::mpsc::Sender<()>,
    released: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

#[cfg(test)]
fn hold_read_for_test() {
    let hold = READ_HOLD_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(hold) = hold {
        let _ = hold.started.send(());
        let (released, release) = &*hold.released;
        let mut released = released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*released {
            released = release
                .wait(released)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

/// Test seam: told each time a poll starts a read, on the render thread.
#[cfg(test)]
static POLL_STARTED_FOR_TEST: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>> =
    std::sync::Mutex::new(None);

/// Test seam: told each time a write the hook ran detached has finished.
#[cfg(test)]
static DEFERRED_WRITE_DONE_FOR_TEST: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>> =
    std::sync::Mutex::new(None);

/// One poll's read, on its way back to the render thread.
struct PolledInbox {
    read: InboxRead,
    config: InboxPollerConfig,
    on_submit_message: std::sync::Arc<dyn Fn(String) -> bool + Send + Sync>,
    unread: Vec<TeammateMessage>,
}

/// Runs `work` off the render thread, as CC leaves an awaited read or a
/// `void`ed write to Node, its event loop free meanwhile: on the blocking
/// pool of the runtime for detached work (PORTING A3 — the process
/// runtime, else an ambient multi-thread one), or a thread of its own where
/// there is none. The poller is UI, on no agent's chain, so no async context
/// goes with it (A5).
fn spawn_off_render_thread(work: impl FnOnce() + Send + 'static) {
    match crate::utils::process_runtime::runtime_handle_for_detached_work() {
        Some(handle) => {
            handle.spawn_blocking(work);
        }
        None => {
            std::thread::spawn(work);
        }
    }
}

/// Maps to: CC `useInboxPoller` (`:126-969`): polls the mailbox on an
/// interval while there is an agent to poll for (`:952-954`) and once at
/// mount (`:956-968`), and delivers queued messages when the session turns
/// idle (`:876-950`). The mailbox is read, and the writes CC voids run, off
/// the render thread; the rest of a poll runs on it.
pub fn use_inbox_poller(hooks: &mut iocraft::Hooks, props: UseInboxPollerProps) {
    use iocraft::prelude::*;
    let store = crate::state::app_state::use_app_state_store(hooks);
    // `:136`.
    let inbox_message_count =
        crate::state::app_state::use_app_state(hooks, |state| state.inbox.messages.len());
    // `:139-874`. The read is CC's `await readUnreadMessages`, which leaves
    // the event loop free: here it runs off the render thread, and what it
    // read comes back to the future below, which goes on on the render
    // thread as CC's continuation does, with the props of the poll that
    // started it — CC's `poll` closes over them.
    let (polled_sender, polled) = hooks.use_const(|| {
        let (sender, receiver) = async_channel::unbounded::<PolledInbox>();
        (sender, std::sync::Arc::new(receiver))
    });
    let poll: std::sync::Arc<dyn Fn() + Send + Sync> = {
        let store = store.clone();
        let props = props.clone();
        std::sync::Arc::new(move || {
            let config = InboxPollerConfig {
                enabled: props.enabled,
                is_loading: props.is_loading,
                focused_input_dialog: props.focused_input_dialog.clone(),
            };
            let Some(read) = begin_inbox_read(&store, &config) else {
                return;
            };
            let on_submit_message = std::sync::Arc::clone(&props.on_submit_message);
            let polled_sender = polled_sender.clone();
            #[cfg(test)]
            if let Some(started) = POLL_STARTED_FOR_TEST
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
            {
                let _ = started.send(());
            }
            spawn_off_render_thread(move || {
                #[cfg(test)]
                hold_read_for_test();
                let unread = read_unread_messages(&read.agent_name, read.team_name.as_deref());
                // `:152`.
                if !unread.is_empty() {
                    let _ = polled_sender.try_send(PolledInbox {
                        read,
                        config,
                        on_submit_message,
                        unread,
                    });
                }
            });
        })
    };
    hooks.use_future({
        let store = store.clone();
        async move {
            while let Ok(polled) = polled.recv().await {
                let outcome = process_unread_messages(
                    &store,
                    &polled.config,
                    &*polled.on_submit_message,
                    &polled.read,
                    polled.unread,
                );
                for kill in outcome.pane_kills {
                    crate::utils::swarm::backends::registry::spawn_kill_pane_for_shutdown(
                        kill.backend_type.as_deref(),
                        kill.pane_id,
                        kill.agent_id,
                    );
                }
                for write in outcome.deferred_writes {
                    spawn_off_render_thread(move || {
                        write.run();
                        #[cfg(test)]
                        if let Some(done) = DEFERRED_WRITE_DONE_FOR_TEST
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .as_ref()
                        {
                            let _ = done.send(());
                        }
                    });
                }
            }
        }
    });
    // `:876-950`, keyed as CC's `:942-950`. CC's keys include
    // `onSubmitMessage`, whose identity changes on every REPL render in
    // 2.1.88: the external `useMoreRight` returns new closures each call
    // (`moreright/useMoreRight.tsx:21-25`), which `onQuery` depends on
    // (`REPL.tsx:4076-4083`) and `handleIncomingPrompt` on `onQuery`
    // (`:5376`) — so the delivery re-runs after every render and picks up a
    // pending message once whatever refused it clears. The callback's
    // address stands for that identity: the REPL builds a new `Arc` each
    // render while the previous one is still held, so consecutive renders
    // never share it.
    hooks.use_effect(
        {
            let store = store.clone();
            let props = props.clone();
            move || {
                deliver_pending_messages_when_idle(
                    &store,
                    props.enabled,
                    props.is_loading,
                    props.focused_input_dialog.as_deref(),
                    &*props.on_submit_message,
                );
            }
        },
        (
            props.enabled,
            props.is_loading,
            props.focused_input_dialog.clone(),
            std::sync::Arc::as_ptr(&props.on_submit_message) as *const () as usize,
            inbox_message_count,
        ),
    );
    // `:952-954`.
    let should_poll =
        props.enabled && get_agent_name_to_poll(store.get().team_context.as_deref()).is_some();
    hooks.use_interval(
        {
            let poll = std::sync::Arc::clone(&poll);
            move || poll()
        },
        should_poll.then_some(std::time::Duration::from_millis(INBOX_POLL_INTERVAL_MS)),
    );
    // `:956-968`: once, the first time there is an agent to poll for. CC's
    // effect re-runs on every new `poll` behind its ref; re-running when
    // `should_poll` turns true is the same first poll.
    let has_done_initial_poll = hooks.use_ref(|| false);
    hooks.use_effect(
        {
            let enabled = props.enabled;
            move || {
                let mut has_done_initial_poll = has_done_initial_poll;
                if !enabled || has_done_initial_poll.get() {
                    return;
                }
                if get_agent_name_to_poll(store.get().team_context.as_deref()).is_some() {
                    has_done_initial_poll.set(true);
                    poll();
                }
            }
        },
        (props.enabled, should_poll),
    );
}

/// CC's `setAppState(prev => ({ ...prev, toolPermissionContext:
/// applyPermissionUpdate(prev.toolPermissionContext, update) }))`, the shape
/// of `:171-181`, `:531-545` and `:578-588`.
fn apply_permission_update_to_prev(store: &AppStore, update: &PermissionUpdate) {
    store.replace_with(|state| {
        let next = apply_permission_update(&state.tool_permission_context, update);
        state.set_tool_permission_context(next);
    });
}

/// Maps to: CC `useInboxPoller.ts:158-195`: a teammate whose plan must be
/// approved leaves plan mode when the team lead approves it; a response from
/// anyone else is ignored.
fn handle_plan_approval_responses(store: &AppStore, unread: &[TeammateMessage], is_teammate: bool) {
    if !is_teammate || !crate::utils::teammate::is_plan_mode_required() {
        return;
    }
    for message in unread {
        let Some(parsed) = is_plan_approval_response(&message.text) else {
            continue;
        };
        if message.from != TEAM_LEAD_NAME {
            continue;
        }
        if parsed.get("approved").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let target_mode = parsed
            .get("permissionMode")
            .and_then(Value::as_str)
            .and_then(external_permission_mode_from_string)
            .unwrap_or(PermissionMode::Default);
        apply_permission_update_to_prev(
            store,
            &PermissionUpdate::SetMode {
                destination: PermissionUpdateDestination::Session,
                mode: target_mode,
            },
        );
    }
}

/// Maps to: CC `useInboxPoller.ts:250-363`: a worker's permission request
/// becomes a row of the leader's dialog queue, through the queue setter the
/// REPL registered (`getLeaderToolUseConfirmQueue()`, `:259`); with none, the
/// request is dropped (`:346-350`). The tmux worker's desktop notification
/// (`:353-362`) is not ported.
fn handle_permission_requests(
    current_app_state: &AppState,
    messages: &[TeammateMessage],
    is_team_lead: bool,
) {
    if !is_team_lead {
        return;
    }
    let set_tool_use_confirm_queue =
        crate::utils::swarm::leader_permission_bridge::get_leader_tool_use_confirm_queue();
    let team_name = current_app_state
        .team_context
        .as_ref()
        .map(|context| context.team_name.clone());
    for message in messages {
        let Some(parsed) = is_permission_request(&message.text) else {
            continue;
        };
        let Some(set_tool_use_confirm_queue) = set_tool_use_confirm_queue.as_ref() else {
            continue;
        };
        let Some(tool_name) = parsed.get("tool_name").and_then(Value::as_str) else {
            continue;
        };
        let Some(tool_use_id) = parsed.get("tool_use_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(request_id) = parsed.get("request_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(agent_id) = parsed.get("agent_id").and_then(Value::as_str) else {
            continue;
        };
        let description = parsed
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or(tool_name);
        let input = parsed.get("input").cloned().unwrap_or(Value::Null);
        let input_summary = serde_json::to_string(&input).unwrap_or_else(|_| "{}".to_string());
        let mut request =
            crate::utils::permissions::permissions::mock_permission_request_with_input(
                format!("perm-{tool_use_id}"),
                tool_use_id.to_string(),
                tool_name.to_string(),
                input_summary,
                input,
                current_app_state.tool_permission_context.mode,
            );
        request.description = description.to_string();
        let entry = ToolUseConfirm::new(request)
            // `:279` `assistantMessage: createAssistantMessage({ content: '' })`,
            // whose usage is all zeros (`utils/messages.ts:362-375`).
            .with_assistant_message_usage(Some(crate::types::message::TokenUsage::default()))
            .with_permission_prompt_start_time_ms(chrono::Utc::now().timestamp_millis())
            .with_worker_badge(PermissionWorkerBadge {
                name: agent_id.to_string(),
                color: Some("cyan".to_string()),
            })
            .with_mailbox_response_target(MailboxPermissionResponseTarget {
                worker_name: agent_id.to_string(),
                request_id: request_id.to_string(),
                team_name: team_name.clone(),
            });
        // `:338-345`: a request read again after a failed mark-as-read is
        // already queued.
        let tool_use_id = tool_use_id.to_string();
        set_tool_use_confirm_queue.call(Box::new(move |mut queue| {
            if queue
                .iter()
                .any(|queued| queued.tool_use_id() == tool_use_id)
            {
                return queue;
            }
            queue.push(entry);
            queue
        }));
    }
}

/// Maps to: CC `useInboxPoller.ts:399-462`: a worker's sandbox network
/// request joins the leader's worker sandbox queue, appended to `prev`
/// (`:440-449`). The desktop notification (`:451-460`) is not ported.
fn handle_sandbox_permission_requests(
    store: &AppStore,
    messages: &[TeammateMessage],
    is_team_lead: bool,
) {
    if !is_team_lead {
        return;
    }
    let mut new_sandbox_requests = Vec::new();
    for message in messages {
        let Some(parsed) = is_sandbox_permission_request(&message.text) else {
            continue;
        };
        let Some(host) = parsed.pointer("/hostPattern/host").and_then(Value::as_str) else {
            continue;
        };
        let Some(request_id) = parsed.get("requestId").and_then(Value::as_str) else {
            continue;
        };
        let Some(worker_id) = parsed.get("workerId").and_then(Value::as_str) else {
            continue;
        };
        let Some(worker_name) = parsed.get("workerName").and_then(Value::as_str) else {
            continue;
        };
        new_sandbox_requests.push(WorkerSandboxPermissionRequest {
            request_id: request_id.to_string(),
            worker_id: worker_id.to_string(),
            worker_name: worker_name.to_string(),
            worker_color: parsed
                .get("workerColor")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            host: host.to_string(),
            created_at: parsed
                .get("createdAt")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| chrono::Utc::now().timestamp_millis().max(0)),
        });
    }
    if !new_sandbox_requests.is_empty() {
        store.replace_with(|state| {
            std::sync::Arc::make_mut(&mut state.worker_sandbox_permissions)
                .queue
                .extend(new_sandbox_requests);
        });
    }
}

/// Maps to: CC useInboxPoller permission_response branch —
/// `processMailboxPermissionResponse` (pendingWorkerRequest cleared by callback).
fn handle_permission_responses(messages: &[TeammateMessage], is_teammate: bool) {
    if !is_teammate || messages.is_empty() {
        return;
    }
    for message in messages {
        let Some(parsed) = is_permission_response(&message.text) else {
            continue;
        };
        let Some(request_id) = parsed.get("request_id").and_then(Value::as_str) else {
            continue;
        };
        if !crate::hooks::use_swarm_permission_poller::has_permission_callback(request_id) {
            continue;
        }
        let subtype = parsed
            .get("subtype")
            .and_then(Value::as_str)
            .unwrap_or("error");
        if subtype == "success" {
            let updated_input = parsed.pointer("/response/updated_input").cloned();
            let permission_updates = parsed.pointer("/response/permission_updates").cloned();
            let _ = crate::hooks::use_swarm_permission_poller::process_mailbox_permission_response(
                request_id,
                "approved",
                None,
                updated_input,
                permission_updates.as_ref(),
            );
        } else {
            let feedback = parsed.get("error").and_then(Value::as_str);
            let _ = crate::hooks::use_swarm_permission_poller::process_mailbox_permission_response(
                request_id, "rejected", feedback, None, None,
            );
        }
    }
}

/// Maps to: CC `useInboxPoller.ts:466-494`: a leader's answer to this
/// worker's sandbox request resolves its registered callback, then clears the
/// pending indicator on `prev` (`:489-492`) — whichever request is pending,
/// and only when the answer had a callback.
fn handle_sandbox_permission_responses(
    store: &AppStore,
    messages: &[TeammateMessage],
    is_teammate: bool,
) {
    if !is_teammate || messages.is_empty() {
        return;
    }
    for message in messages {
        let Some(parsed) = is_sandbox_permission_response(&message.text) else {
            continue;
        };
        let Some(request_id) = parsed.get("requestId").and_then(Value::as_str) else {
            continue;
        };
        let host = parsed
            .get("host")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let allow = parsed
            .get("allow")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if crate::hooks::use_swarm_permission_poller::has_sandbox_permission_callback(request_id) {
            let _ = crate::hooks::use_swarm_permission_poller::process_sandbox_permission_response(
                request_id, host, allow,
            );
            store.replace_with(|state| {
                state.pending_sandbox_request = None;
            });
        }
    }
}

/// Maps to: CC `useInboxPoller.ts:497-546`: the team lead's permission update
/// applies to this teammate's context on `prev` (`:531-545`).
fn handle_team_permission_updates(
    store: &AppStore,
    messages: &[TeammateMessage],
    is_teammate: bool,
) {
    if !is_teammate {
        return;
    }
    for message in messages {
        let Some(parsed) = is_team_permission_update(&message.text) else {
            continue;
        };
        let Some(update) = parse_team_permission_add_rules_update(&parsed) else {
            continue;
        };
        apply_permission_update_to_prev(store, &update);
    }
}

/// Maps to: CC `useInboxPoller.ts:512-545`: the update needs truthy
/// `permissionUpdate.rules` and `behavior` (`:512-520`; an empty rule list
/// counts) and applies as `addRules` to the session (`:531-536`), whatever
/// type or destination the message names. `applyPermissionUpdate` files a
/// behavior that is neither `allow` nor `deny` under the ask rules
/// (`PermissionUpdate.ts:78-83`). Deliberate deviation: truthy rules that
/// are not a list are skipped — CC's `rules.map` throws there
/// (`PermissionUpdate.ts:70`), the
/// poll aborts before marking the message read, and every later poll
/// rereads and throws again, wedging the inbox.
fn parse_team_permission_add_rules_update(parsed: &Value) -> Option<PermissionUpdate> {
    let update = parsed.get("permissionUpdate")?;
    let rules = update
        .get("rules")
        .filter(|rules| crate::utils::zod::js_to_boolean(rules))?;
    let behavior = update
        .get("behavior")
        .filter(|behavior| crate::utils::zod::js_to_boolean(behavior))?;
    let behavior = match behavior.as_str() {
        Some("allow") => PermissionBehavior::Allow,
        Some("deny") => PermissionBehavior::Deny,
        _ => PermissionBehavior::Ask,
    };
    let rules = rules
        .as_array()?
        .iter()
        .filter_map(|rule| {
            let tool_name = rule.get("toolName").and_then(Value::as_str)?;
            let rule_content = rule
                .get("ruleContent")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Some(PermissionRuleValue::new(tool_name, rule_content))
        })
        .collect::<Vec<_>>();
    Some(PermissionUpdate::AddRules {
        destination: PermissionUpdateDestination::Session,
        behavior,
        rules,
    })
}

/// Maps to: CC `useInboxPoller.ts:549-596`: the team lead's mode change
/// applies to this teammate on `prev` (`:578-588`), then goes to the team
/// file as the parsed mode (`permissionModeFromString`, `:572`; an unknown
/// one is `default`) so the lead sees it (`:590-595`).
fn handle_mode_set_requests(
    store: &AppStore,
    team_name: Option<&str>,
    messages: &[TeammateMessage],
    is_teammate: bool,
) {
    if !is_teammate {
        return;
    }
    for message in messages {
        if message.from != TEAM_LEAD_NAME {
            continue;
        }
        let Some(parsed) = is_mode_set_request(&message.text) else {
            continue;
        };
        let Some(mode_text) = parsed.get("mode").and_then(Value::as_str) else {
            continue;
        };
        let target_mode = permission_mode_from_string(mode_text);
        apply_permission_update_to_prev(
            store,
            &PermissionUpdate::SetMode {
                destination: PermissionUpdateDestination::Session,
                mode: target_mode,
            },
        );
        if let (Some(team_name), Some(agent_name)) = (
            team_name.filter(|name| !name.is_empty()),
            crate::utils::teammate::get_agent_name().filter(|name| !name.is_empty()),
        ) {
            let _ = crate::utils::swarm::team_helpers::set_member_mode(
                team_name,
                &agent_name,
                crate::utils::permissions::permission_mode::permission_mode_internal_name(
                    target_mode,
                ),
            );
        }
    }
}

/// Maps to: CC `useInboxPoller.ts:599-662`: the team lead auto-approves a
/// teammate's plan, letting it inherit the lead's mode (plan becomes
/// default).
fn handle_plan_approval_requests(
    store: &AppStore,
    current_app_state: &AppState,
    messages: &[TeammateMessage],
    is_team_lead: bool,
    regular_messages: &mut Vec<TeammateMessage>,
    deferred_writes: &mut Vec<DeferredMailboxWrite>,
) {
    if !is_team_lead {
        return;
    }
    let team_name = current_app_state
        .team_context
        .as_ref()
        .map(|context| context.team_name.as_str());
    let leader_mode = to_external_permission_mode(current_app_state.tool_permission_context.mode);
    let mode_to_inherit = if leader_mode == "plan" {
        "default"
    } else {
        leader_mode
    };
    for message in messages {
        let Some(parsed) = is_plan_approval_request(&message.text) else {
            continue;
        };
        let Some(request_id) = parsed.get("requestId").and_then(Value::as_str) else {
            continue;
        };
        let approval =
            create_plan_approval_response_message(request_id, true, None, Some(mode_to_inherit));
        // `:628-636`: `void writeToMailbox(...)`, not awaited — the message
        // goes on below whether or not the write succeeds, and the write is
        // left to the caller.
        deferred_writes.push(DeferredMailboxWrite::Message {
            recipient: message.from.clone(),
            message: TeammateMessageInput {
                from: TEAM_LEAD_NAME.to_string(),
                text: approval.to_string(),
                timestamp: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                color: None,
                summary: None,
            },
            team_name: team_name.map(str::to_string),
        });
        // `:638-652`: an in-process teammate's task stops awaiting approval.
        if let Some(task_id) =
            crate::utils::in_process_teammate_helpers::find_in_process_teammate_task_id(
                &message.from,
                current_app_state,
            )
        {
            crate::utils::in_process_teammate_helpers::handle_plan_approval_response(
                &task_id, &approval, store,
            );
        }
        // `:658-660`: still a regular message, so the model knows what the
        // teammate is doing.
        regular_messages.push(message.clone());
    }
}

fn handle_shutdown_requests(
    messages: &[TeammateMessage],
    is_teammate: bool,
    regular_messages: &mut Vec<TeammateMessage>,
) {
    if is_teammate {
        regular_messages.extend(messages.iter().cloned());
    }
}

/// Maps to: CC `useInboxPoller.ts:677-800`: the team lead removes a teammate
/// that approved its shutdown. The teammate is looked up in the poll's
/// `teamContext` snapshot (`:718-721`), as CC reads `currentAppState`.
fn handle_shutdown_approvals(
    store: &AppStore,
    pane_kills: &mut Vec<PaneKillRequest>,
    current_app_state: &AppState,
    messages: &[TeammateMessage],
    is_team_lead: bool,
    regular_messages: &mut Vec<TeammateMessage>,
) {
    if !is_team_lead {
        return;
    }
    let team_context = current_app_state.team_context.as_deref();
    for message in messages {
        let Some(parsed) = is_shutdown_approved(&message.text) else {
            continue;
        };
        // CC `useInboxPoller.ts:717` — `teammateToRemove &&`: an empty name
        // removes no one, and the message still goes on to the UI (`:798`).
        let teammate_name = parsed
            .get("from")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty());
        let teammate_id = teammate_name.and_then(|name| {
            team_context?
                .teammates
                .iter()
                .find_map(|(id, teammate)| (teammate.name == name).then(|| id.clone()))
        });
        // CC `:689-713`: the pane is killed from the approval alone — both
        // `paneId` and `backendType` present — before and whether or not the
        // teammate is found in `teamContext` (a teammate a subagent spawned
        // never is).
        let pane_id = parsed
            .get("paneId")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty());
        let backend_type = parsed
            .get("backendType")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty());
        if let (Some(pane_id), Some(backend_type)) = (pane_id, backend_type) {
            pane_kills.push(PaneKillRequest {
                agent_id: teammate_id
                    .clone()
                    .or_else(|| teammate_name.map(ToOwned::to_owned))
                    .unwrap_or_default(),
                pane_id: pane_id.to_string(),
                backend_type: Some(backend_type.to_string()),
                team_name: team_context
                    .map(|context| context.team_name.clone())
                    .unwrap_or_default(),
            });
        }
        if let (Some(teammate_name), Some(teammate_id), Some(team_context)) =
            (teammate_name, teammate_id, team_context)
        {
            // CC `useInboxPoller.ts:724-741`: off the team file by id or
            // name, then the teammate's unfinished tasks unassigned and the
            // leader's notice naming them.
            let team_name = team_context.team_name.clone();
            let notification_message = if team_name.is_empty() {
                format!("{teammate_name} has shut down.")
            } else {
                crate::utils::swarm::team_helpers::remove_teammate_from_team_file(
                    &team_name,
                    Some(&teammate_id),
                    Some(teammate_name),
                );
                crate::utils::tasks::unassign_teammate_tasks(
                    &team_name,
                    &teammate_id,
                    teammate_name,
                    crate::utils::tasks::TeammateExitReason::Shutdown,
                )
                .notification_message
            };
            // CC `:743-790`: one `setAppState(prev => …)` drops the teammate,
            // completes its in-process task and queues the notice — all on
            // `prev`, all skipped if `prev` no longer has the teammate.
            let termination = TeammateTermination {
                teammate_id,
                notification_message,
            };
            store.set_state(|prev| {
                let mut next = (**prev).clone();
                if !apply_teammate_termination(&mut next, &termination) {
                    return crate::state::store::UpdateDecision::Same(());
                }
                crate::state::store::UpdateDecision::Replace {
                    next: std::sync::Arc::new(next),
                    result: (),
                }
            });
        }
        regular_messages.push(message.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::teammate::{
        DynamicTeamContext, clear_dynamic_team_context, set_dynamic_team_context,
    };

    fn base_team_context() -> InboxPollerTeamContext {
        let mut teammates = BTreeMap::new();
        teammates.insert(
            "team-lead@alpha".to_string(),
            InboxPollerTeammateInfo {
                name: TEAM_LEAD_NAME.to_string(),
                color: Some("cyan".to_string()),
                ..InboxPollerTeammateInfo::default()
            },
        );
        // CC `TeamCreateTool.ts:194-212`: four keys, no `self*` / `isLeader`.
        InboxPollerTeamContext {
            team_name: "alpha".to_string(),
            team_file_path: "/tmp/alpha/config.json".to_string(),
            lead_agent_id: "team-lead@alpha".to_string(),
            self_agent_id: None,
            self_agent_name: None,
            is_leader: None,
            self_agent_color: None,
            teammates,
        }
    }

    /// A store whose `teamContext` is the alpha team, adjusted by `adjust`.
    fn team_store(adjust: impl FnOnce(&mut AppState)) -> AppStore {
        let mut state = AppState::default();
        state.team_context = Some(std::sync::Arc::new(base_team_context()));
        adjust(&mut state);
        AppStore::new(state, None)
    }

    fn queued(id: &str, status: InboxMessageStatus) -> InboxQueuedMessage {
        InboxQueuedMessage {
            id: id.to_string(),
            from: "worker".to_string(),
            text: id.to_string(),
            timestamp: "t".to_string(),
            status,
            color: None,
            summary: None,
        }
    }

    fn register_reviewer_task(store: &AppStore) -> String {
        let task_id = "task-reviewer".to_string();
        crate::tasks::in_process_teammate_task::register_in_process_teammate_task(
            crate::tasks::in_process_teammate_task::RegisterInProcessTeammateParams {
                task_id: task_id.clone(),
                identity: crate::tasks::in_process_teammate_task::TeammateIdentity {
                    agent_id: "reviewer@alpha".to_string(),
                    agent_name: "reviewer".to_string(),
                    team_name: "alpha".to_string(),
                    color: None,
                    plan_mode_required: true,
                    parent_session_id: "session-parent".to_string(),
                },
                description: "reviewer teammate".to_string(),
                prompt: "review".to_string(),
                selected_agent: None,
                model: None,
                permission_mode: PermissionMode::Plan,
                tool_use_id: None,
                abort_controller: crate::tool::AbortController::default(),
                unregister_cleanup: None,
                spinner_verb: None,
                past_tense_verb: None,
            },
            store,
        );
        task_id
    }

    fn write_message(recipient: &str, from: &str, text: impl Into<String>) {
        write_to_mailbox(
            recipient,
            TeammateMessageInput {
                from: from.to_string(),
                text: text.into(),
                timestamp: "2026-01-01T00:00:00Z".to_string(),
                color: Some("green".to_string()),
                summary: Some("summary".to_string()),
            },
            Some("alpha"),
        )
        .unwrap();
    }

    /// Maps to: CC `useInboxPoller.ts:743-790` — the shutdown-approval updater
    /// works on `prev`: it drops the teammate (a teammate a spawn registered
    /// after the tick read stays), completes the teammate's in-process task
    /// and queues the notice; when `prev` no longer has the teammate — the
    /// TeamsDialog or `killInProcessTeammate` got there first, or TeamDelete
    /// cleared the team — it does none of the three.
    #[test]
    fn a_teammate_termination_applies_to_prev_or_not_at_all() {
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let task_id = "task-worker".to_string();
        crate::tasks::in_process_teammate_task::register_in_process_teammate_task(
            crate::tasks::in_process_teammate_task::RegisterInProcessTeammateParams {
                task_id: task_id.clone(),
                identity: crate::tasks::in_process_teammate_task::TeammateIdentity {
                    agent_id: "worker@alpha".to_string(),
                    agent_name: "worker".to_string(),
                    team_name: "alpha".to_string(),
                    color: None,
                    plan_mode_required: false,
                    parent_session_id: "session-parent".to_string(),
                },
                description: "worker teammate".to_string(),
                prompt: "help".to_string(),
                selected_agent: None,
                model: None,
                permission_mode: PermissionMode::Default,
                tool_use_id: None,
                abort_controller: crate::tool::AbortController::default(),
                unregister_cleanup: None,
                spinner_verb: None,
                past_tense_verb: None,
            },
            &store,
        );
        let mut team_context = base_team_context();
        for (id, name) in [("worker@alpha", "worker"), ("reviewer@alpha", "reviewer")] {
            team_context.teammates.insert(
                id.to_string(),
                InboxPollerTeammateInfo {
                    name: name.to_string(),
                    ..InboxPollerTeammateInfo::default()
                },
            );
        }
        let mut prev = (*store.get()).clone();
        prev.team_context = Some(std::sync::Arc::new(team_context));
        let termination = TeammateTermination {
            teammate_id: "worker@alpha".to_string(),
            notification_message: "worker has shut down.".to_string(),
        };
        let task_status = |state: &crate::state::app_state_store::AppState| {
            crate::tasks::in_process_teammate_task::is_in_process_teammate_task(
                state.tasks.get(&task_id).unwrap(),
            )
            .unwrap()
            .status
            .clone()
        };

        let mut next = prev.clone();
        assert!(apply_teammate_termination(&mut next, &termination));
        let teammates = &next.team_context.as_ref().unwrap().teammates;
        assert!(!teammates.contains_key("worker@alpha"));
        assert!(teammates.contains_key("reviewer@alpha"));
        assert_eq!(task_status(&next), "completed");
        let notice: Value =
            serde_json::from_str(&next.inbox.messages.last().unwrap().text).unwrap();
        assert_eq!(
            notice,
            serde_json::json!({"type": "teammate_terminated", "message": "worker has shut down."})
        );

        // Already gone from `prev`, or the team cleared: nothing at all.
        for mut gone in [next.clone(), {
            let mut cleared = prev.clone();
            cleared.team_context = None;
            cleared
        }] {
            let before = gone.clone();
            assert!(!apply_teammate_termination(&mut gone, &termination));
            assert_eq!(gone.inbox, before.inbox);
            assert_eq!(gone.team_context, before.team_context);
            assert_eq!(task_status(&gone), task_status(&before));
        }
    }

    /// CC `useInboxPoller.ts:81-105`: an in-process teammate (its async
    /// context, `isInProcessTeammate()`) polls nothing; a teammate polls as
    /// itself; the lead polls as its name, or `team-lead` when that is empty.
    #[test]
    fn get_agent_name_to_poll_matches_official_teammate_and_leader_priority() {
        let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        clear_dynamic_team_context();
        assert_eq!(get_agent_name_to_poll(None), None);

        let team_context = Some(base_team_context());
        assert_eq!(
            get_agent_name_to_poll(team_context.as_ref()),
            Some(TEAM_LEAD_NAME.to_string())
        );
        let mut unnamed_lead = base_team_context();
        unnamed_lead
            .teammates
            .get_mut("team-lead@alpha")
            .unwrap()
            .name = String::new();
        assert_eq!(
            get_agent_name_to_poll(Some(&unnamed_lead)),
            Some(TEAM_LEAD_NAME.to_string())
        );
        let in_process = crate::utils::teammate_context::create_teammate_context(
            crate::utils::teammate_context::CreateTeammateContextConfig {
                agent_id: "writer@alpha".to_string(),
                agent_name: "writer".to_string(),
                team_name: "alpha".to_string(),
                color: None,
                plan_mode_required: false,
                parent_session_id: "parent".to_string(),
                abort_controller: crate::tool::AbortController::default(),
            },
        );
        assert_eq!(
            futures::executor::block_on(crate::utils::teammate_context::run_with_teammate_context(
                in_process,
                async { get_agent_name_to_poll(team_context.as_ref()) }
            )),
            None
        );

        set_dynamic_team_context(Some(DynamicTeamContext {
            agent_id: "reviewer@alpha".to_string(),
            agent_name: "reviewer".to_string(),
            team_name: "alpha".to_string(),
            color: Some("green".to_string()),
            plan_mode_required: false,
            parent_session_id: Some("parent".to_string()),
        }));
        assert_eq!(
            get_agent_name_to_poll(team_context.as_ref()),
            Some("reviewer".to_string())
        );
        clear_dynamic_team_context();
    }

    /// An `onSubmitMessage` that records what it is given and answers
    /// `accept`.
    fn submit_recorder(
        accept: bool,
    ) -> (
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        impl Fn(String) -> bool,
    ) {
        let submitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorder = std::sync::Arc::clone(&submitted);
        (submitted, move |formatted| {
            recorder.lock().unwrap().push(formatted);
            accept
        })
    }

    #[test]
    fn poll_queues_busy_regular_messages_then_delivers_when_idle() {
        let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
            .lock()
            .unwrap();
        let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
        clear_dynamic_team_context();

        let store = team_store(|_| {});
        write_message(TEAM_LEAD_NAME, "reviewer", "please inspect src/lib.rs");
        let (submitted, on_submit) = submit_recorder(true);

        let outcome = poll_inbox_once(
            &store,
            &InboxPollerConfig {
                is_loading: true,
                ..InboxPollerConfig::default()
            },
            &on_submit,
        );
        assert_eq!(outcome.unread_count, 1);
        assert_eq!(outcome.queued_count, 1);
        assert!(outcome.marked_read);
        // Busy: no submit, the message queued.
        assert!(submitted.lock().unwrap().is_empty());
        assert_eq!(store.get().inbox.messages.len(), 1);
        assert!(
            crate::utils::teammate_mailbox::read_unread_messages(TEAM_LEAD_NAME, Some("alpha"))
                .is_empty()
        );

        deliver_pending_messages_when_idle(&store, true, false, None, &on_submit);
        let delivered = submitted.lock().unwrap().clone();
        assert_eq!(delivered.len(), 1);
        assert!(delivered[0].contains("<teammate-message teammate_id=\"reviewer\""));
        assert!(delivered[0].contains(" color=\"green\""));
        assert!(delivered[0].contains(" summary=\"summary\""));
        assert!(delivered[0].contains("please inspect src/lib.rs"));
        assert!(store.get().inbox.messages.is_empty());
    }

    /// CC `useInboxPoller.ts:897-907`, `:926-941`: the idle delivery drops
    /// the processed messages and, once its submit is accepted, the submitted
    /// ones, by id from `prev` — a message another writer adds while the
    /// submit runs stays; a refused submit keeps the pending ones.
    #[test]
    fn idle_delivery_drops_processed_and_submitted_messages_by_id_from_prev() {
        let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        clear_dynamic_team_context();
        let store = team_store(|state| {
            state.inbox = std::sync::Arc::new(InboxState {
                messages: vec![
                    queued("pending", InboxMessageStatus::Pending),
                    queued("processed", InboxMessageStatus::Processed),
                ],
            });
        });
        deliver_pending_messages_when_idle(&store, true, false, None, &|_| false);
        assert_eq!(
            store.get().inbox.messages,
            vec![queued("pending", InboxMessageStatus::Pending)]
        );

        // The submit itself starts a turn that queues another message.
        let other_writer = store.clone();
        let on_submit = move |formatted: String| {
            assert!(formatted.contains("pending"));
            other_writer.replace_with(|state| {
                std::sync::Arc::make_mut(&mut state.inbox)
                    .messages
                    .push(queued("arrived", InboxMessageStatus::Pending));
            });
            true
        };
        deliver_pending_messages_when_idle(&store, true, false, None, &on_submit);
        assert_eq!(
            store.get().inbox.messages,
            vec![queued("arrived", InboxMessageStatus::Pending)]
        );
    }

    #[test]
    fn refused_idle_submit_keeps_a_regular_message_queued_beside_a_permission_request() {
        // CC `:843-858`: when `onSubmitMessage` (REPL `handleIncomingPrompt`)
        // refuses — a typed prompt/bash command is queued — the teammate
        // message stays in the inbox for the idle delivery; it is never
        // marked read and dropped.
        let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
            .lock()
            .unwrap();
        let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
        clear_dynamic_team_context();

        let store = team_store(|_| {});
        let request = crate::utils::teammate_mailbox::create_permission_request_message(
            "perm-1",
            "reviewer@alpha",
            "Bash",
            "toolu_perm",
            "Run tests",
            serde_json::json!({"command": "cargo test"}),
            Vec::new(),
        );
        write_message(TEAM_LEAD_NAME, "reviewer", request.to_string());
        write_message(TEAM_LEAD_NAME, "reviewer", "please inspect src/lib.rs");
        let (submitted, refuse) = submit_recorder(false);

        let outcome = poll_inbox_once(&store, &InboxPollerConfig::default(), &refuse);
        assert_eq!(outcome.permission_request_count, 1);
        // Asked once, refused.
        assert_eq!(submitted.lock().unwrap().len(), 1);
        assert_eq!(outcome.queued_count, 1);
        let inbox = store.get().inbox.clone();
        assert!(
            inbox
                .messages
                .iter()
                .any(|message| message.text.contains("please inspect src/lib.rs")),
            "the refused message waits in the inbox: {:?}",
            inbox.messages
        );
    }

    /// CC `useInboxPoller.ts:250-351`: a worker's permission request becomes
    /// a row of the leader's dialog queue through the registered setter,
    /// once — the same request read twice is already queued (`:338-345`).
    #[test]
    fn leader_permission_requests_queue_tool_use_confirm_with_worker_mailbox_target() {
        let _bridge_lock =
            crate::utils::swarm::leader_permission_bridge::TEST_LEADER_PERMISSION_BRIDGE_LOCK
                .lock()
                .unwrap();
        let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
            .lock()
            .unwrap();
        let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
        clear_dynamic_team_context();
        let leader = crate::utils::swarm::leader_permission_bridge::test_leader_queue();
        crate::utils::swarm::leader_permission_bridge::register_leader_tool_use_confirm_queue(
            leader.setter.clone(),
        );

        let store = team_store(|_| {});
        let request = crate::utils::teammate_mailbox::create_permission_request_message(
            "perm-1",
            "reviewer@alpha",
            "Bash",
            "toolu_perm",
            "Run tests",
            serde_json::json!({"command": "cargo test"}),
            Vec::new(),
        );
        write_message(TEAM_LEAD_NAME, "reviewer", request.to_string());
        write_message(TEAM_LEAD_NAME, "reviewer", request.to_string());

        let outcome = poll_inbox_once(&store, &InboxPollerConfig::default(), &|_| true);
        crate::utils::swarm::leader_permission_bridge::unregister_leader_tool_use_confirm_queue();
        assert_eq!(outcome.permission_request_count, 2);
        assert!(outcome.marked_read);
        let queue = leader.queue.lock().unwrap().clone();
        assert_eq!(queue.len(), 1);
        let queued = &queue[0];
        assert_eq!(queued.request.tool_name, "Bash");
        assert_eq!(queued.request.tool_use_id, "toolu_perm");
        assert_eq!(queued.request.description, "Run tests");
        assert_eq!(
            queued
                .worker_badge
                .as_ref()
                .map(|badge| badge.name.as_str()),
            Some("reviewer@alpha")
        );
        assert_eq!(
            queued.mailbox_response_target.as_ref().map(|target| (
                target.worker_name.as_str(),
                target.request_id.as_str(),
                target.team_name.as_deref()
            )),
            Some(("reviewer@alpha", "perm-1", Some("alpha")))
        );
        // `:279` `createAssistantMessage({ content: '' })`: an all-zero usage.
        assert_eq!(
            queued.assistant_message_usage,
            Some(crate::types::message::TokenUsage::default())
        );
    }

    #[test]
    fn leader_shutdown_approval_queues_pane_kill_and_removes_teammate() {
        // In the order the other holders take them: the team lock before the
        // task lock, the task lock before the mailbox and teammate locks.
        let _team_lock = crate::utils::swarm::team_helpers::TEST_TEAM_HELPERS_LOCK
            .lock()
            .unwrap();
        let _task_lock = crate::utils::tasks::TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
            .lock()
            .unwrap();
        let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        let _env_lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-inbox-shutdown-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _config_guard = crate::utils::test_env::EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        // Team file and mailboxes on disk under the scratch root; the
        // mailbox write also checks the session write gate.
        let _io_guard = crate::utils::test_env::EnvVarGuard::set("COMETIX_TEST_TEAM_FILE_IO", "1");
        let _write_guard = crate::utils::test_env::EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
        clear_dynamic_team_context();
        // CC `:727-730` removes by id or by name: both reviewers go, the
        // writer stays.
        let mut team = crate::utils::swarm::team_helpers::create_team_record(
            "alpha".to_string(),
            None,
            Some(TEAM_LEAD_NAME.to_string()),
            None,
            "/tmp".to_string(),
        );
        for (name, agent_id) in [
            ("reviewer", "reviewer@alpha"),
            ("reviewer", "reviewer-2@alpha"),
            ("writer", "writer@alpha"),
        ] {
            team.members
                .push(crate::utils::swarm::team_helpers::TeamMemberRecord {
                    agent_id: agent_id.to_string(),
                    name: name.to_string(),
                    agent_type: None,
                    model: None,
                    prompt: None,
                    color: None,
                    plan_mode_required: None,
                    joined_at_ms: 1,
                    tmux_pane_id: "%1".to_string(),
                    cwd: "/tmp".to_string(),
                    worktree_path: None,
                    session_id: None,
                    subscriptions: Vec::new(),
                    backend_type: Some("tmux".to_string()),
                    is_active: None,
                    mode: None,
                });
        }
        crate::utils::swarm::team_helpers::write_team_record_result(team).unwrap();
        // The reviewer's unfinished task (CC `useInboxPoller.ts:734-741`).
        crate::utils::tasks::create_task(
            "alpha",
            crate::utils::tasks::NewTaskData {
                subject: "Review the diff".to_string(),
                description: String::new(),
                active_form: None,
                status: "in_progress".to_string(),
                owner: Some("reviewer".to_string()),
                blocks: Vec::new(),
                blocked_by: Vec::new(),
                metadata: None,
            },
        )
        .unwrap();

        let store = team_store(|state| {
            let mut context = base_team_context();
            context.teammates.insert(
                "reviewer@alpha".to_string(),
                InboxPollerTeammateInfo {
                    name: "reviewer".to_string(),
                    color: Some("green".to_string()),
                    tmux_pane_id: Some("%42".to_string()),
                    ..InboxPollerTeammateInfo::default()
                },
            );
            state.team_context = Some(std::sync::Arc::new(context));
        });
        let approval = crate::utils::teammate_mailbox::create_shutdown_approved_message(
            "shutdown-1",
            "reviewer",
            Some("%99"),
            Some("tmux"),
        );
        write_message(TEAM_LEAD_NAME, "reviewer", approval.to_string());

        let outcome = poll_inbox_once(&store, &InboxPollerConfig::default(), &|_| true);
        assert_eq!(outcome.shutdown_approval_count, 1);
        assert!(
            !store
                .get()
                .team_context
                .as_ref()
                .unwrap()
                .teammates
                .contains_key("reviewer@alpha")
        );
        assert_eq!(outcome.pane_kills.len(), 1);
        assert_eq!(outcome.pane_kills[0].agent_id, "reviewer@alpha");
        assert_eq!(outcome.pane_kills[0].pane_id, "%99");
        assert_eq!(outcome.pane_kills[0].backend_type.as_deref(), Some("tmux"));
        let members = crate::utils::swarm::team_helpers::read_team_file("alpha")
            .unwrap()
            .members
            .into_iter()
            .map(|member| member.agent_id)
            .collect::<Vec<_>>();
        assert!(members.contains(&"writer@alpha".to_string()), "{members:?}");
        assert!(
            !members.iter().any(|id| id.starts_with("reviewer")),
            "{members:?}"
        );
        // CC `:734-787`: the task goes back unowned, and the updater queues
        // the leader's notice naming it.
        let task = crate::utils::tasks::get_task("alpha", "1").unwrap();
        assert_eq!((task.status.as_str(), task.owner), ("pending", None));
        let notices = store
            .get()
            .inbox
            .messages
            .iter()
            .filter_map(|message| {
                let notice: Value = serde_json::from_str(&message.text).ok()?;
                (notice["type"] == "teammate_terminated").then(|| notice["message"].clone())
            })
            .collect::<Vec<_>>();
        assert_eq!(
            notices,
            vec![Value::String("reviewer has shut down. 1 task(s) were unassigned: #1 \"Review the diff\". Use TaskList to check availability and TaskUpdate with owner to reassign them to idle teammates.".to_string())]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// CC `useInboxPoller.ts:599-662`: the lead auto-approves a plan,
    /// letting the teammate inherit its mode (plan becomes default), clears
    /// an in-process teammate's awaiting-approval state (`:638-652`), and
    /// still passes the request on as a regular message (`:658-660`).
    #[test]
    fn leader_auto_approves_plan_requests_and_submits_context_message() {
        let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
            .lock()
            .unwrap();
        let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
        clear_dynamic_team_context();

        let store = team_store(|state| {
            let mut context = (*state.tool_permission_context).clone();
            context.mode = PermissionMode::Plan;
            state.set_tool_permission_context(context);
        });
        let task_id = register_reviewer_task(&store);
        crate::utils::in_process_teammate_helpers::set_awaiting_plan_approval(
            &task_id, &store, true,
        );
        let awaiting = || {
            crate::tasks::in_process_teammate_task::is_in_process_teammate_task(
                store.get().tasks.get(&task_id).unwrap(),
            )
            .unwrap()
            .awaiting_plan_approval
        };
        assert!(awaiting());
        let request = crate::utils::teammate_mailbox::create_plan_approval_request_message(
            "reviewer",
            "plan-1",
            "/tmp/plan.md",
            "## Plan",
        );
        write_message(TEAM_LEAD_NAME, "reviewer", request.to_string());
        let (submitted, on_submit) = submit_recorder(true);

        let outcome = poll_inbox_once(&store, &InboxPollerConfig::default(), &on_submit);
        assert_eq!(outcome.plan_approval_request_count, 1);
        assert!(!awaiting());
        assert!(submitted.lock().unwrap().iter().any(|formatted| {
            formatted.contains("plan_approval_request")
                && formatted.contains("teammate_id=\"reviewer\"")
        }));
        let reviewer_messages =
            crate::utils::teammate_mailbox::read_mailbox("reviewer", Some("alpha"));
        assert_eq!(reviewer_messages.len(), 1);
        let approval = is_plan_approval_response(&reviewer_messages[0].text).unwrap();
        assert_eq!(
            approval.get("approved").and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(
            approval.get("permissionMode").and_then(Value::as_str),
            Some("default")
        );
    }

    #[test]
    fn teammate_applies_mode_and_team_permission_updates() {
        let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
            .lock()
            .unwrap();
        let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
        clear_dynamic_team_context();
        set_dynamic_team_context(Some(DynamicTeamContext {
            agent_id: "reviewer@alpha".to_string(),
            agent_name: "reviewer".to_string(),
            team_name: "alpha".to_string(),
            color: Some("green".to_string()),
            plan_mode_required: true,
            parent_session_id: Some("parent".to_string()),
        }));

        let store = team_store(|_| {});
        let mode_set = crate::utils::teammate_mailbox::create_mode_set_request_message(
            "acceptEdits",
            TEAM_LEAD_NAME,
        );
        write_message("reviewer", TEAM_LEAD_NAME, mode_set.to_string());
        // CC `:531-536` applies the rules to the session whatever destination
        // the message names.
        let team_update = serde_json::json!({
            "type": "team_permission_update",
            "permissionUpdate": {
                "type": "addRules",
                "rules": [{"toolName": "Edit", "ruleContent": "/tmp"}],
                "behavior": "allow",
                "destination": "localSettings"
            },
            "directoryPath": "/tmp",
            "toolName": "Edit"
        });
        write_message("reviewer", TEAM_LEAD_NAME, team_update.to_string());
        let plan_response =
            create_plan_approval_response_message("plan-2", true, None, Some("dontAsk"));
        write_message("reviewer", TEAM_LEAD_NAME, plan_response.to_string());
        let (submitted, on_submit) = submit_recorder(true);

        let outcome = poll_inbox_once(&store, &InboxPollerConfig::default(), &on_submit);
        assert_eq!(outcome.mode_set_request_count, 1);
        assert_eq!(outcome.team_permission_update_count, 1);
        // CC handles plan approval responses before mode-set requests in the
        // same poll pass, so the later team-lead mode change wins.
        let permission_context = store.get().tool_permission_context.clone();
        assert_eq!(permission_context.mode, PermissionMode::AcceptEdits);
        let allow_rules = permission_context
            .always_allow_rules
            .get(&crate::types::permissions::PermissionRuleSource::Session)
            .cloned()
            .unwrap_or_default();
        assert!(allow_rules.contains(&PermissionRuleValue::new("Edit", Some("/tmp".to_string()))));
        // The plan approval response is no protocol bucket: it goes on as a
        // regular message (`:158-195`, `:205-248`).
        let submitted = submitted.lock().unwrap().clone();
        assert!(
            submitted
                .iter()
                .any(|formatted| formatted.contains("plan_approval_response")),
            "{submitted:?}"
        );
        clear_dynamic_team_context();
    }

    /// CC `useInboxPoller.ts:158-195`: a teammate whose plan must be approved
    /// takes the mode the lead's approval names; a response from anyone else,
    /// or to a teammate that needs no approval, changes nothing.
    #[test]
    fn a_plan_approval_from_the_lead_sets_the_teammates_mode_like_official() {
        let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
            .lock()
            .unwrap();
        let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        let response =
            create_plan_approval_response_message("plan-1", true, None, Some("acceptEdits"))
                .to_string();
        let mode_after = |plan_mode_required: bool, from: &str| {
            crate::utils::teammate_mailbox::clear_mailboxes_for_test();
            set_dynamic_team_context(Some(DynamicTeamContext {
                agent_id: "reviewer@alpha".to_string(),
                agent_name: "reviewer".to_string(),
                team_name: "alpha".to_string(),
                color: None,
                plan_mode_required,
                parent_session_id: Some("parent".to_string()),
            }));
            let store = team_store(|_| {});
            write_message("reviewer", from, response.clone());
            poll_inbox_once(&store, &InboxPollerConfig::default(), &|_| true);
            store.get().tool_permission_context.mode
        };
        assert_eq!(
            mode_after(true, TEAM_LEAD_NAME),
            PermissionMode::AcceptEdits
        );
        assert_eq!(mode_after(true, "writer"), PermissionMode::Default);
        assert_eq!(mode_after(false, TEAM_LEAD_NAME), PermissionMode::Default);
        clear_dynamic_team_context();
    }

    /// CC `useInboxPoller.ts:512-536`, `PermissionUpdate.ts:78-83`: truthy
    /// rules and behavior make an `addRules` on the session — whatever type
    /// or destination the message names, an empty list included — and a
    /// behavior that is neither allow nor deny files under ask.
    #[test]
    fn team_permission_updates_parse_like_official() {
        let parse = |update: Value| {
            parse_team_permission_add_rules_update(&serde_json::json!({
                "permissionUpdate": update,
            }))
        };
        let rules = serde_json::json!([{"toolName": "Edit", "ruleContent": "/tmp"}]);
        let add_rules = |behavior, rules| PermissionUpdate::AddRules {
            destination: PermissionUpdateDestination::Session,
            behavior,
            rules,
        };
        let edit = vec![PermissionRuleValue::new("Edit", Some("/tmp".to_string()))];
        assert_eq!(
            parse(serde_json::json!({
                "type": "removeRules",
                "rules": rules,
                "behavior": "deny",
                "destination": "userSettings",
            })),
            Some(add_rules(PermissionBehavior::Deny, edit.clone()))
        );
        assert_eq!(
            parse(serde_json::json!({"rules": [], "behavior": "allow"})),
            Some(add_rules(PermissionBehavior::Allow, Vec::new()))
        );
        assert_eq!(
            parse(serde_json::json!({"rules": rules, "behavior": "sometimes"})),
            Some(add_rules(PermissionBehavior::Ask, edit))
        );
        assert_eq!(
            parse(serde_json::json!({"rules": rules, "behavior": ""})),
            None
        );
        assert_eq!(parse(serde_json::json!({"behavior": "allow"})), None);
        // The deliberate deviation: truthy rules that are not a list.
        assert_eq!(
            parse(serde_json::json!({"rules": {"toolName": "Edit"}, "behavior": "allow"})),
            None
        );
    }

    /// CC writes through updaters on `prev` (`:824`, `:440`): what another
    /// writer changes while the poll runs — here, while the leader's queue
    /// setter takes the permission request — survives the poll's own writes:
    /// the mailbox attachment marking a message processed, and a worker
    /// sandbox ask setting its pending indicator from the proxy thread.
    #[test]
    fn another_writers_changes_during_a_poll_survive_its_writes() {
        let _bridge_lock =
            crate::utils::swarm::leader_permission_bridge::TEST_LEADER_PERMISSION_BRIDGE_LOCK
                .lock()
                .unwrap();
        let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
            .lock()
            .unwrap();
        let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
        clear_dynamic_team_context();
        let store = team_store(|state| {
            state.inbox = std::sync::Arc::new(InboxState {
                messages: vec![queued("kept", InboxMessageStatus::Pending)],
            });
        });
        let other_writer = store.clone();
        crate::utils::swarm::leader_permission_bridge::register_leader_tool_use_confirm_queue(
            crate::utils::swarm::leader_permission_bridge::SetToolUseConfirmQueueFn::new(
                move |updater| {
                    let _ = updater(Vec::new());
                    other_writer.replace_with(|state| {
                        std::sync::Arc::make_mut(&mut state.inbox).messages[0].status =
                            InboxMessageStatus::Processed;
                        state.pending_sandbox_request =
                            Some(std::sync::Arc::new(PendingSandboxRequest {
                                request_id: "sandbox-1".to_string(),
                                host: "api.example.com".to_string(),
                            }));
                    });
                },
            ),
        );
        let request = crate::utils::teammate_mailbox::create_permission_request_message(
            "perm-1",
            "reviewer@alpha",
            "Bash",
            "toolu_perm",
            "Run tests",
            serde_json::json!({"command": "cargo test"}),
            Vec::new(),
        );
        write_message(TEAM_LEAD_NAME, "reviewer", request.to_string());
        write_message(TEAM_LEAD_NAME, "reviewer", "please inspect src/lib.rs");

        let outcome = poll_inbox_once(
            &store,
            &InboxPollerConfig {
                is_loading: true,
                ..InboxPollerConfig::default()
            },
            &|_| true,
        );
        crate::utils::swarm::leader_permission_bridge::unregister_leader_tool_use_confirm_queue();
        assert_eq!(outcome.queued_count, 1);
        let state = store.get();
        assert_eq!(state.inbox.messages.len(), 2);
        assert_eq!(state.inbox.messages[0].id, "kept");
        assert_eq!(
            state.inbox.messages[0].status,
            InboxMessageStatus::Processed
        );
        assert!(
            state.inbox.messages[1]
                .text
                .contains("please inspect src/lib.rs")
        );
        assert_eq!(
            state
                .pending_sandbox_request
                .as_ref()
                .map(|pending| pending.request_id.as_str()),
            Some("sandbox-1")
        );
    }

    /// CC `useInboxPoller.ts:399-449`: a worker's sandbox request is appended
    /// to the leader's queue on `prev`.
    #[test]
    fn leader_sandbox_requests_append_to_the_worker_sandbox_queue() {
        let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
            .lock()
            .unwrap();
        let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
        clear_dynamic_team_context();
        let earlier = WorkerSandboxPermissionRequest {
            request_id: "sandbox-0".to_string(),
            worker_id: "writer@alpha".to_string(),
            worker_name: "writer".to_string(),
            worker_color: None,
            host: "earlier.example.com".to_string(),
            created_at: 1,
        };
        let store = team_store(|state| {
            state.worker_sandbox_permissions = std::sync::Arc::new(WorkerSandboxPermissionsState {
                queue: vec![earlier.clone()],
                selected_index: 0,
            });
        });
        let request = crate::utils::teammate_mailbox::create_sandbox_permission_request_message(
            "sandbox-1",
            "reviewer@alpha",
            "reviewer",
            None,
            "api.example.com",
        );
        write_message(TEAM_LEAD_NAME, "reviewer", request.to_string());

        poll_inbox_once(&store, &InboxPollerConfig::default(), &|_| true);
        let queue = store.get().worker_sandbox_permissions.queue.clone();
        assert_eq!(queue.len(), 2);
        assert_eq!(queue[0], earlier);
        assert_eq!(
            (queue[1].request_id.as_str(), queue[1].host.as_str()),
            ("sandbox-1", "api.example.com")
        );
    }

    /// CC `useInboxPoller.ts:466-494`: an answer with a registered callback
    /// resolves it and clears the pending indicator, whichever request it
    /// names; an answer without one leaves the indicator alone.
    #[test]
    fn a_sandbox_answer_with_a_callback_clears_the_pending_indicator_like_official() {
        let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
            .lock()
            .unwrap();
        let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        let _callback_lock = crate::hooks::use_swarm_permission_poller::TEST_PENDING_CALLBACKS_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        crate::hooks::use_swarm_permission_poller::clear_sandbox_permission_callbacks_for_test();
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
        set_dynamic_team_context(Some(DynamicTeamContext {
            agent_id: "reviewer@alpha".to_string(),
            agent_name: "reviewer".to_string(),
            team_name: "alpha".to_string(),
            color: None,
            plan_mode_required: false,
            parent_session_id: Some("parent".to_string()),
        }));
        let pending = || {
            Some(std::sync::Arc::new(PendingSandboxRequest {
                request_id: "sandbox-pending".to_string(),
                host: "pending.example.com".to_string(),
            }))
        };
        let store = team_store(|state| state.pending_sandbox_request = pending());
        let answer = |request_id: &str| {
            crate::utils::teammate_mailbox::create_sandbox_permission_response_message(
                request_id,
                "api.example.com",
                true,
            )
            .to_string()
        };

        // No callback for this answer: the indicator stays.
        write_message("reviewer", TEAM_LEAD_NAME, answer("sandbox-stray"));
        poll_inbox_once(&store, &InboxPollerConfig::default(), &|_| true);
        assert_eq!(store.get().pending_sandbox_request, pending());

        let (tx, rx) = async_channel::bounded(1);
        crate::hooks::use_swarm_permission_poller::register_sandbox_permission_callback(
            crate::hooks::use_swarm_permission_poller::SandboxPermissionResponseCallback {
                request_id: "sandbox-1".to_string(),
                host: "api.example.com".to_string(),
                resolve: std::sync::Arc::new(move |allow| {
                    let _ = tx.try_send(allow);
                }),
            },
        );
        write_message("reviewer", TEAM_LEAD_NAME, answer("sandbox-1"));
        poll_inbox_once(&store, &InboxPollerConfig::default(), &|_| true);
        assert_eq!(rx.try_recv().ok(), Some(true));
        assert_eq!(store.get().pending_sandbox_request, None);
        clear_dynamic_team_context();
    }

    mod hook {
        use super::*;
        use crate::utils::test_render::{KeyBatch, play_keys};
        use iocraft::prelude::*;

        #[derive(Default, Props)]
        struct InboxPollerProbeProps {
            loading: bool,
            refusing: bool,
        }

        /// The lead of the alpha team running `use_inbox_poller`: `i` ends
        /// the loading, `n` queues another pending message in the inbox, `r`
        /// makes the submit stop refusing. It draws how many messages were
        /// submitted.
        #[component]
        fn InboxPollerProbe(
            mut hooks: Hooks,
            props: &InboxPollerProbeProps,
        ) -> impl Into<AnyElement<'static>> {
            let store = crate::state::app_state::use_app_state_store(&mut hooks);
            let initial_loading = props.loading;
            let mut is_loading = hooks.use_state(move || initial_loading);
            let initial_refusing = props.refusing;
            let mut refusing = hooks.use_state(move || initial_refusing);
            let submitted = hooks.use_state(|| 0usize);
            hooks.use_terminal_events(move |event| {
                let TerminalEvent::Key(key) = event else {
                    return;
                };
                if key.kind != KeyEventKind::Press {
                    return;
                }
                match key.code {
                    KeyCode::Char('i') => is_loading.set(false),
                    KeyCode::Char('r') => refusing.set(false),
                    KeyCode::Char('n') => store.replace_with(|state| {
                        std::sync::Arc::make_mut(&mut state.inbox)
                            .messages
                            .push(queued("queued-later", InboxMessageStatus::Pending));
                    }),
                    _ => {}
                }
            });
            use_inbox_poller(
                &mut hooks,
                UseInboxPollerProps {
                    enabled: true,
                    is_loading: is_loading.get(),
                    focused_input_dialog: None,
                    on_submit_message: std::sync::Arc::new(move |_formatted| {
                        if refusing.get() {
                            return false;
                        }
                        let mut submitted = submitted;
                        submitted.set(submitted.get() + 1);
                        true
                    }),
                },
            );
            element!(Text(content: format!("submitted={}", submitted.get())))
        }

        fn probe(store: &AppStore, loading: bool, refusing: bool) -> AnyElement<'static> {
            element! {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(move || {
                        element!(InboxPollerProbe(loading, refusing)).into_any()
                    }),
                )
            }
            .into_any()
        }

        fn press(code: char) -> Vec<TerminalEvent> {
            vec![TerminalEvent::Key(KeyEvent::new(
                KeyEventKind::Press,
                KeyCode::Char(code),
            ))]
        }

        /// Reads the probe's frames until one shows at least `count`
        /// submissions — at least, as a read the interval started beside the
        /// one under test may submit the same unread message again, which
        /// CC's unguarded polls do too.
        async fn submitted_at_least(
            frames: &mut (impl futures::Stream<Item = iocraft::Canvas> + Unpin),
            count: usize,
        ) {
            use futures::StreamExt;
            eprintln!("inbox poller probe: waiting for submitted>={count}");
            loop {
                let frame = frames.next().await.expect("the probe ended").to_string();
                let submitted = frame
                    .split("submitted=")
                    .nth(1)
                    .and_then(|rest| rest.split_whitespace().next())
                    .and_then(|number| number.parse::<usize>().ok());
                if submitted.is_some_and(|submitted| submitted >= count) {
                    return;
                }
            }
        }

        /// CC `useInboxPoller.ts:956-968`: the hook polls once at mount,
        /// without waiting for its interval. The mount poll's effect runs
        /// before the first frame is drawn, and the interval's first tick is
        /// armed only after it (iocraft `use_effect`, `use_interval`), so a
        /// read started by then is the mount poll's; its message is submitted
        /// once the read comes back.
        #[test]
        fn the_hook_polls_once_at_mount_like_official() {
            let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
                .lock()
                .unwrap();
            let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
                .lock()
                .unwrap();
            crate::utils::teammate_mailbox::clear_mailboxes_for_test();
            clear_dynamic_team_context();
            write_message(TEAM_LEAD_NAME, "reviewer", "please inspect src/lib.rs");
            let store = team_store(|_| {});
            let (started_sender, started) = std::sync::mpsc::channel();
            *POLL_STARTED_FOR_TEST.lock().unwrap() = Some(started_sender);

            let mut app = probe(&store, false, false);
            let mut frames = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(futures::stream::pending()).with_size(80, 4),
            ));
            futures::executor::block_on(async {
                use futures::StreamExt;
                frames.next().await.expect("the first frame");
                started
                    .try_recv()
                    .expect("the mount poll started a read before the first frame");
                submitted_at_least(&mut frames, 1).await;
            });
            *POLL_STARTED_FOR_TEST.lock().unwrap() = None;
        }

        /// The mailbox read is CC's `await` (`:147`), which leaves the event
        /// loop free: while the reads are held up, the session still renders
        /// and takes keys — `n` queues a message the delivery submits — and
        /// the read's message is submitted once they end; the write CC voids
        /// (`:864`) then marks it read off the render thread.
        #[test]
        fn a_held_up_mailbox_read_does_not_hold_up_the_session() {
            let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
                .lock()
                .unwrap();
            let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
                .lock()
                .unwrap();
            crate::utils::teammate_mailbox::clear_mailboxes_for_test();
            clear_dynamic_team_context();
            write_message(TEAM_LEAD_NAME, "reviewer", "please inspect src/lib.rs");
            let store = team_store(|_| {});
            let (started_sender, started) = std::sync::mpsc::channel();
            let released =
                std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
            *READ_HOLD_FOR_TEST.lock().unwrap() = Some(ReadHold {
                started: started_sender,
                released: std::sync::Arc::clone(&released),
            });
            let (written_sender, written) = std::sync::mpsc::channel();
            *DEFERRED_WRITE_DONE_FOR_TEST.lock().unwrap() = Some(written_sender);

            let (keys, events) = async_channel::unbounded();
            let mut app = probe(&store, false, false);
            let mut frames = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(80, 4),
            ));
            futures::executor::block_on(async {
                submitted_at_least(&mut frames, 0).await;
                eprintln!("inbox poller probe: waiting for the mount poll's read to start");
                started.recv().expect("the mount poll reads the mailbox");
                for key in press('n') {
                    keys.send(key).await.unwrap();
                }
                submitted_at_least(&mut frames, 1).await;
                *released.0.lock().unwrap() = true;
                released.1.notify_all();
                submitted_at_least(&mut frames, 2).await;
                eprintln!("inbox poller probe: waiting for the mark-read write");
                written.recv().expect("the read messages are marked read");
            });
            *READ_HOLD_FOR_TEST.lock().unwrap() = None;
            *DEFERRED_WRITE_DONE_FOR_TEST.lock().unwrap() = None;
            assert!(
                crate::utils::teammate_mailbox::read_unread_messages(TEAM_LEAD_NAME, Some("alpha"))
                    .is_empty()
            );
        }

        /// CC `useInboxPoller.ts:876-950`: the delivery effect submits the
        /// queued messages when the session turns idle, and again when the
        /// inbox grows while idle; while busy it submits nothing.
        #[test]
        fn the_hook_delivers_when_the_session_turns_idle_and_when_the_inbox_grows() {
            let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
                .lock()
                .unwrap();
            let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
                .lock()
                .unwrap();
            crate::utils::teammate_mailbox::clear_mailboxes_for_test();
            clear_dynamic_team_context();
            let store = team_store(|state| {
                state.inbox = std::sync::Arc::new(InboxState {
                    messages: vec![queued("queued-first", InboxMessageStatus::Pending)],
                });
            });

            let played = play_keys(
                probe(&store, true, false),
                (80, 4),
                vec![
                    KeyBatch::new(press('i')),
                    KeyBatch::after("submitted=1", press('n')),
                    KeyBatch::after("submitted=2", Vec::new()),
                ],
            );
            // The counter only grows, so `submitted=0` once the mount has
            // settled means the busy mount delivered nothing.
            let busy = played.settled[0].to_string();
            assert!(busy.contains("submitted=0"), "{busy}");
            let last = played.frames.last().unwrap().to_string();
            assert!(last.contains("submitted=2"), "{last}");
            assert!(store.get().inbox.messages.is_empty());
        }

        /// CC `useInboxPoller.ts:942-950` keys the delivery on
        /// `onSubmitMessage`, whose identity changes on every REPL render, so
        /// a message the submit refused is delivered on the next render after
        /// the refusal clears, though idleness, the dialog and the inbox
        /// length are unchanged.
        #[test]
        fn the_hook_delivers_a_refused_message_once_the_refusal_clears() {
            let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
                .lock()
                .unwrap();
            let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
                .lock()
                .unwrap();
            crate::utils::teammate_mailbox::clear_mailboxes_for_test();
            clear_dynamic_team_context();
            let store = team_store(|state| {
                state.inbox = std::sync::Arc::new(InboxState {
                    messages: vec![queued("queued-first", InboxMessageStatus::Pending)],
                });
            });

            let played = play_keys(
                probe(&store, false, true),
                (80, 4),
                vec![KeyBatch::new(press('r'))],
            );
            let refused = played.settled[0].to_string();
            assert!(refused.contains("submitted=0"), "{refused}");
            let last = played.frames.last().unwrap().to_string();
            assert!(last.contains("submitted=1"), "{last}");
            assert!(store.get().inbox.messages.is_empty());
        }
    }
}
