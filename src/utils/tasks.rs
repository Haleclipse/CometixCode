//! Task utility seam.
//!
//! Maps to CC `utils/tasks.ts` (TodoV2 disk store under `~/.claude/tasks/`).
//! Local Bash lifecycle state belongs to `tasks/local_shell_task`, matching
//! CC's source ownership.

use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};

use crate::utils::process_env::JsTruthy;
use crate::utils::string_utils::{JsTrim, js_parse_int};
#[cfg(test)]
use crate::utils::test_env::{EnvVarGuard, TestStateLock};
use crate::utils::zod;
use crate::utils::zod::javascript_number_to_string;

/// High water mark file name - stores the maximum task ID ever assigned
const HIGH_WATER_MARK_FILE: &str = ".highwatermark";

/// Maps to: CC `utils/tasks.ts:69` `TASK_STATUSES`.
pub const TASK_STATUSES: [&str; 3] = ["pending", "in_progress", "completed"];

/// Maps to: CC `utils/tasks.ts:71-73` `TaskStatusSchema`.
///
/// `TaskUpdateTool` widens this with `.or(z.literal('deleted'))`; the base set
/// stays here, where CC keeps it.
pub fn task_status_schema() -> &'static zod::Schema {
    static SCHEMA: LazyLock<zod::Schema> =
        LazyLock::new(|| zod::enumeration(TASK_STATUSES.to_vec()));
    &SCHEMA
}

/// Maps to: CC `utils/tasks.ts:76-88` `TaskSchema`.
fn task_schema() -> &'static zod::Schema {
    static SCHEMA: LazyLock<zod::Schema> = LazyLock::new(|| {
        zod::object(vec![
            ("id", zod::string()),
            ("subject", zod::string()),
            ("description", zod::string()),
            ("activeForm", zod::string().optional()),
            ("owner", zod::string().optional()),
            ("status", task_status_schema().clone()),
            ("blocks", zod::array(zod::string())),
            ("blockedBy", zod::array(zod::string())),
            ("metadata", zod::record(zod::any()).optional()),
        ])
    });
    &SCHEMA
}

static LEADER_TEAM_NAME: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

/// Maps to: CC `utils/tasks.ts:18` `tasksUpdated = createSignal()`: listeners
/// for task list updates in this process (immediate UI refresh).
static TASKS_UPDATED: LazyLock<crate::utils::signal::Signal<()>> =
    LazyLock::new(crate::utils::signal::create_signal);

/// Maps to: CC `utils/tasks.ts:53` `onTasksUpdated`. Returns the
/// unsubscribe function.
pub fn on_tasks_updated(
    listener: impl Fn() + Send + Sync + 'static,
) -> impl FnOnce() + Send + Sync + 'static {
    TASKS_UPDATED.subscribe(move |()| listener())
}

/// Maps to: CC `utils/tasks.ts:61-67` `notifyTasksUpdated`: called after
/// every task list mutation, some with its lock held. A listener's panic is
/// swallowed, as CC's try/catch swallows a throw, so the mutation still
/// succeeds for its caller.
pub fn notify_tasks_updated() {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        TASKS_UPDATED.emit(&());
    }));
}

/// Maps to: CC `utils/tasks.ts#sanitizePathComponent`. The regex has no `u`
/// flag, so it replaces UTF-16 code units: a character outside the BMP
/// becomes two `-`.
pub fn sanitize_path_component(input: &str) -> String {
    let mut sanitized = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            sanitized.push(ch);
        } else {
            sanitized.extend(std::iter::repeat_n('-', ch.len_utf16()));
        }
    }
    sanitized
}

/// Maps to: CC `utils/tasks.ts#setLeaderTeamName`.
pub fn set_leader_team_name(team_name: &str) {
    {
        let mut leader = LEADER_TEAM_NAME.lock().unwrap();
        if leader.as_deref() == Some(team_name) {
            return;
        }
        *leader = Some(team_name.to_string());
    }
    // CC `:34-36`: a new task list ID is a "tasks updated" event — the
    // subscribers now look at another directory.
    notify_tasks_updated();
}

/// Maps to: CC `utils/tasks.ts#clearLeaderTeamName`.
pub fn clear_leader_team_name() {
    if LEADER_TEAM_NAME.lock().unwrap().take().is_none() {
        return;
    }
    notify_tasks_updated();
}

/// Maps to: CC `utils/tasks.ts#getTaskListId`.
pub fn get_task_list_id() -> String {
    if let Some(task_list_id) = crate::utils::process_env::var("CLAUDE_CODE_TASK_LIST_ID").truthy()
    {
        return task_list_id;
    }
    crate::utils::teammate::get_team_name(None)
        .or_else(|| LEADER_TEAM_NAME.lock().unwrap().clone())
        .unwrap_or_else(crate::bootstrap::state::get_session_id)
}

/// Maps to: CC `utils/tasks.ts#getTasksDir`.
pub fn get_tasks_dir(task_list_id: &str) -> std::path::PathBuf {
    crate::utils::env_utils::get_claude_config_home_dir()
        .join("tasks")
        .join(sanitize_path_component(task_list_id))
}

