//! Non-React scheduler core for session and durable cron tasks.
//!
//! Maps to: CC `utils/cronScheduler.ts`. REPL drives `on_tick` every 1s, which
//! stands in for CC's three intervals (`enablePoll`, `lockProbeTimer`,
//! `checkTimer`); durable tasks are polled from disk and guarded by the
//! scheduler lease. `enable()` runs CC's initial `load(true)`, which surfaces
//! missed one-shot tasks. File watching (`chokidar`, whose events call
//! `load(false)`) is not ported: `check` reads the cron file on every tick in
//! place of the `tasks` cache those reloads keep fresh.

use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::utils::cron_tasks::{
    CronJitterConfig, CronTask, DEFAULT_CRON_JITTER_CONFIG, find_missed_tasks,
    get_scheduled_tasks_enabled, has_cron_tasks_sync, jittered_next_cron_run_ms,
    list_all_cron_tasks, mark_cron_tasks_fired, one_shot_jittered_next_cron_run_ms,
    read_cron_tasks, remove_cron_tasks, set_scheduled_tasks_enabled,
};

/// Maps to: CC `cronScheduler.ts:40` `CHECK_INTERVAL_MS`.
pub const CHECK_INTERVAL_MS: u64 = 1000;

/// Maps to: CC `cronScheduler.ts:44` `LOCK_PROBE_INTERVAL_MS`.
const LOCK_PROBE_INTERVAL_MS: u64 = 5000;

