//! Scheduled cron task store for the CronCreate/CronDelete/CronList tools.
//!
//! Maps to: CC `utils/cronTasks.ts` (`addCronTask`, `removeCronTasks`,
//! `listAllCronTasks`, `nextCronRunMs`, jitter helpers).
//!
//! Session and file-backed `.claude/scheduled_tasks.json` paths are live.

use serde::{Deserialize, Serialize};
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone, Timelike};

use crate::utils::cron::{compute_next_cron_run, parse_cron_expression};

/// Maps to: CC `utils/cronTasks.ts` `CronTask`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CronTask {
    pub id: String,
    pub cron: String,
    pub prompt: String,
    /// Epoch ms when the task was created.
    pub created_at: u64,
    /// Epoch ms of the most recent fire (recurring only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_fired_at: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub recurring: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub permanent: bool,
    /// false → session-scoped; true/None → file-backed (durable path).
    #[serde(skip)]
    pub durable: Option<bool>,
    /// Runtime-only. Set when an in-process teammate created the task; the
    /// durable path never attaches it because teammate crons are session-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

/// Maps to: CC `utils/cronTasks.ts` `CronJitterConfig`.
#[derive(Clone, Copy, Debug)]
pub struct CronJitterConfig {
    pub recurring_frac: f64,
    pub recurring_cap_ms: u64,
    pub one_shot_max_ms: u64,
    pub one_shot_floor_ms: u64,
    pub one_shot_minute_mod: u32,
    pub recurring_max_age_ms: u64,
}

/// Maps to: CC `DEFAULT_CRON_JITTER_CONFIG`.
pub const DEFAULT_CRON_JITTER_CONFIG: CronJitterConfig = CronJitterConfig {
    recurring_frac: 0.1,
    recurring_cap_ms: 15 * 60 * 1000,
    one_shot_max_ms: 90 * 1000,
    one_shot_floor_ms: 0,
    one_shot_minute_mod: 30,
    recurring_max_age_ms: 7 * 24 * 60 * 60 * 1000,
};