/// Maps to: CC `utils/tasks.ts#ensureTasksDir` (`:233-241`): a failed mkdir
/// is swallowed, and the operation after it reports the failure.
pub fn ensure_tasks_dir(task_list_id: &str) {
    let _ = std::fs::create_dir_all(get_tasks_dir(task_list_id));
}

/// Maps to: CC `utils/tasks.ts#getHighWaterMarkPath`.
fn high_water_mark_path(task_list_id: &str) -> std::path::PathBuf {
    get_tasks_dir(task_list_id).join(HIGH_WATER_MARK_FILE)
}

/// Maps to: CC `utils/tasks.ts#readHighWaterMark`.
fn read_high_water_mark(task_list_id: &str) -> f64 {
    let Ok(content) = std::fs::read_to_string(high_water_mark_path(task_list_id)) else {
        return 0.0;
    };
    let value = js_parse_int(content.js_trim(), Some(10));
    if value.is_nan() { 0.0 } else { value }
}

/// Maps to: CC `utils/tasks.ts#writeHighWaterMark`.
fn write_high_water_mark(task_list_id: &str, value: f64) -> std::io::Result<()> {
    let path = high_water_mark_path(task_list_id);
    // A failed write reads as Node's `writeFile` error (`:125-131`).
    std::fs::write(&path, javascript_number_to_string(value)).map_err(|error| {
        std::io::Error::new(
            error.kind(),
            crate::utils::errors::format_native_file_error(&error, "open", Some(&path)),
        )
    })
}

/// Maps to: CC `utils/tasks.ts#findHighestTaskIdFromFiles`.
fn find_highest_task_id_from_files(task_list_id: &str) -> f64 {
    let Ok(entries) = std::fs::read_dir(get_tasks_dir(task_list_id)) else {
        return 0.0;
    };
    let mut highest = 0.0;
    for file in entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
    {
        if !file.ends_with(".json") {
            continue;
        }
        let task_id = js_parse_int(&file.replacen(".json", "", 1), Some(10));
        if !task_id.is_nan() && task_id > highest {
            highest = task_id;
        }
    }
    highest
}

/// Maps to: CC `utils/tasks.ts#findHighestTaskId`.
fn find_highest_task_id(task_list_id: &str) -> f64 {
    find_highest_task_id_from_files(task_list_id).max(read_high_water_mark(task_list_id))
}

/// Maps to: CC `utils/tasks.ts#getTaskPath`.
pub fn get_task_path(task_list_id: &str, task_id: &str) -> std::path::PathBuf {
    get_tasks_dir(task_list_id).join(format!("{}.json", sanitize_path_component(task_id)))
}

/// Maps to: CC `LOCK_OPTIONS` (`utils/tasks.ts:102-108`) and the `try {
/// release = await lockfile.lock(file, LOCK_OPTIONS); … } finally { await
/// release?.() }` each mutation wraps its reads and writes in: the lock keeps
/// the other processes on the list out, Claude Code's included, and other
/// threads of this one. It is waited for up to about 2.6 s, for the 10 or
/// more agents of a swarm. The callers are sync (PORTING A4), so the wait goes
/// through [`crate::utils::process_runtime::block_on_from_sync`]. A release
/// that fails is the error, over whatever `body` returned, as `finally` has
/// it.
fn with_lock<T>(
    file: std::path::PathBuf,
    body: impl FnOnce() -> std::io::Result<T>,
) -> std::io::Result<T> {
    use crate::utils::lockfile::{LockOptions, Retries, RetryOptions};
    let options = LockOptions {
        retries: Some(Retries::Options(RetryOptions {
            retries: Some(30),
            min_timeout: Some(5.0),
            max_timeout: Some(100.0),
        })),
        ..LockOptions::default()
    };
    let release = crate::utils::process_runtime::block_on_from_sync(async move {
        crate::utils::lockfile::lock(&file, options).await
    })
    .ok_or_else(|| std::io::Error::other("no runtime to wait for the task lock on"))?
    .map_err(std::io::Error::other)?;
    let result = body();
    release.release_sync().map_err(std::io::Error::other)?;
    result
}

/// Maps to: CC `utils/tasks.ts:501-523` `getTaskListLockPath` and
/// `ensureTaskListLockFile`: the file the list-level lock is taken on, which
/// has to exist. "The first one to create wins silently."
fn ensure_task_list_lock_file(task_list_id: &str) -> std::path::PathBuf {
    ensure_tasks_dir(task_list_id);
    let lock_path = get_tasks_dir(task_list_id).join(".lock");
    let _ = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path);
    lock_path
}

