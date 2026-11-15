//! In-process teammate task state and AppState-style mutations.
//!
//! Maps to:
//! - CC `tasks/InProcessTeammateTask/types.ts`
//! - CC `tasks/InProcessTeammateTask/InProcessTeammateTask.tsx`
//!
//! The full state lives in a process registry and every write mirrors the
//! UI subset into the store its caller passes — CC's `setAppState`, which
//! every task function receives.

use crate::state::store::AppStore;
use crate::tool::AbortController;
use crate::tools::agent_tool::load_agents_dir::AgentDefinition;
use crate::types::message::{AssistantContent, Message, UserContent, UserMessage};
use crate::types::permissions::PermissionMode;
#[cfg(test)]
use crate::utils::test_env::TestStateLock;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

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

/// Maps to CC `tasks/InProcessTeammateTask/types.ts#InProcessTeammateTaskState`.
#[derive(Clone, Debug, PartialEq)]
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
    pub last_reported_tool_count: usize,
    pub last_reported_token_count: u64,
}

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
}

static IN_PROCESS_TEAMMATE_TASKS: LazyLock<
    Mutex<HashMap<String, Arc<Mutex<InProcessTeammateTaskState>>>>,
> = LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(test)]
pub static TEST_IN_PROCESS_TEAMMATE_TASK_LOCK: LazyLock<TestStateLock> =
    LazyLock::new(TestStateLock::new);

fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis().max(0) as u64
}

/// Project registry state into the AppState spinner/UI snapshot.
/// Maps to: CC keeping full TaskState in AppState; Cometix mirrors the UI
/// subset until abort controllers can live in AppState.
pub fn teammate_task_snapshot_from(
    state: &InProcessTeammateTaskState,
) -> crate::components::spinner::teammate_tree::TeammateTaskSnapshot {
    use crate::components::spinner::teammate_tree::{
        TeammateMessageBlockSnapshot, TeammateMessageSnapshot, TeammateTaskSnapshot,
    };
    let messages = state
        .messages
        .iter()
        .filter_map(|message| match message {
            Message::Assistant(assistant) => {
                let blocks = assistant
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        AssistantContent::Text(text) => {
                            Some(TeammateMessageBlockSnapshot::Text { text: text.clone() })
                        }
                        AssistantContent::ToolUse(tool_use) => {
                            Some(TeammateMessageBlockSnapshot::ToolUse {
                                name: tool_use.name.clone(),
                                description: None,
                                prompt: None,
                                command: None,
                                query: None,
                                pattern: None,
                            })
                        }
                        _ => Some(TeammateMessageBlockSnapshot::Other),
                    })
                    .collect::<Vec<_>>();
                Some(TeammateMessageSnapshot {
                    message_type: "assistant".to_string(),
                    blocks,
                })
            }
            Message::User(user) => {
                let blocks = user
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        UserContent::Text(text) | UserContent::MetaText(text) => {
                            Some(TeammateMessageBlockSnapshot::Text { text: text.clone() })
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                Some(TeammateMessageSnapshot {
                    message_type: "user".to_string(),
                    blocks,
                })
            }
            _ => None,
        })
        .collect();
    // Maps to: CC `TeammateSpinnerLine.tsx:139-146`
    // `Math.max(0, Date.now() - teammate.startTime - (teammate.totalPausedMs ?? 0))`
    // — the frozen work duration excludes time the teammate sat on a permission
    // prompt. `saturating_sub` is the `Math.max(0, ...)`.
    let worked_for_ms = state
        .end_time_ms
        .or_else(|| state.is_idle.then_some(now_ms()))
        .map(|end| {
            end.saturating_sub(state.start_time_ms)
                .saturating_sub(state.total_paused_ms.unwrap_or(0))
        });
    TeammateTaskSnapshot {
        id: state.task_id.clone(),
        task_type: state.task_type.clone(),
        status: state.status.clone(),
        // Maps to: CC `TaskStateBase.notified` — carried into AppState so
        // `evict_terminal_task` applies CC's framework.ts:133 guard.
        notified: state.notified,
        agent_name: state.identity.agent_name.clone(),
        color: state.identity.color.clone(),
        is_idle: state.is_idle,
        idle_text: state.is_idle.then(|| "Idle".to_string()),
        past_tense_status: state.past_tense_verb.clone(),
        shutdown_requested: state.shutdown_requested,
        awaiting_plan_approval: state.awaiting_plan_approval,
        tool_use_count: state.last_reported_tool_count,
        token_count: state.last_reported_token_count as usize,
        worked_for_ms,
        last_activity_description: state.progress.as_ref().and_then(|progress| {
            progress
                .last_activity
                .as_ref()
                .and_then(|activity| activity.activity_description.clone())
        }),
        spinner_verb: state.spinner_verb.clone(),
        recent_activities: Vec::new(),
        messages,
    }
}