static SESSION_CRON_TASKS: LazyLock<Mutex<Vec<CronTask>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));
static SCHEDULED_TASKS_ENABLED: LazyLock<Mutex<bool>> = LazyLock::new(|| Mutex::new(false));
static DURABLE_CRON_MUTATION_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[derive(Serialize, Deserialize)]
struct CronFile {
    tasks: Vec<CronTask>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Maps to: CC `bootstrap/state.ts` `getScheduledTasksEnabled`.
pub fn get_scheduled_tasks_enabled() -> bool {
    *SCHEDULED_TASKS_ENABLED.lock().unwrap()
}

/// Maps to: CC `bootstrap/state.ts` `setScheduledTasksEnabled`.
pub fn set_scheduled_tasks_enabled(enabled: bool) {
    *SCHEDULED_TASKS_ENABLED.lock().unwrap() = enabled;
}

/// Maps to: CC `bootstrap/state.ts` `getSessionCronTasks`.
pub fn get_session_cron_tasks() -> Vec<CronTask> {
    SESSION_CRON_TASKS.lock().unwrap().clone()
}

/// Maps to: CC `bootstrap/state.ts` `addSessionCronTask`.
pub fn add_session_cron_task(task: CronTask) {
    SESSION_CRON_TASKS.lock().unwrap().push(task);
}

/// Maps to: CC `bootstrap/state.ts` `removeSessionCronTasks`.
/// Returns the number of tasks removed.
pub fn remove_session_cron_tasks(ids: &[String]) -> usize {
    if ids.is_empty() {
        return 0;
    }
    let id_set: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
    let mut tasks = SESSION_CRON_TASKS.lock().unwrap();
    let before = tasks.len();
    tasks.retain(|t| !id_set.contains(t.id.as_str()));
    before - tasks.len()
}

/// Maps to: CC `cronTasks.ts:81-83` `getCronFilePath(dir?)` —
/// `join(dir ?? getProjectRoot(), CRON_FILE_REL)`, evaluated on every read and
/// write, so entering a worktree leaves the tasks in the project. The `dir`
/// parameter is CC's seam for the Agent SDK daemon, which has no bootstrap
/// state; this port has no such caller.
pub(crate) fn get_cron_file_path() -> std::path::PathBuf {
    crate::bootstrap::state::get_project_root()
        .join(".claude")
        .join("scheduled_tasks.json")
}

/// Maps to: CC `cronTasks.ts:85-140` `readCronTasks(dir?)`: an empty list when
/// the file is missing, empty or malformed. Entries are validated one by one
/// (`:108-126`), so a malformed entry or an invalid cron string is skipped
/// with a debug line and never takes the rest of the file with it. Only the
/// on-disk fields are copied (`:127-137`); a runtime-only `agentId` found in
/// the file is not carried over, and `durable` stays unset.
///
/// CC reads through `getFsImplementation().readFile(…, 'utf-8')`; this store
/// is synchronous, so the same implementation's sync read stands in. Times
/// are kept as `u64` epoch ms: a fractional number truncates and a negative
/// one clamps to 0.
pub(crate) fn read_cron_tasks() -> Vec<CronTask> {
    let raw = match crate::utils::fs_operations::get_fs_implementation().read_file_sync(
        &get_cron_file_path(),
        crate::utils::fs_operations::BufferEncoding::Utf8,
    ) {
        Ok(text) => text.to_string_lossy(),
        Err(error) => {
            if !crate::utils::errors::is_fs_inaccessible(&error) {
                crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            }
            return Vec::new();
        }
    };

    let parsed = crate::utils::json::safe_parse_json(Some(&raw), false);
    let Some(entries) = parsed.get("tasks").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for t in entries {
        let (Some(id), Some(cron), Some(prompt), Some(created_at)) = (
            t.get("id").and_then(serde_json::Value::as_str),
            t.get("cron").and_then(serde_json::Value::as_str),
            t.get("prompt").and_then(serde_json::Value::as_str),
            epoch_ms(t.get("createdAt")),
        ) else {
            crate::utils::debug::log_for_debugging(&format!(
                "[ScheduledTasks] skipping malformed task: {}",
                crate::utils::slow_operations::json_stringify(t, 0)
            ));
            continue;
        };
        if parse_cron_expression(cron).is_none() {
            crate::utils::debug::log_for_debugging(&format!(
                "[ScheduledTasks] skipping task {id} with invalid cron '{cron}'"
            ));
            continue;
        }
        out.push(CronTask {
            id: id.to_string(),
            cron: cron.to_string(),
            prompt: prompt.to_string(),
            created_at,
            last_fired_at: epoch_ms(t.get("lastFiredAt")),
            recurring: t.get("recurring").is_some_and(javascript_truthy),
            permanent: t.get("permanent").is_some_and(javascript_truthy),
            durable: None,
            agent_id: None,
        });
    }
    out
}

/// `typeof value === 'number'`, as epoch ms.
fn epoch_ms(value: Option<&serde_json::Value>) -> Option<u64> {
    let value = value?;
    value
        .as_u64()
        .or_else(|| value.as_f64().map(|ms| ms as u64))
}

/// JavaScript truthiness of a parsed JSON value (`t.recurring ? … : …`).
fn javascript_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(value) => *value,
        serde_json::Value::Number(value) => value
            .as_f64()
            .is_some_and(|value| value != 0.0 && !value.is_nan()),
        serde_json::Value::String(value) => !value.is_empty(),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => true,
    }
}

/// Sync check for whether the cron file has any valid tasks. Used by
/// `CronScheduler::start` to decide whether to auto-enable. One file read.
///
/// Maps to: CC `cronTasks.ts:142-158` `hasCronTasksSync(dir?)` — a non-empty
/// `tasks` array, entries unvalidated.
pub fn has_cron_tasks_sync() -> bool {
    let Ok(raw) = std::fs::read_to_string(get_cron_file_path()) else {
        return false;
    };
    crate::utils::json::safe_parse_json(Some(&raw), false)
        .get("tasks")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|tasks| !tasks.is_empty())
}

