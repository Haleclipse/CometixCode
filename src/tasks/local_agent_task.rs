//! Local background agent task state.
//!
//! Maps to CC `tasks/LocalAgentTask/LocalAgentTask.tsx`.
//!
//! The task state lives whole in `AppState.tasks` as `TaskState::LocalAgent`.
//! Every function takes the write handle its CC twin takes (`setAppState`)
//! and writes through `utils/task/framework.rs`; a check-and-write that CC
//! splits across `getAppState()` and `setAppState()` runs inside one updater
//! here, since another thread can write between the two.

use crate::constants::xml::{
    OUTPUT_FILE_TAG, STATUS_TAG, SUMMARY_TAG, TASK_ID_TAG, TASK_NOTIFICATION_TAG, TOOL_USE_ID_TAG,
    WORKTREE_BRANCH_TAG, WORKTREE_PATH_TAG, WORKTREE_TAG,
};
use crate::state::store::{AppStore, UpdateDecision};
use crate::tasks::types::TaskState;
use crate::tool::AbortController;
use crate::tools::agent_tool::agent_tool_utils::CompletedAgentRun;
use crate::tools::agent_tool::load_agents_dir::AgentDefinition;
use crate::types::message::{AssistantContent, Message};
use crate::utils::task::disk_output;
#[cfg(test)]
use crate::utils::test_env::TestStateLock;
use std::collections::HashMap;
use std::sync::{
    Arc, LazyLock, Mutex,
    atomic::{AtomicBool, Ordering},
};

const MAX_RECENT_ACTIVITIES: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolActivity {
    pub tool_name: String,
    pub input: serde_json::Value,
    pub activity_description: Option<String>,
    pub is_search: bool,
    pub is_read: bool,
}

/// CC's `summarizeRecentActivities` takes the structural
/// `{activityDescription?, isSearch?, isRead?}`, which a `ToolActivity` is
/// (the teammate tree line passes `progress.recentActivities` straight in).
impl crate::utils::collapse_read_search::RecentActivity for ToolActivity {
    fn is_search(&self) -> bool {
        self.is_search
    }

    fn is_read(&self) -> bool {
        self.is_read
    }