/// Maps to: CC `utils/tasks.ts:147-188` `resetTaskList`.
pub fn reset_task_list(task_list_id: &str) -> std::io::Result<()> {
    with_lock(ensure_task_list_lock_file(task_list_id), || {
        // Find the current highest ID and save it to the high water mark file
        let current_highest = find_highest_task_id_from_files(task_list_id);
        if current_highest > 0.0 {
            let existing_mark = read_high_water_mark(task_list_id);
            if current_highest > existing_mark {
                write_high_water_mark(task_list_id, current_highest)?;
            }
        }
        // Delete all task files
        if let Ok(entries) = std::fs::read_dir(get_tasks_dir(task_list_id)) {
            for entry in entries.flatten() {
                let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
                    continue;
                };
                if name.ends_with(".json") && !name.starts_with('.') {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        notify_tasks_updated();
        Ok(())
    })
}

/// Maps to: CC `utils/tasks.ts:133-139` `isTodoV2Enabled()`.
///
/// Force-enable tasks in non-interactive mode via `CLAUDE_CODE_ENABLE_TASKS`
/// (SDK users who want Task tools over TodoWrite); otherwise Task tools are
/// interactive-only, keyed off the bootstrap session flag
/// (`getIsNonInteractiveSession()`), not an env var.
pub fn is_todo_v2_enabled() -> bool {
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_ENABLE_TASKS").as_deref(),
    ) {
        return true;
    }
    !crate::bootstrap::state::get_is_non_interactive_session()
}

/// A task tracked by the TaskCreate/Get/List/Update tool family.
/// Maps to: CC `utils/tasks.ts` `Task` / `TaskSchema` (disk JSON). Also the
/// `task_reminder` attachment's `content: Task[]` element
/// (utils/attachments.ts:485-489), hence `pub` + `Eq` for the typed
/// [`crate::utils::attachments::Attachment`] union.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRecord {
    pub(crate) id: String,
    pub(crate) subject: String,
    pub(crate) description: String,
    /// Maps to CC `Task.activeForm`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) active_form: Option<String>,
    pub(crate) status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) owner: Option<String>,
    #[serde(default)]
    pub(crate) blocks: Vec<String>,
    #[serde(default)]
    pub(crate) blocked_by: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) metadata: Option<serde_json::Map<String, serde_json::Value>>,
}

/// New-task payload without id — maps to CC `Omit<Task, 'id'>`.
#[derive(Debug, Clone)]
pub(crate) struct NewTaskData {
    pub(crate) subject: String,
    pub(crate) description: String,
    pub(crate) active_form: Option<String>,
    pub(crate) status: String,
    pub(crate) owner: Option<String>,
    pub(crate) blocks: Vec<String>,
    pub(crate) blocked_by: Vec<String>,
    pub(crate) metadata: Option<serde_json::Map<String, serde_json::Value>>,
}

/// Maps to: CC `utils/tasks.ts:284-308` `createTask`.
pub(crate) fn create_task(task_list_id: &str, data: NewTaskData) -> std::io::Result<String> {
    with_lock(ensure_task_list_lock_file(task_list_id), || {
        // Read highest ID from disk while holding the lock
        let id = javascript_number_to_string(find_highest_task_id(task_list_id) + 1.0);
        write_task(
            task_list_id,
            &TaskRecord {
                id: id.clone(),
                subject: data.subject,
                description: data.description,
                active_form: data.active_form,
                status: data.status,
                owner: data.owner,
                blocks: data.blocks,
                blocked_by: data.blocked_by,
                metadata: data.metadata,
            },
        )?;
        Ok(id)
    })
}

/// Maps to: CC `utils/tasks.ts:310-350` `getTask`. A task whose file is not
/// one is `None` too, and logged.
pub(crate) fn get_task(task_list_id: &str, task_id: &str) -> Option<TaskRecord> {
    use crate::utils::build_profile::{InternalCapability, has_internal_capability};
    let path = get_task_path(task_list_id, task_id);
    let failed = |message: String| {
        crate::utils::debug::log_for_debugging(&format!(
            "[Tasks] Failed to read task {task_id}: {message}"
        ));
        crate::utils::log::log_error(crate::utils::log::LogError::new(message));
        None
    };
    let content = match std::fs::read(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            return failed(crate::utils::errors::format_native_file_error(
                &error,
                "open",
                Some(&path),
            ));
        }
    };
    let mut data = match crate::utils::json::parse_json_value(&String::from_utf8_lossy(&content)) {
        Ok(data) => data,
        Err(error) => return failed(error.to_string()),
    };
    // TEMPORARY: Migrate old status names for existing sessions (ant-only)
    if has_internal_capability(InternalCapability::Tools)
        && let Some(status) = data.get_mut("status")
    {
        let migrated = match status.as_str() {
            Some("open") => Some("pending"),
            Some("resolved") => Some("completed"),
            // Migrate development task statuses to in_progress
            Some("planning" | "implementing" | "reviewing" | "verifying") => Some("in_progress"),
            _ => None,
        };
        if let Some(migrated) = migrated {
            *status = migrated.into();
        }
    }
    match zod::safe_parse(task_schema(), &data) {
        Ok(task) => serde_json::from_value(task).ok(),
        Err(error) => {
            crate::utils::debug::log_for_debugging(&format!(
                "[Tasks] Task {task_id} failed schema validation: {}",
                error.message()
            ));
            None
        }
    }
}

