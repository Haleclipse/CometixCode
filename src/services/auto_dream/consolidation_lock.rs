//! Maps to: CC `services/autoDream/consolidationLock.ts`: the lock file whose
//! mtime IS lastConsolidatedAt. Body is the holder's PID.
//!
//! Lives inside the memory dir (getAutoMemPath) so it keys on git-root
//! like memory does, and so it's writable even when the memory path comes
//! from an env/settings override whose parent may not be.
//!
//! `recordConsolidation` (`:130-140`), the stamp a manual `/dream` writes, is
//! not ported: no caller of it is in the 2.1.88 source.

use std::path::PathBuf;

use crate::utils::debug::log_for_debugging;
use crate::utils::fs_operations::native_fs_error;

/// Maps to: CC `consolidationLock.ts:16`.
const LOCK_FILE: &str = ".consolidate-lock";

/// Maps to: CC `consolidationLock.ts:19` — stale past this even if the PID
/// is live (PID reuse guard).
const HOLDER_STALE_MS: f64 = 60.0 * 60.0 * 1000.0;

/// Maps to: CC `consolidationLock.ts:21-23` `lockPath`.
fn lock_path() -> PathBuf {
    crate::memdir::paths::get_auto_mem_path().join(LOCK_FILE)
}

/// Node's `Stats#mtimeMs`: epoch milliseconds with their fraction.
fn mtime_ms(metadata: std::fs::Metadata) -> f64 {
    crate::utils::fs_operations::FsStats::from(metadata).mtime_ms
}

/// `Date.now()`.
fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |since| since.as_millis() as f64)
}

/// JS `Math.round`: the nearest integer, halves toward +∞.
fn math_round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// `parseInt(raw.trim(), 10)`, `None` for NaN.
fn parse_pid(raw: &str) -> Option<f64> {
    use crate::utils::string_utils::JsTrim as _;
    let parsed = crate::utils::string_utils::js_parse_int(raw.js_trim(), Some(10));
    parsed.is_finite().then_some(parsed)
}

/// Maps to: CC `consolidationLock.ts:29-36` `readLastConsolidatedAt`: mtime
/// of the lock file = lastConsolidatedAt. 0 if absent.
/// Per-turn cost: one stat.
pub async fn read_last_consolidated_at() -> f64 {
    match tokio::fs::metadata(lock_path()).await {
        Ok(metadata) => mtime_ms(metadata),
        Err(_) => 0.0,
    }
}

/// Maps to: CC `consolidationLock.ts:46-84` `tryAcquireConsolidationLock`.
/// Acquire: write PID → mtime = now. Returns the pre-acquire mtime
/// (for rollback), or `None` if blocked / lost a race.
///
///   Success → do nothing. mtime stays at now.
///   Failure → rollbackConsolidationLock(priorMtime) rewinds mtime.
///   Crash   → mtime stuck, dead PID → next process reclaims.
///
/// `Err` is the rejection: the memory directory or the lock file could not
/// be written.
pub async fn try_acquire_consolidation_lock() -> std::io::Result<Option<f64>> {
    let path = lock_path();

    let mut prior_mtime_ms = None;
    let mut holder_pid = None;
    // `Promise.all([stat(path), readFile(path, 'utf8')])`: both, or neither.
    if let (Ok(metadata), Ok(raw)) = (
        tokio::fs::metadata(&path).await,
        tokio::fs::read(&path).await,
    ) {
        prior_mtime_ms = Some(mtime_ms(metadata));
        holder_pid = parse_pid(&String::from_utf8_lossy(&raw));
    }
    // ENOENT — no prior lock.

    if let Some(mtime) = prior_mtime_ms {
        if now_ms() - mtime < HOLDER_STALE_MS {
            if let Some(pid) = holder_pid {
                if crate::utils::generic_process_utils::is_process_running(pid) {
                    let seconds_ago = math_round((now_ms() - mtime) / 1000.0);
                    log_for_debugging(&format!(
                        "[autoDream] lock held by live PID {} (mtime {}s ago)",
                        crate::utils::zod::javascript_number_to_string(pid),
                        crate::utils::zod::javascript_number_to_string(seconds_ago)
                    ));
                    return Ok(None);
                }
            }
            // Dead PID or unparseable body — reclaim.
        }
    }

    // Memory dir may not exist yet.
    let memory_dir = crate::memdir::paths::get_auto_mem_path();
    tokio::fs::create_dir_all(&memory_dir)
        .await
        .map_err(|error| {
            // `mkdir(getAutoMemPath(), ...)`: the path with its trailing
            // separator, as the message names it.
            let named = PathBuf::from(crate::memdir::memdir::display_memory_dir(&memory_dir));
            native_fs_error(error, "mkdir", &named, None)
        })?;
    let pid = std::process::id();
    tokio::fs::write(&path, pid.to_string())
        .await
        .map_err(|error| native_fs_error(error, "open", &path, None))?;

    // Two reclaimers both write → last wins the PID. Loser bails on re-read.
    let Ok(verify) = tokio::fs::read(&path).await else {
        return Ok(None);
    };
    if parse_pid(&String::from_utf8_lossy(&verify)) != Some(f64::from(pid)) {
        return Ok(None);
    }

    Ok(Some(prior_mtime_ms.unwrap_or(0.0)))
}

