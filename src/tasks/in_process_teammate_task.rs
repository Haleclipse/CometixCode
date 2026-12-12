//! In-process teammate task state and its AppState mutations.
//!
//! Maps to:
//! - CC `tasks/InProcessTeammateTask/types.ts`
//! - CC `tasks/InProcessTeammateTask/InProcessTeammateTask.tsx`
//!
//! The task lives whole in `AppState.tasks` as
//! [`TaskState::InProcessTeammate`]; every write goes through the store its
//! caller passes — CC's `setAppState`, which every task function receives —
//! and every read takes the `tasks` map, as CC's queries do.

use crate::state::store::{AppStore, UpdateDecision};
use crate::tasks::types::TaskState;
use crate::tool::AbortController;
use crate::tools::agent_tool::load_agents_dir::AgentDefinition;
use crate::types::message::{AssistantContent, Message, UserContent, UserMessage};
use crate::types::permissions::PermissionMode;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Maps to CC `tasks/InProcessTeammateTask/types.ts#TeammateIdentity`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeammateIdentity {
    pub agent_id: String,
    pub agent_name: String,
    pub team_name: String,
    pub color: Option<String>,
    pub plan_mode_required: bool,
    pub parent_session_id: String,
}

/// Maps to CC `tasks/InProcessTeammateTask/types.ts#TEAMMATE_MESSAGES_UI_CAP`.
pub const TEAMMATE_MESSAGES_UI_CAP: usize = 50;

/// One of CC's `onIdleCallbacks` (`types.ts:71`, `() => void`), compared by
/// handle identity.
#[derive(Clone)]
pub struct IdleCallback(pub Arc<dyn Fn() + Send + Sync>);

impl std::fmt::Debug for IdleCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IdleCallback")
    }
}

impl PartialEq for IdleCallback {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// CC's `task.onIdleCallbacks?.forEach(cb => cb())` at each place a teammate
/// goes idle or ends (`inProcessRunner.ts:1322`, `:1433`, `:1484`,
/// `spawnInProcess.ts:265`), which then sets `onIdleCallbacks: []`.
fn call_idle_callbacks(task: &mut InProcessTeammateTaskState) {
    for callback in std::mem::take(&mut task.on_idle_callbacks) {
        (callback.0)();
    }
}

/// Maps to CC `tasks/InProcessTeammateTask/types.ts#InProcessTeammateTaskState`.
///
/// `PartialEq` is hand-written so the abort controllers compare by handle
/// identity (their own `==` compares the abort flag), which lets the type be
/// `Eq` — `TaskState` must stay `Eq` for `Arc<TaskState>` comparisons to
/// check pointer identity first.
#[derive(Clone, Debug)]
pub struct InProcessTeammateTaskState {
    pub task_id: String,
    pub task_type: String,
    pub status: String,
    pub description: String,
    pub tool_use_id: Option<String>,
    pub start_time_ms: u64,
    pub end_time_ms: Option<u64>,
    /// Maps to: CC `Task.ts:53` `TaskStateBase.totalPausedMs?: number` — time the
    /// teammate spent parked on a permission prompt, which every elapsed-time
    /// reader subtracts (`TeammateSpinnerLine.tsx:143`,
    /// `InProcessTeammateDetailDialog.tsx:39`, `CoordinatorAgentStatus.tsx:177`,
    /// `AsyncAgentDetailDialog.tsx:41`). Written only by
    /// [`record_teammate_permission_wait_ms`].
    pub total_paused_ms: Option<u64>,
    pub output_file: String,
    pub output_offset: u64,
    pub notified: bool,

    pub identity: TeammateIdentity,
    pub prompt: String,
    pub model: Option<String>,
    pub selected_agent: Option<AgentDefinition>,
    pub abort_controller: Option<AbortController>,
    pub current_work_abort_controller: Option<AbortController>,
    /// Maps to CC `unregisterCleanup?: () => void` (`types.ts:38`): the
    /// process-exit cleanup registered at spawn (`spawnInProcess.ts:182-186`).
    pub unregister_cleanup: Option<Arc<crate::utils::cleanup_registry::CleanupRegistration>>,
    pub awaiting_plan_approval: bool,
    pub permission_mode: PermissionMode,
    pub error: Option<String>,
    pub result: Option<crate::tools::agent_tool::AgentOutput>,
    pub progress: Option<crate::tasks::local_agent_task::AgentProgress>,
    pub messages: Vec<Message>,
    pub in_progress_tool_use_ids: std::collections::HashSet<String>,
    pub pending_user_messages: Vec<String>,
    pub spinner_verb: Option<String>,
    pub past_tense_verb: Option<String>,
    pub is_idle: bool,
    pub shutdown_requested: bool,
    /// CC `onIdleCallbacks` (`types.ts:71`): what waits for this teammate to
    /// go idle (`waitForTeammatesToBecomeIdle`, `utils/teammate.ts:238-291`).
    pub on_idle_callbacks: Vec<IdleCallback>,
    pub last_reported_tool_count: usize,
    pub last_reported_token_count: u64,
}

fn same_controller(a: &Option<AbortController>, b: &Option<AbortController>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.same_identity(b),
        (None, None) => true,
        _ => false,
    }
}

impl PartialEq for InProcessTeammateTaskState {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            task_id,
            task_type,
            status,
            description,
            tool_use_id,
            start_time_ms,
            end_time_ms,
            total_paused_ms,
            output_file,
            output_offset,
            notified,
            identity,
            prompt,
            model,
            selected_agent,
            abort_controller,
            current_work_abort_controller,
            unregister_cleanup,
            awaiting_plan_approval,
            permission_mode,
            error,
            result,
            progress,
            messages,
            in_progress_tool_use_ids,
            pending_user_messages,
            spinner_verb,
            past_tense_verb,
            is_idle,
            shutdown_requested,
            on_idle_callbacks,
            last_reported_tool_count,
            last_reported_token_count,
        } = self;
        *task_id == other.task_id
            && *task_type == other.task_type
            && *status == other.status
            && *description == other.description
            && *tool_use_id == other.tool_use_id
            && *start_time_ms == other.start_time_ms
            && *end_time_ms == other.end_time_ms
            && *total_paused_ms == other.total_paused_ms
            && *output_file == other.output_file
            && *output_offset == other.output_offset
            && *notified == other.notified
            && *identity == other.identity
            && *prompt == other.prompt
            && *model == other.model
            && *selected_agent == other.selected_agent
            && same_controller(abort_controller, &other.abort_controller)
            && same_controller(
                current_work_abort_controller,
                &other.current_work_abort_controller,
            )
            && *unregister_cleanup == other.unregister_cleanup
            && *awaiting_plan_approval == other.awaiting_plan_approval
            && *permission_mode == other.permission_mode
            && *error == other.error
            && *result == other.result
            && *progress == other.progress
            && *messages == other.messages
            && *in_progress_tool_use_ids == other.in_progress_tool_use_ids
            && *pending_user_messages == other.pending_user_messages
            && *spinner_verb == other.spinner_verb
            && *past_tense_verb == other.past_tense_verb
            && *is_idle == other.is_idle
            && *shutdown_requested == other.shutdown_requested
            && *on_idle_callbacks == other.on_idle_callbacks
            && *last_reported_tool_count == other.last_reported_tool_count
            && *last_reported_token_count == other.last_reported_token_count
    }
}

impl Eq for InProcessTeammateTaskState {}