    fn activity_description(&self) -> Option<String> {
        self.activity_description.clone()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentProgress {
    pub tool_use_count: usize,
    pub token_count: u64,
    pub last_activity: Option<ToolActivity>,
    pub recent_activities: Vec<ToolActivity>,
    pub summary: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProgressTracker {
    pub tool_use_count: usize,
    pub latest_input_tokens: u64,
    pub cumulative_output_tokens: u64,
    pub recent_activities: Vec<ToolActivity>,
}

/// Maps to CC `LocalAgentTask.tsx#createProgressTracker`.
pub fn create_progress_tracker() -> ProgressTracker {
    ProgressTracker::default()
}

/// Maps to CC `LocalAgentTask.tsx#getTokenCountFromTracker`.
pub fn get_token_count_from_tracker(tracker: &ProgressTracker) -> u64 {
    tracker.latest_input_tokens + tracker.cumulative_output_tokens
}

/// Maps to CC `LocalAgentTask.tsx#updateProgressFromMessage`.
pub fn update_progress_from_message(tracker: &mut ProgressTracker, message: &Message) {
    let Message::Assistant(assistant) = message else {
        return;
    };
    if let Some(usage) = &assistant.usage {
        tracker.latest_input_tokens =
            usage.input_tokens + usage.cache_creation_input_tokens + usage.cache_read_input_tokens;
        tracker.cumulative_output_tokens += usage.output_tokens;
    }
    for block in &assistant.content {
        if let AssistantContent::ToolUse(tool_use) = block {
            tracker.tool_use_count += 1;
            if tool_use.name != crate::tools::synthetic_output_tool::SYNTHETIC_OUTPUT_TOOL_NAME {
                // Maps to CC `createActivityDescriptionResolver(tools)` and
                // `getToolSearchOrReadInfo(...)`. The Rust registry exposes the
                // same metadata on ToolCall; name fallbacks retain behavior for
                // tools whose metadata has not yet been ported.
                let tool = crate::services::tools::tool_execution::find_tool_call(&tool_use.name);
                let classification =
                    tool.and_then(|tool| tool.is_search_or_read_command(&tool_use.input));
                tracker.recent_activities.push(ToolActivity {
                    tool_name: tool_use.name.clone(),
                    input: tool_use.input.clone(),
                    activity_description: tool
                        .and_then(|tool| tool.get_activity_description(&tool_use.input)),
                    is_search: classification.map_or_else(
                        || matches!(tool_use.name.as_str(), "Glob" | "Grep" | "WebSearch"),
                        |classification| classification.is_search,
                    ),
                    is_read: classification.map_or_else(
                        || matches!(tool_use.name.as_str(), "Read" | "NotebookRead"),
                        |classification| classification.is_read,
                    ),
                });
            }
        }
    }
    while tracker.recent_activities.len() > MAX_RECENT_ACTIVITIES {
        tracker.recent_activities.remove(0);
    }
}

/// Maps to CC `LocalAgentTask.tsx#getProgressUpdate`.
pub fn get_progress_update(tracker: &ProgressTracker) -> AgentProgress {
    AgentProgress {
        tool_use_count: tracker.tool_use_count,
        token_count: get_token_count_from_tracker(tracker),
        last_activity: tracker.recent_activities.last().cloned(),
        recent_activities: tracker.recent_activities.clone(),
        summary: None,
    }
}

#[derive(Clone, Debug)]
pub struct LocalAgentTaskState {
    pub task_id: String,
    pub task_type: String,
    pub status: String,
    pub agent_id: String,
    pub prompt: String,
    pub selected_agent: Option<AgentDefinition>,
    pub agent_type: String,
    pub description: String,
    pub model: Option<String>,
    pub error: Option<String>,
    pub result: Option<CompletedAgentRun>,
    pub progress: Option<AgentProgress>,
    pub retrieved: bool,
    pub messages: Vec<Message>,
    pub last_reported_tool_count: usize,
    pub last_reported_token_count: u64,
    pub is_backgrounded: bool,
    pub pending_messages: Vec<String>,
    pub retain: bool,
    pub disk_loaded: bool,
    pub start_time_ms: u64,
    pub end_time_ms: Option<u64>,
    pub tool_use_id: Option<String>,
    pub output_file: String,
    pub abort_controller: AbortController,
    /// Maps to CC `unregisterCleanup?: () => void` (`LocalAgentTask.tsx:175`):
    /// the process-exit cleanup registered with the task.
    pub unregister_cleanup: Option<Arc<crate::utils::cleanup_registry::CleanupRegistration>>,
    /// Maps to CC `TaskStateBase.notified` duplicate-notification guard.
    pub notified: bool,
    /// Maps to CC `LocalAgentTask.tsx:198` `evictAfter` — panel visibility
    /// deadline (epoch ms); `None` = no deadline (running or retained). Set at
    /// the terminal transitions (`:379`, `:526`, `:556`).
    pub evict_after: Option<u64>,
}

/// The abort controller compares by handle identity, so the state is `Eq` and
/// `Arc<TaskState>` keeps its pointer fast path in the AppState selectors
/// (same shape as `LocalShellTaskState`'s handles).
impl PartialEq for LocalAgentTaskState {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            task_id,
            task_type,
            status,
            agent_id,
            prompt,
            selected_agent,
            agent_type,
            description,
            model,
            error,
            result,
            progress,
            retrieved,
            messages,
            last_reported_tool_count,
            last_reported_token_count,
            is_backgrounded,
            pending_messages,
            retain,
            disk_loaded,
            start_time_ms,
            end_time_ms,
            tool_use_id,
            output_file,
            abort_controller,
            unregister_cleanup,
            notified,
            evict_after,
        } = self;
        *task_id == other.task_id
            && *task_type == other.task_type
            && *status == other.status
            && *agent_id == other.agent_id
            && *prompt == other.prompt
            && *selected_agent == other.selected_agent
            && *agent_type == other.agent_type
            && *description == other.description
            && *model == other.model
            && *error == other.error
            && *result == other.result
            && *progress == other.progress
            && *retrieved == other.retrieved
            && *messages == other.messages
            && *last_reported_tool_count == other.last_reported_tool_count
            && *last_reported_token_count == other.last_reported_token_count
            && *is_backgrounded == other.is_backgrounded
            && *pending_messages == other.pending_messages
            && *retain == other.retain
            && *disk_loaded == other.disk_loaded
            && *start_time_ms == other.start_time_ms
            && *end_time_ms == other.end_time_ms
            && *tool_use_id == other.tool_use_id
            && *output_file == other.output_file
            && abort_controller.same_identity(&other.abort_controller)
            && *unregister_cleanup == other.unregister_cleanup
            && *notified == other.notified
            && *evict_after == other.evict_after
    }
}

impl Eq for LocalAgentTaskState {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterAsyncAgentParams {
    pub agent_id: String,
    pub description: String,
    pub prompt: String,
    pub selected_agent: AgentDefinition,
    pub tool_use_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterAgentForegroundParams {
    pub agent_id: String,
    pub description: String,
    pub prompt: String,
    pub selected_agent: AgentDefinition,
    pub auto_background_ms: Option<u64>,
    pub tool_use_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AutoBackgroundCancel {
    cancelled: Arc<AtomicBool>,
}

impl AutoBackgroundCancel {
    /// Maps to CC `registerAgentForeground(...)` returned `cancelAutoBackground`.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

#[derive(Debug)]
pub struct ForegroundAgentRegistration {
    pub task_id: String,
    pub background_signal: tokio::sync::watch::Receiver<bool>,
    pub cancel_auto_background: Option<AutoBackgroundCancel>,
}

/// Maps to CC `backgroundSignalResolvers` (`LocalAgentTask.tsx:634`).
static BACKGROUND_SIGNAL_RESOLVERS: LazyLock<
    Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>,
> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Serializes tests over the process-wide state agent tasks still touch:
/// `BACKGROUND_SIGNAL_RESOLVERS`, the task-output directory and the cleanup
/// registry. The task state itself lives in each test's own store.
#[cfg(test)]
pub static TEST_LOCAL_AGENT_TASK_LOCK: LazyLock<TestStateLock> = LazyLock::new(TestStateLock::new);

fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis().max(0) as u64
}

/// Maps to CC `LocalAgentTask.tsx#isLocalAgentTask` (`:201-208`); the enum
/// discriminant is the runtime guard, as in
/// `local_shell_task::guards::is_local_shell_task`.
pub fn is_local_agent_task(task: &TaskState) -> Option<&LocalAgentTaskState> {
    match task {
        TaskState::LocalAgent(task) => Some(task),
        _ => None,
    }
}

/// Maps to CC `LocalAgentTask.tsx:216-218` `isPanelAgentTask(t)`: a local
/// agent other than the main session, which ant builds show in the
/// coordinator panel instead of the background tasks pill.
pub fn is_panel_agent_task(task: &TaskState) -> bool {
    is_local_agent_task(task).is_some_and(|task| task.agent_type != "main-session")
}

/// Maps to CC `updateTaskState<LocalAgentTaskState>(taskId, setAppState,
/// updater)` (`utils/task/framework.ts:48-72`). The updater receives the
/// stored state and returns `None` for CC's `return task` — the same
/// reference, so nothing is written and nobody is notified. A non-local_agent
/// entry under the id is left alone.
pub(crate) fn update_task_state(
    task_id: &str,
    store: &AppStore,
    updater: impl FnOnce(&LocalAgentTaskState) -> Option<LocalAgentTaskState>,
) {
    crate::utils::task::framework::update_task_state(task_id, store, |task| {
        match is_local_agent_task(task).and_then(updater) {
            Some(next) => Arc::new(TaskState::LocalAgent(next)),
            None => Arc::clone(task),
        }
    });
}

/// CC `registerCleanup(async () => { killAsyncAgent(agentId, setAppState) })`
/// (`LocalAgentTask.tsx:620-622`, `:669-671`).
fn register_kill_cleanup(
    task_id: &str,
    store: &AppStore,
) -> Arc<crate::utils::cleanup_registry::CleanupRegistration> {
    let task_id = task_id.to_string();
    let store = store.clone();
    Arc::new(crate::utils::cleanup_registry::register_cleanup(
        move || {
            let task_id = task_id.clone();
            let store = store.clone();
            async move {
                kill_async_agent(&task_id, &store);
            }
        },
    ))
}

/// Maps to CC `LocalAgentTask.tsx#registerAsyncAgent` (`:574-630`); `store` is
/// its `setAppState`. Returns the state as built, before `registerTask`'s
/// re-register merge (CC `:627-629`).
pub fn register_async_agent(
    params: RegisterAsyncAgentParams,
    store: &AppStore,
) -> LocalAgentTaskState {
    let transcript_path =
        crate::utils::session_storage::get_agent_transcript_path(&params.agent_id);
    let output_file = disk_output::init_task_output_as_symlink(&params.agent_id, transcript_path)
        .unwrap_or_else(|_| disk_output::get_task_output_path(&params.agent_id))
        .display()
        .to_string();
    let abort_controller = AbortController::default();
    let state = LocalAgentTaskState {
        task_id: params.agent_id.clone(),
        task_type: "local_agent".to_string(),
        status: "running".to_string(),
        agent_id: params.agent_id.clone(),
        prompt: params.prompt,
        agent_type: params.selected_agent.agent_type.clone(),
        description: params.description,
        model: params.selected_agent.model.clone(),
        selected_agent: Some(params.selected_agent),
        error: None,
        result: None,
        progress: None,
        retrieved: false,
        messages: Vec::new(),
        last_reported_tool_count: 0,
        last_reported_token_count: 0,
        is_backgrounded: true,
        pending_messages: Vec::new(),
        retain: false,
        disk_loaded: false,
        start_time_ms: now_ms(),
        end_time_ms: None,
        tool_use_id: params.tool_use_id,
        output_file,
        abort_controller,
        // CC `:620-624`.
        unregister_cleanup: Some(register_kill_cleanup(&params.agent_id, store)),
        notified: false,
        evict_after: None,
    };
    // CC `:627` `registerTask(taskState, setAppState)`.
    crate::utils::task::framework::register_task(TaskState::LocalAgent(state.clone()), store);
    state
}

/// Maps to CC `LocalAgentTask.tsx#registerAgentForeground` (`:641-734`);
/// `store` is its `setAppState`.
pub fn register_agent_foreground(
    params: RegisterAgentForegroundParams,
    store: &AppStore,
) -> ForegroundAgentRegistration {
    let transcript_path =
        crate::utils::session_storage::get_agent_transcript_path(&params.agent_id);
    let output_file = disk_output::init_task_output_as_symlink(&params.agent_id, transcript_path)
        .unwrap_or_else(|_| disk_output::get_task_output_path(&params.agent_id))
        .display()
        .to_string();
    let abort_controller = AbortController::default();
    let task_id = params.agent_id.clone();
    let state = LocalAgentTaskState {
        task_id: params.agent_id.clone(),
        task_type: "local_agent".to_string(),
        status: "running".to_string(),
        agent_id: params.agent_id.clone(),
        prompt: params.prompt,
        agent_type: params.selected_agent.agent_type.clone(),
        description: params.description,
        model: params.selected_agent.model.clone(),
        selected_agent: Some(params.selected_agent),
        error: None,
        result: None,
        progress: None,
        retrieved: false,
        messages: Vec::new(),
        last_reported_tool_count: 0,
        last_reported_token_count: 0,
        is_backgrounded: false,
        pending_messages: Vec::new(),
        retain: false,
        disk_loaded: false,
        start_time_ms: now_ms(),
        end_time_ms: None,
        tool_use_id: params.tool_use_id,
        output_file,
        abort_controller,
        // CC `:669-671`, `:682`.
        unregister_cleanup: Some(register_kill_cleanup(&params.agent_id, store)),
        notified: false,
        evict_after: None,
    };

    // CC `:693-697`.
    let (sender, background_signal) = tokio::sync::watch::channel(false);
    BACKGROUND_SIGNAL_RESOLVERS
        .lock()
        .unwrap()
        .insert(task_id.clone(), sender);

    // CC `:699` `registerTask(taskState, setAppState)`.
    crate::utils::task::framework::register_task(TaskState::LocalAgent(state), store);

    // CC `:702-731`: the timer captures `setAppState`.
    let cancel_auto_background = params.auto_background_ms.and_then(|milliseconds| {
        (milliseconds > 0).then(|| {
            let cancelled = Arc::new(AtomicBool::new(false));
            let cancelled_for_thread = cancelled.clone();
            let task_id = task_id.clone();
            let store = store.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(milliseconds));
                if !cancelled_for_thread.load(Ordering::SeqCst) {
                    let _ = background_agent_task(&task_id, &store);
                }
            });
            AutoBackgroundCancel { cancelled }
        })
    });