/// `await writeFile(path, jsonStringify(task, null, 2))` and
/// `notifyTasksUpdated()`, as `createTask` (`:299-301`) and
/// `updateTaskUnsafe` (`:364-366`) do under the lock.
fn write_task(task_list_id: &str, task: &TaskRecord) -> std::io::Result<()> {
    let path = get_task_path(task_list_id, &task.id);
    let json = serde_json::to_string_pretty(task)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    // A failed write reads as Node's `writeFile` error, which is what CC's
    // callers throw.
    std::fs::write(&path, json).map_err(|error| {
        std::io::Error::new(
            error.kind(),
            crate::utils::errors::format_native_file_error(&error, "open", Some(&path)),
        )
    })?;
    notify_tasks_updated();
    Ok(())
}

/// Maps to: CC `utils/tasks.ts#listTasks`.
pub(crate) fn list_tasks(task_list_id: &str) -> Vec<TaskRecord> {
    let Ok(entries) = std::fs::read_dir(get_tasks_dir(task_list_id)) else {
        return Vec::new();
    };
    // CC's `readdir` order under Node: libuv's scandir sorts the names, so
    // "10.json" comes before "2.json". (Bun returns directory order; this
    // follows Node.)
    let mut files = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect::<Vec<_>>();
    files.sort();
    files
        .iter()
        .filter(|file| file.ends_with(".json"))
        .filter_map(|file| get_task(task_list_id, &file.replacen(".json", "", 1)))
        .collect()
}

/// Maps to: CC `utils/tasks.ts:393-441` `deleteTask`: locked only where it
/// updates the other tasks. What throws on the way is its catch's `false`.
pub(crate) fn delete_task(task_list_id: &str, task_id: &str) -> bool {
    let delete = || -> std::io::Result<bool> {
        // Update high water mark before deleting to prevent ID reuse
        let numeric_id = js_parse_int(task_id, Some(10));
        if !numeric_id.is_nan() && numeric_id > read_high_water_mark(task_list_id) {
            write_high_water_mark(task_list_id, numeric_id)?;
        }

        // Delete the task file; one that is not there is `false` too
        std::fs::remove_file(get_task_path(task_list_id, task_id))?;

        // Remove references to this task from other tasks
        for task in list_tasks(task_list_id) {
            let without_deleted = |ids: &[String]| -> Vec<String> {
                ids.iter().filter(|id| *id != task_id).cloned().collect()
            };
            let new_blocks = without_deleted(&task.blocks);
            let new_blocked_by = without_deleted(&task.blocked_by);
            if new_blocks.len() != task.blocks.len()
                || new_blocked_by.len() != task.blocked_by.len()
            {
                update_task(
                    task_list_id,
                    &task.id,
                    TaskUpdatePatch {
                        blocks: Some(new_blocks),
                        blocked_by: Some(new_blocked_by),
                        ..Default::default()
                    },
                )?;
            }
        }

        notify_tasks_updated();
        Ok(true)
    };
    delete().unwrap_or(false)
}

/// Maps to: CC `utils/tasks.ts:458-486` `blockTask`.
/// `Ok(false)` when either task does not exist (CC's `false`, `:467-469`);
/// `Err` is what CC's `updateTask` throws: a lock not had, or a failed write.
pub(crate) fn block_task(
    task_list_id: &str,
    from_task_id: &str,
    to_task_id: &str,
) -> std::io::Result<bool> {
    let Some(from_task) = get_task(task_list_id, from_task_id) else {
        return Ok(false);
    };
    let Some(to_task) = get_task(task_list_id, to_task_id) else {
        return Ok(false);
    };
    // Update source task: A blocks B
    if !from_task.blocks.iter().any(|id| id == to_task_id) {
        let mut blocks = from_task.blocks;
        blocks.push(to_task_id.to_string());
        update_task(
            task_list_id,
            from_task_id,
            TaskUpdatePatch {
                blocks: Some(blocks),
                ..Default::default()
            },
        )?;
    }
    // Update target task: B is blockedBy A
    if !to_task.blocked_by.iter().any(|id| id == from_task_id) {
        let mut blocked_by = to_task.blocked_by;
        blocked_by.push(from_task_id.to_string());
        update_task(
            task_list_id,
            to_task_id,
            TaskUpdatePatch {
                blocked_by: Some(blocked_by),
                ..Default::default()
            },
        )?;
    }
    Ok(true)
}

/// Maps to: CC `utils/tasks.ts#ClaimTaskResult`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClaimTaskResult {
    pub(crate) success: bool,
    pub(crate) reason: Option<&'static str>,
    pub(crate) task: Option<TaskRecord>,
    pub(crate) busy_with_tasks: Vec<String>,
    pub(crate) blocked_by_tasks: Vec<String>,
}