fn write_durable_cron_tasks(tasks: &[CronTask]) -> Result<(), String> {
    if !crate::utils::session_storage::is_session_write_enabled() {
        return Err(crate::tools::shared::write_gate::CRON_PERSISTENCE_DISABLED_ERROR.to_string());
    }
    // CC `cronTasks.ts:169`: `const root = dir ?? getProjectRoot()`, read once
    // for both the `.claude/` mkdir and the file.
    let path = get_cron_file_path();
    let dir = path
        .parent()
        .ok_or_else(|| "Invalid scheduled task path".to_string())?;
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("Failed to create {}: {error}", dir.display()))?;
    let body = serde_json::to_string_pretty(&CronFile {
        tasks: tasks
            .iter()
            .cloned()
            .map(|mut task| {
                task.durable = None;
                task
            })
            .collect(),
    })
    .map_err(|error| format!("Failed to serialize scheduled tasks: {error}"))?;
    let temporary = dir.join(format!(
        ".scheduled_tasks.{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::write(&temporary, format!("{body}\n"))
        .map_err(|error| format!("Failed to write {}: {error}", temporary.display()))?;
    if let Err(error) = std::fs::rename(&temporary, &path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(format!("Failed to replace {}: {error}", path.display()));
    }
    Ok(())
}

/// Maps to: CC `utils/cronTasks.ts` `addCronTask`.
pub fn add_cron_task(
    cron: String,
    prompt: String,
    recurring: bool,
    durable: bool,
    agent_id: Option<String>,
) -> Result<String, String> {
    let full_id = uuid::Uuid::new_v4().to_string();
    let id = full_id[..8].to_string();
    let mut task = CronTask {
        id: id.clone(),
        cron,
        prompt,
        created_at: now_ms(),
        last_fired_at: None,
        recurring,
        permanent: false,
        durable: if durable { None } else { Some(false) },
        agent_id: None,
    };
    if !durable {
        // Official attaches `agentId` only on the session branch; durable
        // teammate crons are rejected upstream by `CronCreateTool.validateInput`.
        task.agent_id = agent_id;
        add_session_cron_task(task);
        return Ok(id);
    }
    let _guard = DURABLE_CRON_MUTATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut tasks = read_cron_tasks();
    tasks.push(task);
    write_durable_cron_tasks(&tasks)?;
    Ok(id)
}

/// Maps to: CC `utils/cronTasks.ts` `removeCronTasks`.
pub fn remove_cron_tasks(ids: &[String]) -> Result<usize, String> {
    if ids.is_empty() {
        return Ok(0);
    }
    let removed_session = remove_session_cron_tasks(ids);
    if removed_session == ids.len() {
        return Ok(removed_session);
    }
    let _guard = DURABLE_CRON_MUTATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let id_set = ids
        .iter()
        .map(String::as_str)
        .collect::<std::collections::HashSet<_>>();
    let tasks = read_cron_tasks();
    let before = tasks.len();
    let remaining = tasks
        .into_iter()
        .filter(|task| !id_set.contains(task.id.as_str()))
        .collect::<Vec<_>>();
    let removed_durable = before - remaining.len();
    if removed_durable > 0 {
        write_durable_cron_tasks(&remaining)?;
    }
    Ok(removed_session + removed_durable)
}

/// Maps to: CC `utils/cronTasks.ts` `markCronTasksFired`.
pub fn mark_cron_tasks_fired(ids: &[String], fired_at: u64) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    let _guard = DURABLE_CRON_MUTATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let id_set = ids
        .iter()
        .map(String::as_str)
        .collect::<std::collections::HashSet<_>>();
    let mut tasks = read_cron_tasks();
    let mut changed = false;
    for task in &mut tasks {
        if id_set.contains(task.id.as_str()) {
            task.last_fired_at = Some(fired_at);
            changed = true;
        }
    }
    if changed {
        write_durable_cron_tasks(&tasks)?;
    }
    Ok(())
}