/// The task-state construction shared by CC's two creators: in-process
/// (`utils/swarm/spawnInProcess.ts:157-186`) and pane-backed
/// (`tools/shared/spawnMultiAgent.ts:786-817`). Each creates its own abort
/// controller; only the in-process one registers an exit cleanup.
#[derive(Clone, Debug)]
pub struct RegisterInProcessTeammateParams {
    pub task_id: String,
    pub identity: TeammateIdentity,
    pub description: String,
    pub prompt: String,
    pub selected_agent: Option<AgentDefinition>,
    pub model: Option<String>,
    pub permission_mode: PermissionMode,
    pub tool_use_id: Option<String>,
    pub abort_controller: AbortController,
    pub unregister_cleanup: Option<Arc<crate::utils::cleanup_registry::CleanupRegistration>>,
    /// CC `spawnInProcess.ts:171-172` picks both; the pane-backed creator
    /// leaves them unset.
    pub spinner_verb: Option<String>,
    pub past_tense_verb: Option<String>,
}

fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis().max(0) as u64
}

/// Maps to CC `Task.ts#isTerminalTaskStatus`.
pub fn is_terminal_task_status(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "killed")
}

/// Maps to CC `types.ts#isInProcessTeammateTask`: the narrowing guard over
/// an `AppState.tasks` entry.
pub fn is_in_process_teammate_task(task: &TaskState) -> Option<&InProcessTeammateTaskState> {
    match task {
        TaskState::InProcessTeammate(task) => Some(task),
        _ => None,
    }
}

/// `{ ...task, messages }`: `task` with `messages` in place of its own. CC's
/// spread copies references; cloning the old messages (up to
/// [`TEAMMATE_MESSAGES_UI_CAP`], tool results included) only to drop them
/// would be a full copy per streamed message, inside the store's turn.
fn with_messages(
    task: &InProcessTeammateTaskState,
    messages: Vec<Message>,
) -> InProcessTeammateTaskState {
    let InProcessTeammateTaskState {
        task_id,
        task_type,
        status,
        description,
        tool_use_id,
        start_time_ms,
        end_time_ms,
        total_paused_ms,
        output_file,
        output_offset,
        notified,
        identity,
        prompt,
        model,
        selected_agent,
        abort_controller,
        current_work_abort_controller,
        unregister_cleanup,
        awaiting_plan_approval,
        permission_mode,
        error,
        result,
        progress,
        messages: _,
        in_progress_tool_use_ids,
        pending_user_messages,
        spinner_verb,
        past_tense_verb,
        is_idle,
        shutdown_requested,
        on_idle_callbacks,
        last_reported_tool_count,
        last_reported_token_count,
    } = task;
    InProcessTeammateTaskState {
        task_id: task_id.clone(),
        task_type: task_type.clone(),
        status: status.clone(),
        description: description.clone(),
        tool_use_id: tool_use_id.clone(),
        start_time_ms: *start_time_ms,
        end_time_ms: *end_time_ms,
        total_paused_ms: *total_paused_ms,
        output_file: output_file.clone(),
        output_offset: *output_offset,
        notified: *notified,
        identity: identity.clone(),
        prompt: prompt.clone(),
        model: model.clone(),
        selected_agent: selected_agent.clone(),
        abort_controller: abort_controller.clone(),
        current_work_abort_controller: current_work_abort_controller.clone(),
        unregister_cleanup: unregister_cleanup.clone(),
        awaiting_plan_approval: *awaiting_plan_approval,
        permission_mode: *permission_mode,
        error: error.clone(),
        result: result.clone(),
        progress: progress.clone(),
        messages,
        in_progress_tool_use_ids: in_progress_tool_use_ids.clone(),
        pending_user_messages: pending_user_messages.clone(),
        spinner_verb: spinner_verb.clone(),
        past_tense_verb: past_tense_verb.clone(),
        is_idle: *is_idle,
        shutdown_requested: *shutdown_requested,
        on_idle_callbacks: on_idle_callbacks.clone(),
        last_reported_tool_count: *last_reported_tool_count,
        last_reported_token_count: *last_reported_token_count,
    }
}

/// Maps to CC `updateTaskState<InProcessTeammateTaskState>(taskId,
/// setAppState, updater)` (`utils/task/framework.ts:48-72`). The updater
/// receives the stored state and returns `None` for CC's `return task` — the
/// same reference, so nothing is written and nobody is notified. A task that
/// is not in `AppState.tasks` (`:54-57`), or is not a teammate, is left alone:
/// an evicted teammate is never written back.
pub(crate) fn update_task_state(
    task_id: &str,
    store: &AppStore,
    updater: impl FnOnce(&InProcessTeammateTaskState) -> Option<InProcessTeammateTaskState>,
) {
    crate::utils::task::framework::update_task_state(task_id, store, |task| {
        match is_in_process_teammate_task(task).and_then(updater) {
            Some(next) => Arc::new(TaskState::InProcessTeammate(next)),
            None => Arc::clone(task),
        }
    });
}

/// Maps to CC `types.ts#appendCappedMessage`.
pub fn append_capped_message<T: Clone>(prev: &[T], item: T) -> Vec<T> {
    if prev.is_empty() {
        return vec![item];
    }
    if prev.len() >= TEAMMATE_MESSAGES_UI_CAP {
        let mut next = prev[prev.len() - (TEAMMATE_MESSAGES_UI_CAP - 1)..].to_vec();
        next.push(item);
        return next;
    }
    let mut next = prev.to_vec();
    next.push(item);
    next
}

/// Maps to CC `registerTask(taskState, setAppState)` for a teammate task built
/// by either creator (`spawnInProcess.ts:191`, `spawnMultiAgent.ts:819`);
/// `store` is that creator's `setAppState`.
pub fn register_in_process_teammate_task(
    params: RegisterInProcessTeammateParams,
    store: &AppStore,
) -> InProcessTeammateTaskState {
    let state = InProcessTeammateTaskState {
        task_id: params.task_id.clone(),
        task_type: "in_process_teammate".to_string(),
        status: "running".to_string(),
        description: params.description,
        tool_use_id: params.tool_use_id,
        start_time_ms: now_ms(),
        end_time_ms: None,
        // CC `createTaskStateBase` (`Task.ts:108-125`) leaves `totalPausedMs`
        // undefined; every reader is `?? 0`.
        total_paused_ms: None,
        output_file: crate::utils::task::disk_output::get_task_output_path(&params.task_id)
            .display()
            .to_string(),
        output_offset: 0,
        notified: false,
        identity: params.identity,
        prompt: params.prompt,
        model: params.model,
        selected_agent: params.selected_agent,
        abort_controller: Some(params.abort_controller),
        current_work_abort_controller: None,
        unregister_cleanup: params.unregister_cleanup,
        awaiting_plan_approval: false,
        permission_mode: params.permission_mode,
        error: None,
        result: None,
        progress: None,
        messages: Vec::new(),
        in_progress_tool_use_ids: Default::default(),
        pending_user_messages: Vec::new(),
        spinner_verb: params.spinner_verb,
        past_tense_verb: params.past_tense_verb,
        is_idle: false,
        shutdown_requested: false,
        on_idle_callbacks: Vec::new(),
        last_reported_tool_count: 0,
        last_reported_token_count: 0,
    };
    // CC `:191` `registerTask(taskState, setAppState)`.
    crate::utils::task::framework::register_task(
        TaskState::InProcessTeammate(state.clone()),
        store,
    );
    state
}