    ForegroundAgentRegistration {
        task_id,
        background_signal,
        cancel_auto_background,
    }
}

/// Maps to CC `LocalAgentTask.tsx:740-774` `backgroundAgentTask(taskId,
/// getAppState, setAppState)`; `store` stands for both.
pub fn background_agent_task(task_id: &str, store: &AppStore) -> bool {
    // CC `:745-764`: the `isBackgrounded` check reads `getAppState()` and the
    // flip is a separate `setAppState`; here both run in one updater. There is
    // NO status condition — a terminal foreground task can still be flipped.
    let mut backgrounded = false;
    update_task_state(task_id, store, |task| {
        if task.is_backgrounded {
            return None;
        }
        backgrounded = true;
        Some(LocalAgentTaskState {
            is_backgrounded: true,
            ..task.clone()
        })
    });
    if !backgrounded {
        return false;
    }
    // CC `:766-771`.
    if let Some(sender) = BACKGROUND_SIGNAL_RESOLVERS.lock().unwrap().remove(task_id) {
        let _ = sender.send(true);
    }
    true
}

/// Maps to CC `LocalAgentTask.tsx#unregisterAgentForeground(taskId,
/// setAppState)` (`:779-804`).
pub fn unregister_agent_foreground(task_id: &str, store: &AppStore) -> bool {
    BACKGROUND_SIGNAL_RESOLVERS.lock().unwrap().remove(task_id);
    let mut cleanup = None;
    // CC `:788-800`.
    let removed = store.set_state(|prev| {
        let Some(task) = prev
            .tasks
            .get(task_id)
            .and_then(|task| is_local_agent_task(task))
        else {
            return UpdateDecision::Same(false);
        };
        if task.is_backgrounded {
            return UpdateDecision::Same(false);
        }
        // CC `:796`.
        cleanup = task.unregister_cleanup.clone();
        let mut next = (**prev).clone();
        Arc::make_mut(&mut next.tasks).remove(task_id);
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: true,
        }
    });
    // CC `:803`: called outside the updater.
    if let Some(cleanup) = cleanup {
        cleanup.unregister();
    }
    removed
}

/// CC `abortSpeculation(setAppState)` (`LocalAgentTask.tsx:317`).
fn abort_speculation_for_task_notification(store: &AppStore) -> bool {
    crate::services::prompt_suggestion::speculation::abort_speculation_for_store(store)
}

/// Maps to CC `LocalAgentTask.tsx#updateAgentProgress(taskId, progress,
/// setAppState)` (`:430-448`).
pub fn update_agent_progress(task_id: &str, progress: AgentProgress, store: &AppStore) {
    update_task_state(task_id, store, |task| {
        if task.status != "running" {
            return None;
        }
        // CC `:440-445` — a truthy existing summary survives the update.
        use crate::utils::process_env::JsTruthy;
        let summary = task
            .progress
            .as_ref()
            .and_then(|progress| progress.summary.clone())
            .truthy()
            .or(progress.summary);
        Some(LocalAgentTaskState {
            progress: Some(AgentProgress {
                summary,
                ..progress
            }),
            ..task.clone()
        })
    });
}

/// Maps to CC `LocalAgentTask.tsx:509-534` `completeAgentTask`.
///
/// Status transition ONLY. CC's closing note (`:533`) — "Notification is sent
/// by AgentTool via enqueueAgentNotification" — is the seam: the caller
/// enqueues separately so the classifier and worktree work the notification
/// depends on cannot gate the transition
/// (`AgentTool/agentToolUtils.ts:599-603`, gh-20236).
///
/// The output path is a symlink to the sidechain JSONL when persistence is
/// enabled. Never append clean answer text there: it would corrupt the
/// transcript. TaskOutput reads the clean in-memory result, matching CC.
///
/// CC's `void evictTaskOutput(taskId)` after the update (`:532`, and `:562`,
/// `:386` in fail/kill) is not called: the Rust `evict_task_output` is a no-op
/// stub (`utils/task/disk_output.rs`).
pub fn complete_agent_task(result: &CompletedAgentRun, store: &AppStore) {
    // CC `:513` `const taskId = result.agentId`.
    let mut cleanup = None;
    update_task_state(&result.agent_id, store, |task| {
        if task.status != "running" {
            return None;
        }
        // CC `:519`.
        cleanup = task.unregister_cleanup.clone();
        Some(LocalAgentTaskState {
            status: "completed".to_string(),
            result: Some(result.clone()),
            end_time_ms: Some(now_ms()),
            // CC `:526`.
            evict_after: (!task.retain)
                .then(|| now_ms() + crate::utils::task::framework::PANEL_GRACE_MS),
            unregister_cleanup: None,
            selected_agent: None,
            ..task.clone()
        })
    });
    if let Some(cleanup) = cleanup {
        cleanup.unregister();
    }
}

/// Maps to CC `LocalAgentTask.tsx:539-564` `failAgentTask`. Status transition
/// only, same seam as [`complete_agent_task`]; no ad-hoc error text goes to
/// the sidechain-transcript symlink either.
pub fn fail_agent_task(task_id: &str, error: impl Into<String>, store: &AppStore) {
    let error = error.into();
    let mut cleanup = None;
    update_task_state(task_id, store, |task| {
        if task.status != "running" {
            return None;
        }
        // CC `:549`.
        cleanup = task.unregister_cleanup.clone();
        Some(LocalAgentTaskState {
            status: "failed".to_string(),
            error: Some(error),
            end_time_ms: Some(now_ms()),
            // CC `:556`.
            evict_after: (!task.retain)
                .then(|| now_ms() + crate::utils::task::framework::PANEL_GRACE_MS),
            unregister_cleanup: None,
            selected_agent: None,
            ..task.clone()
        })
    });
    if let Some(cleanup) = cleanup {
        cleanup.unregister();
    }
}

