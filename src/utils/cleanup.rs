//! Maps to: CC `utils/cleanup.ts`: the age-based cleanup of the config
//! directory, which CC shares with this port.
//!
//! The cutoff is `cleanupPeriodDays` (30 by default); 0 removes every
//! transcript. Everything here deletes files, so it is reached only through
//! [`cleanup_old_message_files_in_background`], which honors the write gate.
//!
//! @cometix offset: `cleanupOldVersionsThrottled` and the recurring npm cache
//! cleanup are not ported. The versions a native installer keeps are CC's own
//! installation, not this build's.

use crate::utils::cache_paths::CACHE_PATHS;
use crate::utils::debug::log_for_debugging;
use crate::utils::fs_operations::{RmOptions, get_fs_implementation};
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DEFAULT_CLEANUP_PERIOD_DAYS: u32 = 30;

/// Maps to: CC `getCutoffDate()`.
fn get_cutoff_date() -> SystemTime {
    let days = crate::utils::settings::get_initial_settings()
        .cleanup_period_days
        .unwrap_or(DEFAULT_CLEANUP_PERIOD_DAYS);
    SystemTime::now()
        .checked_sub(Duration::from_secs(u64::from(days) * 86_400))
        .unwrap_or(UNIX_EPOCH)
}

/// Maps to: CC `CleanupResult`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CleanupResult {
    pub messages: usize,
    pub errors: usize,
}

/// Maps to: CC `addCleanupResults(a, b)`.
pub fn add_cleanup_results(a: CleanupResult, b: CleanupResult) -> CleanupResult {
    CleanupResult {
        messages: a.messages + b.messages,
        errors: a.errors + b.errors,
    }
}

/// Maps to: CC `convertFileNameToDate(filename)`. `None` is CC's invalid
/// `Date`, which is older than nothing, so such a file stays.
pub fn convert_file_name_to_date(filename: &str) -> Option<SystemTime> {
    static STAMP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"T([0-9]{2})-([0-9]{2})-([0-9]{2})-([0-9]{3})Z").expect("stamp pattern")
    });
    let stem = filename.split('.').next().unwrap_or_default();
    let iso = STAMP.replace(stem, "T${1}:${2}:${3}.${4}Z");
    if let Ok(time) = chrono::DateTime::parse_from_rfc3339(&iso) {
        return Some(SystemTime::from(time));
    }
    // A bare date is midnight UTC.
    let date = chrono::NaiveDate::parse_from_str(&iso, "%Y-%m-%d").ok()?;
    Some(SystemTime::from(date.and_hms_opt(0, 0, 0)?.and_utc()))
}

fn log_error(error: &std::io::Error) {
    crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
}

fn cleanup_old_files_in_directory(
    dir_path: &Path,
    cutoff_date: SystemTime,
    is_message_path: bool,
) -> CleanupResult {
    let mut result = CleanupResult::default();
    let fs = get_fs_implementation();
    let files = match fs.readdir_sync(dir_path) {
        Ok(files) => files,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                log_error(&error);
            }
            return result;
        }
    };
    for file in files {
        // The name spells the time with `-` for `:` and `.`.
        let old = convert_file_name_to_date(&file.name.to_string_lossy())
            .is_some_and(|timestamp| timestamp < cutoff_date);
        if !old {
            continue;
        }
        match fs.unlink_sync(&dir_path.join(&file.name)) {
            Ok(()) if is_message_path => result.messages += 1,
            Ok(()) => result.errors += 1,
            Err(error) => log_error(&error),
        }
    }
    result
}

/// Maps to: CC `cleanupOldMessageFiles()`: the error logs and MCP logs.
pub fn cleanup_old_message_files() -> CleanupResult {
    let fs = get_fs_implementation();
    let cutoff_date = get_cutoff_date();
    let (Ok(error_path), Ok(base_cache_path)) = (CACHE_PATHS.errors(), CACHE_PATHS.base_logs())
    else {
        return CleanupResult::default();
    };
    let mut result = cleanup_old_files_in_directory(&error_path, cutoff_date, false);
    let Ok(dirents) = fs.readdir_sync(&base_cache_path) else {
        return result;
    };
    for dirent in dirents {
        if !dirent.kind.is_dir() || !dirent.name.to_string_lossy().starts_with("mcp-logs-") {
            continue;
        }
        let mcp_log_dir = base_cache_path.join(&dirent.name);
        result = add_cleanup_results(
            result,
            cleanup_old_files_in_directory(&mcp_log_dir, cutoff_date, true),
        );
        try_rmdir(&mcp_log_dir);
    }
    result
}