/// Maps to CC `InProcessTeammateTask.tsx#requestTeammateShutdown(taskId,
/// setAppState)` (`:40-54`).
pub fn request_teammate_shutdown(task_id: &str, store: &AppStore) -> bool {
    let mut requested = false;
    update_task_state(task_id, store, |task| {
        if task.status != "running" || task.shutdown_requested {
            return None;
        }
        requested = true;
        Some(InProcessTeammateTaskState {
            shutdown_requested: true,
            ..task.clone()
        })
    });
    requested
}

/// Maps to CC `utils/swarm/inProcessRunner.ts` compaction branch
/// `updateTaskState(taskId, task => ({ ...task, messages: [...] }))`.
pub fn replace_teammate_messages(task_id: &str, messages: Vec<Message>, store: &AppStore) -> bool {
    let mut replaced = false;
    update_task_state(task_id, store, |task| {
        if task.status != "running" {
            return None;
        }
        replaced = true;
        Some(with_messages(task, messages))
    });
    replaced
}

/// Maps to CC `InProcessTeammateTask.tsx#appendTeammateMessage(taskId, message,
/// setAppState)` (`:60-75`).
pub fn append_teammate_message(task_id: &str, message: Message, store: &AppStore) -> bool {
    let mut appended = false;
    update_task_state(task_id, store, |task| {
        if task.status != "running" {
            return None;
        }
        appended = true;
        Some(with_messages(
            task,
            append_capped_message(&task.messages, message),
        ))
    });
    appended
}

/// Maps to CC `utils/swarm/inProcessRunner.ts` per-turn running update.
pub fn mark_teammate_running(
    task_id: &str,
    current_work: Option<AbortController>,
    store: &AppStore,
) -> bool {
    let mut marked = false;
    update_task_state(task_id, store, |task| {
        if is_terminal_task_status(&task.status) {
            return None;
        }
        marked = true;
        Some(InProcessTeammateTaskState {
            status: "running".to_string(),
            is_idle: false,
            current_work_abort_controller: current_work,
            ..task.clone()
        })
    });
    marked
}

/// Maps to CC `utils/swarm/inProcessRunner.ts:1279-1284` — an unconditional
/// `{ ...task, currentWorkAbortController: undefined }`. Returns whether the
/// task was there to write.
pub fn clear_teammate_current_work(task_id: &str, store: &AppStore) -> bool {
    let mut cleared = false;
    update_task_state(task_id, store, |task| {
        cleared = true;
        Some(InProcessTeammateTaskState {
            current_work_abort_controller: None,
            ..task.clone()
        })
    });
    cleared
}

/// Maps to CC `utils/swarm/inProcessRunner.ts:1232-1272` — the per-message
/// update inside the `runAgent(...)` loop: one `updateTaskState` that writes
/// `progress`, appends the message (`appendCappedMessage`) and steps
/// `inProgressToolUseIDs`. The terminal guard is Rust's own (CC writes
/// unconditionally), as on the other runner-driven writes here.
pub fn update_teammate_progress_from_message(
    task_id: &str,
    message: &Message,
    progress: crate::tasks::local_agent_task::AgentProgress,
    store: &AppStore,
) -> bool {
    let mut updated = false;
    update_task_state(task_id, store, |task| {
        if is_terminal_task_status(&task.status) {
            return None;
        }
        let mut next = with_messages(task, append_capped_message(&task.messages, message.clone()));
        match message {
            Message::Assistant(assistant) => {
                for block in &assistant.content {
                    if let AssistantContent::ToolUse(tool_use) = block {
                        next.in_progress_tool_use_ids.insert(tool_use.id.0.clone());
                    }
                }
            }
            Message::User(user) => {
                for block in &user.content {
                    if let UserContent::ToolResult(tool_result) = block {
                        next.in_progress_tool_use_ids
                            .remove(&tool_result.tool_use_id.0);
                    }
                }
            }
            _ => {}
        }
        next.progress = Some(progress);
        updated = true;
        Some(next)
    });
    updated
}

/// Maps to: CC `utils/swarm/inProcessRunner.ts:1182-1191` — the
/// `onPermissionWaitMs` callback `createInProcessCanUseTool` is constructed with:
///
/// ```ts
/// (waitMs: number) => {
///   updateTaskState(taskId, task => ({
///     ...task,
///     totalPausedMs: (task.totalPausedMs ?? 0) + waitMs,
///   }), setAppState)
/// }
/// ```
///
/// Accumulates (never replaces): a teammate turn can park on several prompts,
/// and CC's `?? 0` makes the first write identical to starting from zero.
/// `saturating_add` stands for JS number addition, which cannot overflow here.
///
/// Terminal tasks are not written: `updateTaskState` targets a live
/// `in_process_teammate` entry, and the reporter only fires while the runner
/// still owns the turn.
pub fn record_teammate_permission_wait_ms(task_id: &str, wait_ms: u64, store: &AppStore) -> bool {
    let mut recorded = false;
    update_task_state(task_id, store, |task| {
        if is_terminal_task_status(&task.status) {
            return None;
        }
        recorded = true;
        Some(InProcessTeammateTaskState {
            total_paused_ms: Some(task.total_paused_ms.unwrap_or(0).saturating_add(wait_ms)),
            ..task.clone()
        })
    });
    recorded
}

/// Maps to CC `utils/swarm/inProcessRunner.ts` idle transition after a prompt.
pub fn mark_teammate_idle(task_id: &str, store: &AppStore) -> bool {
    let mut marked = false;
    update_task_state(task_id, store, |task| {
        if is_terminal_task_status(&task.status) {
            return None;
        }
        marked = true;
        let mut next = InProcessTeammateTaskState {
            status: "running".to_string(),
            is_idle: true,
            current_work_abort_controller: None,
            ..task.clone()
        };
        // CC `inProcessRunner.ts:1321-1323`.
        call_idle_callbacks(&mut next);
        Some(next)
    });
    marked
}

/// The fields every terminal teammate transition clears (CC
/// `inProcessRunner.ts:1440-1445`, `:1494-1499`, `spawnInProcess.ts:288-295`):
/// messages down to the last one, the pending queue, the in-flight tool ids,
/// both abort controllers and the cleanup registration, which is returned for
/// the caller to unregister once the update is installed. The idle callbacks
/// are called first and cleared, so whatever waits for the teammate to go
/// idle stops waiting (`:1433`, `:1484`, `spawnInProcess.ts:265`).
fn clear_for_terminal_state(
    task: &mut InProcessTeammateTaskState,
) -> Option<Arc<crate::utils::cleanup_registry::CleanupRegistration>> {
    call_idle_callbacks(task);
    task.messages = task.messages.last().cloned().into_iter().collect();
    task.pending_user_messages.clear();
    task.in_progress_tool_use_ids.clear();
    task.abort_controller = None;
    task.current_work_abort_controller = None;
    task.unregister_cleanup.take()
}