/// Maps to: CC `consolidationLock.ts:91-108` `rollbackConsolidationLock`:
/// rewind mtime to pre-acquire after a failed fork. Clears the PID body —
/// otherwise our still-running process would look like it's holding.
/// priorMtime 0 → unlink (restore no-file).
pub async fn rollback_consolidation_lock(prior_mtime: f64) {
    let path = lock_path();
    let rolled_back: std::io::Result<()> = async {
        if prior_mtime == 0.0 {
            return tokio::fs::remove_file(&path)
                .await
                .map_err(|error| native_fs_error(error, "unlink", &path, None));
        }
        tokio::fs::write(&path, "")
            .await
            .map_err(|error| native_fs_error(error, "open", &path, None))?;
        // `utimes(path, t, t)` with `t = priorMtime / 1000` (utimes wants
        // seconds), by path as libuv does it; `set_mtime` takes the
        // milliseconds, whole.
        let utimes_path = path.clone();
        let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
        tokio::task::spawn_blocking(move || {
            async_context.sync_scope(|| {
                crate::utils::lockfile::set_mtime(&utimes_path, prior_mtime)
                    .map_err(|error| native_fs_error(error, "utime", &utimes_path, None))
            })
        })
        .await
        .map_err(std::io::Error::other)?
    }
    .await;
    if let Err(error) = rolled_back {
        log_for_debugging(&format!(
            "[autoDream] rollback failed: {error} — next trigger delayed to minHours"
        ));
    }
}

/// Maps to: CC `consolidationLock.ts:118-124` `listSessionsTouchedSince`:
/// session IDs with mtime after `since_ms`. listCandidates handles UUID
/// validation (excludes agent-*.jsonl) and parallel stat.
///
/// Uses mtime (sessions TOUCHED since), not birthtime (0 on ext4).
/// Caller excludes the current session. Scans per-cwd transcripts — it's
/// a skip-gate, so undercounting worktree sessions is safe.
pub async fn list_sessions_touched_since(since_ms: f64) -> Vec<String> {
    let dir = crate::utils::session_storage::get_project_dir(
        &crate::bootstrap::state::get_original_cwd().to_string_lossy(),
    );
    crate::utils::list_sessions_impl::list_candidates(&dir, true, None)
        .await
        .into_iter()
        .filter(|candidate| candidate.mtime > since_ms)
        .map(|candidate| candidate.session_id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    /// Official CC on the same memory directory reads this file too: the body
    /// is the holder's PID, the mtime the last consolidation, and both sides
    /// apply the same hold, reclaim and rollback rules
    /// (`consolidationLock.ts:29-108`).
    #[tokio::test]
    async fn lock_body_and_mtime_follow_the_shared_protocol() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-consolidation-lock-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _override = EnvVarGuard::set("CLAUDE_COWORK_MEMORY_PATH_OVERRIDE", &root);
        let path = root.join(LOCK_FILE);

        // No lock: never consolidated; acquiring writes our PID, prior 0.
        assert_eq!(read_last_consolidated_at().await, 0.0);
        assert_eq!(try_acquire_consolidation_lock().await.unwrap(), Some(0.0));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            std::process::id().to_string()
        );
        assert!(now_ms() - read_last_consolidated_at().await < 60_000.0);

        // A live holder inside the hour blocks.
        assert_eq!(try_acquire_consolidation_lock().await.unwrap(), None);

        // Rolling back to 0 restores "no file".
        rollback_consolidation_lock(0.0).await;
        assert!(!path.exists());

        // A live PID past the hour is reclaimed (PID reuse guard), and the
        // pre-acquire mtime comes back for the rollback.
        std::fs::write(&path, format!("{}\n", std::process::id())).unwrap();
        let old = (now_ms() - 2.0 * HOLDER_STALE_MS).floor();
        crate::utils::lockfile::set_mtime(&path, old).unwrap();
        let prior = try_acquire_consolidation_lock().await.unwrap().unwrap();
        assert_eq!(prior, old);

        // Any other rollback empties the body and rewinds the mtime.
        rollback_consolidation_lock(prior).await;
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        assert_eq!(read_last_consolidated_at().await, old);

        // An empty or foreign body is no holder, even inside the hour.
        crate::utils::lockfile::set_mtime(&path, (now_ms() - 1000.0).floor()).unwrap();
        assert!(try_acquire_consolidation_lock().await.unwrap().is_some());
        std::fs::write(&path, "not a pid").unwrap();
        assert!(try_acquire_consolidation_lock().await.unwrap().is_some());

        let _ = std::fs::remove_dir_all(&root);
    }
}
