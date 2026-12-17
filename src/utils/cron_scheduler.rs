//! Non-React scheduler core for session and durable cron tasks.
//!
//! Maps to: CC `utils/cronScheduler.ts`. The caller (the REPL hook, print
//! mode) drives `on_tick` every 1s, which stands in for CC's three intervals
//! (`enablePoll`, `lockProbeTimer`, `checkTimer`). `enable()` takes the
//! scheduler lease, runs the initial `load(true)`, which surfaces missed
//! one-shot tasks, and watches the cron file with chokidar
//! (`utils/chokidar.rs`): its events reach the next tick, which reloads the
//! `tasks` cache (`load(false)`) or, on `unlink`, empties it before `check`
//! reads it. Session tasks are read fresh on every tick.
//!
//! The scheduler's own writes (removing fired and missed tasks, stamping
//! `lastFiredAt`) come back to CC as the watch's reload; here the cache is
//! reloaded right after the write, which the port's synchronous write makes
//! possible, so a reload the watch misses — the write that precedes it at
//! `enable()`, or a watch that failed — cannot leave a fired one-shot task in
//! the cache to fire again.
//!
//! As in CC, the watch is set up once, at `enable()`: a `.claude/` removed
//! mid-session is not watched again when it comes back (chokidar carries the
//! basename up past the missing parent), so a cron file written there
//! afterwards is not seen this session
//! (docs/research/file-watch-carrier-scout-2026-12-15.md).

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::utils::cron_tasks::{
    CronJitterConfig, CronTask, DEFAULT_CRON_JITTER_CONFIG, find_missed_tasks, get_cron_file_path,
    get_scheduled_tasks_enabled, get_session_cron_tasks, has_cron_tasks_sync,
    jittered_next_cron_run_ms, mark_cron_tasks_fired, one_shot_jittered_next_cron_run_ms,
    read_cron_tasks, remove_cron_tasks, remove_session_cron_tasks, set_scheduled_tasks_enabled,
};

/// Maps to: CC `cronScheduler.ts:40` `CHECK_INTERVAL_MS`.
pub const CHECK_INTERVAL_MS: u64 = 1000;

/// Maps to: CC `cronScheduler.ts:41` `FILE_STABILITY_MS`.
const FILE_STABILITY_MS: u64 = 300;

/// One `check()`'s running state: CC's `now`, `jitterCfg`, `seen` and
/// `firedFileRecurring`, and the tasks `onFireTask` gets.
struct CheckTick {
    now: u64,
    jitter_cfg: CronJitterConfig,
    seen: HashSet<String>,
    fired: Vec<CronTask>,
    fired_file_recurring: Vec<String>,
    /// Ids put in flight, cleared once the check is done.
    in_flight: Vec<String>,
    /// The cron file was written: reload once the check is done.
    wrote: bool,
}