/// Maps to CC `utils/swarm/inProcessRunner.ts:1419-1461` — when the teammate's
/// loop exits, a still-running task is marked completed (`notified: true`
/// pre-set: no XML notification); a task the kill already moved keeps the
/// kill's fields. Either way the task is then evicted: CC's
/// `evictTerminalTask` (`:1453`) is outside the updater and unconditional, so
/// a killed in-process teammate leaves as soon as its runner exits, not after
/// `STOPPED_DISPLAY_MS`. With no XML notification, the task is closed for the
/// SDK here (`:1455-1461`), summarized by the teammate's `agent_id`, unless
/// it was found already terminal (`alreadyTerminal`). A task no longer in the
/// store — the kill's timer evicted it before the runner exited — is not
/// found terminal, so CC closes it again, with no tool use id; so does this.
/// Returns whether this call made the transition.
pub fn complete_in_process_teammate_task(task_id: &str, agent_id: &str, store: &AppStore) -> bool {
    let mut outcome = None;
    let mut already_terminal = false;
    update_task_state(task_id, store, |task| {
        if task.status != "running" {
            already_terminal = true;
            return None;
        }
        let mut next = task.clone();
        next.status = "completed".to_string();
        next.notified = true;
        next.end_time_ms = Some(now_ms());
        outcome = Some((
            task.tool_use_id.clone(),
            clear_for_terminal_state(&mut next),
        ));
        Some(next)
    });
    let completed = outcome.is_some();
    let tool_use_id = outcome
        .as_mut()
        .and_then(|(tool_use_id, _)| tool_use_id.take());
    // CC `:1434`.
    if let Some((_, Some(cleanup))) = outcome {
        cleanup.unregister();
    }
    // CC `:1453`.
    crate::utils::task::framework::evict_terminal_task(task_id, store);
    if !already_terminal {
        emit_teammate_terminated(task_id, agent_id, tool_use_id, true);
    }
    completed
}

/// Maps to CC `utils/swarm/inProcessRunner.ts:1474-1513` — the failure
/// transition: `notified: true` pre-set, `isIdle: true`, the terminal clears,
/// then an immediate `evictTerminalTask`, and the SDK's closing event
/// (`:1507-1513`) unless the task was found already terminal (a task no
/// longer in the store is closed again, as on completion).
pub fn fail_in_process_teammate_task(
    task_id: &str,
    agent_id: &str,
    error: impl Into<String>,
    store: &AppStore,
) -> bool {
    let error = error.into();
    let mut outcome = None;
    let mut already_terminal = false;
    update_task_state(task_id, store, |task| {
        if task.status != "running" {
            already_terminal = true;
            return None;
        }
        let mut next = task.clone();
        next.status = "failed".to_string();
        next.notified = true;
        next.error = Some(error);
        next.is_idle = true;
        next.end_time_ms = Some(now_ms());
        outcome = Some((
            task.tool_use_id.clone(),
            clear_for_terminal_state(&mut next),
        ));
        Some(next)
    });
    let failed = outcome.is_some();
    let tool_use_id = outcome
        .as_mut()
        .and_then(|(tool_use_id, _)| tool_use_id.take());
    // CC `:1485`.
    if let Some((_, Some(cleanup))) = outcome {
        cleanup.unregister();
    }
    // CC `:1506` — outside the updater, unconditional.
    crate::utils::task::framework::evict_terminal_task(task_id, store);
    if !already_terminal {
        emit_teammate_terminated(task_id, agent_id, tool_use_id, false);
    }
    failed
}

/// CC `inProcessRunner.ts:1455-1461`, `:1507-1513`:
/// `emitTaskTerminatedSdk(taskId, status, { toolUseId, summary: agentId })`.
fn emit_teammate_terminated(
    task_id: &str,
    agent_id: &str,
    tool_use_id: Option<String>,
    completed: bool,
) {
    use crate::utils::sdk_event_queue::{
        SdkTaskStatus, TaskTerminatedSdkOptions, emit_task_terminated_sdk,
    };
    emit_task_terminated_sdk(
        task_id,
        if completed {
            SdkTaskStatus::Completed
        } else {
            SdkTaskStatus::Failed
        },
        TaskTerminatedSdkOptions {
            tool_use_id,
            summary: Some(agent_id.to_string()),
            ..Default::default()
        },
    );
}

/// Maps to CC `InProcessTeammateTask.tsx#injectUserMessageToTeammate(taskId,
/// message, setAppState)` (`:82-106`).
pub fn inject_user_message_to_teammate(
    task_id: &str,
    message: impl Into<String>,
    store: &AppStore,
) -> bool {
    let message = message.into();
    let mut injected = false;
    update_task_state(task_id, store, |task| {
        if is_terminal_task_status(&task.status) {
            crate::utils::debug::log_for_debugging(&format!(
                "Dropping message for teammate task {task_id}: task status is \"{}\"",
                task.status
            ));
            return None;
        }
        let user_message = Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![UserContent::Text(message.clone().into())],
            is_compact_summary: false,
            plan_content: None,
            image_paste_ids: None,
            is_visible_in_transcript_only: false,
            mcp_meta: None,
            source_tool_assistant_uuid: None,
            permission_mode: None,
            origin: None,
            summarize_metadata: None,
        });
        let mut next = with_messages(task, append_capped_message(&task.messages, user_message));
        next.pending_user_messages.push(message);
        injected = true;
        Some(next)
    });
    injected
}

/// Maps to CC `utils/swarm/inProcessRunner.ts#waitForNextPromptOrShutdown`
/// popping `pendingUserMessages[0]` (`:706-725`). CC reads the head through
/// `getAppState()` and drops it in a later `setAppState`; one updater does
/// both here, which leaves no window for another write between them.
pub fn pop_pending_user_message_from_teammate(task_id: &str, store: &AppStore) -> Option<String> {
    let mut popped = None;
    update_task_state(task_id, store, |task| {
        if is_terminal_task_status(&task.status) || task.pending_user_messages.is_empty() {
            return None;
        }
        let mut next = task.clone();
        popped = Some(next.pending_user_messages.remove(0));
        Some(next)
    });
    popped
}

/// Maps to CC `InProcessTeammateTask.tsx#findTeammateTaskByAgentId(agentId,
/// tasks)` (`:114-133`): a running task wins over older terminal ones with
/// the same agent id; otherwise the first match. "First" follows the map's
/// id order where CC follows insertion order.
pub fn find_teammate_task_by_agent_id<'a>(
    agent_id: &str,
    tasks: &'a BTreeMap<String, Arc<TaskState>>,
) -> Option<&'a InProcessTeammateTaskState> {
    let mut fallback = None;
    for task in tasks.values() {
        let Some(task) = is_in_process_teammate_task(task) else {
            continue;
        };
        if task.identity.agent_id == agent_id {
            if task.status == "running" {
                return Some(task);
            }
            fallback.get_or_insert(task);
        }
    }
    fallback
}

/// Maps to CC `InProcessTeammateTask.tsx#getAllInProcessTeammateTasks(tasks)`.
pub fn get_all_in_process_teammate_tasks(
    tasks: &BTreeMap<String, Arc<TaskState>>,
) -> Vec<&InProcessTeammateTaskState> {
    tasks
        .values()
        .filter_map(|task| is_in_process_teammate_task(task))
        .collect()
}

/// Maps to CC `InProcessTeammateTask.tsx#getRunningTeammatesSorted(tasks)`:
/// running teammates by `agentName.localeCompare`, the order
/// `selectedIPAgentIndex` indexes into. Equal names keep the map's id order
/// where CC keeps insertion order.
pub fn get_running_teammates_sorted(
    tasks: &BTreeMap<String, Arc<TaskState>>,
) -> Vec<&InProcessTeammateTaskState> {
    let mut running = get_all_in_process_teammate_tasks(tasks)
        .into_iter()
        .filter(|task| task.status == "running")
        .collect::<Vec<_>>();
    running.sort_by(|a, b| {
        crate::tools::grep_tool::javascript_locale_compare(
            &a.identity.agent_name,
            &b.identity.agent_name,
        )
    });
    running
}