impl ClaimTaskResult {
    fn success(task: Option<TaskRecord>) -> Self {
        Self {
            success: true,
            reason: None,
            task,
            busy_with_tasks: Vec::new(),
            blocked_by_tasks: Vec::new(),
        }
    }

    fn failure(reason: &'static str, task: Option<TaskRecord>) -> Self {
        Self {
            success: false,
            reason: Some(reason),
            task,
            busy_with_tasks: Vec::new(),
            blocked_by_tasks: Vec::new(),
        }
    }
}

/// Maps to: CC `utils/tasks.ts:541-612` `claimTask`. Its
/// `options.checkAgentBusy`, and the `claimTaskWithBusyCheck` (`:618-692`)
/// behind it, have no caller in CC and are not ported.
pub(crate) fn claim_task(
    task_list_id: &str,
    task_id: &str,
    claimant_agent_id: &str,
) -> ClaimTaskResult {
    // Check existence before locking: the lock needs the file
    if get_task(task_list_id, task_id).is_none() {
        return ClaimTaskResult::failure("task_not_found", None);
    }
    with_lock(get_task_path(task_list_id, task_id), || {
        // Read current task state
        let Some(task) = get_task(task_list_id, task_id) else {
            return Ok(ClaimTaskResult::failure("task_not_found", None));
        };

        // Check if already claimed by another agent
        if task
            .owner
            .as_deref()
            .truthy()
            .is_some_and(|owner| owner != claimant_agent_id)
        {
            return Ok(ClaimTaskResult::failure("already_claimed", Some(task)));
        }

        // Check if already resolved
        if task.status == "completed" {
            return Ok(ClaimTaskResult::failure("already_resolved", Some(task)));
        }

        // Check for unresolved blockers (open or in_progress tasks block)
        let unresolved_task_ids = list_tasks(task_list_id)
            .into_iter()
            .filter(|task| task.status != "completed")
            .map(|task| task.id)
            .collect::<std::collections::HashSet<_>>();
        let blocked_by_tasks = task
            .blocked_by
            .iter()
            .filter(|id| unresolved_task_ids.contains(*id))
            .cloned()
            .collect::<Vec<_>>();
        if !blocked_by_tasks.is_empty() {
            let mut result = ClaimTaskResult::failure("blocked", Some(task));
            result.blocked_by_tasks = blocked_by_tasks;
            return Ok(result);
        }

        // Claim the task (already holding its lock - use unsafe variant)
        let updated = update_task_unsafe(
            task_list_id,
            task_id,
            TaskUpdatePatch {
                owner: Some(Some(claimant_agent_id.to_string())),
                ..Default::default()
            },
        )?;
        Ok(ClaimTaskResult::success(updated))
    })
    .unwrap_or_else(|error| {
        crate::utils::debug::log_for_debugging(&format!(
            "[Tasks] Failed to claim task {task_id}: {error}"
        ));
        crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
        ClaimTaskResult::failure("task_not_found", None)
    })
}

/// Patch shape for `update_task`; maps to TS `Partial<Omit<Task, 'id'>>`.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct TaskUpdatePatch {
    pub(crate) subject: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) active_form: Option<String>,
    pub(crate) status: Option<String>,
    pub(crate) owner: Option<Option<String>>,
    pub(crate) blocks: Option<Vec<String>>,
    pub(crate) blocked_by: Option<Vec<String>>,
    pub(crate) metadata: Option<Option<serde_json::Map<String, serde_json::Value>>>,
}

/// Maps to: CC `utils/tasks.ts:370-391` `updateTask`: `Ok(None)` for a task
/// that does not exist (CC's `null`), `Err` for a lock that was not had or a
/// write that failed (CC throws).
pub(crate) fn update_task(
    task_list_id: &str,
    task_id: &str,
    patch: TaskUpdatePatch,
) -> std::io::Result<Option<TaskRecord>> {
    // Check existence before locking: the lock needs the file
    if get_task(task_list_id, task_id).is_none() {
        return Ok(None);
    }
    with_lock(get_task_path(task_list_id, task_id), || {
        update_task_unsafe(task_list_id, task_id, patch)
    })
}

/// Maps to: CC `utils/tasks.ts:352-368` `updateTaskUnsafe`: "Internal: no
/// lock. Callers already holding a lock on taskPath must use this to avoid
/// deadlock".
fn update_task_unsafe(
    task_list_id: &str,
    task_id: &str,
    patch: TaskUpdatePatch,
) -> std::io::Result<Option<TaskRecord>> {
    let Some(mut task) = get_task(task_list_id, task_id) else {
        return Ok(None);
    };
    task.id = task_id.to_string();
    if let Some(subject) = patch.subject {
        task.subject = subject;
    }
    if let Some(description) = patch.description {
        task.description = description;
    }
    if let Some(active_form) = patch.active_form {
        task.active_form = Some(active_form);
    }
    if let Some(status) = patch.status {
        task.status = status;
    }
    if let Some(owner) = patch.owner {
        task.owner = owner;
    }
    if let Some(blocks) = patch.blocks {
        task.blocks = blocks;
    }
    if let Some(blocked_by) = patch.blocked_by {
        task.blocked_by = blocked_by;
    }
    if let Some(metadata) = patch.metadata {
        task.metadata = metadata;
    }
    write_task(task_list_id, &task)?;
    Ok(Some(task))
}

