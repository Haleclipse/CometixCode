//! Maps to: CC `utils/logoV2Utils.ts`.
//!
//! This module contains LogoV2 runtime-data helpers, not UI rendering. Official
//! code preloads recent activity asynchronously into a module cache and render
//! code reads `getRecentActivitySync()`. Cometix reads the same lite logs
//! synchronously when the logo data is built: no transcript writes, resume
//! mutation, title generation, or session-file cleanup occurs.

use crate::types::logs::LogOption;
use crate::utils::process_env::JsTruthy;
use crate::utils::session_storage;
use std::sync::OnceLock;

/// CC `cachePromise` / `cachedActivity` (`logoV2Utils.ts:184-187`): filled
/// once, by the first `getRecentActivity` call.
static CACHED_ACTIVITY: OnceLock<Vec<LogOption>> = OnceLock::new();

/// Maps to: CC `utils/logoV2Utils.ts:189-219` `getRecentActivity`: the ten
/// newest lite logs of this project (`loadMessageLogs(10)`), filtered, the
/// first three kept, computed once per process.
pub fn get_recent_activity() -> Vec<LogOption> {
    CACHED_ACTIVITY
        .get_or_init(|| {
            recent_activity_from_logs(
                session_storage::load_message_logs(Some(10)),
                &crate::bootstrap::state::get_session_id(),
            )
        })
        .clone()
}

/// Maps to: CC `utils/logoV2Utils.ts:224-226` `getRecentActivitySync`: what
/// `getRecentActivity` cached, empty when setup did not preload it.
pub fn get_recent_activity_sync() -> Vec<LogOption> {
    CACHED_ACTIVITY.get().cloned().unwrap_or_default()
}

/// The filter and slice of `getRecentActivity` (`:197-211`).
fn recent_activity_from_logs(logs: Vec<LogOption>, current_session_id: &str) -> Vec<LogOption> {
    let is_prompt = |text: Option<&str>| text.truthy().is_some_and(|text| text != "No prompt");
    logs.into_iter()
        .filter(|log| {
            !log.is_sidechain
                && log.session_id.as_deref() != Some(current_session_id)
                && !log
                    .summary
                    .as_deref()
                    .is_some_and(|summary| summary.contains("I apologize"))
                && (is_prompt(log.summary.as_deref()) || is_prompt(Some(&log.first_prompt)))
        })
        .take(3)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn log(id: &str, first_prompt: &str, summary: Option<&str>, modified_secs: u64) -> LogOption {
        LogOption {
            session_id: Some(id.to_string()),
            first_prompt: first_prompt.to_string(),
            summary: summary.map(str::to_string),
            modified: UNIX_EPOCH + Duration::from_secs(modified_secs),
            ..LogOption::default()
        }
    }

    #[test]
    fn recent_activity_filters_like_official_logo_v2_preload() {
        let mut sidechain = log("side", "side prompt", None, 3500);
        sidechain.is_sidechain = true;
        let logs = vec![
            sidechain,
            log("current", "current prompt", None, 3500),
            log(
                "apology",
                "other",
                Some("I apologize for the confusion"),
                3500,
            ),
            log("empty", "No prompt", Some("No prompt"), 3500),
            log("blank", "", Some(""), 3500),
            log("summary", "first", Some("Fix parser"), 3540),
            log("first", "Initial request", Some("No prompt"), 3480),
            log("third", "Third prompt", None, 3420),
            log("fourth", "Fourth prompt", None, 3360),
        ];

        let activity = recent_activity_from_logs(logs, "current");

        assert_eq!(
            activity
                .iter()
                .map(|log| log.session_id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            vec!["summary", "first", "third"]
        );
    }

    /// CC `getRecentActivity` reads `loadMessageLogs(10)`: this project's ten
    /// newest files, limited before the sidechain filter, never another
    /// project's sessions; `getRecentActivitySync` is empty until it ran.
    #[test]
    fn recent_activity_reads_only_this_projects_ten_newest_files() {
        use crate::utils::test_env::{PinnedProjectDir, TEST_ENV_LOCK};
        use std::fs;
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!("cometix-recent-{}", uuid::Uuid::new_v4()));
        let cwd = root.join("this");
        fs::create_dir_all(&cwd).unwrap();
        let _projects = session_storage::set_test_projects_dir_override(root.join("projects"));
        let _project = PinnedProjectDir::at(&cwd);
        let write = |project: &str, index: u64, sidechain: bool, modified: u64| {
            let id = format!("00000000-0000-4000-8000-{index:012}");
            let path = session_storage::get_session_file_path(project, &id);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let line = serde_json::json!({
                "type": "user", "isSidechain": sidechain, "sessionId": id,
                "message": {"content": format!("prompt {index}")}
            });
            fs::write(&path, format!("{line}\n")).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(modified))
                .unwrap();
        };
        let this = cwd.to_string_lossy().into_owned();
        for index in 0..10 {
            write(&this, index, true, 2000 + index);
        }
        write(&this, 10, false, 1000);
        write(&root.join("other").to_string_lossy(), 11, false, 3000);

        let before = get_recent_activity_sync();
        let activity = get_recent_activity();
        let unlimited = session_storage::load_message_logs(None);
        fs::remove_dir_all(&root).ok();

        assert!(before.is_empty());
        assert!(activity.is_empty(), "{activity:?}");
        assert_eq!(get_recent_activity_sync(), activity);
        assert_eq!(
            unlimited
                .iter()
                .map(|log| log.session_id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            vec!["00000000-0000-4000-8000-000000000010"]
        );
    }
}