/// Maps to: CC `utils/cronTasks.ts` `listAllCronTasks`.
pub fn list_all_cron_tasks() -> Vec<CronTask> {
    let mut tasks = read_cron_tasks();
    tasks.extend(get_session_cron_tasks().into_iter().map(|mut task| {
        task.durable = Some(false);
        task
    }));
    tasks
}

/// Next fire time in epoch ms for a cron string, strictly after `from_ms`.
/// Maps to: CC `utils/cronTasks.ts` `nextCronRunMs`.
pub fn next_cron_run_ms(cron: &str, from_ms: u64) -> Option<u64> {
    let fields = parse_cron_expression(cron)?;
    let from = Local.timestamp_millis_opt(from_ms as i64).single()?;
    let next = compute_next_cron_run(&fields, from)?;
    Some(next.timestamp_millis() as u64)
}

fn jitter_frac(task_id: &str) -> f64 {
    let hex = &task_id[..task_id.len().min(8)];
    let parsed = u64::from_str_radix(hex, 16).ok();
    match parsed {
        Some(n) => (n as f64) / (0x1_0000_0000u64 as f64),
        None => 0.0,
    }
}

/// Maps to: CC `utils/cronTasks.ts` `jitteredNextCronRunMs`.
pub fn jittered_next_cron_run_ms(
    cron: &str,
    from_ms: u64,
    task_id: &str,
    cfg: &CronJitterConfig,
) -> Option<u64> {
    let t1 = next_cron_run_ms(cron, from_ms)?;
    let Some(t2) = next_cron_run_ms(cron, t1) else {
        return Some(t1);
    };
    let jitter = ((jitter_frac(task_id) * cfg.recurring_frac * (t2 - t1) as f64) as u64)
        .min(cfg.recurring_cap_ms);
    Some(t1 + jitter)
}

/// Maps to: CC `utils/cronTasks.ts` `oneShotJitteredNextCronRunMs`.
pub fn one_shot_jittered_next_cron_run_ms(
    cron: &str,
    from_ms: u64,
    task_id: &str,
    cfg: &CronJitterConfig,
) -> Option<u64> {
    let t1 = next_cron_run_ms(cron, from_ms)?;
    let minute = Local
        .timestamp_millis_opt(t1 as i64)
        .single()
        .map(|d| d.minute())
        .unwrap_or(0);
    if cfg.one_shot_minute_mod == 0 || minute % cfg.one_shot_minute_mod != 0 {
        return Some(t1);
    }
    let lead = cfg.one_shot_floor_ms
        + (jitter_frac(task_id) * (cfg.one_shot_max_ms - cfg.one_shot_floor_ms) as f64) as u64;
    Some(t1.saturating_sub(lead).max(from_ms))
}

/// Maps to: CC `cronTasks.ts:447-458` `findMissedTasks`: a task whose next run
/// computed from `createdAt` is already in the past. One-shot and recurring
/// tasks both qualify; the scheduler's initial load keeps only the one-shots
/// (`cronScheduler.ts:195-197`).
pub fn find_missed_tasks(tasks: &[CronTask], now_ms: u64) -> Vec<CronTask> {
    tasks
        .iter()
        .filter(|t| next_cron_run_ms(&t.cron, t.created_at).is_some_and(|next| next < now_ms))
        .cloned()
        .collect()
}