/// Maps to: CC `utils/tasks.ts:800-807` `UnassignTasksResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnassignTasksResult {
    /// CC `unassignedTasks: Array<{ id, subject }>`.
    pub(crate) unassigned_tasks: Vec<(String, String)>,
    pub(crate) notification_message: String,
}

/// CC `unassignTeammateTasks`' `reason: 'terminated' | 'shutdown'`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TeammateExitReason {
    Terminated,
    Shutdown,
}

/// Maps to: CC `utils/tasks.ts:818-858` `unassignTeammateTasks`: the
/// teammate's unfinished tasks go back to pending with no owner, and the
/// leader is told who left and what came free. `Err` is what `updateTask`
/// throws, at the first task it does so for.
pub(crate) fn unassign_teammate_tasks(
    team_name: &str,
    teammate_id: &str,
    teammate_name: &str,
    reason: TeammateExitReason,
) -> std::io::Result<UnassignTasksResult> {
    let unresolved_assigned_tasks = list_tasks(team_name)
        .into_iter()
        .filter(|task| {
            task.status != "completed"
                && (task.owner.as_deref() == Some(teammate_id)
                    || task.owner.as_deref() == Some(teammate_name))
        })
        .collect::<Vec<_>>();
    // Unassign each task and reset status to open
    for task in &unresolved_assigned_tasks {
        update_task(
            team_name,
            &task.id,
            TaskUpdatePatch {
                owner: Some(None),
                status: Some("pending".to_string()),
                ..Default::default()
            },
        )?;
    }
    if !unresolved_assigned_tasks.is_empty() {
        crate::utils::debug::log_for_debugging(&format!(
            "[Tasks] Unassigned {} task(s) from {teammate_name}",
            unresolved_assigned_tasks.len()
        ));
    }
    // CC `:842-851`.
    let action_verb = match reason {
        TeammateExitReason::Terminated => "was terminated",
        TeammateExitReason::Shutdown => "has shut down",
    };
    let mut notification_message = format!("{teammate_name} {action_verb}.");
    if !unresolved_assigned_tasks.is_empty() {
        let task_list = unresolved_assigned_tasks
            .iter()
            .map(|task| format!("#{} \"{}\"", task.id, task.subject))
            .collect::<Vec<_>>()
            .join(", ");
        notification_message.push_str(&format!(
            " {} task(s) were unassigned: {task_list}. Use TaskList to check availability and TaskUpdate with owner to reassign them to idle teammates.",
            unresolved_assigned_tasks.len()
        ));
    }
    Ok(UnassignTasksResult {
        unassigned_tasks: unresolved_assigned_tasks
            .into_iter()
            .map(|task| (task.id, task.subject))
            .collect(),
        notification_message,
    })
}

/// Test/compat helper: clear the current session task list on disk.
/// Replaces the old in-memory `TASK_TOOL_STORE.clear()`.
#[cfg(test)]
pub(crate) fn clear_task_tool_store_for_test() {
    let _ = reset_task_list(&get_task_list_id());
}

/// Isolates TodoV2 disk IO under a temp `CLAUDE_CONFIG_DIR` for tests.
#[cfg(test)]
pub(crate) struct TempTaskConfig {
    pub root: std::path::PathBuf,
    _guards: Vec<EnvVarGuard>,
    /// Redirecting `CLAUDE_CONFIG_DIR` also redirects `~/.claude.json`
    /// (`utils/config.rs:119-120`), so the temp root below carries no
    /// `hasTrustDialogAccepted` for any path and the workspace reads as
    /// UNTRUSTED. CC skips every hook in an untrusted interactive session
    /// (`utils/hooks.ts:1994-1999` over `computeTrustDialogAccepted`'s `false`
    /// default, `utils/config.ts:705-743`), which this port honours in
    /// `services::hooks::should_skip_hook_execution`.
    ///
    /// That is a statement about TASK STORAGE isolation accidentally becoming a
    /// statement about workspace trust. Holding trust here keeps the helper's
    /// meaning to the one it advertises; a task test that means to assert on the
    /// untrusted branch has to say so itself.
    _trust: crate::services::hooks::test_support::SessionTrustGuard,
}

#[cfg(test)]
impl TempTaskConfig {
    pub fn new(list_id: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("cometix-tasks-{}", uuid::Uuid::new_v4().simple()));
        let guards = vec![
            EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root),
            EnvVarGuard::set("CLAUDE_CODE_TASK_LIST_ID", list_id),
        ];
        let _ = reset_task_list(list_id);
        Self {
            root,
            _guards: guards,
            _trust: crate::services::hooks::test_support::SessionTrustGuard::accepted(),
        }
    }
}

