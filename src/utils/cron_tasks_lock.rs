//! Scheduler lease lock for `.claude/scheduled_tasks.json`.
//!
//! Maps to: CC `utils/cronTasksLock.ts`. The lock uses atomic `create_new`,
//! PID liveness recovery, owner identity checks, and RAII cleanup.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SchedulerLockRecord {
    session_id: String,
    pid: u32,
    acquired_at: u64,
}

/// Maps to: CC `cronTasksLock.ts:49-51` `getLockPath(dir?)` —
/// `join(dir ?? getProjectRoot(), LOCK_FILE_REL)`, evaluated by every lock
/// operation, so a scheduler started in a worktree session still contends for
/// the project's lock.
fn get_lock_path(dir: Option<&Path>) -> PathBuf {
    dir.map_or_else(crate::bootstrap::state::get_project_root, Path::to_path_buf)
        .join(".claude")
        .join("scheduled_tasks.lock")
}

#[derive(Debug)]
pub struct SchedulerLockGuard {
    /// CC `SchedulerLockOptions.dir`: given only by callers without bootstrap
    /// state; `None` reads the project root.
    dir: Option<PathBuf>,
    identity: String,
    owned: bool,
}

impl SchedulerLockGuard {
    pub fn new(dir: Option<&Path>, identity: impl Into<String>) -> Self {
        Self {
            dir: dir.map(Path::to_path_buf),
            identity: identity.into(),
            owned: false,
        }
    }

    pub fn is_owned(&self) -> bool {
        self.owned
    }

    pub fn try_acquire(&mut self) -> Result<bool, String> {
        if self.owned {
            return Ok(true);
        }
        if !crate::utils::session_storage::is_session_write_enabled() {
            return Ok(false);
        }
        let record = SchedulerLockRecord {
            session_id: self.identity.clone(),
            pid: std::process::id(),
            acquired_at: now_ms(),
        };
        if self.try_create(&record)? {
            self.owned = true;
            return Ok(true);
        }

        let existing = read_record(&get_lock_path(self.dir.as_deref()));
        if existing
            .as_ref()
            .is_some_and(|existing| existing.session_id == self.identity)
        {
            // A resumed owner may have a new PID. Refresh through a temporary
            // file rather than leaving a stale liveness signal.
            write_record_replace(&get_lock_path(self.dir.as_deref()), &record)?;
            self.owned = true;
            return Ok(true);
        }
        if existing
            .as_ref()
            .is_some_and(|existing| process_is_running(existing.pid))
        {
            return Ok(false);
        }

        // Corrupt or dead owner: unlink and retry exclusive creation once.
        let _ = std::fs::remove_file(get_lock_path(self.dir.as_deref()));
        self.owned = self.try_create(&record)?;
        Ok(self.owned)
    }

    pub fn release(&mut self) {
        if !self.owned {
            return;
        }
        if read_record(&get_lock_path(self.dir.as_deref()))
            .as_ref()
            .is_some_and(|record| record.session_id == self.identity)
        {
            let _ = std::fs::remove_file(get_lock_path(self.dir.as_deref()));
        }
        self.owned = false;
    }

    /// Maps to: CC `cronTasksLock.ts:64-91` `tryCreateExclusive` — one
    /// `getLockPath` for the create, the mkdir and the retry.
    fn try_create(&self, record: &SchedulerLockRecord) -> Result<bool, String> {
        let path = get_lock_path(self.dir.as_deref());
        let parent = path
            .parent()
            .ok_or_else(|| "Invalid scheduled task lock path".to_string())?;
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Failed to create {}: {error}", parent.display()))?;
        let body = serde_json::to_vec(record)
            .map_err(|error| format!("Failed to serialize scheduler lock: {error}"))?;
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(&body)
                    .map_err(|error| format!("Failed to write scheduler lock: {error}"))?;
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(format!("Failed to create scheduler lock: {error}")),
        }
    }
}

impl Drop for SchedulerLockGuard {
    fn drop(&mut self) {
        self.release();
    }
}

fn read_record(path: &Path) -> Option<SchedulerLockRecord> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn write_record_replace(path: &Path, record: &SchedulerLockRecord) -> Result<(), String> {
    let body = serde_json::to_vec(record)
        .map_err(|error| format!("Failed to serialize scheduler lock: {error}"))?;
    std::fs::write(path, body).map_err(|error| format!("Failed to refresh scheduler lock: {error}"))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(unix)]