/// Test helper — clears session store + enable flag.
#[cfg(test)]
pub fn reset_cron_tasks_for_test() {
    SESSION_CRON_TASKS.lock().unwrap().clear();
    *SCHEDULED_TASKS_ENABLED.lock().unwrap() = false;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn add_and_list_session_task() {
        reset_cron_tasks_for_test();
        let id = add_cron_task(
            "*/5 * * * *".to_string(),
            "ping".to_string(),
            true,
            false,
            None,
        )
        .unwrap();
        set_scheduled_tasks_enabled(true);
        let tasks = list_all_cron_tasks();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id, id);
        assert_eq!(tasks[0].durable, Some(false));
        assert!(get_scheduled_tasks_enabled());
        remove_cron_tasks(&[id]).unwrap();
        assert!(list_all_cron_tasks().is_empty());
    }

    /// Maps to: CC `cronTasks.ts:82` and `:169` — `getProjectRoot()` on every
    /// read and write. The session enters a worktree the way
    /// `EnterWorktreeTool.ts:94-96` does (`process.chdir`, `setCwd`,
    /// `setOriginalCwd(getCwd())`) and then `cd`s inside it; the durable task
    /// file stays in the project, where the task written before entering is
    /// still found.
    #[test]
    fn durable_tasks_stay_in_the_project_root_after_entering_a_worktree() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        struct Restore {
            cwd: std::path::PathBuf,
            root: std::path::PathBuf,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = std::env::set_current_dir(&self.cwd);
                let _ = std::fs::remove_dir_all(&self.root);
            }
        }
        let root = std::env::temp_dir().join(format!(
            "cometix-durable-cron-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let project = root.join("project");
        let worktree = project.join(".claude/worktrees/feature");
        let worktree_src = worktree.join("src");
        std::fs::create_dir_all(&worktree_src).unwrap();
        let _restore = Restore {
            cwd: std::env::current_dir().unwrap(),
            root: root.clone(),
        };
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        // The session starts in the project: the process cwd too, so no read
        // of it can reach the repository the test runs in.
        std::env::set_current_dir(&project).unwrap();
        let _pinned = crate::utils::test_env::PinnedProjectDir::at(&project);

        let before = add_cron_task(
            "*/5 * * * *".to_string(),
            "durable ping".to_string(),
            true,
            true,
            None,
        )
        .unwrap();

        std::env::set_current_dir(&worktree).unwrap();
        crate::bootstrap::state::set_original_cwd(&worktree);
        crate::bootstrap::state::set_cwd_state(&worktree_src);

        let after = add_cron_task(
            "0 * * * *".to_string(),
            "added in the worktree".to_string(),
            true,
            true,
            None,
        )
        .unwrap();
        let path = project.join(".claude/scheduled_tasks.json");
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains(&before) && raw.contains(&after), "{raw}");
        assert!(!raw.contains("\"durable\""));
        assert!(!worktree.join(".claude/scheduled_tasks.json").exists());
        assert!(!worktree_src.join(".claude/scheduled_tasks.json").exists());
        assert_eq!(
            list_all_cron_tasks()
                .into_iter()
                .map(|task| (task.id, task.durable))
                .collect::<Vec<_>>(),
            [(before.clone(), None), (after.clone(), None)]
        );
        assert_eq!(remove_cron_tasks(&[before, after]).unwrap(), 2);
        assert!(list_all_cron_tasks().is_empty());
    }

    /// Maps to: CC `cronTasks.ts:146-158` `hasCronTasksSync` — true only for
    /// a parsed object whose `tasks` is a non-empty array; the entries are not
    /// validated, and a missing or unparsable file is false.
    #[test]
    fn has_cron_tasks_sync_matches_official_shape_check() {
        struct RemoveOnDrop(std::path::PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let project = RemoveOnDrop(std::env::temp_dir().join(format!(
            "cometix-has-cron-tasks-{}",
            uuid::Uuid::new_v4().simple()
        )));
        std::fs::create_dir_all(project.0.join(".claude")).unwrap();
        let _pinned = crate::utils::test_env::PinnedProjectDir::at(&project.0);
        assert!(!has_cron_tasks_sync());

        for (body, expected) in [
            (r#"{"tasks":[]}"#, false),
            (r#"{"tasks":[{"cron":"not a cron"}]}"#, true),
            (r#"{"tasks":{}}"#, false),
            ("[]", false),
            ("not json", false),
        ] {
            std::fs::write(project.0.join(".claude/scheduled_tasks.json"), body).unwrap();
            assert_eq!(has_cron_tasks_sync(), expected, "{body}");
        }
    }

    /// Maps to: CC `cronTasks.ts:107-139` — each entry is checked on its own:
    /// a malformed entry (wrong field types, not an object) and one with an
    /// invalid cron string are skipped, the well-formed entry is read. Only
    /// the on-disk fields are copied, `recurring`/`permanent` by
    /// truthiness, so an `agentId` in the file is dropped.
    #[test]
    fn read_cron_tasks_skips_a_bad_entry_and_keeps_the_good_one() {
        struct RemoveOnDrop(std::path::PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let project = RemoveOnDrop(std::env::temp_dir().join(format!(
            "cometix-read-cron-tasks-{}",
            uuid::Uuid::new_v4().simple()
        )));
        std::fs::create_dir_all(project.0.join(".claude")).unwrap();
        let _pinned = crate::utils::test_env::PinnedProjectDir::at(&project.0);
        let path = project.0.join(".claude/scheduled_tasks.json");

        std::fs::write(
            &path,
            r#"{"tasks":[
                {"id":"bad00001","cron":"*/5 * * * *","prompt":"no createdAt"},
                {"id":"a1b2c3d4","cron":"*/5 * * * *","prompt":"ping","createdAt":7,
                 "lastFiredAt":9,"recurring":1,"permanent":"","agentId":"teammate"}
            ]}"#,
        )
        .unwrap();
        let tasks = read_cron_tasks();
        assert_eq!(
            tasks
                .iter()
                .map(|t| (
                    t.id.as_str(),
                    t.prompt.as_str(),
                    t.created_at,
                    t.last_fired_at,
                    t.recurring,
                    t.permanent,
                    t.agent_id.as_deref(),
                    t.durable,
                ))
                .collect::<Vec<_>>(),
            [("a1b2c3d4", "ping", 7, Some(9), true, false, None, None)]
        );

        std::fs::write(
            &path,
            r#"{"tasks":[null,"text",{"id":"x","cron":"not a cron","prompt":"p","createdAt":1},
                {"id":"c0ffee00","cron":"0 9 * * *","prompt":"standup","createdAt":2}]}"#,
        )
        .unwrap();
        assert_eq!(
            read_cron_tasks()
                .into_iter()
                .map(|t| t.id)
                .collect::<Vec<_>>(),
            ["c0ffee00"]
        );
    }

    /// Maps to: CC `cronTasks.ts:447-458` `findMissedTasks` — a task is missed
    /// when its next run from `createdAt` is before now, one-shot or
    /// recurring alike; a task whose next run is still ahead is not.
    #[test]
    fn find_missed_tasks_covers_one_shot_and_recurring_tasks() {
        let now = 1_721_000_000_000u64;
        let task = |id: &str, created_at: u64, recurring: bool| CronTask {
            id: id.to_string(),
            cron: "* * * * *".to_string(),
            prompt: "p".to_string(),
            created_at,
            last_fired_at: None,
            recurring,
            permanent: false,
            durable: None,
            agent_id: None,
        };
        let tasks = [
            task("one-shot", now - 600_000, false),
            task("recurring", now - 600_000, true),
            task("ahead", now, false),
        ];
        assert_eq!(
            find_missed_tasks(&tasks, now)
                .into_iter()
                .map(|t| t.id)
                .collect::<Vec<_>>(),
            ["one-shot", "recurring"]
        );
    }

    #[test]
    fn next_cron_run_ms_every_minute() {
        let from = 1_721_000_000_000u64; // fixed epoch
        let next = next_cron_run_ms("* * * * *", from).expect("match");
        assert!(next > from);
        assert!(next - from <= 60_000);
    }
}