/// Maps to CC `LocalAgentTask.tsx:268-294` `enqueueAgentNotification` parameter
/// object.
///
/// CC's `description`/`toolUseId` parameters are read back off the registered
/// task here instead of being threaded: `registerAsyncAgent` was handed the
/// same two values its notification callers pass (`resumeAgent.ts:200`/`:204`
/// vs `agentToolUtils.ts:626`/`:635`).
pub struct EnqueueAgentNotificationParams<'a> {
    pub task_id: &'a str,
    /// CC `:282` `'completed' | 'failed' | 'killed'`.
    pub status: &'a str,
    pub error: Option<&'a str>,
    pub final_message: Option<&'a str>,
    /// CC `:286-290` `{ totalTokens, toolUses, durationMs }`.
    pub usage: Option<(u64, usize, u64)>,
    /// CC `:292-293` `worktreePath` + `worktreeBranch`; the path gates the
    /// whole section (`:334`).
    pub worktree: Option<(String, Option<String>)>,
    /// CC `:273` `setAppState`.
    pub store: &'a AppStore,
}

/// Maps to CC `LocalAgentTask.tsx:268-346` `enqueueAgentNotification`.
///
/// The `notified` CAS (`:295-312`) belongs HERE, not with the status
/// transition: a `TaskOutput` retrieval that unblocks on the freshly terminal
/// status marks the task notified first (`TaskOutputTool.tsx:319-323`) and so
/// suppresses the now-redundant `<task-notification>` — CC's stated intent at
/// `:296-298`.
pub fn enqueue_agent_notification(params: EnqueueAgentNotificationParams<'_>) {
    // CC `:295-308` — check and set `notified` atomically.
    let mut enqueue = None;
    update_task_state(params.task_id, params.store, |task| {
        if task.notified {
            return None;
        }
        enqueue = Some((task.description.clone(), task.tool_use_id.clone()));
        Some(LocalAgentTaskState {
            notified: true,
            ..task.clone()
        })
    });
    // CC `:310-312`.
    let Some((description, tool_use_id)) = enqueue else {
        return;
    };
    // CC `:317`.
    abort_speculation_for_task_notification(params.store);
    let notification = agent_notification_xml(
        params.task_id,
        &description,
        params.status,
        params.error,
        params.final_message,
        params.usage,
        tool_use_id.as_deref(),
        params
            .worktree
            .as_ref()
            .map(|(path, branch)| (path.as_str(), branch.as_deref())),
    );
    enqueue_agent_notification_xml(notification);
}

/// Maps to: CC `useCancelRequest.ts:172-181` `killAllAgentsAndNotify` —
/// `killAllRunningAgentTasks(tasks, setAppState)` (`LocalAgentTask.tsx:394-403`)
/// then `markAgentsNotified` (`:410-423`) over the running local_agent tasks
/// of `store.getState().tasks`. Neither aborts speculation; the per-agent
/// `enqueueAgentNotification` that would (`:317`) returns early at `:310`
/// once the task is marked. Returns the killed tasks as read before the kill,
/// for the aggregate model-facing notification: an agent that finished on
/// its own thread between the read and the kill is not among them, as it
/// sends its own notification — in CC nothing can finish in between.
pub fn kill_all_running_agent_tasks(store: &AppStore) -> Vec<LocalAgentTaskState> {
    let running: Vec<LocalAgentTaskState> = store
        .get()
        .tasks
        .values()
        .filter_map(|task| is_local_agent_task(task))
        .filter(|task| task.status == "running")
        .cloned()
        .collect();
    running
        .into_iter()
        .filter(|task| {
            // Kill and mark per task rather than CC's two passes: CC runs
            // both passes before any abort handler can enqueue, while here
            // the agent thread's notification CAS races the mark from the
            // moment of the kill.
            if !kill_async_agent(&task.task_id, store) {
                return false;
            }
            mark_agent_task_notified(&task.task_id, store);
            true
        })
        .collect()
}

/// Maps to CC `LocalAgentTask.tsx#killAsyncAgent(taskId, setAppState)`
/// (`:366-388`).
pub fn kill_async_agent(task_id: &str, store: &AppStore) -> bool {
    let mut cleanup = None;
    let mut killed = false;
    update_task_state(task_id, store, |task| {
        if task.status != "running" {
            return None;
        }
        killed = true;
        // CC `:373-374`.
        task.abort_controller.abort();
        cleanup = task.unregister_cleanup.clone();
        Some(LocalAgentTaskState {
            status: "killed".to_string(),
            end_time_ms: Some(now_ms()),
            // CC `:379`.
            evict_after: (!task.retain)
                .then(|| now_ms() + crate::utils::task::framework::PANEL_GRACE_MS),
            unregister_cleanup: None,
            selected_agent: None,
            ..task.clone()
        })
    });
    if let Some(cleanup) = cleanup {
        cleanup.unregister();
    }
    killed
}

/// Atomically mark a local-agent task notified; returns whether this call did.
/// Maps to the per-task write of `LocalAgentTask.tsx#markAgentsNotified`
/// (`:410-423`). TaskOutput marks through its own `{ ...t, notified: true }`
/// updater (`task_output_tool::mark_task_notified`).
pub fn mark_agent_task_notified(task_id: &str, store: &AppStore) -> bool {
    let mut marked = false;
    update_task_state(task_id, store, |task| {
        if task.notified {
            return None;
        }
        marked = true;
        Some(LocalAgentTaskState {
            notified: true,
            ..task.clone()
        })
    });
    marked
}

/// A copy of the local_agent task under `task_id` in `store`.
#[cfg(test)]
pub(crate) fn get_local_agent_task(task_id: &str, store: &AppStore) -> Option<LocalAgentTaskState> {
    store
        .get()
        .tasks
        .get(task_id)
        .and_then(|task| is_local_agent_task(task))
        .cloned()
}