/// `stat.mtime < cutoffDate`, then unlink.
fn unlink_if_old(file_path: &Path, cutoff_date: SystemTime) -> std::io::Result<bool> {
    let fs = get_fs_implementation();
    if fs.stat_sync(file_path)?.mtime()? < cutoff_date {
        fs.unlink_sync(file_path)?;
        return Ok(true);
    }
    Ok(false)
}

fn count(result: &mut CleanupResult, unlinked: std::io::Result<bool>) {
    match unlinked {
        Ok(true) => result.messages += 1,
        Ok(false) => {}
        Err(_) => result.errors += 1,
    }
}

/// Removes the directory when it is empty.
fn try_rmdir(dir_path: &Path) {
    let _ = get_fs_implementation().rmdir_sync(dir_path);
}

/// Maps to: CC `cleanupOldSessionFiles()`: transcripts, casts and persisted
/// tool results under each project.
pub fn cleanup_old_session_files() -> CleanupResult {
    let cutoff_date = get_cutoff_date();
    let mut result = CleanupResult::default();
    let projects_dir = crate::utils::session_storage::get_projects_dir();
    let fs = get_fs_implementation();
    let Ok(project_dirents) = fs.readdir_sync(&projects_dir) else {
        return result;
    };
    for project_dirent in project_dirents {
        if !project_dirent.kind.is_dir() {
            continue;
        }
        let project_dir = projects_dir.join(&project_dirent.name);
        let Ok(entries) = fs.readdir_sync(&project_dir) else {
            result.errors += 1;
            continue;
        };
        for entry in entries {
            if entry.kind.is_file() {
                let name = entry.name.to_string_lossy();
                if !name.ends_with(".jsonl") && !name.ends_with(".cast") {
                    continue;
                }
                count(
                    &mut result,
                    unlink_if_old(&project_dir.join(&entry.name), cutoff_date),
                );
            } else if entry.kind.is_dir() {
                cleanup_session_dir(&project_dir.join(&entry.name), cutoff_date, &mut result);
            }
        }
        try_rmdir(&project_dir);
    }
    result
}

/// A session's `tool-results`, and the session directory once it is empty.
fn cleanup_session_dir(session_dir: &Path, cutoff_date: SystemTime, result: &mut CleanupResult) {
    let fs = get_fs_implementation();
    let tool_results_dir = session_dir.join(crate::utils::tool_result_storage::TOOL_RESULTS_SUBDIR);
    let Ok(tool_dirs) = fs.readdir_sync(&tool_results_dir) else {
        try_rmdir(session_dir);
        return;
    };
    for tool_entry in tool_dirs {
        let path = tool_results_dir.join(&tool_entry.name);
        if tool_entry.kind.is_file() {
            count(result, unlink_if_old(&path, cutoff_date));
        } else if tool_entry.kind.is_dir() {
            let Ok(tool_files) = fs.readdir_sync(&path) else {
                continue;
            };
            for file in tool_files.iter().filter(|file| file.kind.is_file()) {
                count(result, unlink_if_old(&path.join(&file.name), cutoff_date));
            }
            try_rmdir(&path);
        }
    }
    try_rmdir(&tool_results_dir);
    try_rmdir(session_dir);
}

fn cleanup_single_directory(
    dir_path: &Path,
    extension: &str,
    remove_empty_dir: bool,
) -> CleanupResult {
    let cutoff_date = get_cutoff_date();
    let mut result = CleanupResult::default();
    let Ok(dirents) = get_fs_implementation().readdir_sync(dir_path) else {
        return result;
    };
    for dirent in dirents {
        if !dirent.kind.is_file() || !dirent.name.to_string_lossy().ends_with(extension) {
            continue;
        }
        count(
            &mut result,
            unlink_if_old(&dir_path.join(&dirent.name), cutoff_date),
        );
    }
    if remove_empty_dir {
        try_rmdir(dir_path);
    }
    result
}

/// Maps to: CC `cleanupOldPlanFiles()`.
pub fn cleanup_old_plan_files() -> CleanupResult {
    let plans_dir = crate::utils::env_utils::get_claude_config_home_dir().join("plans");
    cleanup_single_directory(&plans_dir, ".md", true)
}