/// Write `snapshot` over the existing entry for `task_id` in `store` — the
/// write half of CC's `updateTaskState(taskId, updater, setAppState)`, which
/// leaves a task no longer in `AppState.tasks` alone (`framework.ts:54-57`):
/// an evicted teammate is never written back. Eviction itself is the
/// caller's: right after the runner's terminal updates
/// (`inProcessRunner.ts:1453`, `:1506`), `STOPPED_DISPLAY_MS` after a kill
/// (`spawnInProcess.ts:316-319`).
fn write_existing_task(
    task_id: &str,
    snapshot: crate::components::spinner::teammate_tree::TeammateTaskSnapshot,
    store: &AppStore,
) {
    crate::utils::task::framework::update_task_state(task_id, store, |_| {
        Arc::new(crate::tasks::types::TaskState::InProcessTeammate(snapshot))
    });
}

/// The registry entry for `task_id`, if any.
fn registry_task(task_id: &str) -> Option<Arc<Mutex<InProcessTeammateTaskState>>> {
    IN_PROCESS_TEAMMATE_TASKS
        .lock()
        .unwrap()
        .get(task_id)
        .cloned()
}

/// Apply `update` to the registry entry and, when it reports a change, write
/// the result over the task's existing `store` entry; `None` when the task is
/// unknown. The snapshot is taken under the task lock, with the update.
fn update_and_mirror<R>(
    task_id: &str,
    store: &AppStore,
    update: impl FnOnce(&mut InProcessTeammateTaskState) -> (bool, R),
) -> Option<R> {
    let task = registry_task(task_id)?;
    let (snapshot, result) = {
        let mut task = task.lock().unwrap();
        let (changed, result) = update(&mut task);
        (changed.then(|| teammate_task_snapshot_from(&task)), result)
    };
    if let Some(snapshot) = snapshot {
        write_existing_task(task_id, snapshot, store);
    }
    Some(result)
}

/// Maps to CC `Task.ts#isTerminalTaskStatus`.
pub fn is_terminal_task_status(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "killed")
}

/// Maps to CC `types.ts#isInProcessTeammateTask`.
pub fn is_in_process_teammate_task(task_type: &str) -> bool {
    task_type == "in_process_teammate"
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
        spinner_verb: None,
        past_tense_verb: None,
        is_idle: false,
        shutdown_requested: false,
        last_reported_tool_count: 0,
        last_reported_token_count: 0,
    };
    IN_PROCESS_TEAMMATE_TASKS
        .lock()
        .unwrap()
        .insert(state.task_id.clone(), Arc::new(Mutex::new(state.clone())));
    // CC `:191` `registerTask(taskState, setAppState)`.
    crate::utils::task::framework::register_task(
        crate::tasks::types::TaskState::InProcessTeammate(teammate_task_snapshot_from(&state)),
        store,
    );
    state
}

/// Maps to CC `InProcessTeammateTask.tsx#requestTeammateShutdown(taskId,
/// setAppState)` (`:40-54`).
pub fn request_teammate_shutdown(task_id: &str, store: &AppStore) -> bool {
    update_and_mirror(task_id, store, |task| {
        if task.status != "running" || task.shutdown_requested {
            return (false, false);
        }
        task.shutdown_requested = true;
        (true, true)
    })
    .unwrap_or(false)
}

/// Maps to CC `utils/swarm/inProcessRunner.ts` compaction branch
/// `updateTaskState(taskId, task => ({ ...task, messages: [...] }))`.
pub fn replace_teammate_messages(task_id: &str, messages: Vec<Message>, store: &AppStore) -> bool {
    update_and_mirror(task_id, store, |task| {
        if task.status != "running" {
            return (false, false);
        }
        task.messages = messages;
        (true, true)
    })
    .unwrap_or(false)
}

/// Maps to CC `InProcessTeammateTask.tsx#appendTeammateMessage(taskId, message,
/// setAppState)` (`:60-75`).
pub fn append_teammate_message(task_id: &str, message: Message, store: &AppStore) -> bool {
    update_and_mirror(task_id, store, |task| {
        if task.status != "running" {
            return (false, false);
        }
        task.messages = append_capped_message(&task.messages, message);
        (true, true)
    })
    .unwrap_or(false)
}