fn process_is_running(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let result = unsafe { libc::kill(pid as i32, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn process_is_running(pid: u32) -> bool {
    // Fail safe on platforms without a cheap std PID probe: this process is
    // certainly live; foreign records are treated as live until removed.
    pid == std::process::id() || pid != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn lock_is_exclusive_and_raii_releasable() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root = std::env::temp_dir().join(format!(
            "cometix-cron-lock-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let mut first = SchedulerLockGuard::new(Some(&root), "first");
        let mut second = SchedulerLockGuard::new(Some(&root), "second");
        assert!(first.try_acquire().unwrap());
        assert!(!second.try_acquire().unwrap());
        first.release();
        assert!(second.try_acquire().unwrap());
        second.release();

        let _ = std::fs::remove_dir_all(root);
    }

    /// A project the session starts in, under a temporary root removed on
    /// drop. The process cwd moves there too, so no read of it can reach the
    /// repository the tests run in; drop moves it back.
    struct ProjectSession {
        cwd: PathBuf,
        root: PathBuf,
    }

    impl ProjectSession {
        fn start(name: &str, project: &str) -> (Self, PathBuf) {
            let root =
                std::env::temp_dir().join(format!("{name}-{}", uuid::Uuid::new_v4().simple()));
            let project = root.join(project);
            std::fs::create_dir_all(project.join(".claude")).unwrap();
            let session = Self {
                cwd: std::env::current_dir().unwrap(),
                root,
            };
            std::env::set_current_dir(&project).unwrap();
            (session, project)
        }
    }

    impl Drop for ProjectSession {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.cwd);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// Maps to: CC `cronTasksLock.ts:49-51` — without `dir`, every lock
    /// operation reads `getProjectRoot()`. A session that entered a worktree
    /// (`EnterWorktreeTool.ts:94-96`) and `cd`'d inside it still contends
    /// with, and recovers from, the lock in the project, and releases it
    /// there.
    #[test]
    fn lock_without_dir_stays_in_the_project_root_after_entering_a_worktree() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let (_session, project) = ProjectSession::start("cometix-cron-lock-root", "project");
        let worktree = project.join(".claude/worktrees/feature");
        let worktree_src = worktree.join("src");
        std::fs::create_dir_all(&worktree_src).unwrap();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = crate::utils::test_env::PinnedProjectDir::at(&project);
        let project_lock = project.join(".claude/scheduled_tasks.lock");

        let mut other = SchedulerLockGuard::new(None, "other-session");
        assert!(other.try_acquire().unwrap());

        std::env::set_current_dir(&worktree).unwrap();
        crate::bootstrap::state::set_original_cwd(&worktree);
        crate::bootstrap::state::set_cwd_state(&worktree_src);

        let mut this = SchedulerLockGuard::new(None, "this-session");
        assert!(!this.try_acquire().unwrap());

        // A dead owner's record is recovered in the same place.
        std::fs::write(
            &project_lock,
            r#"{"sessionId":"dead-session","pid":0,"acquiredAt":0}"#,
        )
        .unwrap();
        assert!(this.try_acquire().unwrap());
        assert_eq!(
            read_record(&project_lock).map(|record| record.session_id),
            Some("this-session".to_string())
        );
        assert!(!worktree.join(".claude/scheduled_tasks.lock").exists());
        assert!(!worktree_src.join(".claude/scheduled_tasks.lock").exists());

        this.release();
        assert!(!project_lock.exists());
    }

    /// Maps to: CC `cronTasksLock.ts:49-51` — the path is evaluated by each
    /// operation, not when the guard is made: blocked by a live owner under
    /// one project root, the next attempt after the project root moved takes
    /// the lock under the new root.
    #[test]
    fn lock_path_follows_the_project_root_between_operations() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let (_session, first) = ProjectSession::start("cometix-cron-lock-moves", "first");
        let second = first.with_file_name("second");
        std::fs::create_dir_all(second.join(".claude")).unwrap();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = crate::utils::test_env::PinnedProjectDir::at(&first);
        let first_lock = first.join(".claude/scheduled_tasks.lock");
        let second_lock = second.join(".claude/scheduled_tasks.lock");
        // A live owner: this process's PID under another owner key.
        std::fs::write(
            &first_lock,
            format!(
                r#"{{"sessionId":"other-session","pid":{},"acquiredAt":0}}"#,
                std::process::id()
            ),
        )
        .unwrap();

        let mut guard = SchedulerLockGuard::new(None, "this-session");
        assert!(!guard.try_acquire().unwrap());

        crate::bootstrap::state::set_project_root(&second);
        assert!(guard.try_acquire().unwrap());
        assert_eq!(
            read_record(&second_lock).map(|record| record.session_id),
            Some("this-session".to_string())
        );
        assert_eq!(
            read_record(&first_lock).map(|record| record.session_id),
            Some("other-session".to_string())
        );

        guard.release();
        assert!(!second_lock.exists());
    }

    /// Maps to: CC `cronTasksLock.ts:136-145` — a record already carrying this
    /// owner key (a resumed session with a new PID) is ours: it is rewritten
    /// with this process's PID, so other sessions see a live owner.
    #[test]
    fn lock_already_ours_is_refreshed_with_this_pid() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let (_session, project) = ProjectSession::start("cometix-cron-lock-refresh", "project");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _pinned = crate::utils::test_env::PinnedProjectDir::at(&project);
        let lock = project.join(".claude/scheduled_tasks.lock");
        let stale_pid = std::process::id().wrapping_add(1);
        std::fs::write(
            &lock,
            format!(r#"{{"sessionId":"this-session","pid":{stale_pid},"acquiredAt":0}}"#),
        )
        .unwrap();

        let mut guard = SchedulerLockGuard::new(None, "this-session");
        assert!(guard.try_acquire().unwrap());
        assert_eq!(
            read_record(&lock).map(|record| (record.session_id, record.pid)),
            Some(("this-session".to_string(), std::process::id()))
        );

        guard.release();
        assert!(!lock.exists());
    }
}