/// Maps to: CC `utils/cronScheduler.ts` `isRecurringTaskAged`.
pub fn is_recurring_task_aged(t: &CronTask, now_ms: u64, max_age_ms: u64) -> bool {
    if max_age_ms == 0 {
        return false;
    }
    t.recurring && !t.permanent && now_ms.saturating_sub(t.created_at) >= max_age_ms
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Options for the session cron scheduler.
/// Maps to: CC `CronSchedulerOptions` (session subset).
pub struct CronSchedulerOptions {
    /// CC `onFire`. The REPL passes `onFireTask` too, so `onFire` only ever
    /// receives the missed-task notification of the initial load; normal
    /// fires are returned from `on_tick`, the port's `onFireTask`.
    pub on_fire: Box<dyn Fn(&str) + Send>,
    pub assistant_mode: bool,
    pub get_jitter_config: Option<Box<dyn Fn() -> CronJitterConfig + Send>>,
    pub is_killed: Option<Box<dyn Fn() -> bool + Send>>,
}

/// Maps to: CC `CronScheduler` (tick-driven; no internal timer).
pub struct CronScheduler {
    options: CronSchedulerOptions,
    next_fire_at: HashMap<String, u64>,
    /// CC `missedAsked`: ids already surfaced as missed, so they are not
    /// asked about again.
    missed_asked: HashSet<String>,
    /// The inverse of CC `stopped`; a created scheduler waits for `start()`.
    started: bool,
    /// CC `enablePoll`: set while waiting for the session to enable
    /// scheduled tasks.
    enable_poll: bool,
    /// CC `checkTimer`: set by `enable()`.
    check_timer: bool,
    /// CC `lockProbeTimer`: ticks since the last probe, while another session
    /// owns the lock.
    lock_probe_ticks: Option<u64>,
    /// The scheduler lease; its ownership is CC `isOwner`.
    durable_lock: crate::utils::cron_tasks_lock::SchedulerLockGuard,
}

impl CronScheduler {
    /// Maps to: CC `createCronScheduler`. The REPL passes no `dir`
    /// (`cronScheduler.ts:157`), so the lock follows `getProjectRoot()` on
    /// each operation (`cronTasksLock.ts:49-51`).
    pub fn create(options: CronSchedulerOptions) -> Self {
        Self {
            options,
            next_fire_at: HashMap::new(),
            missed_asked: HashSet::new(),
            started: false,
            enable_poll: false,
            check_timer: false,
            lock_probe_ticks: None,
            durable_lock: crate::utils::cron_tasks_lock::SchedulerLockGuard::new(
                None,
                uuid::Uuid::new_v4().to_string(),
            ),
        }
    }

    /// Maps to: CC `cronScheduler.ts:396-460` `enable()`: take the
    /// per-project scheduler lock (only the owner runs file tasks; a failed
    /// attempt is `false`), probe for it while another session owns it, run
    /// the initial load whether or not this session owns the lock, and start
    /// checking.
    fn enable(&mut self) {
        if !self.started {
            return;
        }
        self.enable_poll = false;
        let is_owner = self.durable_lock.try_acquire().unwrap_or(false);
        if !is_owner {
            self.lock_probe_ticks = Some(0);
        }
        self.load();
        self.check_timer = true;
    }

    /// Maps to: CC `cronScheduler.ts:179-228` `load(initial)`, as the
    /// `load(true)` that `enable()` runs (`:438`); `load(false)` comes only
    /// from the chokidar watcher, which is not ported, so there is no
    /// `initial` flag. One-shot tasks whose fire time passed while no session
    /// was running are not fired: their prompts go out once, fenced inside a
    /// notification that tells the model to ask the user before running them
    /// (`buildMissedTaskNotification`), and the tasks are deleted. Recurring
    /// tasks are left to `check`, which fires them on the first owned tick
    /// and reschedules them forward.
    fn load(&mut self) {
        let next = read_cron_tasks();
        let now = now_ms();
        let missed = find_missed_tasks(&next, now)
            .into_iter()
            .filter(|t| !t.recurring && !self.missed_asked.contains(&t.id))
            .collect::<Vec<_>>();
        if missed.is_empty() {
            return;
        }
        for t in &missed {
            self.missed_asked.insert(t.id.clone());
            // Keeps `check` from firing the raw prompt while the task is
            // still on disk.
            self.next_fire_at.insert(t.id.clone(), u64::MAX);
        }
        let ids = missed.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
        crate::services::analytics::log_event(
            "tengu_scheduled_task_missed",
            serde_json::json!({
                "count": missed.len(),
                "taskIds": ids.join(","),
            }),
        );
        (self.options.on_fire)(&build_missed_task_notification(&missed));
        if let Err(error) = remove_cron_tasks(&ids) {
            crate::utils::debug::log_for_debugging(&format!(
                "[ScheduledTasks] failed to remove missed tasks: {error}"
            ));
        }
        crate::utils::debug::log_for_debugging(&format!(
            "[ScheduledTasks] surfaced {} missed one-shot task(s)",
            missed.len()
        ));
    }

    /// Maps to: CC `cronScheduler.ts:463-498` `start()`, the REPL path (no
    /// `dir`): auto-enable when the cron file has entries (or in assistant
    /// mode), then `enable()` at once if scheduled tasks are enabled, else
    /// wait for them through `enablePoll`. Nothing touches the lock until
    /// then.
    pub fn start(&mut self) {
        self.started = true;
        crate::utils::debug::log_for_debugging(&format!(
            "[ScheduledTasks] scheduler start() — enabled={}, hasTasks={}",
            get_scheduled_tasks_enabled(),
            has_cron_tasks_sync()
        ));
        // Auto-enable when scheduled_tasks.json has entries. CronCreateTool
        // also sets this when a task is created mid-session.
        if !get_scheduled_tasks_enabled() && (self.options.assistant_mode || has_cron_tasks_sync())
        {
            set_scheduled_tasks_enabled(true);
        }
        if get_scheduled_tasks_enabled() {
            self.enable();
            return;
        }
        self.enable_poll = true;
    }

    /// Maps to: CC `cronScheduler.ts:499-519` `stop()`.
    pub fn stop(&mut self) {
        self.started = false;
        self.enable_poll = false;
        self.check_timer = false;
        self.lock_probe_ticks = None;
        self.next_fire_at.clear();
        self.durable_lock.release();
    }

    /// Epoch ms of the soonest scheduled fire, or None.
    /// Maps to: CC `CronScheduler.getNextFireTime` (`cronScheduler.ts:520-529`).
    /// Representation deviation: CC returns the jittered time as computed, a
    /// fractional millisecond; the times here are already rounded up to the
    /// millisecond `now < next` first fires at (`cron_tasks.rs`
    /// `jittered_next_cron_run_ms`), so this is that ceiling.
    pub fn get_next_fire_time(&self) -> Option<u64> {
        self.next_fire_at
            .values()
            .copied()
            .filter(|&t| t < u64::MAX)
            .min()
    }

    /// Drive one scheduler tick. Returns tasks that fired this tick.
    ///
    /// One `CHECK_INTERVAL_MS` tick runs what CC's intervals would: the
    /// `enablePoll` (`cronScheduler.ts:490-496`), the `checkTimer`'s `check`
    /// (`:456`), and every `LOCK_PROBE_INTERVAL_MS` the `lockProbeTimer`
    /// (`:418-435`). The probe runs after the check: CC's probe sets
    /// `isOwner` in the `.then` of an unawaited `tryAcquireSchedulerLock`
    /// (`:419`), after that tick's check has already run, so a lock the
    /// probe takes lets file tasks fire from the next tick on. The first
    /// check follows `enable()` by one tick, as CC's interval does.
    pub fn on_tick(&mut self, is_loading: bool) -> Vec<CronTask> {
        if !self.started {
            return Vec::new();
        }
        if self.enable_poll {
            if get_scheduled_tasks_enabled() {
                self.enable();
            }
            return Vec::new();
        }
        let fired = if self.check_timer {
            self.check(is_loading)
        } else {
            Vec::new()
        };
        if let Some(ticks) = self.lock_probe_ticks.as_mut() {
            *ticks += 1;
            if *ticks * CHECK_INTERVAL_MS >= LOCK_PROBE_INTERVAL_MS {
                *ticks = 0;
                match self.durable_lock.try_acquire() {
                    Ok(true) => self.lock_probe_ticks = None,
                    Ok(false) => {}
                    Err(error) => crate::utils::debug::log_for_debugging_with_level(
                        &error,
                        crate::utils::debug::DebugLogLevel::Error,
                    ),
                }
            }
        }
        fired
    }

    /// Maps to: CC `cronScheduler.ts:230-394` `check()`.
    fn check(&mut self, is_loading: bool) -> Vec<CronTask> {
        if self
            .options
            .is_killed
            .as_ref()
            .map(|f| f())
            .unwrap_or(false)
        {
            return Vec::new();
        }
        if is_loading && !self.options.assistant_mode {
            return Vec::new();
        }
        let now = now_ms();
        let jitter_cfg = self
            .options
            .get_jitter_config
            .as_ref()
            .map(|f| f())
            .unwrap_or_else(|| DEFAULT_CRON_JITTER_CONFIG.clone());

        let mut fired = Vec::new();
        let mut seen = HashSet::new();
        let tasks = list_all_cron_tasks();

        for t in tasks {
            let durable = t.durable != Some(false);
            // CC `:347-378`: file-backed tasks only while this session owns
            // the scheduler lock; session tasks always.
            if durable && !self.durable_lock.is_owned() {
                continue;
            }
            seen.insert(t.id.clone());
            let mut next = self.next_fire_at.get(&t.id).copied();
            if next.is_none() {
                let computed = if t.recurring {
                    jittered_next_cron_run_ms(
                        &t.cron,
                        t.last_fired_at.unwrap_or(t.created_at),
                        &t.id,
                        &jitter_cfg,
                    )
                } else {
                    one_shot_jittered_next_cron_run_ms(&t.cron, t.created_at, &t.id, &jitter_cfg)
                }
                .unwrap_or(u64::MAX);
                self.next_fire_at.insert(t.id.clone(), computed);
                next = Some(computed);
                crate::utils::debug::log_for_debugging(&format!(
                    "[ScheduledTasks] scheduled {} for {}",
                    t.id,
                    if computed == u64::MAX {
                        "never".to_string()
                    } else {
                        computed.to_string()
                    }
                ));
            }
            let next = next.unwrap_or(u64::MAX);
            if now < next {
                continue;
            }

            crate::utils::debug::log_for_debugging(&format!(
                "[ScheduledTasks] firing {}{}",
                t.id,
                if t.recurring { " (recurring)" } else { "" }
            ));

            let aged = is_recurring_task_aged(&t, now, jitter_cfg.recurring_max_age_ms);
            fired.push(t.clone());

            if t.recurring && !aged {
                let new_next =
                    jittered_next_cron_run_ms(&t.cron, now, &t.id, &jitter_cfg).unwrap_or(u64::MAX);
                self.next_fire_at.insert(t.id.clone(), new_next);
                if durable {
                    if let Err(error) = mark_cron_tasks_fired(&[t.id.clone()], now) {
                        crate::utils::debug::log_for_debugging(&format!(
                            "[ScheduledTasks] failed to stamp {}: {error}",
                            t.id
                        ));
                    }
                }
            } else {
                if let Err(error) = remove_cron_tasks(&[t.id.clone()]) {
                    crate::utils::debug::log_for_debugging(&format!(
                        "[ScheduledTasks] failed to remove {}: {error}",
                        t.id
                    ));
                }
                self.next_fire_at.remove(&t.id);
            }
        }

        if seen.is_empty() {
            self.next_fire_at.clear();
            return fired;
        }
        self.next_fire_at.retain(|id, _| seen.contains(id));
        fired
    }
}

/// Maps to: CC `cronScheduler.ts:533-565` `buildMissedTaskNotification`.
/// The guidance comes before the task list and each prompt sits in a code
/// fence, so a multi-line imperative prompt is not read as an instruction to
/// act on at once (self-inflicted prompt injection). The whole prompt is kept:
/// the model runs it once the user confirms, and the tasks are already
/// deleted by then.
///
/// `new Date(t.createdAt).toLocaleString()` is rendered in the en-US default
/// form (`10/20/2026, 3:04:05 PM`); choosing another ICU locale is a native
/// seam, as for `toLocaleDateString` in `commands/plugin/manage_marketplaces.rs`.
pub fn build_missed_task_notification(missed: &[CronTask]) -> String {
    let plural = missed.len() > 1;
    let header = format!(
        "The following one-shot scheduled task{} missed while Claude was not running. \
         {} already been removed from .claude/scheduled_tasks.json.\n\n\
         Do NOT execute {} yet. \
         First use the AskUserQuestion tool to ask whether to run {} now. \
         Only execute if the user confirms.",
        if plural { "s were" } else { " was" },
        if plural { "They have" } else { "It has" },
        if plural {
            "these prompts"
        } else {
            "this prompt"
        },
        if plural { "each one" } else { "it" },
    );

    let blocks = missed
        .iter()
        .map(|t| {
            use chrono::TimeZone;
            let created = chrono::Local
                .timestamp_millis_opt(t.created_at as i64)
                .single()
                .map(|date| date.format("%-m/%-d/%Y, %-I:%M:%S %p").to_string())
                .unwrap_or_else(|| "Invalid Date".to_string());
            let meta = format!(
                "[{}, created {created}]",
                crate::utils::cron::cron_to_human(&t.cron, false)
            );
            // A fence one longer than any backtick run in the prompt, so a
            // prompt containing ``` cannot close the fence early.
            let longest_run = t
                .prompt
                .split(|c| c != '`')
                .map(str::len)
                .max()
                .unwrap_or(0);
            let fence = "`".repeat(longest_run.saturating_add(1).max(3));
            format!("{meta}\n{fence}\n{}\n{fence}", t.prompt)
        })
        .collect::<Vec<_>>();

    format!("{header}\n\n{}", blocks.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::cron_tasks::{
        add_cron_task, get_session_cron_tasks, reset_cron_tasks_for_test,
        set_scheduled_tasks_enabled,
    };
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    /// A project the session starts in, under a temporary root removed on
    /// drop. The process cwd moves there too, so no read of it can reach the
    /// repository the tests run in; drop moves it back.
    struct ProjectSession {
        cwd: std::path::PathBuf,
        root: std::path::PathBuf,
        project: std::path::PathBuf,
    }

    impl ProjectSession {
        fn start(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("{name}-{}", uuid::Uuid::new_v4().simple()));
            let project = root.join("project");
            std::fs::create_dir_all(&project).unwrap();
            let session = Self {
                cwd: std::env::current_dir().unwrap(),
                root,
                project,
            };
            std::env::set_current_dir(&session.project).unwrap();
            session
        }

        fn write_tasks(&self, tasks: serde_json::Value) {
            std::fs::create_dir_all(self.project.join(".claude")).unwrap();
            std::fs::write(
                self.project.join(".claude/scheduled_tasks.json"),
                serde_json::json!({ "tasks": tasks }).to_string(),
            )
            .unwrap();
        }

        fn tasks_on_disk(&self) -> serde_json::Value {
            let raw =
                std::fs::read_to_string(self.project.join(".claude/scheduled_tasks.json")).unwrap();
            serde_json::from_str::<serde_json::Value>(&raw).unwrap()["tasks"].clone()
        }

        fn write_lock(&self, session_id: &str, pid: u32) {
            std::fs::create_dir_all(self.project.join(".claude")).unwrap();
            std::fs::write(
                self.project.join(".claude/scheduled_tasks.lock"),
                format!(r#"{{"sessionId":"{session_id}","pid":{pid},"acquiredAt":0}}"#),
            )
            .unwrap();
        }

        /// `(sessionId, pid)` of the lock record.
        fn lock_owner(&self) -> (String, u64) {
            let raw =
                std::fs::read_to_string(self.project.join(".claude/scheduled_tasks.lock")).unwrap();
            let record = serde_json::from_str::<serde_json::Value>(&raw).unwrap();
            (
                record["sessionId"].as_str().unwrap().to_string(),
                record["pid"].as_u64().unwrap(),
            )
        }
    }

    impl Drop for ProjectSession {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.cwd);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// Options whose `on_fire` records what it receives.
    fn options(notified: &Arc<Mutex<Vec<String>>>) -> CronSchedulerOptions {
        let notified = Arc::clone(notified);
        CronSchedulerOptions {
            on_fire: Box::new(move |prompt| notified.lock().unwrap().push(prompt.to_string())),
            assistant_mode: false,
            get_jitter_config: None,
            is_killed: None,
        }
    }

    fn fired_ids(fired: Vec<CronTask>) -> Vec<String> {
        fired.into_iter().map(|t| t.id).collect()
    }

    /// A durable recurring task created ten minutes ago: never surfaced as
    /// missed, and due on the first check this session owns the lock for.
    fn overdue_recurring_task(id: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "cron": "* * * * *",
            "prompt": "check the build",
            "createdAt": now_ms() - 600_000,
            "recurring": true,
        })
    }

    /// Maps to: CC `cronScheduler.ts:463-498` and `:396-460` — `start()`
    /// reaches the lock only through `enable()`, which waits on `enablePoll`
    /// until scheduled tasks are enabled. A session without tasks creates
    /// neither `.claude/` nor the lock; once enabled, the next tick takes it.
    #[test]
    fn scheduler_takes_the_lock_only_once_scheduled_tasks_are_enabled() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-scheduler-gate");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&session.project);
        let project_lock = session.project.join(".claude/scheduled_tasks.lock");

        let mut scheduler = CronScheduler::create(options(&Arc::default()));
        scheduler.start();
        assert!(scheduler.on_tick(false).is_empty());
        assert!(!session.project.join(".claude").exists());

        set_scheduled_tasks_enabled(true);
        assert!(scheduler.on_tick(false).is_empty());
        assert!(project_lock.exists());

        scheduler.stop();
        assert!(!project_lock.exists());
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:478-489` — `start()` auto-enables when
    /// `hasCronTasksSync()` finds entries in the cron file, and takes the lock
    /// at once.
    #[test]
    fn scheduler_start_auto_enables_on_a_cron_file_with_tasks() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-scheduler-auto");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&session.project);
        session.write_tasks(serde_json::json!([overdue_recurring_task("a1b2c3d4")]));

        let project_lock = session.project.join(".claude/scheduled_tasks.lock");
        let mut scheduler = CronScheduler::create(options(&Arc::default()));
        scheduler.start();
        assert!(get_scheduled_tasks_enabled());
        assert!(project_lock.exists());

        scheduler.stop();
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:157` — the REPL scheduler passes no
    /// `dir`. Created after the session entered a worktree
    /// (`EnterWorktreeTool.ts:94-96`) and `cd`'d inside it, it takes and
    /// releases the project's lock, not one under the original cwd or the cwd.
    #[test]
    fn scheduler_created_in_a_worktree_session_locks_the_project() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-scheduler");
        let project = session.project.clone();
        let worktree = project.join(".claude/worktrees/feature");
        let worktree_src = worktree.join("src");
        std::fs::create_dir_all(&worktree_src).unwrap();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&project);
        std::env::set_current_dir(&worktree).unwrap();
        crate::bootstrap::state::set_original_cwd(&worktree);
        crate::bootstrap::state::set_cwd_state(&worktree_src);
        set_scheduled_tasks_enabled(true);

        let mut scheduler = CronScheduler::create(options(&Arc::default()));
        scheduler.start();
        let project_lock = project.join(".claude/scheduled_tasks.lock");
        assert!(project_lock.exists());
        assert!(!worktree.join(".claude/scheduled_tasks.lock").exists());
        assert!(!worktree_src.join(".claude/scheduled_tasks.lock").exists());

        scheduler.stop();
        assert!(!project_lock.exists());
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:190-226` — a durable one-shot task whose
    /// fire time passed while no session ran is not fired by `check()`: the
    /// initial load hands `onFire` one notification that fences the prompt
    /// and asks for confirmation first (`buildMissedTaskNotification`), and
    /// deletes the task.
    #[test]
    fn missed_one_shot_task_is_surfaced_for_confirmation_not_fired() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-scheduler-missed");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&session.project);
        let created_at = now_ms() - 600_000;
        session.write_tasks(serde_json::json!([{
            "id": "a1b2c3d4",
            "cron": "* * * * *",
            "prompt": "deploy to production",
            "createdAt": created_at,
        }]));

        let notified = Arc::default();
        let mut scheduler = CronScheduler::create(options(&notified));
        scheduler.start();

        let missed = CronTask {
            id: "a1b2c3d4".to_string(),
            cron: "* * * * *".to_string(),
            prompt: "deploy to production".to_string(),
            created_at,
            last_fired_at: None,
            recurring: false,
            permanent: false,
            durable: None,
            agent_id: None,
        };
        assert_eq!(
            *notified.lock().unwrap(),
            [build_missed_task_notification(&[missed])]
        );
        assert_eq!(session.tasks_on_disk(), serde_json::json!([]));
        for _ in 0..3 {
            assert!(scheduler.on_tick(false).is_empty());
        }
        assert_eq!(notified.lock().unwrap().len(), 1);

        scheduler.stop();
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:192-198` and `check()` `:248-344` — a
    /// one-shot task whose next run (computed from `createdAt`) is still
    /// ahead is not missed: nothing is surfaced, and `check()` fires its own
    /// prompt when its jittered fire time comes (here at once, the lead
    /// covering the whole gap) and deletes it.
    #[test]
    fn one_shot_task_not_missed_fires_its_prompt() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-scheduler-due");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&session.project);
        // Yearly, so its next run is ahead of `createdAt` by months.
        session.write_tasks(serde_json::json!([{
            "id": "a1b2c3d4",
            "cron": "0 0 1 1 *",
            "prompt": "happy new year",
            "createdAt": now_ms(),
        }]));

        let notified = Arc::default();
        let year = 400 * 24 * 60 * 60 * 1000;
        let mut scheduler = CronScheduler::create(CronSchedulerOptions {
            get_jitter_config: Some(Box::new(move || CronJitterConfig {
                one_shot_max_ms: year,
                one_shot_floor_ms: year,
                one_shot_minute_mod: 1,
                ..DEFAULT_CRON_JITTER_CONFIG
            })),
            ..options(&notified)
        });
        scheduler.start();
        assert!(notified.lock().unwrap().is_empty());

        let fired = scheduler.on_tick(false);
        assert_eq!(
            fired
                .iter()
                .map(|t| (t.id.as_str(), t.prompt.as_str()))
                .collect::<Vec<_>>(),
            [("a1b2c3d4", "happy new year")]
        );
        assert_eq!(session.tasks_on_disk(), serde_json::json!([]));
        assert!(notified.lock().unwrap().is_empty());

        scheduler.stop();
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:189-197` — `findMissedTasks` also returns
    /// recurring tasks, but the initial load keeps only one-shots: a recurring
    /// task whose window passed is neither surfaced nor deleted; `check()`
    /// fires it on the first tick and stamps `lastFiredAt` (`:315-324`).
    #[test]
    fn missed_recurring_task_is_not_surfaced_and_fires_on_the_first_check() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-scheduler-recurring");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&session.project);
        session.write_tasks(serde_json::json!([overdue_recurring_task("a1b2c3d4")]));

        let notified = Arc::default();
        let mut scheduler = CronScheduler::create(options(&notified));
        scheduler.start();
        assert!(notified.lock().unwrap().is_empty());
        assert!(session.tasks_on_disk()[0].get("lastFiredAt").is_none());

        assert_eq!(fired_ids(scheduler.on_tick(false)), ["a1b2c3d4"]);
        let tasks = session.tasks_on_disk();
        assert_eq!(tasks[0]["id"], "a1b2c3d4");
        assert!(tasks[0]["lastFiredAt"].is_u64());
        assert!(notified.lock().unwrap().is_empty());

        scheduler.stop();
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:417-435` — while a live session owns the
    /// lock, the probe keeps failing; once the owner's PID is dead, the
    /// probe on the fifth tick takes the lock over and the file task fires
    /// from then on.
    #[test]
    fn lock_probe_takes_the_lock_over_from_a_dead_owner() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-scheduler-takeover");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&session.project);
        session.write_tasks(serde_json::json!([overdue_recurring_task("a1b2c3d4")]));
        session.write_lock("other-session", std::process::id());

        let mut scheduler = CronScheduler::create(options(&Arc::default()));
        scheduler.start();
        for _ in 0..4 {
            assert!(scheduler.on_tick(false).is_empty());
            assert_eq!(session.lock_owner().0, "other-session");
        }
        assert!(!scheduler.durable_lock.is_owned());

        session.write_lock("other-session", 0);
        scheduler.on_tick(false);
        let (owner, pid) = session.lock_owner();
        assert_ne!(owner, "other-session");
        assert_eq!(pid, u64::from(std::process::id()));
        assert!(scheduler.durable_lock.is_owned());
        assert_eq!(fired_ids(scheduler.on_tick(false)), ["a1b2c3d4"]);

        scheduler.stop();
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:418-434` and `:456` — the probe runs
    /// every `LOCK_PROBE_INTERVAL_MS`, not every check: with the owner dead
    /// from the start, ticks one to four still leave the lock alone. On the
    /// fifth, the probe's `isOwner = true` lands after that tick's check, so
    /// the file task fires one tick later.
    #[test]
    fn lock_probe_runs_every_five_ticks_after_the_check() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-scheduler-probe");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&session.project);
        session.write_tasks(serde_json::json!([overdue_recurring_task("a1b2c3d4")]));
        session.write_lock("other-session", std::process::id());

        let mut scheduler = CronScheduler::create(options(&Arc::default()));
        scheduler.start();
        session.write_lock("other-session", 0);
        for _ in 0..4 {
            assert!(scheduler.on_tick(false).is_empty());
            assert_eq!(session.lock_owner().0, "other-session");
        }

        assert!(scheduler.on_tick(false).is_empty());
        assert_ne!(session.lock_owner().0, "other-session");
        assert_eq!(fired_ids(scheduler.on_tick(false)), ["a1b2c3d4"]);

        scheduler.stop();
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:112-119` and `:231` — the kill switch is
    /// polled by `check()` alone. While it is on, the `enablePoll` still
    /// enables the scheduler (and takes the lock) but nothing fires; once
    /// off, the next check fires.
    #[test]
    fn kill_switch_stops_check_but_not_the_enable_poll() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-scheduler-killed");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&session.project);
        let killed = Arc::new(AtomicBool::new(true));
        let mut scheduler = CronScheduler::create(CronSchedulerOptions {
            is_killed: Some(Box::new({
                let killed = Arc::clone(&killed);
                move || killed.load(Ordering::SeqCst)
            })),
            ..options(&Arc::default())
        });
        scheduler.start();
        session.write_tasks(serde_json::json!([overdue_recurring_task("a1b2c3d4")]));
        set_scheduled_tasks_enabled(true);

        assert!(scheduler.on_tick(false).is_empty());
        assert!(scheduler.durable_lock.is_owned());
        assert!(scheduler.on_tick(false).is_empty());

        killed.store(false, Ordering::SeqCst);
        assert_eq!(fired_ids(scheduler.on_tick(false)), ["a1b2c3d4"]);

        scheduler.stop();
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:418-434` and `:231` — the lock probe is
    /// its own interval, untouched by the kill switch: a killed scheduler
    /// still takes the lock over from a dead owner.
    #[test]
    fn kill_switch_leaves_the_lock_probe_running() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-scheduler-killed-probe");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&session.project);
        session.write_tasks(serde_json::json!([overdue_recurring_task("a1b2c3d4")]));
        session.write_lock("other-session", std::process::id());

        let mut scheduler = CronScheduler::create(CronSchedulerOptions {
            is_killed: Some(Box::new(|| true)),
            ..options(&Arc::default())
        });
        scheduler.start();
        session.write_lock("other-session", 0);
        for _ in 0..5 {
            assert!(scheduler.on_tick(false).is_empty());
        }
        assert_ne!(session.lock_owner().0, "other-session");
        assert!(scheduler.durable_lock.is_owned());

        scheduler.stop();
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:490-496` and `:456` — the `enablePoll`
    /// tick that finds scheduled tasks enabled only enables; the check timer
    /// it starts runs its first check one interval later.
    #[test]
    fn first_check_runs_one_tick_after_the_enable_poll_enables() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-scheduler-enable-poll");
        let _pinned = PinnedProjectDir::at(&session.project);
        crate::utils::cron_tasks::add_session_cron_task(CronTask {
            id: "a1b2c3d4".to_string(),
            cron: "* * * * *".to_string(),
            prompt: "do the thing".to_string(),
            created_at: now_ms() - 120_000,
            last_fired_at: None,
            recurring: false,
            permanent: false,
            durable: Some(false),
            agent_id: None,
        });

        let mut scheduler = CronScheduler::create(options(&Arc::default()));
        scheduler.start();
        assert!(scheduler.on_tick(false).is_empty());
        set_scheduled_tasks_enabled(true);
        assert!(scheduler.on_tick(false).is_empty());
        assert_eq!(fired_ids(scheduler.on_tick(false)), ["a1b2c3d4"]);

        scheduler.stop();
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:542-565` — the singular and plural
    /// wording, the `[cron, created …]` line, and a fence longer than the
    /// longest backtick run in the prompt.
    #[test]
    fn missed_task_notification_matches_the_official_text() {
        let task = |id: &str, prompt: &str| CronTask {
            id: id.to_string(),
            cron: "*/5 * * * *".to_string(),
            prompt: prompt.to_string(),
            created_at: 1_700_000_000_000,
            last_fired_at: None,
            recurring: false,
            permanent: false,
            durable: None,
            agent_id: None,
        };
        use chrono::TimeZone;
        let created = chrono::Local
            .timestamp_millis_opt(1_700_000_000_000)
            .single()
            .unwrap()
            .format("%-m/%-d/%Y, %-I:%M:%S %p")
            .to_string();

        assert_eq!(
            build_missed_task_notification(&[task("a", "run the report")]),
            format!(
                "The following one-shot scheduled task was missed while Claude was not running. \
                 It has already been removed from .claude/scheduled_tasks.json.\n\n\
                 Do NOT execute this prompt yet. First use the AskUserQuestion tool to ask \
                 whether to run it now. Only execute if the user confirms.\n\n\
                 [Every 5 minutes, created {created}]\n```\nrun the report\n```"
            )
        );
        assert_eq!(
            build_missed_task_notification(&[task("a", "one"), task("b", "has ```` four")]),
            format!(
                "The following one-shot scheduled tasks were missed while Claude was not running. \
                 They have already been removed from .claude/scheduled_tasks.json.\n\n\
                 Do NOT execute these prompts yet. First use the AskUserQuestion tool to ask \
                 whether to run each one now. Only execute if the user confirms.\n\n\
                 [Every 5 minutes, created {created}]\n```\none\n```\n\n\
                 [Every 5 minutes, created {created}]\n`````\nhas ```` four\n`````"
            )
        );
    }

    #[test]
    fn fires_one_shot_when_due() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-scheduler-session-task");
        let _pinned = PinnedProjectDir::at(&session.project);
        // Anchor created_at in the past by manipulating after add — inject directly.
        let id = add_cron_task(
            "* * * * *".to_string(),
            "do the thing".to_string(),
            false,
            false,
            None,
        )
        .unwrap();
        // Force created_at far enough in the past that next fire is due.
        {
            crate::utils::cron_tasks::remove_session_cron_tasks(&[id.clone()]);
            crate::utils::cron_tasks::add_session_cron_task(CronTask {
                id: id.clone(),
                cron: "* * * * *".to_string(),
                prompt: "do the thing".to_string(),
                created_at: now_ms().saturating_sub(120_000),
                last_fired_at: None,
                recurring: false,
                permanent: false,
                durable: Some(false),
                agent_id: None,
            });
        }
        set_scheduled_tasks_enabled(true);

        let mut scheduler = CronScheduler::create(CronSchedulerOptions {
            assistant_mode: true, // bypass isLoading
            get_jitter_config: Some(Box::new(|| CronJitterConfig {
                // Disable one-shot lead so fire lands on computed mark.
                one_shot_max_ms: 0,
                one_shot_floor_ms: 0,
                one_shot_minute_mod: 30,
                ..DEFAULT_CRON_JITTER_CONFIG
            })),
            is_killed: Some(Box::new(|| false)),
            ..options(&Arc::default())
        });
        scheduler.start();
        let fired = scheduler.on_tick(false);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].id, id);
        assert!(get_session_cron_tasks().is_empty());
        reset_cron_tasks_for_test();
    }
}