/// Maps to CC `utils/swarm/inProcessRunner.ts` per-turn running update.
pub fn mark_teammate_running(
    task_id: &str,
    current_work: Option<AbortController>,
    store: &AppStore,
) -> bool {
    update_and_mirror(task_id, store, |task| {
        if is_terminal_task_status(&task.status) {
            return (false, false);
        }
        task.status = "running".to_string();
        task.is_idle = false;
        task.current_work_abort_controller = current_work;
        (true, true)
    })
    .unwrap_or(false)
}

/// Maps to CC `utils/swarm/inProcessRunner.ts:1279-1284` — an unconditional
/// `{ ...task, currentWorkAbortController: undefined }`.
pub fn clear_teammate_current_work(task_id: &str, store: &AppStore) -> bool {
    update_and_mirror(task_id, store, |task| {
        task.current_work_abort_controller = None;
        (true, true)
    })
    .unwrap_or(false)
}

/// Maps to CC `utils/swarm/inProcessRunner.ts` per-message progress mirror
/// inside the `runAgent(...)` loop (`updateProgressFromMessage`,
/// `getProgressUpdate`, and `inProgressToolUseIDs` updates).
pub fn update_teammate_progress_from_message(
    task_id: &str,
    message: &Message,
    progress: crate::tasks::local_agent_task::AgentProgress,
    store: &AppStore,
) -> bool {
    update_and_mirror(task_id, store, |task| {
        if is_terminal_task_status(&task.status) {
            return (false, false);
        }
        match message {
            Message::Assistant(assistant) => {
                for block in &assistant.content {
                    if let AssistantContent::ToolUse(tool_use) = block {
                        task.in_progress_tool_use_ids.insert(tool_use.id.0.clone());
                    }
                }
            }
            Message::User(user) => {
                for block in &user.content {
                    if let UserContent::ToolResult(tool_result) = block {
                        task.in_progress_tool_use_ids
                            .remove(&tool_result.tool_use_id.0);
                    }
                }
            }
            _ => {}
        }
        task.last_reported_tool_count = progress.tool_use_count;
        task.last_reported_token_count = progress.token_count;
        task.progress = Some(progress);
        (true, true)
    })
    .unwrap_or(false)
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
    update_and_mirror(task_id, store, |task| {
        if is_terminal_task_status(&task.status) {
            return (false, false);
        }
        task.total_paused_ms = Some(task.total_paused_ms.unwrap_or(0).saturating_add(wait_ms));
        (true, true)
    })
    .unwrap_or(false)
}

/// Maps to CC `utils/swarm/inProcessRunner.ts` idle transition after a prompt.
pub fn mark_teammate_idle(task_id: &str, store: &AppStore) -> bool {
    update_and_mirror(task_id, store, |task| {
        if is_terminal_task_status(&task.status) {
            return (false, false);
        }
        task.status = "running".to_string();
        task.is_idle = true;
        task.current_work_abort_controller = None;
        (true, true)
    })
    .unwrap_or(false)
}

/// The fields every terminal teammate transition clears (CC
/// `inProcessRunner.ts:1440-1445`, `:1494-1499`, `spawnInProcess.ts:288-295`):
/// messages down to the last one, the pending queue, the in-flight tool ids,
/// both abort controllers and the cleanup registration, which is returned for
/// the caller to unregister once the update is installed.
fn clear_for_terminal_state(
    task: &mut InProcessTeammateTaskState,
) -> Option<Arc<crate::utils::cleanup_registry::CleanupRegistration>> {
    task.messages = task.messages.last().cloned().into_iter().collect();
    task.pending_user_messages.clear();
    task.in_progress_tool_use_ids.clear();
    task.abort_controller = None;
    task.current_work_abort_controller = None;
    task.unregister_cleanup.take()
}