/// The directories under `base` whose own modification time is past the
/// cutoff go, with what is in them; then `base` when it is empty.
fn cleanup_old_subdirectories(base: &Path) -> CleanupResult {
    let cutoff_date = get_cutoff_date();
    let mut result = CleanupResult::default();
    let fs = get_fs_implementation();
    let Ok(dirents) = fs.readdir_sync(base) else {
        return result;
    };
    for dirent in dirents.iter().filter(|dirent| dirent.kind.is_dir()) {
        let dir = base.join(&dirent.name);
        let removed = fs.stat_sync(&dir).and_then(|stats| {
            if stats.mtime()? >= cutoff_date {
                return Ok(false);
            }
            fs.rm_sync(
                &dir,
                RmOptions {
                    recursive: true,
                    force: true,
                },
            )?;
            Ok(true)
        });
        count(&mut result, removed);
    }
    try_rmdir(base);
    result
}

/// Maps to: CC `cleanupOldFileHistoryBackups()`.
pub fn cleanup_old_file_history_backups() -> CleanupResult {
    cleanup_old_subdirectories(
        &crate::utils::env_utils::get_claude_config_home_dir().join("file-history"),
    )
}

/// Maps to: CC `cleanupOldSessionEnvDirs()`.
pub fn cleanup_old_session_env_dirs() -> CleanupResult {
    cleanup_old_subdirectories(
        &crate::utils::env_utils::get_claude_config_home_dir().join("session-env"),
    )
}

/// Maps to: CC `cleanupOldDebugLogs()`. The `latest` link is not a file, and
/// the directory stays for the logs to come.
pub fn cleanup_old_debug_logs() -> CleanupResult {
    let debug_dir = crate::utils::env_utils::get_claude_config_home_dir().join("debug");
    cleanup_single_directory(&debug_dir, ".txt", false)
}

/// Remote managed settings and MDM are CC's policy sources that this port does
/// not read. Whether one of them may carry a retention period.
fn an_unread_policy_may_set_the_period() -> bool {
    // `remoteManagedSettings/syncCacheState.ts`: the cache in the config
    // directory.
    let remote = crate::utils::env_utils::get_claude_config_home_dir().join("remote-settings.json");
    if crate::utils::file_read::read_file_sync(&remote)
        .is_ok_and(|content| content.contains("cleanupPeriodDays"))
    {
        return true;
    }
    // `mdm/constants.ts#getMacOSPlistPaths`. A plist is not read here, so a
    // managed one is enough.
    if !cfg!(target_os = "macos") {
        return false;
    }
    const DOMAIN_PLIST: &str = "com.anthropic.claudecode.plist";
    let managed = Path::new("/Library/Managed Preferences");
    let per_user = crate::utils::process_env::var("USER")
        .filter(|user| !user.is_empty())
        .map(|user| managed.join(user).join(DOMAIN_PLIST));
    managed.join(DOMAIN_PLIST).exists() || per_user.is_some_and(|path| path.exists())
}

/// Maps to: CC `cleanupOldMessageFilesInBackground()`.
pub fn cleanup_old_message_files_in_background() {
    // Cometix write gate: the directories are CC's too.
    if !crate::utils::env_utils::is_cometix_write_enabled() {
        return;
    }
    // With a settings error and an explicit `cleanupPeriodDays`, the default
    // of 30 days could delete what the user meant to keep.
    let errors = crate::utils::settings::all_errors::get_settings_with_all_errors().errors;
    if !errors.is_empty() && crate::utils::settings::raw_settings_contains_key("cleanupPeriodDays")
    {
        log_for_debugging(
            "Skipping cleanup: settings have validation errors but cleanupPeriodDays was explicitly set. Fix settings errors to enable cleanup.",
        );
        return;
    }

    // @cometix offset: what this port cannot read may ask to keep more than
    // the merged settings say; CC reads it, so here nothing is deleted.
    if crate::utils::settings::a_settings_file_did_not_load()
        || an_unread_policy_may_set_the_period()
    {
        log_for_debugging("Skipping cleanup: part of the settings was not read.");
        return;
    }

    cleanup_old_message_files();
    cleanup_old_session_files();
    cleanup_old_plan_files();
    cleanup_old_file_history_backups();
    cleanup_old_session_env_dirs();
    cleanup_old_debug_logs();
    crate::utils::image_store::cleanup_old_image_caches();
    crate::utils::paste_store::cleanup_old_pastes(get_cutoff_date());
    let removed_worktrees =
        crate::utils::worktree::cleanup_stale_agent_worktrees(get_cutoff_date());
    if removed_worktrees > 0 {
        crate::services::analytics::log_event(
            "tengu_worktree_cleanup",
            serde_json::json!({ "removed": removed_worktrees }),
        );
    }
}