/// Maps to CC `utils/swarm/spawnInProcess.ts:227-328`
/// `killInProcessTeammate(taskId, setAppState)`.
pub fn kill_in_process_teammate(task_id: &str, store: &AppStore) -> bool {
    // CC `:237-299` — one `setAppState`: the status check, the abort, the
    // killed task and the `teamContext.teammates` removal.
    let killed = store.set_state(|prev| {
        // CC `:239-241`.
        let Some(task) = prev
            .tasks
            .get(task_id)
            .and_then(|task| is_in_process_teammate_task(task))
        else {
            return UpdateDecision::Same(None);
        };
        // CC `:245-247`.
        if task.status != "running" {
            return UpdateDecision::Same(None);
        }
        // CC `:256` — the lifecycle controller; the turn controller is its
        // child (`in_process_runner.rs` creates it with `child_of`).
        if let Some(abort) = &task.abort_controller {
            abort.abort();
        }
        // CC `:283-296` — `notified: true` pre-set: no XML notification.
        let mut killed_task = task.clone();
        killed_task.status = "killed".to_string();
        killed_task.notified = true;
        killed_task.end_time_ms = Some(now_ms());
        let cleanup = clear_for_terminal_state(&mut killed_task);
        let team_name = killed_task.identity.team_name.clone();
        let agent_id = killed_task.identity.agent_id.clone();
        let closed = (
            killed_task.tool_use_id.clone(),
            killed_task.description.clone(),
        );
        let mut next = (**prev).clone();
        if let Some(team_context) = next.team_context.as_mut() {
            if team_context.teammates.contains_key(&agent_id) {
                Arc::make_mut(team_context).teammates.remove(&agent_id);
            }
        }
        Arc::make_mut(&mut next.tasks).insert(
            task_id.to_string(),
            Arc::new(TaskState::InProcessTeammate(killed_task)),
        );
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: Some((cleanup, team_name, agent_id, closed)),
        }
    });
    let Some((cleanup, team_name, agent_id, (tool_use_id, description))) = killed else {
        return false;
    };
    // CC `:259`, called inside the updater there.
    if let Some(cleanup) = cleanup {
        cleanup.unregister();
    }
    // CC `:302-304` — outside the updater (file I/O).
    if !team_name.is_empty() && !agent_id.is_empty() {
        crate::utils::swarm::team_helpers::remove_member_by_agent_id(&team_name, &agent_id);
    }
    // CC `:308-315` — `notified: true` pre-set, so no XML notification and
    // no event print parses out of one: the SDK hears of the stop directly.
    // The runner's own completion or failure finds the task no longer
    // running and emits nothing.
    crate::utils::sdk_event_queue::emit_task_terminated_sdk(
        task_id,
        crate::utils::sdk_event_queue::SdkTaskStatus::Stopped,
        crate::utils::sdk_event_queue::TaskTerminatedSdkOptions {
            tool_use_id,
            summary: Some(description),
            ..Default::default()
        },
    );
    // CC `:316-319` `setTimeout(evictTerminalTask.bind(null, taskId,
    // setAppState), STOPPED_DISPLAY_MS)` — what removes a pane-backed
    // teammate, which has no runner to evict it on exit.
    let task_id = task_id.to_string();
    let store = store.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(
            crate::utils::task::framework::STOPPED_DISPLAY_MS,
        ));
        crate::utils::task::framework::evict_terminal_task(&task_id, &store);
    });
    true
}

/// Maps to: CC `useInboxPoller.ts:749-765` — on a leader-side shutdown
/// approval, mark the teammate's in-process task(s) completed so
/// `hasRunningTeammates` flips false and the spinner stops. CC writes only
/// `status: 'completed'` + `endTime` (no `notified`) for every task with
/// `isInProcessTeammateTask(task) && task.identity.agentId === teammateId`,
/// inside the same setAppState that removes the teammate from teamContext —
/// so this writes the state that updater builds
/// (`use_inbox_poller::apply_teammate_termination`), and runs only when that
/// updater does. The write does not evict: the un-notified task stays in the
/// map exactly like CC's completed-but-not-notified task.
pub fn complete_in_process_teammate_tasks_for_agent(
    state: &mut crate::state::app_state_store::AppState,
    agent_id: &str,
) -> usize {
    // CC :753-758 — `{...prev.tasks}` entries with
    // `isInProcessTeammateTask(task) && task.identity.agentId === teammateId`.
    let matching = state
        .tasks
        .iter()
        .filter_map(|(task_id, task)| {
            is_in_process_teammate_task(task)
                .filter(|task| task.identity.agent_id == agent_id)
                .map(|task| (task_id.clone(), task.clone()))
        })
        .collect::<Vec<_>>();
    if matching.is_empty() {
        return 0;
    }
    let completed = matching.len();
    let tasks = Arc::make_mut(&mut state.tasks);
    for (task_id, mut task) in matching {
        // CC :759-763 — unconditional overwrite to 'completed' + endTime
        // (no terminal guard on this write point).
        task.status = "completed".to_string();
        task.end_time_ms = Some(now_ms());
        tasks.insert(task_id, Arc::new(TaskState::InProcessTeammate(task)));
    }
    completed
}

/// The teammate task `task_id` in `store`, for tests that drive a write and
/// read the result back.
#[cfg(test)]
pub fn get_in_process_teammate_task(
    task_id: &str,
    store: &AppStore,
) -> Option<InProcessTeammateTaskState> {
    store
        .get()
        .tasks
        .get(task_id)
        .and_then(|task| is_in_process_teammate_task(task))
        .cloned()
}

/// Every state the teammate `task_id` passes through in `store`, recorded by
/// a store subscription, so a test can see what a terminal transition wrote
/// even though the same call then evicts the task. Recording stops at
/// `Unsubscribe::unsubscribe`; dropping the handle does not stop it.
#[cfg(test)]
pub fn record_teammate_states(
    store: &AppStore,
    task_id: &str,
) -> (
    Arc<std::sync::Mutex<Vec<InProcessTeammateTaskState>>>,
    crate::state::store::Unsubscribe,
) {
    let states = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = Arc::clone(&states);
    let observed = store.clone();
    let task_id = task_id.to_string();
    let unsubscribe = store.subscribe(Arc::new(move || {
        if let Some(task) = get_in_process_teammate_task(&task_id, &observed) {
            recorded.lock().unwrap().push(task);
        }
    }));
    (states, unsubscribe)
}