/// Maps to CC `utils/swarm/inProcessRunner.ts:1419-1453` — when the teammate's
/// loop exits, a still-running task is marked completed (`notified: true`
/// pre-set: no XML notification); a task the kill already moved keeps the
/// kill's fields. Either way the task is then evicted: CC's
/// `evictTerminalTask` (`:1453`) is outside the updater and unconditional, so
/// a killed in-process teammate leaves as soon as its runner exits, not after
/// `STOPPED_DISPLAY_MS`. Returns whether this call made the transition.
pub fn complete_in_process_teammate_task(task_id: &str, store: &AppStore) -> bool {
    let outcome = update_and_mirror(task_id, store, |task| {
        if task.status != "running" {
            return (false, None);
        }
        task.status = "completed".to_string();
        task.notified = true;
        task.end_time_ms = Some(now_ms());
        (true, Some(clear_for_terminal_state(task)))
    });
    let completed = matches!(outcome, Some(Some(_)));
    // CC `:1434`.
    if let Some(Some(Some(cleanup))) = outcome {
        cleanup.unregister();
    }
    // CC `:1453`.
    crate::utils::task::framework::evict_terminal_task(task_id, store);
    completed
}

/// Maps to CC `utils/swarm/inProcessRunner.ts:1474-1506` — the failure
/// transition: `notified: true` pre-set, `isIdle: true`, the terminal clears,
/// then an immediate `evictTerminalTask`.
pub fn fail_in_process_teammate_task(
    task_id: &str,
    error: impl Into<String>,
    store: &AppStore,
) -> bool {
    let error = error.into();
    let outcome = update_and_mirror(task_id, store, |task| {
        if task.status != "running" {
            return (false, None);
        }
        task.status = "failed".to_string();
        task.notified = true;
        task.error = Some(error);
        task.is_idle = true;
        task.end_time_ms = Some(now_ms());
        (true, Some(clear_for_terminal_state(task)))
    });
    let failed = matches!(outcome, Some(Some(_)));
    // CC `:1485`.
    if let Some(Some(Some(cleanup))) = outcome {
        cleanup.unregister();
    }
    // CC `:1506` — outside the updater, unconditional.
    crate::utils::task::framework::evict_terminal_task(task_id, store);
    failed
}

/// Maps to CC `InProcessTeammateTask.tsx#injectUserMessageToTeammate(taskId,
/// message, setAppState)` (`:82-104`).
pub fn inject_user_message_to_teammate(
    task_id: &str,
    message: impl Into<String>,
    store: &AppStore,
) -> bool {
    let message = message.into();
    update_and_mirror(task_id, store, |task| {
        if is_terminal_task_status(&task.status) {
            return (false, false);
        }
        task.pending_user_messages.push(message.clone());
        let user_message = Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![UserContent::Text(message)],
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
        task.messages = append_capped_message(&task.messages, user_message);
        (true, true)
    })
    .unwrap_or(false)
}