/// A backgrounded local_agent state for tests that place one in `AppState`
/// directly; adjust fields with struct update syntax.
#[cfg(test)]
pub(crate) fn local_agent_task_state_for_test(task_id: &str, status: &str) -> LocalAgentTaskState {
    LocalAgentTaskState {
        task_id: task_id.to_string(),
        task_type: "local_agent".to_string(),
        status: status.to_string(),
        agent_id: task_id.to_string(),
        prompt: String::new(),
        selected_agent: None,
        agent_type: "general-purpose".to_string(),
        description: String::new(),
        model: None,
        error: None,
        result: None,
        progress: None,
        retrieved: false,
        messages: Vec::new(),
        last_reported_tool_count: 0,
        last_reported_token_count: 0,
        is_backgrounded: true,
        pending_messages: Vec::new(),
        retain: false,
        disk_loaded: false,
        start_time_ms: 0,
        end_time_ms: None,
        tool_use_id: None,
        output_file: String::new(),
        abort_controller: AbortController::default(),
        unregister_cleanup: None,
        notified: false,
        evict_after: None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueuePendingMessageResult {
    Queued,
    NotFound,
    NotRunning { status: String },
}

/// Maps to CC `LocalAgentTask.tsx#queuePendingMessage(taskId, msg,
/// setAppState)` (`:220-229`). CC leaves the running check to its caller
/// (`SendMessageTool.ts:810-813`); it runs inside the updater here so the
/// task cannot finish between the check and the queueing.
pub fn queue_pending_message(
    task_id: &str,
    message: impl Into<String>,
    store: &AppStore,
) -> QueuePendingMessageResult {
    let message = message.into();
    let mut result = QueuePendingMessageResult::NotFound;
    update_task_state(task_id, store, |task| {
        if task.status != "running" {
            result = QueuePendingMessageResult::NotRunning {
                status: task.status.clone(),
            };
            return None;
        }
        result = QueuePendingMessageResult::Queued;
        let mut next = task.clone();
        next.pending_messages.push(message);
        Some(next)
    });
    result
}

/// Maps to CC `LocalAgentTask.tsx#appendMessageToLocalAgent(taskId, message,
/// setAppState)` (`:237-246`). Returns whether the task exists.
pub fn append_message_to_local_agent(task_id: &str, message: Message, store: &AppStore) -> bool {
    let mut found = false;
    update_task_state(task_id, store, |task| {
        found = true;
        let mut next = task.clone();
        next.messages.push(message);
        Some(next)
    });
    found
}

/// Maps to CC `LocalAgentTask.tsx#drainPendingMessages(taskId, getAppState,
/// setAppState)` (`:248-263`); `store` stands for both. CC reads the queue
/// with `getAppState()` and clears it with a separate update; both run in
/// one updater here, so a message queued in between is not lost.
pub fn drain_pending_messages(task_id: &str, store: &AppStore) -> Vec<String> {
    let mut drained = Vec::new();
    update_task_state(task_id, store, |task| {
        if task.pending_messages.is_empty() {
            return None;
        }
        drained = task.pending_messages.clone();
        Some(LocalAgentTaskState {
            pending_messages: Vec::new(),
            ..task.clone()
        })
    });
    drained
}

/// Maps to CC `LocalAgentTask.tsx#enqueueAgentNotification` message assembly.
pub fn agent_notification_xml(
    task_id: &str,
    description: &str,
    status: &str,
    error: Option<&str>,
    final_message: Option<&str>,
    usage: Option<(u64, usize, u64)>,
    tool_use_id: Option<&str>,
    worktree: Option<(&str, Option<&str>)>,
) -> String {
    let summary = match status {
        "completed" => format!("Agent \"{description}\" completed"),
        "failed" => format!(
            "Agent \"{description}\" failed: {}",
            error.unwrap_or("Unknown error")
        ),
        _ => format!("Agent \"{description}\" was stopped"),
    };
    let output_path = disk_output::get_task_output_path(task_id)
        .display()
        .to_string();
    let tool_use_id_line = tool_use_id
        .map(|id| format!("\n<{TOOL_USE_ID_TAG}>{id}</{TOOL_USE_ID_TAG}>"))
        .unwrap_or_default();
    let result_section = final_message
        .map(|message| format!("\n<result>{message}</result>"))
        .unwrap_or_default();
    let usage_section = usage
        .map(|(total_tokens, tool_uses, duration_ms)| {
            format!("\n<usage><total_tokens>{total_tokens}</total_tokens><tool_uses>{tool_uses}</tool_uses><duration_ms>{duration_ms}</duration_ms></usage>")
        })
        .unwrap_or_default();
    let worktree_section = worktree
        .map(|(path, branch)| {
            let branch = branch
                .map(|branch| format!("<{WORKTREE_BRANCH_TAG}>{branch}</{WORKTREE_BRANCH_TAG}>"))
                .unwrap_or_default();
            format!("\n<{WORKTREE_TAG}><{WORKTREE_PATH_TAG}>{path}</{WORKTREE_PATH_TAG}>{branch}</{WORKTREE_TAG}>")
        })
        .unwrap_or_default();

    format!(
        "<{TASK_NOTIFICATION_TAG}>\n<{TASK_ID_TAG}>{task_id}</{TASK_ID_TAG}>{tool_use_id_line}\n<{OUTPUT_FILE_TAG}>{output_path}</{OUTPUT_FILE_TAG}>\n<{STATUS_TAG}>{status}</{STATUS_TAG}>\n<{SUMMARY_TAG}>{summary}</{SUMMARY_TAG}>{result_section}{usage_section}{worktree_section}\n</{TASK_NOTIFICATION_TAG}>"
    )
}

/// Maps to CC `LocalAgentTask.tsx#enqueueAgentNotification` calling
/// `messageQueueManager.ts#enqueuePendingNotification` with `{ value, mode }`
/// alone (`:345`): `later` by default, neither meta nor skipping slash
/// commands — the REPL shows it when idle (`handlePromptSubmit.ts:497-512`),
/// and a turn's attachment hides it by its mode (`messages.ts:3739-3755`).
pub fn enqueue_agent_notification_xml(notification: String) {
    crate::utils::message_queue_manager::enqueue_pending_notification(
        crate::utils::message_queue_manager::QueuedCommand {
            value: notification,
            value_blocks: None,
            pre_expansion_value: None,
            pasted_contents: Default::default(),
            mode: "task-notification".to_string(),
            priority: crate::utils::message_queue_manager::QueuePriority::Later,
            agent_id: None,
            is_meta: false,
            origin: None,
            uuid: None,
            skip_slash_commands: false,
            workload: None,
            orphaned_permission: None,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::agent_tool::load_agents_dir::{AgentDefinition, AgentDefinitionSource};
    use crate::types::message::{AssistantMessage, StopReason, TokenUsage, ToolUseBlock};
    use crate::utils::test_env::TEST_ENV_LOCK;

    /// CC `LocalAgentTask.tsx:345`: `enqueuePendingNotification({ value,
    /// mode })` — `later` by default, neither meta nor skipping slash
    /// commands, addressed to no agent.
    #[test]
    fn an_agent_notification_is_queued_as_official() {
        use crate::utils::message_queue_manager as queue;
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        enqueue_agent_notification_xml("<task-notification>x</task-notification>".to_string());
        let queued = queue::get_command_queue();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].value, "<task-notification>x</task-notification>");
        assert_eq!(queued[0].mode, "task-notification");
        assert_eq!(queued[0].priority, queue::QueuePriority::Later);
        assert!(!queued[0].is_meta && !queued[0].skip_slash_commands);
        assert!(queued[0].agent_id.is_none() && queued[0].uuid.is_none());
        queue::reset_command_queue();
    }

    fn store_with_active_speculation()
    -> (crate::state::store::AppStore, crate::tool::AbortController) {
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let context = crate::tool::ToolUseContext::default().with_app_store(store.clone());
        let cache = Arc::new(crate::utils::forked_agent::CacheSafeParams {
            system_prompt: Vec::new(),
            user_context: Default::default(),
            system_context: Default::default(),
            tool_use_context: context,
            fork_context_messages: Arc::new(Vec::new()),
        });
        let abort = crate::tool::AbortController::default();
        store.replace_with(|state| {
            state.prompt_suggestion.text = Some("run the tests".to_string());
            state.speculation = crate::state::app_state_store::SpeculationState::Active(
                crate::state::app_state_store::ActiveSpeculationState {
                    id: uuid::Uuid::new_v4().simple().to_string(),
                    abort_controller: abort.clone(),
                    start_time: 0,
                    messages: Arc::new(Mutex::new(Vec::new())),
                    written_paths: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
                    boundary: None,
                    suggestion_length: 13,
                    tool_use_count: 0,
                    is_pipelined: false,
                    cache_safe_params: cache,
                    pipelined_suggestion: None,
                },
            );
        });
        (store, abort)
    }

    #[test]
    fn progress_tracker_counts_tool_uses_and_latest_cumulative_tokens_like_official() {
        let mut tracker = create_progress_tracker();
        let message = Message::Assistant(AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![AssistantContent::ToolUse(ToolUseBlock {
                id: crate::types::ids::ToolUseId("toolu_read".to_string()),
                name: "Read".to_string(),
                input: serde_json::json!({"file_path":"Cargo.toml"}),
            })],
            model: Some("model".to_string()),
            stop_reason: Some(StopReason::ToolUse),
            usage: Some(TokenUsage {
                input_tokens: 10,
                output_tokens: 3,
                cache_creation_input_tokens: 2,
                cache_read_input_tokens: 1,
                cache_deleted_input_tokens: 0,
            }),
        });
        update_progress_from_message(&mut tracker, &message);
        let progress = get_progress_update(&tracker);
        assert_eq!(progress.tool_use_count, 1);
        assert_eq!(progress.token_count, 16);
        assert_eq!(progress.last_activity.unwrap().tool_name, "Read");
    }

    #[test]
    fn glob_progress_uses_tool_owned_activity_and_search_metadata() {
        let mut tracker = create_progress_tracker();
        let message = Message::Assistant(AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![AssistantContent::ToolUse(ToolUseBlock {
                id: crate::types::ids::ToolUseId("toolu_glob".to_string()),
                name: "Glob".to_string(),
                input: serde_json::json!({"pattern": "src/**/*.rs"}),
            })],
            model: Some("model".to_string()),
            stop_reason: Some(StopReason::ToolUse),
            usage: None,
        });
        update_progress_from_message(&mut tracker, &message);
        let activity = get_progress_update(&tracker)
            .last_activity
            .expect("Glob activity");
        assert_eq!(
            activity.activity_description.as_deref(),
            Some("Finding src/**/*.rs")
        );
        assert!(activity.is_search);
        assert!(!activity.is_read);
    }

    #[test]
    fn register_complete_and_task_output_data_follow_local_agent_lifecycle() {
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::message_queue_manager::clear_command_queue();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let agent = AgentDefinition::new(
            "general-purpose",
            "Use for general tasks",
            AgentDefinitionSource::BuiltIn,
        );
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let task_id = format!("agent-{}", uuid::Uuid::new_v4());
        let task = register_async_agent(
            RegisterAsyncAgentParams {
                agent_id: task_id.clone(),
                description: "inspect".to_string(),
                prompt: "read files".to_string(),
                selected_agent: agent,
                tool_use_id: Some("toolu_agent".to_string()),
            },
            &store,
        );
        assert_eq!(task.status, "running");
        assert!(std::path::Path::new(&task.output_file).exists());
        // Replace a possible transcript symlink with a deterministic fixture;
        // terminal transitions must not append raw answer text to this file.
        crate::utils::task::disk_output::cleanup_task_output(&task_id).unwrap();
        crate::utils::task::disk_output::init_task_output(&task_id).unwrap();
        std::fs::write(&task.output_file, "{\"type\":\"assistant\"}\n").unwrap();
        assert!(append_message_to_local_agent(
            &task_id,
            Message::User(crate::types::message::UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::UserContent::Text(
                    "queued".to_string().into()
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
            }),
            &store,
        ));
        assert_eq!(
            get_local_agent_task(&task_id, &store)
                .unwrap()
                .messages
                .len(),
            1
        );

        // CC `agentToolUtils.ts:603` then `:624-637`: the status transition and
        // the notification are two calls, in that order.
        complete_agent_task(
            &CompletedAgentRun {
                agent_id: task_id.clone(),
                agent_type: "general-purpose".to_string(),
                content: vec!["done".to_string()],
                messages: Vec::new(),
                total_tool_use_count: 0,
                total_duration_ms: 12,
                total_tokens: 34,
                usage: None,
            },
            &store,
        );
        enqueue_agent_notification(EnqueueAgentNotificationParams {
            task_id: &task_id,
            status: "completed",
            error: None,
            final_message: Some("done"),
            usage: Some((34, 0, 12)),
            worktree: None,
            store: &store,
        });

        let snapshot = crate::tools::task_output_tool::get_task_output_data(
            store.get().tasks.get(&task_id).unwrap(),
        );
        assert_eq!(snapshot.task_type, "local_agent");
        assert_eq!(snapshot.status, "completed");
        assert_eq!(snapshot.result.as_deref(), Some("done"));
        assert_eq!(snapshot.output, "done");
        assert_eq!(
            std::fs::read_to_string(&task.output_file).unwrap(),
            "{\"type\":\"assistant\"}\n",
            "clean result text must not corrupt the sidechain transcript/output file"
        );
        assert_eq!(
            crate::utils::message_queue_manager::get_command_queue_length(),
            1
        );
        let queued = crate::utils::message_queue_manager::dequeue(|_| true).unwrap();
        assert!(queued.value.contains("<task-notification>"));
        assert!(queued.value.contains("Agent \"inspect\" completed"));
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
        crate::utils::message_queue_manager::clear_command_queue();
    }

    #[test]
    fn first_agent_notification_aborts_speculation_but_preserves_suggestion() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::message_queue_manager::clear_command_queue();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let (store, speculation_abort) = store_with_active_speculation();
        let task_id = format!("agent-{}", uuid::Uuid::new_v4());
        register_async_agent(
            RegisterAsyncAgentParams {
                agent_id: task_id.clone(),
                description: "inspect".to_string(),
                prompt: "read files".to_string(),
                selected_agent: AgentDefinition::new(
                    "general-purpose",
                    "Use for general tasks",
                    AgentDefinitionSource::BuiltIn,
                ),
                tool_use_id: Some("toolu_agent".to_string()),
            },
            &store,
        );

        complete_agent_task(
            &CompletedAgentRun {
                agent_id: task_id.clone(),
                agent_type: "general-purpose".to_string(),
                content: vec!["done".to_string()],
                messages: Vec::new(),
                total_tool_use_count: 0,
                total_duration_ms: 1,
                total_tokens: 2,
                usage: None,
            },
            &store,
        );
        assert!(
            !speculation_abort.is_aborted(),
            "CC aborts speculation inside enqueueAgentNotification (`:317`), not in completeAgentTask"
        );
        enqueue_agent_notification(EnqueueAgentNotificationParams {
            task_id: &task_id,
            status: "completed",
            error: None,
            final_message: Some("done"),
            usage: Some((2, 0, 1)),
            worktree: None,
            store: &store,
        });

        assert!(speculation_abort.is_aborted());
        let state = store.get();
        assert!(matches!(
            state.speculation,
            crate::state::app_state_store::SpeculationState::Idle
        ));
        assert_eq!(
            state.prompt_suggestion.text.as_deref(),
            Some("run the tests")
        );
        assert_eq!(
            crate::utils::message_queue_manager::get_command_queue_length(),
            1
        );
        complete_agent_task(
            &CompletedAgentRun {
                agent_id: task_id.clone(),
                agent_type: "general-purpose".to_string(),
                content: Vec::new(),
                messages: Vec::new(),
                total_tool_use_count: 0,
                total_duration_ms: 1,
                total_tokens: 0,
                usage: None,
            },
            &store,
        );
        enqueue_agent_notification(EnqueueAgentNotificationParams {
            task_id: &task_id,
            status: "completed",
            error: None,
            final_message: None,
            usage: None,
            worktree: None,
            store: &store,
        });
        assert_eq!(
            crate::utils::message_queue_manager::get_command_queue_length(),
            1,
            "duplicate terminal transition must not enqueue or abort again"
        );
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
        crate::utils::message_queue_manager::clear_command_queue();
    }

    #[test]
    fn reregister_merges_ui_held_fields_like_cc_framework_87_to_97() {
        // CC utils/task/framework.ts:87-97 — re-registering an existing id
        // merges: retain/startTime/messages/diskLoaded/pendingMessages are
        // carried forward; everything else (status, description) refreshes.
        // The resume path (resume_agent.rs re-registering a live agent id)
        // depends on this for elapsed continuity and for queued pending
        // messages surviving the replace.
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let agent = AgentDefinition::new(
            "general-purpose",
            "Use for general tasks",
            AgentDefinitionSource::BuiltIn,
        );
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let task_id = format!("agent-{}", uuid::Uuid::new_v4());
        register_async_agent(
            RegisterAsyncAgentParams {
                agent_id: task_id.clone(),
                description: "first run".to_string(),
                prompt: "start".to_string(),
                selected_agent: agent.clone(),
                tool_use_id: None,
            },
            &store,
        );
        // Seed the merge-listed fields: a viewed-transcript message, a queued
        // pending message, and known startTime/retain/diskLoaded values.
        assert!(append_message_to_local_agent(
            &task_id,
            Message::User(crate::types::message::UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::UserContent::Text(
                    "appended prompt".to_string().into()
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
            }),
            &store,
        ));
        assert_eq!(
            queue_pending_message(&task_id, "queued prompt", &store),
            QueuePendingMessageResult::Queued
        );
        update_task_state(&task_id, &store, |task| {
            Some(LocalAgentTaskState {
                start_time_ms: 12_345,
                retain: true,
                disk_loaded: true,
                ..task.clone()
            })
        });
        // Kill first so the status refresh on re-register is observable.
        assert!(kill_async_agent(&task_id, &store));

        let built = register_async_agent(
            RegisterAsyncAgentParams {
                agent_id: task_id.clone(),
                description: "resumed run".to_string(),
                prompt: "continue".to_string(),
                selected_agent: agent,
                tool_use_id: None,
            },
            &store,
        );
        // CC `:629` returns the state as built; the merge happens in the store.
        assert_ne!(built.start_time_ms, 12_345);

        let stored = get_local_agent_task(&task_id, &store).unwrap();
        // CC :91-95 — the five carried-forward fields…
        assert_eq!(
            stored.start_time_ms, 12_345,
            "startTime survives (elapsed continuity, stable panel sort)"
        );
        assert_eq!(stored.messages.len(), 1, "viewed transcript survives");
        assert_eq!(
            stored.pending_messages,
            vec!["queued prompt".to_string()],
            "queued pending messages survive the replace"
        );
        assert!(stored.retain, "UI-held retain survives");
        assert!(stored.disk_loaded);
        // …and the new state wins elsewhere (CC :87 `{...task, …}`).
        assert_eq!(stored.status, "running");
        assert_eq!(stored.description, "resumed run");
        assert_eq!(stored.prompt, "continue");
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
    }

    #[test]
    fn foreground_registration_background_and_unregister_follow_official_lifecycle() {
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let agent = AgentDefinition::new(
            "general-purpose",
            "Use for general tasks",
            AgentDefinitionSource::BuiltIn,
        );
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let foreground = |agent_id: &str, agent: AgentDefinition, tool_use_id: Option<&str>| {
            register_agent_foreground(
                RegisterAgentForegroundParams {
                    agent_id: agent_id.to_string(),
                    description: "inspect".to_string(),
                    prompt: "read files".to_string(),
                    selected_agent: agent,
                    auto_background_ms: None,
                    tool_use_id: tool_use_id.map(str::to_string),
                },
                &store,
            )
        };
        let task_id = format!("agent-{}", uuid::Uuid::new_v4());
        let registration = foreground(&task_id, agent.clone(), Some("toolu_agent"));
        assert_eq!(registration.task_id, task_id);
        assert!(!*registration.background_signal.borrow());
        let task = get_local_agent_task(&task_id, &store).unwrap();
        assert_eq!(task.status, "running");
        assert!(!task.is_backgrounded);
        assert!(background_agent_task(&task_id, &store));
        assert!(*registration.background_signal.borrow());
        assert!(
            get_local_agent_task(&task_id, &store)
                .unwrap()
                .is_backgrounded
        );
        assert!(!unregister_agent_foreground(&task_id, &store));
        assert!(get_local_agent_task(&task_id, &store).is_some());
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);

        let task_id = format!("agent-{}", uuid::Uuid::new_v4());
        let registration = foreground(&task_id, agent.clone(), None);
        assert!(unregister_agent_foreground(&registration.task_id, &store));
        assert!(get_local_agent_task(&task_id, &store).is_none());
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);

        // CC LocalAgentTask.tsx:747 — `!isLocalAgentTask(task) ||
        // task.isBackgrounded` is the WHOLE gate: no status condition, so a
        // terminal (killed) foreground task can still be flipped.
        let task_id = format!("agent-{}", uuid::Uuid::new_v4());
        let registration = foreground(&task_id, agent, None);
        assert!(kill_async_agent(&task_id, &store));
        assert!(
            background_agent_task(&task_id, &store),
            "terminal + not backgrounded still flips (CC has no status gate)"
        );
        // CC `killAsyncAgent` (`:366-388`) leaves `backgroundSignalResolvers`
        // alone, so the flip still resolves the signal (`:766-771`).
        assert!(*registration.background_signal.borrow());
        assert!(
            get_local_agent_task(&task_id, &store)
                .unwrap()
                .is_backgrounded
        );
        assert!(
            !background_agent_task(&task_id, &store),
            "already backgrounded"
        );
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
    }

    #[test]
    fn bulk_kill_aborts_all_running_agents_and_marks_aggregate_notified() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let agent = AgentDefinition::new(
            "general-purpose",
            "Use for general tasks",
            AgentDefinitionSource::BuiltIn,
        );
        let (store, speculation_abort) = store_with_active_speculation();
        for (id, description) in [("agent-one", "inspect"), ("agent-two", "test")] {
            register_async_agent(
                RegisterAsyncAgentParams {
                    agent_id: id.to_string(),
                    description: description.to_string(),
                    prompt: description.to_string(),
                    selected_agent: agent.clone(),
                    tool_use_id: None,
                },
                &store,
            );
        }

        let killed = kill_all_running_agent_tasks(&store);
        // CC `useCancelRequest.ts:172-181`: neither pass aborts speculation.
        assert!(!speculation_abort.is_aborted());
        assert!(matches!(
            store.get().speculation,
            crate::state::app_state_store::SpeculationState::Active(_)
        ));
        assert_eq!(killed.len(), 2);
        for id in ["agent-one", "agent-two"] {
            let task = get_local_agent_task(id, &store).unwrap();
            assert_eq!(task.status, "killed");
            assert!(task.notified);
            assert!(task.abort_controller.is_aborted());
            let _ = crate::utils::task::disk_output::cleanup_task_output(id);
        }
    }

    fn app_state_agent(store: &AppStore, task_id: &str) -> LocalAgentTaskState {
        get_local_agent_task(task_id, store)
            .unwrap_or_else(|| panic!("expected a local_agent entry for {task_id}"))
    }

    #[test]
    fn async_lifecycle_writes_app_state_tasks() {
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::message_queue_manager::clear_command_queue();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let agent = AgentDefinition::new(
            "general-purpose",
            "Use for general tasks",
            AgentDefinitionSource::BuiltIn,
        );

        // CC `:627` registerTask.
        let task_id = format!("agent-{}", uuid::Uuid::new_v4());
        register_async_agent(
            RegisterAsyncAgentParams {
                agent_id: task_id.clone(),
                description: "inspect".to_string(),
                prompt: "read files".to_string(),
                selected_agent: agent,
                tool_use_id: None,
            },
            &store,
        );
        let entry = app_state_agent(&store, &task_id);
        assert_eq!(entry.task_type, "local_agent");
        assert_eq!(entry.status, "running");
        assert_eq!(entry.description, "inspect");
        assert!(entry.is_backgrounded);
        assert!(!entry.retain);
        assert!(!entry.notified);
        assert_eq!(entry.evict_after, None);

        // CC `:526` completeAgentTask — terminal status + grace deadline.
        complete_agent_task(
            &CompletedAgentRun {
                agent_id: task_id.clone(),
                agent_type: "general-purpose".to_string(),
                content: vec!["done".to_string()],
                messages: Vec::new(),
                total_tool_use_count: 0,
                total_duration_ms: 1,
                total_tokens: 2,
                usage: None,
            },
            &store,
        );
        let entry = app_state_agent(&store, &task_id);
        assert_eq!(entry.status, "completed");
        assert!(
            entry.evict_after.is_some(),
            "non-retained terminal task gets the PANEL_GRACE_MS deadline (CC :526)"
        );

        // CC `:299-308` enqueueAgentNotification — the notified flip is written
        // before the queue write.
        enqueue_agent_notification(EnqueueAgentNotificationParams {
            task_id: &task_id,
            status: "completed",
            error: None,
            final_message: None,
            usage: None,
            worktree: None,
            store: &store,
        });
        assert!(app_state_agent(&store, &task_id).notified);

        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
        crate::utils::message_queue_manager::clear_command_queue();
    }

    #[test]
    fn update_task_state_writes_nothing_when_the_updater_keeps_the_task() {
        // CC framework.ts:59-63 — an updater that returns the same reference
        // does not notify s.tasks subscribers.
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let task_id = format!("agent-{}", uuid::Uuid::new_v4());
        register_async_agent(
            RegisterAsyncAgentParams {
                agent_id: task_id.clone(),
                description: "inspect".to_string(),
                prompt: "read files".to_string(),
                selected_agent: AgentDefinition::new(
                    "general-purpose",
                    "Use for general tasks",
                    AgentDefinitionSource::BuiltIn,
                ),
                tool_use_id: None,
            },
            &store,
        );
        let revision = store.revision();
        update_task_state(&task_id, &store, |_task| None);
        assert_eq!(
            store.revision(),
            revision,
            "same-reference updater → no install/notify"
        );
        update_task_state(&task_id, &store, |task| {
            Some(LocalAgentTaskState {
                description: "renamed".to_string(),
                ..task.clone()
            })
        });
        assert!(store.revision() > revision, "a new state installs");
        assert_eq!(app_state_agent(&store, &task_id).description, "renamed");
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
    }

    #[test]
    fn foreground_lifecycle_flips_backgrounded_kills_and_unregisters() {
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let agent = AgentDefinition::new(
            "general-purpose",
            "Use for general tasks",
            AgentDefinitionSource::BuiltIn,
        );

        // CC `:699` registerTask — foreground registration writes
        // `isBackgrounded: false`.
        let task_id = format!("agent-{}", uuid::Uuid::new_v4());
        register_agent_foreground(
            RegisterAgentForegroundParams {
                agent_id: task_id.clone(),
                description: "inspect".to_string(),
                prompt: "read files".to_string(),
                selected_agent: agent.clone(),
                auto_background_ms: None,
                tool_use_id: None,
            },
            &store,
        );
        assert!(!app_state_agent(&store, &task_id).is_backgrounded);

        // CC `:752-764` backgroundAgentTask.
        assert!(background_agent_task(&task_id, &store));
        assert!(app_state_agent(&store, &task_id).is_backgrounded);

        // CC `:379` killAsyncAgent — killed + grace deadline.
        assert!(kill_async_agent(&task_id, &store));
        let entry = app_state_agent(&store, &task_id);
        assert_eq!(entry.status, "killed");
        assert!(entry.evict_after.is_some());
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);

        // CC `:788-799` unregisterAgentForeground — the entry is removed.
        let task_id = format!("agent-{}", uuid::Uuid::new_v4());
        register_agent_foreground(
            RegisterAgentForegroundParams {
                agent_id: task_id.clone(),
                description: "inspect".to_string(),
                prompt: "read files".to_string(),
                selected_agent: agent,
                auto_background_ms: None,
                tool_use_id: None,
            },
            &store,
        );
        assert!(store.get().tasks.contains_key(&task_id));
        assert!(unregister_agent_foreground(&task_id, &store));
        assert!(!store.get().tasks.contains_key(&task_id));
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
    }

    fn register_for_cleanup_test(
        task_id: &str,
        store: &crate::state::store::AppStore,
    ) -> Arc<crate::utils::cleanup_registry::CleanupRegistration> {
        register_async_agent(
            RegisterAsyncAgentParams {
                agent_id: task_id.to_string(),
                description: "inspect".to_string(),
                prompt: "read files".to_string(),
                selected_agent: AgentDefinition::new(
                    "general-purpose",
                    "Use for general tasks",
                    AgentDefinitionSource::BuiltIn,
                ),
                tool_use_id: None,
            },
            store,
        )
        .unregister_cleanup
        .expect("registered with a kill cleanup")
    }

    /// CC `:620-622`: `registerCleanup(async () => { killAsyncAgent(agentId,
    /// setAppState) })` is what kills a running agent at process exit.
    #[test]
    fn shutdown_cleanups_kill_running_agents() {
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let task_id = format!("agent-{}", uuid::Uuid::new_v4());
        register_for_cleanup_test(&task_id, &store);
        crate::utils::cleanup_registry::run_cleanup_functions_sync();
        let task = get_local_agent_task(&task_id, &store).unwrap();
        assert_eq!(task.status, "killed");
        assert!(task.abort_controller.is_aborted());
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
    }

    /// CC unregisters the kill cleanup when the task completes (`:519`),
    /// fails (`:549`), is killed (`:374`) or leaves the foreground
    /// (`:796`/`:803`).
    #[test]
    fn terminal_transitions_and_foreground_unregister_drop_the_kill_cleanup() {
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let id = || format!("agent-{}", uuid::Uuid::new_v4());

        // A registration nobody dropped unregisters once.
        let kept = id();
        assert!(register_for_cleanup_test(&kept, &store).unregister());

        let completed = id();
        let registration = register_for_cleanup_test(&completed, &store);
        complete_agent_task(
            &CompletedAgentRun {
                agent_id: completed.clone(),
                agent_type: "general-purpose".to_string(),
                content: Vec::new(),
                messages: Vec::new(),
                total_tool_use_count: 0,
                total_duration_ms: 0,
                total_tokens: 0,
                usage: None,
            },
            &store,
        );
        assert!(
            !registration.unregister(),
            "completeAgentTask unregistered it"
        );
        assert!(
            get_local_agent_task(&completed, &store)
                .unwrap()
                .unregister_cleanup
                .is_none()
        );

        let failed = id();
        let registration = register_for_cleanup_test(&failed, &store);
        fail_agent_task(&failed, "boom", &store);
        assert!(!registration.unregister(), "failAgentTask unregistered it");

        let killed = id();
        let registration = register_for_cleanup_test(&killed, &store);
        assert!(kill_async_agent(&killed, &store));
        assert!(!registration.unregister(), "killAsyncAgent unregistered it");

        let foreground = id();
        let registration = register_agent_foreground(
            RegisterAgentForegroundParams {
                agent_id: foreground.clone(),
                description: "inspect".to_string(),
                prompt: "read files".to_string(),
                selected_agent: AgentDefinition::new(
                    "general-purpose",
                    "Use for general tasks",
                    AgentDefinitionSource::BuiltIn,
                ),
                auto_background_ms: None,
                tool_use_id: None,
            },
            &store,
        );
        let cleanup = get_local_agent_task(&registration.task_id, &store)
            .and_then(|task| task.unregister_cleanup)
            .expect("registered with a kill cleanup");
        assert!(unregister_agent_foreground(&foreground, &store));
        assert!(
            !cleanup.unregister(),
            "unregisterAgentForeground unregistered it"
        );

        for task_id in [kept, completed, failed, killed, foreground] {
            let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
        }
    }

    #[test]
    fn agent_notification_xml_matches_official_tag_shape() {
        let xml = agent_notification_xml(
            "agent-1",
            "inspect",
            "completed",
            None,
            Some("done"),
            Some((10, 2, 33)),
            Some("toolu_agent"),
            Some(("/tmp/worktree", Some("branch"))),
        );
        assert!(xml.starts_with("<task-notification>"));
        assert!(xml.contains("<task-id>agent-1</task-id>"));
        assert!(xml.contains("<tool-use-id>toolu_agent</tool-use-id>"));
        assert!(xml.contains("<status>completed</status>"));
        assert!(xml.contains("<summary>Agent \"inspect\" completed</summary>"));
        assert!(xml.contains("<result>done</result>"));
        assert!(xml.contains("<total_tokens>10</total_tokens>"));
        assert!(xml.contains("<worktreePath>/tmp/worktree</worktreePath>"));
    }
}