/// A running teammate task as `register_in_process_teammate_task` builds it,
/// for tests that seed `AppState.tasks` directly.
#[cfg(test)]
pub fn in_process_teammate_task_state_for_test(
    task_id: &str,
    agent_name: &str,
    team_name: &str,
) -> InProcessTeammateTaskState {
    InProcessTeammateTaskState {
        task_id: task_id.to_string(),
        task_type: "in_process_teammate".to_string(),
        status: "running".to_string(),
        description: format!("{agent_name} teammate"),
        tool_use_id: None,
        start_time_ms: now_ms(),
        end_time_ms: None,
        total_paused_ms: None,
        output_file: String::new(),
        output_offset: 0,
        notified: false,
        identity: TeammateIdentity {
            agent_id: format!("{agent_name}@{team_name}"),
            agent_name: agent_name.to_string(),
            team_name: team_name.to_string(),
            color: None,
            plan_mode_required: false,
            parent_session_id: String::new(),
        },
        prompt: String::new(),
        model: None,
        selected_agent: None,
        abort_controller: None,
        current_work_abort_controller: None,
        unregister_cleanup: None,
        awaiting_plan_approval: false,
        permission_mode: PermissionMode::Default,
        error: None,
        result: None,
        progress: None,
        messages: Vec::new(),
        in_progress_tool_use_ids: Default::default(),
        pending_user_messages: Vec::new(),
        spinner_verb: None,
        past_tense_verb: None,
        is_idle: false,
        shutdown_requested: false,
        on_idle_callbacks: Vec::new(),
        last_reported_tool_count: 0,
        last_reported_token_count: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(name: &str) -> TeammateIdentity {
        TeammateIdentity {
            agent_id: format!("{name}@team"),
            agent_name: name.to_string(),
            team_name: "team".to_string(),
            color: Some("blue".to_string()),
            plan_mode_required: false,
            parent_session_id: "session-parent".to_string(),
        }
    }

    fn test_store() -> AppStore {
        AppStore::new(crate::state::app_state_store::AppState::default(), None)
    }

    fn register(name: &str, status: Option<&str>, store: &AppStore) -> String {
        let task_id = format!("task-{name}-{}", uuid::Uuid::new_v4());
        register_in_process_teammate_task(
            RegisterInProcessTeammateParams {
                task_id: task_id.clone(),
                identity: identity(name),
                description: format!("{name} teammate"),
                prompt: "help".to_string(),
                selected_agent: None,
                model: None,
                permission_mode: PermissionMode::Default,
                tool_use_id: None,
                abort_controller: AbortController::default(),
                unregister_cleanup: None,
                spinner_verb: None,
                past_tense_verb: None,
            },
            store,
        );
        if let Some(status) = status {
            update_task_state(&task_id, store, |task| {
                Some(InProcessTeammateTaskState {
                    status: status.to_string(),
                    ..task.clone()
                })
            });
        }
        task_id
    }

    fn record_states(
        store: &AppStore,
        task_id: &str,
    ) -> (
        Arc<std::sync::Mutex<Vec<InProcessTeammateTaskState>>>,
        crate::state::store::Unsubscribe,
    ) {
        record_teammate_states(store, task_id)
    }

    #[test]
    fn shutdown_completion_does_not_resurrect_evicted_tasks() {
        // CC useInboxPoller.ts:753-754 — the completed overwrite iterates
        // `{...prev.tasks}` entries only; a task no longer in AppState.tasks
        // is not brought back by the shutdown-approval path.
        let store = test_store();

        let evicted_task = register("carol", None, &store);
        let live_task = register("carol", None, &store);
        assert!(store.get().tasks.contains_key(&evicted_task));
        assert!(store.get().tasks.contains_key(&live_task));
        crate::utils::task::framework::remove_task(&evicted_task, &store);
        assert!(!store.get().tasks.contains_key(&evicted_task));

        let completed = store.set_state(|prev| {
            let mut next = (**prev).clone();
            let completed = complete_in_process_teammate_tasks_for_agent(&mut next, "carol@team");
            UpdateDecision::Replace {
                next: Arc::new(next),
                result: completed,
            }
        });
        assert_eq!(completed, 1, "only the AppState-present entry is rewritten");
        assert!(!store.get().tasks.contains_key(&evicted_task));
        let live = get_in_process_teammate_task(&live_task, &store).unwrap();
        assert_eq!(live.status, "completed");
        assert!(live.end_time_ms.is_some());
        assert!(!live.notified, "CC :759-763 does not pre-set notified");
    }

    /// Maps to: CC `inProcessRunner.ts:1182-1191` (`totalPausedMs:
    /// (task.totalPausedMs ?? 0) + waitMs`). The reader that subtracts it is
    /// the tree line's frozen work time (`teammate_spinner_line.rs`).
    #[test]
    fn permission_wait_accumulates() {
        let store = test_store();
        let task_id = register("paused", None, &store);
        assert!(
            get_in_process_teammate_task(&task_id, &store)
                .unwrap()
                .total_paused_ms
                .is_none()
        );

        // Two prompts in one turn accumulate; CC's `?? 0` makes the first write
        // identical to starting from zero.
        assert!(record_teammate_permission_wait_ms(&task_id, 1_200, &store));
        assert!(record_teammate_permission_wait_ms(&task_id, 800, &store));
        let state = get_in_process_teammate_task(&task_id, &store).unwrap();
        assert_eq!(state.total_paused_ms, Some(2_000));

        // A terminal task is not written (and a failed one is evicted).
        assert!(fail_in_process_teammate_task(
            &task_id,
            "paused@team",
            "boom",
            &store
        ));
        assert!(!record_teammate_permission_wait_ms(&task_id, 500, &store));
    }

    #[test]
    fn append_capped_message_keeps_last_50_like_official_ui_cap() {
        let messages = (0..TEAMMATE_MESSAGES_UI_CAP)
            .map(|idx| idx.to_string())
            .collect::<Vec<_>>();
        let next = append_capped_message(&messages, "new".to_string());
        assert_eq!(next.len(), TEAMMATE_MESSAGES_UI_CAP);
        assert_eq!(next.first().map(String::as_str), Some("1"));
        assert_eq!(next.last().map(String::as_str), Some("new"));
    }

    /// CC `inProcessRunner.ts:1232-1272`: one update writes the progress,
    /// appends the message and steps the in-flight tool ids.
    #[test]
    fn teammate_progress_updates_track_tool_use_ids_like_official_runner() {
        let store = test_store();
        let task_id = register("progress", None, &store);
        let assistant_tool_use = Message::Assistant(crate::types::message::AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::AssistantContent::ToolUse(
                crate::types::message::ToolUseBlock {
                    id: crate::types::ids::ToolUseId("toolu_1".to_string()),
                    name: "Read".to_string(),
                    input: serde_json::json!({"file_path":"/tmp/a"}),
                },
            )],
            model: None,
            stop_reason: None,
            usage: Some(crate::types::message::TokenUsage {
                input_tokens: 10,
                output_tokens: 3,
                cache_creation_input_tokens: 0,
                cache_read_input_tokens: 2,
                cache_deleted_input_tokens: 0,
            }),
        });
        let mut tracker = crate::tasks::local_agent_task::create_progress_tracker();
        crate::tasks::local_agent_task::update_progress_from_message(
            &mut tracker,
            &assistant_tool_use,
        );
        let progress = crate::tasks::local_agent_task::get_progress_update(&tracker);
        assert!(update_teammate_progress_from_message(
            &task_id,
            &assistant_tool_use,
            progress,
            &store
        ));
        let state = get_in_process_teammate_task(&task_id, &store).unwrap();
        assert_eq!(state.progress.as_ref().unwrap().tool_use_count, 1);
        assert_eq!(state.progress.as_ref().unwrap().token_count, 15);
        assert!(state.in_progress_tool_use_ids.contains("toolu_1"));
        assert_eq!(state.messages, vec![assistant_tool_use.clone()]);

        let tool_result = Message::User(crate::types::message::UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::ToolResult(
                crate::types::message::ToolResult {
                    tool_use_id: crate::types::ids::ToolUseId("toolu_1".to_string()),
                    content: "ok".to_string(),
                    is_error: false,
                    content_blocks: Vec::new(),
                    tool_use_result: None,
                },
            )],
            is_compact_summary: false,
            plan_content: None,
            image_paste_ids: None,
            is_visible_in_transcript_only: false,
            mcp_meta: None,
            source_tool_assistant_uuid: None,
            permission_mode: None,
            origin: None,
            summarize_metadata: None,
        });
        let progress = crate::tasks::local_agent_task::get_progress_update(&tracker);
        assert!(update_teammate_progress_from_message(
            &task_id,
            &tool_result,
            progress,
            &store
        ));
        let state = get_in_process_teammate_task(&task_id, &store).unwrap();
        assert!(state.in_progress_tool_use_ids.is_empty());
        assert_eq!(state.messages.len(), 2);
    }

    #[test]
    fn teammate_message_injection_shutdown_and_lookup_follow_official_state_rules() {
        let store = test_store();
        let alice_task = register("alice", None, &store);
        let _old_alice = register("alice", Some("killed"), &store);
        let bob_task = register("bob", None, &store);
        let _carl_task = register("Carl", None, &store);

        assert!(request_teammate_shutdown(&alice_task, &store));
        assert!(!request_teammate_shutdown(&alice_task, &store));
        assert!(
            get_in_process_teammate_task(&alice_task, &store)
                .unwrap()
                .shutdown_requested
        );

        assert!(inject_user_message_to_teammate(
            &alice_task,
            "hello alice",
            &store
        ));
        let alice = get_in_process_teammate_task(&alice_task, &store).unwrap();
        assert_eq!(alice.pending_user_messages, vec!["hello alice".to_string()]);
        assert_eq!(alice.messages.len(), 1);
        assert_eq!(
            pop_pending_user_message_from_teammate(&alice_task, &store).as_deref(),
            Some("hello alice")
        );
        assert!(
            get_in_process_teammate_task(&alice_task, &store)
                .unwrap()
                .pending_user_messages
                .is_empty()
        );
        // CC `:123-125` — the running task wins over the killed one.
        assert_eq!(
            find_teammate_task_by_agent_id("alice@team", &store.get().tasks)
                .unwrap()
                .task_id,
            alice_task
        );
        // `localeCompare` puts "Carl" after "bob"; byte order would put it first.
        assert_eq!(
            get_running_teammates_sorted(&store.get().tasks)
                .iter()
                .map(|task| task.identity.agent_name.as_str())
                .collect::<Vec<_>>(),
            vec!["alice", "bob", "Carl"]
        );

        kill_in_process_teammate(&alice_task, &store);
        assert!(!inject_user_message_to_teammate(
            &alice_task,
            "too late",
            &store
        ));
        assert_eq!(
            find_teammate_task_by_agent_id("alice@team", &store.get().tasks)
                .unwrap()
                .status,
            "killed",
            "no running task left: the first match is the fallback"
        );
        assert_eq!(
            get_running_teammates_sorted(&store.get().tasks)
                .iter()
                .map(|task| task.identity.agent_name.as_str())
                .collect::<Vec<_>>(),
            vec!["bob", "Carl"]
        );
        assert_eq!(
            get_in_process_teammate_task(&bob_task, &store)
                .unwrap()
                .status,
            "running"
        );
    }

    /// A teammate registered the way `spawnInProcessTeammate` does: with an
    /// exit cleanup (`spawnInProcess.ts:182-186`).
    fn register_with_cleanup(
        name: &str,
        store: &AppStore,
    ) -> (
        String,
        Arc<crate::utils::cleanup_registry::CleanupRegistration>,
    ) {
        let task_id = register(name, None, store);
        let registration = Arc::new(crate::utils::cleanup_registry::register_cleanup(|| async {}));
        update_task_state(&task_id, store, |task| {
            Some(InProcessTeammateTaskState {
                unregister_cleanup: Some(Arc::clone(&registration)),
                ..task.clone()
            })
        });
        (task_id, registration)
    }

    /// CC `spawnInProcess.ts:237-320`: the kill writes `killed` + `notified`
    /// with the terminal clears and drops the teammate from
    /// `teamContext.teammates` in the same update, unregisters the exit
    /// cleanup, and leaves eviction to the `STOPPED_DISPLAY_MS` timer.
    #[test]
    fn kill_clears_the_task_drops_the_teammate_and_defers_eviction() {
        let store = test_store();
        let (task_id, registration) = register_with_cleanup("dana", &store);
        let abort = get_in_process_teammate_task(&task_id, &store)
            .unwrap()
            .abort_controller
            .unwrap();
        assert!(inject_user_message_to_teammate(&task_id, "one", &store));
        assert!(inject_user_message_to_teammate(&task_id, "two", &store));
        store.replace_with(|state| {
            let mut team_context = crate::hooks::use_inbox_poller::InboxPollerTeamContext {
                team_name: "team".to_string(),
                team_file_path: String::new(),
                lead_agent_id: "team-lead@team".to_string(),
                self_agent_id: None,
                self_agent_name: None,
                is_leader: Some(true),
                self_agent_color: None,
                teammates: Default::default(),
            };
            team_context
                .teammates
                .insert("dana@team".to_string(), Default::default());
            state.team_context = Some(Arc::new(team_context));
        });

        assert!(kill_in_process_teammate(&task_id, &store));
        assert!(
            !kill_in_process_teammate(&task_id, &store),
            "only a running task"
        );

        assert!(
            abort.is_aborted(),
            "CC `:256` aborts the lifecycle controller"
        );
        let task = get_in_process_teammate_task(&task_id, &store).expect("not evicted yet");
        assert_eq!(task.status, "killed");
        assert!(task.notified);
        assert_eq!(task.messages.len(), 1, "messages down to the last one");
        assert!(task.pending_user_messages.is_empty());
        assert!(task.abort_controller.is_none());
        assert!(task.unregister_cleanup.is_none());
        assert!(
            !registration.unregister(),
            "the kill unregistered the cleanup"
        );
        assert!(
            !store
                .get()
                .team_context
                .as_ref()
                .unwrap()
                .teammates
                .contains_key("dana@team")
        );
    }

    /// CC `inProcessRunner.ts:1419-1453` and `:1474-1506`: leaving the loop
    /// completes a running teammate, a thrown error fails it; both pre-set
    /// `notified`, unregister the exit cleanup and evict at once. A killed
    /// teammate keeps the kill's fields but is evicted all the same — CC's
    /// `evictTerminalTask` there is unconditional.
    #[test]
    fn runner_terminal_transitions_unregister_the_cleanup_and_evict() {
        let store = test_store();

        let (completed, registration) = register_with_cleanup("erin", &store);
        let (states, _unsubscribe) = record_states(&store, &completed);
        assert!(complete_in_process_teammate_task(
            &completed,
            "erin@team",
            &store
        ));
        let task = states.lock().unwrap().last().cloned().unwrap();
        assert_eq!(task.status, "completed");
        assert!(task.notified);
        assert!(task.end_time_ms.is_some());
        assert!(task.unregister_cleanup.is_none());
        assert!(!registration.unregister());
        assert!(
            !store.get().tasks.contains_key(&completed),
            "evicted at once"
        );

        let (failed, registration) = register_with_cleanup("finn", &store);
        let (states, _unsubscribe) = record_states(&store, &failed);
        assert!(fail_in_process_teammate_task(
            &failed,
            "finn@team",
            "boom",
            &store
        ));
        let task = states.lock().unwrap().last().cloned().unwrap();
        assert_eq!(task.status, "failed");
        assert_eq!(task.error.as_deref(), Some("boom"));
        assert!(task.is_idle);
        assert!(task.notified);
        assert!(!registration.unregister());
        assert!(!store.get().tasks.contains_key(&failed));

        let killed = register("gwen", None, &store);
        assert!(kill_in_process_teammate(&killed, &store));
        assert!(store.get().tasks.contains_key(&killed));
        let revision = store.revision();
        assert!(!complete_in_process_teammate_task(
            &killed,
            "gwen@team",
            &store
        ));
        assert_eq!(
            store.revision(),
            revision + 1,
            "the killed task is left as the kill wrote it; only the eviction writes"
        );
        assert!(
            !store.get().tasks.contains_key(&killed),
            "the runner's exit evicts the killed teammate (CC `:1453`)"
        );
    }

    /// CC `inProcessRunner.ts:1455-1461`, `:1507-1513`,
    /// `spawnInProcess.ts:308-315`: with `notified` pre-set there is no XML
    /// notification, so each terminal transition closes the task for the SDK
    /// itself — completed and failed summarized by the agent id, a kill by
    /// the description — and the runner's exit after a kill adds nothing.
    #[test]
    fn terminal_transitions_close_the_task_for_the_sdk_like_official() {
        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        crate::bootstrap::state::set_is_interactive(false);
        let store = test_store();
        let completed = register("ivy", None, &store);
        let failed = register("jon", None, &store);
        let killed = register("kim", None, &store);
        let evicted = register("lee", None, &store);
        let _ = crate::utils::sdk_event_queue::drain_sdk_events();

        assert!(complete_in_process_teammate_task(
            &completed, "ivy@team", &store
        ));
        assert!(fail_in_process_teammate_task(
            &failed, "jon@team", "boom", &store
        ));
        assert!(kill_in_process_teammate(&killed, &store));
        assert!(!complete_in_process_teammate_task(
            &killed, "kim@team", &store
        ));
        // The kill's timer evicts it before the runner exits: no longer
        // found terminal, it is closed again (`alreadyTerminal` stays false).
        assert!(kill_in_process_teammate(&evicted, &store));
        crate::utils::task::framework::evict_terminal_task(&evicted, &store);
        assert!(!complete_in_process_teammate_task(
            &evicted, "lee@team", &store
        ));

        let events = crate::utils::sdk_event_queue::drain_sdk_events()
            .into_iter()
            .map(|event| {
                (
                    event["task_id"].as_str().unwrap().to_string(),
                    event["status"].as_str().unwrap().to_string(),
                    event["summary"].as_str().unwrap().to_string(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            events,
            [
                (completed, "completed".to_string(), "ivy@team".to_string()),
                (failed, "failed".to_string(), "jon@team".to_string()),
                (killed, "stopped".to_string(), "kim teammate".to_string()),
                (
                    evicted.clone(),
                    "stopped".to_string(),
                    "lee teammate".to_string()
                ),
                (evicted, "completed".to_string(), "lee@team".to_string()),
            ]
        );
    }

    /// CC `framework.ts:54-57`: `updateTaskState` leaves a task missing from
    /// `AppState.tasks` alone, so a write landing after an eviction — the
    /// runner clearing its turn controller after the kill's timer evicted the
    /// task — does not bring it back.
    #[test]
    fn writes_after_an_eviction_do_not_bring_the_task_back() {
        let store = test_store();
        let task_id = register("hana", None, &store);
        assert!(kill_in_process_teammate(&task_id, &store));
        // The `STOPPED_DISPLAY_MS` timer firing.
        crate::utils::task::framework::evict_terminal_task(&task_id, &store);
        assert!(!store.get().tasks.contains_key(&task_id));

        assert!(!clear_teammate_current_work(&task_id, &store));
        assert!(!complete_in_process_teammate_task(
            &task_id,
            "hana@team",
            &store
        ));
        assert!(!kill_in_process_teammate(&task_id, &store));
        assert!(
            !store.get().tasks.contains_key(&task_id),
            "no write puts an evicted teammate back"
        );
    }

    fn idle_callbacks(task_id: &str, store: &AppStore) -> usize {
        store
            .get()
            .tasks
            .get(task_id)
            .and_then(|task| is_in_process_teammate_task(task))
            .map_or(0, |task| task.on_idle_callbacks.len())
    }

    /// CC `utils/teammate.ts:205-232`: a running teammate is active; one
    /// running and not idle is working; an ended one is neither.
    #[test]
    fn active_and_working_teammates_like_official() {
        use crate::utils::teammate::{
            has_active_in_process_teammates, has_working_in_process_teammates,
        };
        let store = test_store();
        assert!(!has_active_in_process_teammates(&store.get()));
        let task_id = register("alice", None, &store);
        assert!(has_active_in_process_teammates(&store.get()));
        assert!(has_working_in_process_teammates(&store.get()));
        assert!(mark_teammate_idle(&task_id, &store));
        assert!(has_active_in_process_teammates(&store.get()));
        assert!(!has_working_in_process_teammates(&store.get()));
        register("bob", Some("completed"), &store);
        assert!(!has_working_in_process_teammates(&store.get()));
    }

    /// CC `utils/teammate.ts:238-291` with `inProcessRunner.ts:1321-1323`,
    /// `:1433`, `spawnInProcess.ts:265`: the wait returns at once with no
    /// teammate working; otherwise each working teammate carries a callback,
    /// one going idle counts it, one ending (here killed) counts it too, and
    /// the wait returns when all have; the callbacks are cleared as they run.
    #[test]
    fn waiting_ends_when_every_working_teammate_goes_idle_or_ends_like_official() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let store = test_store();
            crate::utils::teammate::wait_for_teammates_to_become_idle(&store, &store.get()).await;

            let alice = register("alice", None, &store);
            let bob = register("bob", None, &store);
            let waiting = tokio::spawn({
                let store = store.clone();
                async move {
                    let state = store.get();
                    crate::utils::teammate::wait_for_teammates_to_become_idle(&store, &state).await;
                }
            });
            while idle_callbacks(&alice, &store) == 0 || idle_callbacks(&bob, &store) == 0 {
                tokio::task::yield_now().await;
            }
            assert!(mark_teammate_idle(&alice, &store));
            assert_eq!(idle_callbacks(&alice, &store), 0);
            // `remaining === 0` only resolves it (`teammate.ts:263-269`):
            // with bob still working, the wait goes on.
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
            assert!(!waiting.is_finished());
            assert!(kill_in_process_teammate(&bob, &store));
            waiting.await.unwrap();
        });
    }

    /// CC `utils/teammate.ts:272-280`: a teammate working in the snapshot
    /// but idle by the time the callbacks are registered counts at once.
    #[test]
    fn a_teammate_idle_by_registration_counts_at_once_like_official() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let store = test_store();
            let alice = register("alice", None, &store);
            let snapshot = store.get();
            assert!(mark_teammate_idle(&alice, &store));
            crate::utils::teammate::wait_for_teammates_to_become_idle(&store, &snapshot).await;
            assert_eq!(idle_callbacks(&alice, &store), 0);
        });
    }

    /// CC `inProcessRunner.ts:1433`, `:1484`: completing or failing a
    /// teammate runs its idle callbacks.
    #[test]
    fn completing_or_failing_a_teammate_runs_its_idle_callbacks_like_official() {
        for complete in [true, false] {
            let store = test_store();
            let task_id = register("alice", None, &store);
            let called = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            update_task_state(&task_id, &store, |task| {
                let mut next = task.clone();
                next.on_idle_callbacks.push(IdleCallback(Arc::new({
                    let called = called.clone();
                    move || {
                        called.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                })));
                Some(next)
            });
            if complete {
                assert!(complete_in_process_teammate_task(
                    &task_id,
                    "alice@team",
                    &store
                ));
            } else {
                assert!(fail_in_process_teammate_task(
                    &task_id,
                    "alice@team",
                    "boom",
                    &store
                ));
            }
            assert_eq!(called.load(std::sync::atomic::Ordering::SeqCst), 1);
        }
    }
}
