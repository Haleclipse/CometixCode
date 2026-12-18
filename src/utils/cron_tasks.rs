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
use crate::utils::string_utils::js_parse_int;
use crate::utils::zod::js_to_boolean;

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
            recurring: t.get("recurring").is_some_and(js_to_boolean),
            permanent: t.get("permanent").is_some_and(js_to_boolean),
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

/// Maps to: CC `utils/cronTasks.ts:165-182` `writeCronTasks`: `mkdir` of
/// `.claude/` (recursive), then `writeFile` straight to the file, the body
/// `jsonStringify(body, null, 2)` and a newline. A failure throws Node's own
/// error: `open` with the path when the file cannot be opened, `write`
/// without one when the writing fails.
fn write_durable_cron_tasks(tasks: &[CronTask]) -> Result<(), String> {
    use std::io::Write;
    if !crate::utils::session_storage::is_session_write_enabled() {
        return Err(crate::tools::shared::write_gate::CRON_PERSISTENCE_DISABLED_ERROR.to_string());
    }
    // CC `:169`: `const root = dir ?? getProjectRoot()`, read once for both
    // the `.claude/` mkdir and the file.
    let path = get_cron_file_path();
    let dir = path
        .parent()
        .ok_or_else(|| "Invalid scheduled task path".to_string())?;
    std::fs::create_dir_all(dir).map_err(|error| {
        crate::utils::errors::format_native_file_error(&error, "mkdir", Some(dir))
    })?;
    // `:174-176`: the runtime-only `durable` flag stripped.
    let body = serde_json::to_value(CronFile {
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
    let body = crate::utils::slow_operations::json_stringify(&body, 2) + "\n";
    let mut file = std::fs::File::create(&path).map_err(|error| {
        crate::utils::errors::format_native_file_error(&error, "open", Some(&path))
    })?;
    file.write_all(body.as_bytes())
        .map_err(|error| crate::utils::errors::format_native_file_error(&error, "write", None))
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
        // Official attaches `agentId` only on the session branch, and only a
        // truthy one (`cronTasks.ts:212` `agentId ? { agentId } : {}`); durable
        // teammate crons are rejected upstream by `CronCreateTool.validateInput`.
        task.agent_id = agent_id.filter(|agent_id| !agent_id.is_empty());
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

/// Maps to: CC `utils/cronTasks.ts:362-365` `jitterFrac`:
/// `parseInt(taskId.slice(0, 8), 16) / 0x1_0000_0000`, and 0 when that is not
/// finite. `slice(0, 8)` counts UTF-16 code units; a character that would
/// straddle the cut is left out, which `parseInt` cannot tell from the lone
/// surrogate JS keeps, since neither is a digit or whitespace. Like
/// `parseInt`, a hex prefix counts (`ab-…` is 171) and a leading `-` makes
/// the fraction negative.
fn jitter_frac(task_id: &str) -> f64 {
    let mut units = 0;
    let end = task_id
        .char_indices()
        .find_map(|(index, ch)| {
            units += ch.len_utf16();
            (units > 8).then_some(index)
        })
        .unwrap_or(task_id.len());
    let frac = js_parse_int(&task_id[..end], Some(16)) / 4_294_967_296.0;
    if frac.is_finite() { frac } else { 0.0 }
}

/// Maps to: CC `utils/cronTasks.ts:381-398` `jitteredNextCronRunMs`. The
/// arithmetic is CC's, in floating point, so a negative fraction moves the
/// fire time earlier. Epoch milliseconds are `u64` here: CC's scheduler fires
/// once the integer `Date.now()` is no longer below the fractional result
/// (`cronScheduler.ts:283`), so the result is rounded up to that millisecond.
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
    let jitter = (jitter_frac(task_id) * cfg.recurring_frac * (t2 - t1) as f64)
        .min(cfg.recurring_cap_ms as f64);
    Some((t1 as f64 + jitter).ceil() as u64)
}

/// Maps to: CC `utils/cronTasks.ts:421-445` `oneShotJitteredNextCronRunMs`.
/// The lead is computed in floating point as CC does (a negative fraction
/// gives a negative lead, a floor above the max a negative span); the result
/// is rounded up to the millisecond at which CC's scheduler fires, as in
/// [`jittered_next_cron_run_ms`].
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
    let lead = cfg.one_shot_floor_ms as f64
        + jitter_frac(task_id) * (cfg.one_shot_max_ms as f64 - cfg.one_shot_floor_ms as f64);
    Some((t1 as f64 - lead).max(from_ms as f64).ceil() as u64)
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

    /// CC `cronTasks.ts:362-365`. Expected values are Node's
    /// `String(jitterFrac(id))`: `parseInt` keeps the hex prefix (`ab-cdef1`
    /// is 171 / 2^32), `slice(0, 8)` counts UTF-16 code units (a non-ASCII id
    /// does not split a character), a short id is read whole, and NaN is 0.
    #[test]
    fn jitter_frac_matches_official_parse_int_of_the_first_eight_units() {
        let cases = [
            ("ab-cdef1", "3.9814040064811707e-8"),
            ("deadbeef", "0.8698386510368437"),
            ("abc", "6.398186087608337e-7"),
            ("\u{fc}1234567", "0"),
            ("1234567\u{fc}", "0.004444444319233298"),
            ("1234567\u{1f600}", "0.004444444319233298"),
            ("\u{1f600}abc", "0"),
            ("-1", "-2.3283064365386963e-10"),
            ("", "0"),
            ("0x1f", "7.2177499532699585e-9"),
            ("123456789", "0.07111111097037792"),
            ("zzzzzzzz", "0"),
            ("\u{a0}1234567", "0.004444444319233298"),
        ];
        assert_eq!(
            cases.map(|(id, _)| (
                id,
                crate::utils::zod::javascript_number_to_string(jitter_frac(id))
            )),
            cases.map(|(id, frac)| (id, frac.to_string()))
        );
    }

    /// CC `cronTasks.ts:381-398` and `:421-445` with the default config on an
    /// hourly cron: a `-`-prefixed id has a negative fraction, so the
    /// recurring fire moves earlier and the one-shot lead turns into a delay.
    /// Offsets are the millisecond at which CC's `now < next` check first
    /// fires, from Node evaluating CC's expressions at an hour boundary of
    /// this magnitude: `t1 + jitter` is exactly -22500 and 5625 for the first
    /// id (the addition rounds), then 313141.91 → 313142 and -78285.48 →
    /// -78285, 5.49 → 6 and -1.37 → -1, 87.89 → 88 and -21.97 → -21 (rounding
    /// up, not to nearest or down).
    #[test]
    fn jittered_fire_times_follow_official_arithmetic() {
        let from = 1_721_000_000_000u64;
        let t1 = next_cron_run_ms("0 * * * *", from).expect("hourly match") as i64;
        let offset = |next: Option<u64>| next.map(|next| next as i64 - t1);
        let cfg = DEFAULT_CRON_JITTER_CONFIG;
        assert_eq!(
            ["-fffffff", "deadbeef", "0000ffff", "00100000"].map(|id| (
                offset(jittered_next_cron_run_ms("0 * * * *", from, id, &cfg)),
                offset(one_shot_jittered_next_cron_run_ms(
                    "0 * * * *",
                    from,
                    id,
                    &cfg
                ))
            )),
            [
                (Some(-22_500), Some(5_625)),
                (Some(313_142), Some(-78_285)),
                (Some(6), Some(-1)),
                (Some(88), Some(-21)),
            ]
        );
    }
}

#[cfg(test)]
mod phase_tp_e_tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    /// A project directory of its own, pinned as the project root, with the
    /// session write gate open. Modes changed by a test are put back before
    /// the directory is removed.
    struct Project {
        root: std::path::PathBuf,
        _pinned: crate::utils::test_env::PinnedProjectDir,
        _write: EnvVarGuard,
    }

    impl Project {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "cometix-cron-write-{name}-{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(&root).unwrap();
            Self {
                _pinned: crate::utils::test_env::PinnedProjectDir::at(&root),
                _write: EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1"),
                root,
            }
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                for path in [self.root.clone(), self.root.join(".claude")] {
                    if path.is_dir() {
                        let _ =
                            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
                    }
                }
            }
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn add_durable(prompt: &str) -> Result<String, String> {
        add_cron_task(
            "0 9 * * *".to_string(),
            prompt.to_string(),
            true,
            true,
            None,
        )
    }

    /// CC `cronTasks.ts:165-182`: `writeFile` straight to the file — no
    /// temp file next to it — with `jsonStringify(body, null, 2) + '\n'`,
    /// non-ASCII text as it is, and the task's keys in `addCronTask`'s
    /// order (`:203-209`).
    #[test]
    fn a_durable_task_is_written_straight_to_the_file_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let project = Project::new("format");
        let prompt = "每日站会 ☕ café \"q\"";

        let id = add_durable(prompt).unwrap();

        let claude = project.root.join(".claude");
        let raw = std::fs::read_to_string(claude.join("scheduled_tasks.json")).unwrap();
        let created_at =
            serde_json::from_str::<serde_json::Value>(&raw).unwrap()["tasks"][0]["createdAt"]
                .as_u64()
                .unwrap();
        assert_eq!(
            raw,
            format!(
                "{{\n  \"tasks\": [\n    {{\n      \"id\": \"{id}\",\n      \"cron\": \"0 9 * * *\",\n      \"prompt\": \"每日站会 ☕ café \\\"q\\\"\",\n      \"createdAt\": {created_at},\n      \"recurring\": true\n    }}\n  ]\n}}\n"
            )
        );
        let names: Vec<String> = std::fs::read_dir(&claude)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec!["scheduled_tasks.json".to_string()],
            "no temp file"
        );
    }

    /// CC `cronTasks.ts:177-181`: `writeFile` follows a symlinked task file,
    /// so the link stays and its target is written.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_task_file_stays_a_link_and_its_target_is_written_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let project = Project::new("symlink");
        let claude = project.root.join(".claude");
        std::fs::create_dir_all(&claude).unwrap();
        let target = project.root.join("shared-tasks.json");
        std::fs::write(&target, "{\"tasks\":[]}").unwrap();
        let link = claude.join("scheduled_tasks.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let id = add_durable("through the link").unwrap();

        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(std::fs::read_to_string(&target).unwrap().contains(&id));
    }

    /// CC `cronTasks.ts:170-181`: the `mkdir` and the `writeFile` throw
    /// Node's own errors — `open` with the file's path when `.claude` is
    /// read-only, `mkdir` with `.claude`'s path when the project root is,
    /// and `EEXIST` when `.claude` is a regular file.
    #[cfg(unix)]
    #[test]
    fn a_durable_write_that_fails_throws_nodes_error_like_official() {
        use std::os::unix::fs::PermissionsExt;
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();

        let project = Project::new("claude-read-only");
        let claude = project.root.join(".claude");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o555)).unwrap();
        assert_eq!(
            add_durable("p").unwrap_err(),
            format!(
                "EACCES: permission denied, open '{}'",
                claude.join("scheduled_tasks.json").display()
            )
        );
        drop(project);

        let project = Project::new("root-read-only");
        std::fs::set_permissions(&project.root, std::fs::Permissions::from_mode(0o555)).unwrap();
        assert_eq!(
            add_durable("p").unwrap_err(),
            format!(
                "EACCES: permission denied, mkdir '{}'",
                project.root.join(".claude").display()
            )
        );
        drop(project);

        let project = Project::new("claude-is-a-file");
        std::fs::write(project.root.join(".claude"), "not a directory").unwrap();
        assert_eq!(
            add_durable("p").unwrap_err(),
            format!(
                "EEXIST: file already exists, mkdir '{}'",
                project.root.join(".claude").display()
            )
        );
    }
}