#[cfg(test)]
impl Drop for TempTaskConfig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Deprecated name kept for call-site migration; clears disk task list.
#[cfg(test)]
pub(crate) static TASK_TOOL_STORE: LazyLock<TaskToolStoreCompat> =
    LazyLock::new(TaskToolStoreCompat::default);

#[cfg(test)]
#[derive(Default)]
pub(crate) struct TaskToolStoreCompat;

#[cfg(test)]
impl TaskToolStoreCompat {
    pub(crate) fn lock(
        &self,
    ) -> Result<
        std::sync::MutexGuard<'_, TaskToolStoreCompatInner>,
        std::sync::PoisonError<std::sync::MutexGuard<'_, TaskToolStoreCompatInner>>,
    > {
        TASK_TOOL_STORE_INNER.lock()
    }
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct TaskToolStoreCompatInner;

#[cfg(test)]
static TASK_TOOL_STORE_INNER: LazyLock<Mutex<TaskToolStoreCompatInner>> =
    LazyLock::new(|| Mutex::new(TaskToolStoreCompatInner));

#[cfg(test)]
impl TaskToolStoreCompatInner {
    pub(crate) fn clear(&mut self) {
        clear_task_tool_store_for_test();
    }

    pub(crate) fn push(&mut self, task: TaskRecord) {
        let list_id = get_task_list_id();
        ensure_tasks_dir(&list_id);
        let _ = write_task(&list_id, &task);
        let numeric = js_parse_int(&task.id, Some(10));
        if !numeric.is_nan() {
            let mark = read_high_water_mark(&list_id);
            if numeric > mark {
                let _ = write_high_water_mark(&list_id, numeric);
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        list_tasks(&get_task_list_id()).is_empty()
    }
}

#[cfg(test)]
pub(crate) static TASK_TOOL_TEST_LOCK: LazyLock<TestStateLock> = LazyLock::new(TestStateLock::new);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::TEST_ENV_LOCK;

    /// CC `tasks.ts:217-219`: `/[^a-zA-Z0-9_-]/g` has no `u` flag, so a
    /// character outside the BMP is two code units and two `-`. Expected
    /// values from Node (Bun agrees) running CC's function verbatim.
    #[test]
    fn sanitize_path_component_replaces_utf16_code_units_like_official() {
        for (input, expected) in [
            ("研😀x", "---x"),
            ("A😀", "A--"),
            ("My Team!", "My-Team-"),
            ("a-b_c", "a-b_c"),
            ("../x/y", "---x-y"),
            ("Ünïcode", "-n-code"),
            ("𝒜B", "--B"),
            ("\u{10FFFF}z", "--z"),
            ("tab\tnl\n", "tab-nl-"),
            ("", ""),
            ("ABC_def-9", "ABC_def-9"),
        ] {
            assert_eq!(sanitize_path_component(input), expected, "{input:?}");
        }
    }

    #[test]
    fn reset_task_list_removes_task_files_and_preserves_high_water_mark() {
        let _guard = TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-task-reset-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let task_list_id = "alpha";
        let dir = get_tasks_dir(task_list_id);
        ensure_tasks_dir(task_list_id);
        std::fs::write(dir.join("1.json"), "{}").unwrap();
        std::fs::write(dir.join("9.json"), "{}").unwrap();
        std::fs::write(dir.join(".ignored.json"), "{}").unwrap();
        TASK_TOOL_STORE.lock().unwrap().push(TaskRecord {
            id: "1".to_string(),
            subject: "Old task".to_string(),
            description: String::new(),
            active_form: None,
            status: "pending".to_string(),
            owner: None,
            blocks: Vec::new(),
            blocked_by: Vec::new(),
            metadata: None,
        });

        reset_task_list(task_list_id).unwrap();

        assert!(!dir.join("1.json").exists());
        assert!(!dir.join("9.json").exists());
        assert!(dir.join(".ignored.json").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join(HIGH_WATER_MARK_FILE)).unwrap(),
            "9"
        );
        assert!(list_tasks(task_list_id).is_empty());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn task_ids_and_order_follow_official_parse_int_and_readdir() {
        let _guard = TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-task-ids-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let task_list_id = "ids";
        let new_task = || NewTaskData {
            subject: "Task".to_string(),
            description: String::new(),
            active_form: None,
            status: "pending".to_string(),
            owner: None,
            blocks: Vec::new(),
            blocked_by: Vec::new(),
            metadata: None,
        };
        for _ in 0..11 {
            create_task(task_list_id, new_task()).unwrap();
        }
        // Names sorted as strings, as Node's readdir returns them.
        let ids = list_tasks(task_list_id)
            .into_iter()
            .map(|task| task.id)
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            ["1", "10", "11", "2", "3", "4", "5", "6", "7", "8", "9"]
        );

        // `parseInt(content.trim(), 10)`: BOM trimmed, trailing junk ignored.
        let dir = get_tasks_dir(task_list_id);
        std::fs::write(dir.join(HIGH_WATER_MARK_FILE), "\u{feff} 40abc\n").unwrap();
        assert_eq!(create_task(task_list_id, new_task()).unwrap(), "41");
        std::fs::write(dir.join("57abc.json"), "{}").unwrap();
        assert_eq!(create_task(task_list_id, new_task()).unwrap(), "58");

        // The mark moves before the (failing) unlink of a missing file.
        assert!(!delete_task(task_list_id, "70x"));
        assert_eq!(
            std::fs::read_to_string(dir.join(HIGH_WATER_MARK_FILE)).unwrap(),
            "70"
        );

        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod phase_tp_e_tests {
    use super::*;
    use crate::utils::test_env::TEST_ENV_LOCK;

    fn new_task(subject: &str) -> NewTaskData {
        NewTaskData {
            subject: subject.to_string(),
            description: "d".to_string(),
            active_form: None,
            status: "pending".to_string(),
            owner: None,
            blocks: Vec::new(),
            blocked_by: Vec::new(),
            metadata: None,
        }
    }

    /// CC `utils/tasks.ts:370-391`: `updateTask` on a task that is gone
    /// answers `null` and writes nothing — which `TaskUpdateTool.ts:273`
    /// ignores, so a task deleted after the tool's own read still reports
    /// success.
    #[test]
    fn updating_a_task_that_is_gone_answers_none_and_writes_nothing_like_official() {
        let _guard = TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _temp = TempTaskConfig::new("update-gone");
        let list_id = get_task_list_id();

        let updated = update_task(
            &list_id,
            "7",
            TaskUpdatePatch {
                subject: Some("x".to_string()),
                ..TaskUpdatePatch::default()
            },
        )
        .expect("a missing task is not an error");

        assert_eq!(updated, None);
        assert!(!get_task_path(&list_id, "7").exists());
    }

    /// CC `utils/tasks.ts:284-308`: the next number is read and taken under
    /// the list's lock, which other processes on the same list take as well.
    #[test]
    fn tasks_created_at_once_each_get_a_number_of_their_own_like_official() {
        let _guard = TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _temp = TempTaskConfig::new("create-at-once");
        let list_id = get_task_list_id();

        let start = std::sync::Barrier::new(4);
        let mut ids = std::thread::scope(|scope| {
            let writers = (0..4)
                .map(|writer| {
                    let (list_id, start) = (&list_id, &start);
                    scope.spawn(move || {
                        start.wait();
                        (0..5)
                            .map(|n| {
                                let id = create_task(list_id, new_task(&format!("{writer}-{n}")))
                                    .unwrap();
                                id.parse::<u32>().unwrap()
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect::<Vec<_>>();
            writers
                .into_iter()
                .flat_map(|writer| writer.join().unwrap())
                .collect::<Vec<_>>()
        });
        ids.sort_unstable();

        assert_eq!(ids, (1..=20).collect::<Vec<_>>());
        assert_eq!(list_tasks(&list_id).len(), 20);
        assert!(!get_tasks_dir(&list_id).join(".lock.lock").exists());
    }

    /// CC `utils/tasks.ts:284-293`: in a tasks directory it cannot write,
    /// `createTask` gets no further than its lock, and throws the `mkdir`
    /// error proper-lockfile gives up with once its 30 retries are spent
    /// (measured in Node and Bun).
    #[cfg(unix)]
    #[test]
    fn creating_a_task_in_a_read_only_directory_throws_the_locks_error_like_official() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _temp = TempTaskConfig::new("create-read-only");
        let list_id = get_task_list_id();
        let dir = get_tasks_dir(&list_id);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();

        let result = create_task(&list_id, new_task("blocked"));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(
            result.unwrap_err().to_string(),
            format!(
                "EACCES: permission denied, mkdir '{}'",
                dir.canonicalize().unwrap().join(".lock.lock").display()
            )
        );
    }

    /// CC `utils/tasks.ts:233-241`: `ensureTasksDir` swallows a failed
    /// `mkdir`, and the lock after it reports the failure — here a regular
    /// file standing where the `tasks` directory should be. The path is
    /// Node's, whose `realpath` stops at the first component it cannot stat
    /// (Bun names the whole path).
    #[test]
    fn a_tasks_dir_that_cannot_be_made_is_reported_by_the_lock_like_official() {
        let _guard = TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let temp = TempTaskConfig::new("create-no-dir");
        let list_id = get_task_list_id();
        let tasks_root = temp.root.join("tasks");
        std::fs::remove_dir_all(&tasks_root).unwrap();
        std::fs::write(&tasks_root, "not a directory").unwrap();

        ensure_tasks_dir(&list_id);
        let result = create_task(&list_id, new_task("nowhere"));

        assert_eq!(
            result.unwrap_err().to_string(),
            format!(
                "ENOTDIR: not a directory, lstat '{}'",
                tasks_root
                    .canonicalize()
                    .unwrap()
                    .join("create-no-dir")
                    .display()
            )
        );
    }
}