/// Maps to CC `utils/swarm/inProcessRunner.ts#waitForNextPromptOrShutdown`
/// popping `pendingUserMessages[0]` (`:706-725`) through `setAppState`.
pub fn pop_pending_user_message_from_teammate(task_id: &str, store: &AppStore) -> Option<String> {
    update_and_mirror(task_id, store, |task| {
        if is_terminal_task_status(&task.status) || task.pending_user_messages.is_empty() {
            return (false, None);
        }
        (true, Some(task.pending_user_messages.remove(0)))
    })
    .flatten()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InProcessTeammateTaskIdentity {
    pub status: String,
    pub description: String,
    pub task_type: String,
}

/// Lightweight TaskOutput polling projection that avoids cloning teammate
/// message history every 100ms. Maps to CC reading the same TaskState object in
/// `TaskOutputTool.tsx:135-164`.
pub fn task_identity_snapshot(task_id: &str) -> Option<InProcessTeammateTaskIdentity> {
    let task = IN_PROCESS_TEAMMATE_TASKS
        .lock()
        .unwrap()
        .get(task_id)
        .cloned()?;
    let task = task.lock().unwrap();
    Some(InProcessTeammateTaskIdentity {
        status: task.status.clone(),
        description: task.description.clone(),
        task_type: task.task_type.clone(),
    })
}

/// Maps to CC `InProcessTeammateTask.tsx#findTeammateTaskByAgentId`.
pub fn find_teammate_task_by_agent_id(agent_id: &str) -> Option<InProcessTeammateTaskState> {
    let tasks = IN_PROCESS_TEAMMATE_TASKS.lock().unwrap();
    let mut fallback = None;
    for task in tasks.values() {
        let task = task.lock().unwrap();
        if task.identity.agent_id == agent_id {
            if task.status == "running" {
                return Some(task.clone());
            }
            fallback.get_or_insert_with(|| task.clone());
        }
    }
    fallback
}

/// Maps to CC `InProcessTeammateTask.tsx#getAllInProcessTeammateTasks`.
pub fn get_all_in_process_teammate_tasks() -> Vec<InProcessTeammateTaskState> {
    IN_PROCESS_TEAMMATE_TASKS
        .lock()
        .unwrap()
        .values()
        .map(|task| task.lock().unwrap().clone())
        .collect()
}

/// Maps to CC `InProcessTeammateTask.tsx#getRunningTeammatesSorted`.
pub fn get_running_teammates_sorted() -> Vec<InProcessTeammateTaskState> {
    let mut tasks = get_all_in_process_teammate_tasks()
        .into_iter()
        .filter(|task| task.status == "running")
        .collect::<Vec<_>>();
    tasks.sort_by(|a, b| a.identity.agent_name.cmp(&b.identity.agent_name));
    tasks
}

/// Maps to CC `utils/swarm/spawnInProcess.ts:227-328`
/// `killInProcessTeammate(taskId, setAppState)`.
pub fn kill_in_process_teammate(task_id: &str, store: &AppStore) -> bool {
    let Some(task) = registry_task(task_id) else {
        return false;
    };
    let (snapshot, cleanup, team_name, agent_id) = {
        let mut task = task.lock().unwrap();
        // CC `:245-247`.
        if task.status != "running" {
            return false;
        }
        // CC `:256` — the lifecycle controller; the turn controller is its
        // child (`in_process_runner.rs` creates it with `child_of`).
        if let Some(abort) = &task.abort_controller {
            abort.abort();
        }
        // CC `:283-296` — `notified: true` pre-set: no XML notification.
        task.status = "killed".to_string();
        task.notified = true;
        task.end_time_ms = Some(now_ms());
        let cleanup = clear_for_terminal_state(&mut task);
        (
            teammate_task_snapshot_from(&task),
            cleanup,
            task.identity.team_name.clone(),
            task.identity.agent_id.clone(),
        )
    };
    // CC `:237-299` — the task update and the `teamContext.teammates` removal
    // are one `setAppState`; a task missing from `AppState.tasks` is left
    // alone (`:239-241`).
    store.set_state(|prev| {
        if !prev.tasks.contains_key(task_id) {
            return crate::state::store::UpdateDecision::Same(());
        }
        let mut next = (**prev).clone();
        Arc::make_mut(&mut next.tasks).insert(
            task_id.to_string(),
            Arc::new(crate::tasks::types::TaskState::InProcessTeammate(snapshot)),
        );
        if let Some(team_context) = next.team_context.as_mut() {
            if team_context.teammates.contains_key(&agent_id) {
                Arc::make_mut(team_context).teammates.remove(&agent_id);
            }
        }
        crate::state::store::UpdateDecision::Replace {
            next: Arc::new(next),
            result: (),
        }
    });
    // CC `:259`, called inside the updater there.
    if let Some(cleanup) = cleanup {
        cleanup.unregister();
    }
    // CC `:302-304` — outside the updater (file I/O).
    if !team_name.is_empty() && !agent_id.is_empty() {
        crate::utils::swarm::team_helpers::remove_member_by_agent_id(&team_name, &agent_id);
    }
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
/// inside the same setAppState that removes the teammate from teamContext.
/// Rust wiring note: the poll core works on by-value copies of the AppState
/// bags, so the task half runs here against `store` — the poller's
/// `setAppState` — before the poll's write-back (register only: CC's
/// :753-765 write does not evict; the un-notified snapshot stays in the map
/// exactly like CC's completed-but-not-notified task). Membership comes from
/// `store`'s AppState.tasks (CC :753-754 iterates `{...prev.tasks}`
/// entries); the registry only supplies the snapshot data.
pub fn complete_in_process_teammate_tasks_for_agent(agent_id: &str, store: &AppStore) -> usize {
    // CC useInboxPoller.ts:753-754 — `const updatedTasks = {...prev.tasks}`
    // + `Object.entries(updatedTasks)`: the write iterates only entries that
    // currently exist in AppState.tasks; the never-pruned registry is only the
    // snapshot data source (agent identity + full state). A task already
    // evicted from AppState.tasks must NOT be resurrected here.
    let app_tasks = store.get().tasks.clone();
    let mut completed = 0usize;
    for (task_id, app_task) in app_tasks.iter() {
        // CC :756-757 — `isInProcessTeammateTask(task)`.
        if app_task.as_in_process_teammate().is_none() {
            continue;
        }
        // Registry lookup for the full state (identity + snapshot fields);
        // an AppState entry without a registry backer is a Rust-only desync
        // CC cannot express — skip rather than fabricate.
        let Some(task) = IN_PROCESS_TEAMMATE_TASKS
            .lock()
            .unwrap()
            .get(task_id)
            .cloned()
        else {
            continue;
        };
        let snapshot = {
            let mut task = task.lock().unwrap();
            // CC :757 — `task.identity.agentId === teammateId`.
            if task.identity.agent_id != agent_id {
                continue;
            }
            // CC :759-763 — unconditional overwrite to 'completed' + endTime
            // (no terminal guard on this write point).
            task.status = "completed".to_string();
            task.end_time_ms = Some(now_ms());
            teammate_task_snapshot_from(&task)
        };
        // CC :759 `updatedTasks[tid] = {...task, status, endTime}` — fresh
        // per-task reference installed into a fresh tasks map, over the entry
        // the snapshot above found (an eviction since then is not undone).
        write_existing_task(task_id, snapshot, store);
        completed += 1;
    }
    completed
}

/// Atomically mark a teammate task notified after TaskOutput retrieves a
/// terminal result. Maps to CC `TaskOutputTool.tsx:259-263,314-318`.
pub fn mark_in_process_teammate_notified(task_id: &str, store: &AppStore) -> bool {
    update_and_mirror(task_id, store, |task| {
        if task.notified {
            return (false, false);
        }
        task.notified = true;
        (true, true)
    })
    .unwrap_or(false)
}

pub fn get_in_process_teammate_task(task_id: &str) -> Option<InProcessTeammateTaskState> {
    IN_PROCESS_TEAMMATE_TASKS
        .lock()
        .unwrap()
        .get(task_id)
        .cloned()
        .map(|task| task.lock().unwrap().clone())
}

#[cfg(test)]
pub fn clear_in_process_teammate_tasks_for_test() {
    IN_PROCESS_TEAMMATE_TASKS.lock().unwrap().clear();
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
            },
            store,
        );
        if let Some(status) = status {
            let task = IN_PROCESS_TEAMMATE_TASKS
                .lock()
                .unwrap()
                .get(&task_id)
                .cloned()
                .unwrap();
            task.lock().unwrap().status = status.to_string();
        }
        task_id
    }

    #[test]
    fn shutdown_completion_does_not_resurrect_evicted_tasks() {
        // CC useInboxPoller.ts:753-754 — the completed overwrite iterates
        // `{...prev.tasks}` entries only; a task no longer in AppState.tasks
        // must not be re-registered by the shutdown-approval path.
        let _lock = TEST_IN_PROCESS_TEAMMATE_TASK_LOCK.lock().unwrap();
        clear_in_process_teammate_tasks_for_test();
        let store = test_store();

        let evicted_task = register("carol", None, &store);
        let live_task = register("carol", None, &store);
        assert!(store.get().tasks.contains_key(&evicted_task));
        assert!(store.get().tasks.contains_key(&live_task));
        // Simulate a prior eviction of the first task from AppState.tasks
        // (the registry keeps its entry — it is never pruned).
        crate::utils::task::framework::remove_task(&evicted_task, &store);
        assert!(!store.get().tasks.contains_key(&evicted_task));

        let completed = complete_in_process_teammate_tasks_for_agent("carol@team", &store);
        assert_eq!(completed, 1, "only the AppState-present entry is rewritten");
        // The evicted task stays evicted.
        assert!(!store.get().tasks.contains_key(&evicted_task));
        // The live entry is overwritten to completed in both stores.
        let live = store.get().tasks.get(&live_task).cloned().unwrap();
        assert_eq!(live.as_in_process_teammate().unwrap().status, "completed");
        assert_eq!(
            get_in_process_teammate_task(&live_task).unwrap().status,
            "completed"
        );
        // The evicted task's registry entry is untouched (membership gate ran
        // before the overwrite).
        assert_eq!(
            get_in_process_teammate_task(&evicted_task).unwrap().status,
            "running"
        );
    }

    /// Maps to: CC `inProcessRunner.ts:1182-1191` (`totalPausedMs:
    /// (task.totalPausedMs ?? 0) + waitMs`) and `TeammateSpinnerLine.tsx:143`
    /// (`Date.now() - teammate.startTime - (teammate.totalPausedMs ?? 0)`).
    #[test]
    fn permission_wait_accumulates_and_is_subtracted_from_worked_duration() {
        let _lock = TEST_IN_PROCESS_TEAMMATE_TASK_LOCK.lock().unwrap();
        clear_in_process_teammate_tasks_for_test();
        let store = test_store();
        let task_id = register("paused", None, &store);
        assert!(
            get_in_process_teammate_task(&task_id)
                .unwrap()
                .total_paused_ms
                .is_none()
        );

        // Two prompts in one turn accumulate; CC's `?? 0` makes the first write
        // identical to starting from zero.
        assert!(record_teammate_permission_wait_ms(&task_id, 1_200, &store));
        assert!(record_teammate_permission_wait_ms(&task_id, 800, &store));
        let state = get_in_process_teammate_task(&task_id).unwrap();
        assert_eq!(state.total_paused_ms, Some(2_000));

        // The frozen work duration a finished teammate reports excludes it.
        let mut ended = state.clone();
        ended.end_time_ms = Some(ended.start_time_ms + 5_000);
        assert_eq!(
            teammate_task_snapshot_from(&ended).worked_for_ms,
            Some(3_000)
        );
        // `Math.max(0, ...)`: a longer pause than the whole span floors at 0.
        ended.total_paused_ms = Some(9_000);
        assert_eq!(teammate_task_snapshot_from(&ended).worked_for_ms, Some(0));

        // `updateTaskState` targets a live entry; a terminal task is not written.
        assert!(fail_in_process_teammate_task(&task_id, "boom", &store));
        assert!(!record_teammate_permission_wait_ms(&task_id, 500, &store));
        assert_eq!(
            get_in_process_teammate_task(&task_id)
                .unwrap()
                .total_paused_ms,
            Some(2_000)
        );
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

    #[test]
    fn teammate_progress_updates_track_tool_use_ids_like_official_runner() {
        let _lock = TEST_IN_PROCESS_TEAMMATE_TASK_LOCK.lock().unwrap();
        clear_in_process_teammate_tasks_for_test();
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
        let state = get_in_process_teammate_task(&task_id).unwrap();
        assert_eq!(state.progress.as_ref().unwrap().tool_use_count, 1);
        assert_eq!(state.progress.as_ref().unwrap().token_count, 15);
        assert!(state.in_progress_tool_use_ids.contains("toolu_1"));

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
        assert!(
            get_in_process_teammate_task(&task_id)
                .unwrap()
                .in_progress_tool_use_ids
                .is_empty()
        );
    }

    #[test]
    fn teammate_message_injection_shutdown_and_lookup_follow_official_state_rules() {
        let _lock = TEST_IN_PROCESS_TEAMMATE_TASK_LOCK.lock().unwrap();
        clear_in_process_teammate_tasks_for_test();
        let store = test_store();
        let alice_task = register("alice", None, &store);
        let _old_alice = register("alice", Some("killed"), &store);
        let bob_task = register("bob", None, &store);

        assert!(request_teammate_shutdown(&alice_task, &store));
        assert!(!request_teammate_shutdown(&alice_task, &store));
        assert!(
            get_in_process_teammate_task(&alice_task)
                .unwrap()
                .shutdown_requested
        );

        assert!(inject_user_message_to_teammate(
            &alice_task,
            "hello alice",
            &store
        ));
        let alice = get_in_process_teammate_task(&alice_task).unwrap();
        assert_eq!(alice.pending_user_messages, vec!["hello alice".to_string()]);
        assert_eq!(alice.messages.len(), 1);
        assert_eq!(
            pop_pending_user_message_from_teammate(&alice_task, &store).as_deref(),
            Some("hello alice")
        );
        assert!(
            get_in_process_teammate_task(&alice_task)
                .unwrap()
                .pending_user_messages
                .is_empty()
        );
        assert_eq!(
            find_teammate_task_by_agent_id("alice@team")
                .unwrap()
                .task_id,
            alice_task
        );

        kill_in_process_teammate(&alice_task, &store);
        assert!(!inject_user_message_to_teammate(
            &alice_task,
            "too late",
            &store
        ));
        assert_eq!(
            find_teammate_task_by_agent_id("alice@team")
                .unwrap()
                .identity
                .agent_id,
            "alice@team"
        );
        let sorted = get_running_teammates_sorted();
        assert_eq!(
            sorted
                .iter()
                .map(|task| task.identity.agent_name.as_str())
                .collect::<Vec<_>>(),
            vec!["bob"]
        );
        assert_eq!(
            get_in_process_teammate_task(&bob_task).unwrap().status,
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
        registry_task(&task_id)
            .unwrap()
            .lock()
            .unwrap()
            .unregister_cleanup = Some(Arc::clone(&registration));
        (task_id, registration)
    }

    /// CC `spawnInProcess.ts:237-320`: the kill writes `killed` + `notified`
    /// with the terminal clears and drops the teammate from
    /// `teamContext.teammates` in the same update, unregisters the exit
    /// cleanup, and leaves eviction to the `STOPPED_DISPLAY_MS` timer.
    #[test]
    fn kill_clears_the_task_drops_the_teammate_and_defers_eviction() {
        let _lock = TEST_IN_PROCESS_TEAMMATE_TASK_LOCK.lock().unwrap();
        clear_in_process_teammate_tasks_for_test();
        let store = test_store();
        let (task_id, registration) = register_with_cleanup("dana", &store);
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

        let task = get_in_process_teammate_task(&task_id).unwrap();
        assert_eq!(task.status, "killed");
        assert!(task.notified);
        assert_eq!(task.messages.len(), 1, "messages down to the last one");
        assert!(task.pending_user_messages.is_empty());
        assert!(task.abort_controller.is_none());
        assert!(
            !registration.unregister(),
            "the kill unregistered the cleanup"
        );
        let state = store.get();
        assert!(
            !state
                .team_context
                .as_ref()
                .unwrap()
                .teammates
                .contains_key("dana@team")
        );
        let entry = state.tasks.get(&task_id).expect("not evicted yet");
        assert_eq!(entry.as_in_process_teammate().unwrap().status, "killed");
    }

    /// CC `inProcessRunner.ts:1419-1453` and `:1474-1506`: leaving the loop
    /// completes a running teammate, a thrown error fails it; both pre-set
    /// `notified`, unregister the exit cleanup and evict at once. A killed
    /// teammate keeps the kill's fields but is evicted all the same — CC's
    /// `evictTerminalTask` there is unconditional.
    #[test]
    fn runner_terminal_transitions_unregister_the_cleanup_and_evict() {
        let _lock = TEST_IN_PROCESS_TEAMMATE_TASK_LOCK.lock().unwrap();
        clear_in_process_teammate_tasks_for_test();
        let store = test_store();

        let (completed, registration) = register_with_cleanup("erin", &store);
        assert!(complete_in_process_teammate_task(&completed, &store));
        let task = get_in_process_teammate_task(&completed).unwrap();
        assert_eq!(task.status, "completed");
        assert!(task.notified);
        assert!(!registration.unregister());
        assert!(
            !store.get().tasks.contains_key(&completed),
            "evicted at once"
        );

        let (failed, registration) = register_with_cleanup("finn", &store);
        assert!(fail_in_process_teammate_task(&failed, "boom", &store));
        let task = get_in_process_teammate_task(&failed).unwrap();
        assert_eq!(task.status, "failed");
        assert!(task.is_idle);
        assert!(!registration.unregister());
        assert!(!store.get().tasks.contains_key(&failed));

        let killed = register("gwen", None, &store);
        assert!(kill_in_process_teammate(&killed, &store));
        assert!(store.get().tasks.contains_key(&killed));
        assert!(!complete_in_process_teammate_task(&killed, &store));
        assert_eq!(
            get_in_process_teammate_task(&killed).unwrap().status,
            "killed"
        );
        assert!(
            !store.get().tasks.contains_key(&killed),
            "the runner's exit evicts the killed teammate (CC `:1453`)"
        );
    }

    /// CC `framework.ts:54-57`: `updateTaskState` leaves a task missing from
    /// `AppState.tasks` alone, so a write landing after an eviction — the
    /// runner clearing its turn controller after the kill's timer evicted the
    /// task — does not bring it back.
    #[test]
    fn writes_after_an_eviction_do_not_bring_the_task_back() {
        let _lock = TEST_IN_PROCESS_TEAMMATE_TASK_LOCK.lock().unwrap();
        clear_in_process_teammate_tasks_for_test();
        let store = test_store();
        let task_id = register("hana", None, &store);
        assert!(kill_in_process_teammate(&task_id, &store));
        // The `STOPPED_DISPLAY_MS` timer firing.
        crate::utils::task::framework::evict_terminal_task(&task_id, &store);
        assert!(!store.get().tasks.contains_key(&task_id));

        assert!(clear_teammate_current_work(&task_id, &store));
        assert!(!complete_in_process_teammate_task(&task_id, &store));
        assert!(
            !store.get().tasks.contains_key(&task_id),
            "no write puts an evicted teammate back"
        );
    }
}