/// What the cron file's watch reports, for the next tick to act on.
enum CronFileEvent {
    /// `add` or `change`: `load(false)`.
    Changed,
    /// `unlink`: the tasks and their schedule go.
    Unlinked,
}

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
    /// CC `tasks`: the cron file's tasks as the last `load` read them.
    tasks: Vec<CronTask>,
    next_fire_at: HashMap<String, u64>,
    /// CC `inFlight`: file tasks fired and being removed or stamped. CC
    /// clears them when its asynchronous write settles, after the check;
    /// here at the end of the check, so a second copy of the id in the same
    /// check does not fire.
    in_flight: HashSet<String>,
    /// CC `watcher`, set by `enable()`, and where its events wait for the
    /// next tick.
    watcher: Option<crate::utils::chokidar::FsWatcher>,
    file_events: Option<mpsc::Receiver<CronFileEvent>>,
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
            tasks: Vec::new(),
            next_fire_at: HashMap::new(),
            in_flight: HashSet::new(),
            watcher: None,
            file_events: None,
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
    /// the initial load whether or not this session owns the lock, watch the
    /// cron file, and start checking.
    fn enable(&mut self) {
        if !self.started {
            return;
        }
        self.enable_poll = false;
        let is_owner = self.durable_lock.try_acquire().unwrap_or(false);
        if !is_owner {
            self.lock_probe_ticks = Some(0);
        }
        self.load(true);

        let (sender, receiver) = mpsc::channel();
        self.watcher = Some(crate::utils::chokidar::watch(
            vec![get_cron_file_path()],
            crate::utils::chokidar::WatchOptions {
                ignore_initial: true,
                await_write_finish: Some(crate::utils::chokidar::AwaitWriteFinish {
                    stability_threshold: Duration::from_millis(FILE_STABILITY_MS),
                    ..crate::utils::chokidar::AwaitWriteFinish::default()
                }),
                ignore_permission_errors: true,
                ..crate::utils::chokidar::WatchOptions::default()
            },
            move |event| {
                let event = match event {
                    crate::utils::chokidar::WatchEvent::Add(_)
                    | crate::utils::chokidar::WatchEvent::Change(_) => CronFileEvent::Changed,
                    crate::utils::chokidar::WatchEvent::Unlink(_) => CronFileEvent::Unlinked,
                    // No CC listener for `error`, which its `EventEmitter`
                    // throws.
                    crate::utils::chokidar::WatchEvent::Error(error) => {
                        crate::utils::debug::log_for_debugging(&format!(
                            "[ScheduledTasks] cron file watcher error: {error}"
                        ));
                        return;
                    }
                    crate::utils::chokidar::WatchEvent::AddDir(_)
                    | crate::utils::chokidar::WatchEvent::UnlinkDir(_)
                    | crate::utils::chokidar::WatchEvent::Ready => return,
                };
                let _ = sender.send(event);
            },
        ));
        self.file_events = Some(receiver);

        self.check_timer = true;
    }

    /// The cron file's events since the last tick, as CC's listeners would
    /// have run them (`cronScheduler.ts:447-453`).
    fn take_file_events(&mut self) {
        let Some(receiver) = self.file_events.as_ref() else {
            return;
        };
        let events = receiver.try_iter().collect::<Vec<_>>();
        for event in events {
            match event {
                CronFileEvent::Changed => self.load(false),
                CronFileEvent::Unlinked => {
                    if self.started {
                        self.tasks.clear();
                        self.next_fire_at.clear();
                    }
                }
            }
        }
    }

    /// Maps to: CC `cronScheduler.ts:179-228` `load(initial)`: the cron
    /// file's tasks replace the cache. On the initial load only, one-shot
    /// tasks whose fire time passed while no session was running are not
    /// fired: their prompts go out once, fenced inside a notification that
    /// tells the model to ask the user before running them
    /// (`buildMissedTaskNotification`), and the tasks are deleted. Recurring
    /// tasks are left to `check`, which fires them on the first owned tick
    /// and reschedules them forward; a reload leaves tasks that became
    /// overdue mid-session to `check` too.
    fn load(&mut self, initial: bool) {
        let next = read_cron_tasks();
        if !self.started {
            return;
        }
        self.tasks = next.clone();
        if !initial {
            return;
        }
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
        match remove_cron_tasks(&ids) {
            // The reload this write brings in CC, whose watch is already up;
            // here the watch comes after this load.
            Ok(_) => self.load(false),
            Err(error) => crate::utils::debug::log_for_debugging(&format!(
                "[ScheduledTasks] failed to remove missed tasks: {error}"
            )),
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

    /// Maps to: CC `cronScheduler.ts:499-519` `stop()`, which keeps the
    /// schedule.
    pub fn stop(&mut self) {
        self.started = false;
        self.enable_poll = false;
        self.check_timer = false;
        self.lock_probe_ticks = None;
        self.watcher = None;
        self.file_events = None;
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
        self.take_file_events();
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

        let mut tick = CheckTick {
            now,
            jitter_cfg,
            seen: HashSet::new(),
            fired: Vec::new(),
            fired_file_recurring: Vec::new(),
            in_flight: Vec::new(),
            wrote: false,
        };

        // File-backed tasks only while this session owns the scheduler lock,
        // which keeps two sessions in one project from firing a task twice.
        if self.durable_lock.is_owned() {
            for t in self.tasks.clone() {
                self.process(&t, false, &mut tick);
            }
            // One `lastFiredAt` write for every recurring file task fired.
            if !tick.fired_file_recurring.is_empty() {
                let ids = std::mem::take(&mut tick.fired_file_recurring);
                self.in_flight.extend(ids.iter().cloned());
                match mark_cron_tasks_fired(&ids, now) {
                    Ok(()) => tick.wrote = true,
                    Err(error) => crate::utils::debug::log_for_debugging(&format!(
                        "[ScheduledTasks] failed to persist lastFiredAt: {error}"
                    )),
                }
                tick.in_flight.extend(ids);
            }
        }
        // Session tasks: process-private, so the lock does not apply; read
        // fresh every tick.
        for t in get_session_cron_tasks() {
            self.process(&t, true, &mut tick);
        }

        // CC's writes settle after the check, and its watch then reloads the
        // file; here both happen now (see the module doc).
        for id in &tick.in_flight {
            self.in_flight.remove(id);
        }
        if tick.wrote {
            self.load(false);
        }

        if tick.seen.is_empty() {
            // Nothing live: `getNextFireTime()` is null again.
            self.next_fire_at.clear();
            return tick.fired;
        }
        // Tasks no longer present lose their schedule; a file task while
        // another session owns the lock re-anchors on the first owned tick.
        self.next_fire_at.retain(|id, _| tick.seen.contains(id));
        tick.fired
    }

    /// Maps to: CC `check`'s `process(t, isSession)` (`cronScheduler.ts:248-345`).
    fn process(&mut self, t: &CronTask, is_session: bool, tick: &mut CheckTick) {
        tick.seen.insert(t.id.clone());
        if self.in_flight.contains(&t.id) {
            return;
        }
        let next = match self.next_fire_at.get(&t.id) {
            Some(next) => *next,
            None => {
                // First sight: recurring tasks anchor on `lastFiredAt`, or
                // `createdAt` before their first fire.
                let computed = if t.recurring {
                    jittered_next_cron_run_ms(
                        &t.cron,
                        t.last_fired_at.unwrap_or(t.created_at),
                        &t.id,
                        &tick.jitter_cfg,
                    )
                } else {
                    one_shot_jittered_next_cron_run_ms(
                        &t.cron,
                        t.created_at,
                        &t.id,
                        &tick.jitter_cfg,
                    )
                }
                .unwrap_or(u64::MAX);
                self.next_fire_at.insert(t.id.clone(), computed);
                // `new Date(next).toISOString()`, of the time rounded up to
                // the millisecond, where CC's fractional one truncates.
                let when = if computed == u64::MAX {
                    "never".to_string()
                } else {
                    crate::utils::js_date::date_to_iso_string(computed as f64)
                        .unwrap_or_else(|_| computed.to_string())
                };
                crate::utils::debug::log_for_debugging(&format!(
                    "[ScheduledTasks] scheduled {} for {when}",
                    t.id
                ));
                computed
            }
        };
        if tick.now < next {
            return;
        }

        crate::utils::debug::log_for_debugging(&format!(
            "[ScheduledTasks] firing {}{}",
            t.id,
            if t.recurring { " (recurring)" } else { "" }
        ));
        crate::services::analytics::log_event(
            "tengu_scheduled_task_fire",
            serde_json::json!({
                "recurring": t.recurring,
                "taskId": t.id,
            }),
        );
        tick.fired.push(t.clone());

        // An aged-out recurring task fires one last time, then goes the
        // one-shot way.
        let aged = is_recurring_task_aged(t, tick.now, tick.jitter_cfg.recurring_max_age_ms);
        if aged {
            let age_hours = tick.now.saturating_sub(t.created_at) / 1000 / 60 / 60;
            crate::utils::debug::log_for_debugging(&format!(
                "[ScheduledTasks] recurring task {} aged out ({age_hours}h since creation), deleting after final fire",
                t.id
            ));
            crate::services::analytics::log_event(
                "tengu_scheduled_task_expired",
                serde_json::json!({
                    "taskId": t.id,
                    "ageHours": age_hours,
                }),
            );
        }

        if t.recurring && !aged {
            // Rescheduled from now, not from `next`, so a blocked session
            // does not catch up in a burst.
            let new_next = jittered_next_cron_run_ms(&t.cron, tick.now, &t.id, &tick.jitter_cfg)
                .unwrap_or(u64::MAX);
            self.next_fire_at.insert(t.id.clone(), new_next);
            if !is_session {
                tick.fired_file_recurring.push(t.id.clone());
            }
        } else if is_session {
            remove_session_cron_tasks(std::slice::from_ref(&t.id));
            self.next_fire_at.remove(&t.id);
        } else {
            // In flight until the check is done; the reload after it drops
            // the task from the cache.
            self.in_flight.insert(t.id.clone());
            match remove_cron_tasks(std::slice::from_ref(&t.id)) {
                Ok(_) => tick.wrote = true,
                Err(error) => crate::utils::debug::log_for_debugging(&format!(
                    "[ScheduledTasks] failed to remove task {}: {error}",
                    t.id
                )),
            }
            tick.in_flight.push(t.id.clone());
            self.next_fire_at.remove(&t.id);
        }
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
    use crate::utils::cron_tasks::{reset_cron_tasks_for_test, set_scheduled_tasks_enabled};
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};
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

    /// A one-shot task created ten minutes ago, its fire time passed: the
    /// initial load takes it for missed, a later load leaves it to `check`,
    /// which fires it.
    fn due_one_shot_task(id: &str, prompt: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "cron": "* * * * *",
            "prompt": prompt,
            "createdAt": now_ms() - 600_000,
        })
    }

    /// A recurring task next due on January 1st: loaded and scheduled, never
    /// fired by a test.
    fn distant_task(id: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "cron": "0 0 1 1 *",
            "prompt": "happy new year",
            "createdAt": now_ms(),
            "recurring": true,
        })
    }

    /// How long a wait on the cron file's watch may take; passing runs never
    /// wait this long.
    const WATCH_WAIT: Duration = Duration::from_secs(20);

    /// Ticks, as the REPL's interval does, until `done` holds; what fired
    /// meanwhile.
    fn tick_until(
        scheduler: &mut CronScheduler,
        done: impl Fn(&CronScheduler, &[CronTask]) -> bool,
    ) -> Vec<CronTask> {
        let deadline = std::time::Instant::now() + WATCH_WAIT;
        let mut fired = Vec::new();
        loop {
            fired.extend(scheduler.on_tick(false));
            if done(&*scheduler, &fired) {
                return fired;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "gave up waiting; fired {:?}",
                fired_ids(fired)
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Writes `tasks` as another process would, until a tick's reload has
    /// `probe` in the cache, which only the watch brings: the watch is up and
    /// has reported everything before. A write before the watch is up goes
    /// unseen (`ignoreInitial`), so it is repeated a bounded number of times.
    /// What fired meanwhile.
    fn write_until_the_watch_reloads(
        scheduler: &mut CronScheduler,
        session: &ProjectSession,
        tasks: serde_json::Value,
        probe: &str,
    ) -> Vec<CronTask> {
        let mut fired = Vec::new();
        for _ in 0..10 {
            session.write_tasks(tasks.clone());
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while std::time::Instant::now() < deadline {
                fired.extend(scheduler.on_tick(false));
                if scheduler.tasks.iter().any(|t| t.id == probe) {
                    return fired;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        panic!("the cron file's watch never reported a write");
    }

    fn cron_file_ids() -> Vec<String> {
        read_cron_tasks().into_iter().map(|t| t.id).collect()
    }

    /// Maps to: CC `cronScheduler.ts:441-453` — the watch on the cron file
    /// (`awaitWriteFinish` 300ms) reloads the cache on another process's
    /// write, and a task due in it fires on the next check.
    #[test]
    fn a_due_task_another_process_writes_fires_once_the_watch_reloads_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-watch-due");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&session.project);
        set_scheduled_tasks_enabled(true);
        let mut scheduler = CronScheduler::create(options(&Arc::default()));
        scheduler.start();
        assert!(scheduler.durable_lock.is_owned());
        let probe = distant_task("0000aaaa");
        let before = write_until_the_watch_reloads(
            &mut scheduler,
            &session,
            serde_json::json!([probe.clone()]),
            "0000aaaa",
        );
        assert!(before.is_empty());

        session.write_tasks(serde_json::json!([
            probe,
            overdue_recurring_task("d0e1f2a3")
        ]));
        let fired = tick_until(&mut scheduler, |_, fired| !fired.is_empty());
        assert_eq!(fired_ids(fired), ["d0e1f2a3"]);

        scheduler.stop();
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:447-453` — the watch's `unlink` empties
    /// the cache and the schedule: `getNextFireTime()` is null again.
    #[test]
    fn deleting_the_cron_file_empties_the_cache_and_the_schedule_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-watch-unlink");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&session.project);
        set_scheduled_tasks_enabled(true);
        let mut scheduler = CronScheduler::create(options(&Arc::default()));
        scheduler.start();
        write_until_the_watch_reloads(
            &mut scheduler,
            &session,
            serde_json::json!([distant_task("0000bbbb")]),
            "0000bbbb",
        );
        assert!(scheduler.get_next_fire_time().is_some());

        std::fs::remove_file(get_cron_file_path()).unwrap();
        let fired = tick_until(&mut scheduler, |scheduler, _| scheduler.tasks.is_empty());
        assert!(fired.is_empty());
        assert_eq!(scheduler.get_next_fire_time(), None);

        scheduler.stop();
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:330-343` — a one-shot file task fires
    /// once and is removed. CC's watch brings the reload of that write; here
    /// it is the reload right after the write, so the task leaves the cache
    /// even when the watch has failed, where a stale cache would fire it on
    /// every tick once its schedule went.
    #[test]
    fn a_one_shot_file_task_fires_once_even_without_the_watch_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-watch-once");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&session.project);
        set_scheduled_tasks_enabled(true);
        let mut scheduler = CronScheduler::create(options(&Arc::default()));
        scheduler.start();
        let probe = distant_task("0000cccc");
        write_until_the_watch_reloads(
            &mut scheduler,
            &session,
            serde_json::json!([probe.clone()]),
            "0000cccc",
        );

        session.write_tasks(serde_json::json!([
            probe.clone(),
            due_one_shot_task("0a1b2c3d", "once")
        ]));
        let fired = tick_until(&mut scheduler, |_, fired| !fired.is_empty());
        assert_eq!(fired_ids(fired), ["0a1b2c3d"]);
        assert_eq!(cron_file_ids(), ["0000cccc"]);
        // Every event up to a later write reported, the task never fired
        // again.
        let refired = write_until_the_watch_reloads(
            &mut scheduler,
            &session,
            serde_json::json!([probe.clone(), distant_task("0000cccd")]),
            "0000cccd",
        );
        assert!(refired.is_empty(), "fired again: {:?}", fired_ids(refired));

        // The watch fails after its last reload brought a due one-shot task.
        scheduler.watcher = None;
        scheduler.file_events = None;
        session.write_tasks(serde_json::json!([
            probe,
            due_one_shot_task("0a1b2c3e", "again")
        ]));
        scheduler.load(false);
        let mut fired = Vec::new();
        for _ in 0..5 {
            fired.extend(scheduler.on_tick(false));
        }
        assert_eq!(fired_ids(fired), ["0a1b2c3e"]);
        assert_eq!(cron_file_ids(), ["0000cccc"]);

        scheduler.stop();
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:179-228` and `:417-435` — a session that
    /// starts while another owns the lock still runs the initial load: the
    /// missed one-shot task is surfaced once and deleted. Once this session
    /// takes the lock over, it never fires that task.
    #[test]
    fn a_task_missed_before_the_lock_is_taken_over_never_fires_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-missed-takeover");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&session.project);
        session.write_lock("other-session", std::process::id());
        session.write_tasks(serde_json::json!([due_one_shot_task(
            "0badc0de",
            "run the missed job"
        )]));
        let notified = Arc::new(Mutex::new(Vec::new()));

        let mut scheduler = CronScheduler::create(options(&notified));
        scheduler.start();
        assert!(!scheduler.durable_lock.is_owned());
        {
            let notified = notified.lock().unwrap();
            assert_eq!(notified.len(), 1);
            assert!(notified[0].contains("run the missed job"), "{notified:?}");
        }
        assert!(cron_file_ids().is_empty(), "the missed task is deleted");

        session.write_lock("other-session", 0);
        let mut fired = Vec::new();
        for _ in 0..8 {
            fired.extend(scheduler.on_tick(false));
        }
        assert!(scheduler.durable_lock.is_owned());
        assert!(fired.is_empty(), "fired: {:?}", fired_ids(fired));
        assert_eq!(notified.lock().unwrap().len(), 1, "surfaced once");

        scheduler.stop();
        reset_cron_tasks_for_test();
    }

    /// Maps to: CC `cronScheduler.ts:248-251`, `:336-343` — a one-shot id
    /// that appears twice in the file fires once in a check: the first copy
    /// puts it in flight, which the second finds.
    #[test]
    fn a_one_shot_id_twice_in_the_file_fires_once_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        reset_cron_tasks_for_test();
        let session = ProjectSession::start("cometix-cron-duplicate-id");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = PinnedProjectDir::at(&session.project);
        set_scheduled_tasks_enabled(true);
        let mut scheduler = CronScheduler::create(options(&Arc::default()));
        scheduler.start();
        assert!(scheduler.durable_lock.is_owned());
        let due = due_one_shot_task("0ddba11a", "twice in the file");
        session.write_tasks(serde_json::json!([due.clone(), due]));
        scheduler.load(false);
        assert_eq!(scheduler.tasks.len(), 2);

        assert_eq!(fired_ids(scheduler.on_tick(false)), ["0ddba11a"]);
        assert!(scheduler.on_tick(false).is_empty());
        assert!(cron_file_ids().is_empty());

        scheduler.stop();
        reset_cron_tasks_for_test();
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
}
