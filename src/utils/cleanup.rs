//! Maps to: CC `utils/cleanup.ts`, its deletions only.
//!
//! @cometix offset: CC runs these by age in the background, removing whatever
//! is older than `cleanupPeriodDays`. This port never deletes by age. What is
//! here removes the data of one session, for a deletion the user asks for; no
//! command or screen calls it yet.
//!
//! Left alone, because nothing on disk ties it to one session: pasted text
//! (keyed by its hash, shared between sessions), plans (keyed by a slug that a
//! resumed session keeps), error and MCP logs (keyed by time) and agent
//! worktrees.

use crate::utils::fs_operations::{RmOptions, get_fs_implementation};
use std::path::Path;

/// Maps to: CC `CleanupResult`: entries removed, and removals that failed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CleanupResult {
    pub messages: usize,
    pub errors: usize,
}

/// Removes what one session left in the config directory: its transcript,
/// casts and session directory in whichever project holds them, its file
/// history, session environment, cached images and debug log.
///
/// Refuses an id that is not a UUID (it is a path component, and an empty one
/// would name a whole directory), the running session, and a closed write
/// gate: the directory is CC's too.
pub fn delete_session(session_id: &str) -> anyhow::Result<CleanupResult> {
    if !crate::utils::session_storage::validate_uuid(session_id) {
        anyhow::bail!("Not a session id: {session_id:?}");
    }
    // The file system may ignore case.
    if session_id.eq_ignore_ascii_case(&crate::bootstrap::state::get_session_id()) {
        anyhow::bail!("The running session cannot be deleted");
    }
    if !crate::utils::env_utils::is_cometix_write_enabled() {
        anyhow::bail!("Writes are disabled (COMETIX_WRITE_ENABLED)");
    }
    let mut result = CleanupResult::default();
    delete_project_session_files(session_id, &mut result);
    let home = crate::utils::env_utils::get_claude_config_home_dir();
    for dir in ["file-history", "session-env", "image-cache"] {
        remove(&home.join(dir).join(session_id), &mut result);
    }
    let debug_log = home.join("debug").join(format!("{session_id}.txt"));
    remove(&debug_log, &mut result);
    Ok(result)
}

/// `projects/<project>/`: `<id>.jsonl`, `<id>-<time>.cast` and `<id>/`, which
/// holds the tool results and subagent transcripts.
fn delete_project_session_files(session_id: &str, result: &mut CleanupResult) {
    let fs = get_fs_implementation();
    let projects = crate::utils::session_storage::get_projects_dir();
    let Ok(dirents) = fs.readdir_sync(&projects) else {
        return;
    };
    let transcript = format!("{session_id}.jsonl");
    let cast_prefix = format!("{session_id}-");
    // A link's dirent is not a directory, so no link is followed.
    for project in dirents.iter().filter(|dirent| dirent.kind.is_dir()) {
        let project_dir = projects.join(&project.name);
        let Ok(entries) = fs.readdir_sync(&project_dir) else {
            result.errors += 1;
            continue;
        };
        for entry in entries {
            let name = entry.name.to_string_lossy();
            if name == session_id
                || name == transcript.as_str()
                || (name.starts_with(&cast_prefix) && name.ends_with(".cast"))
            {
                remove(&project_dir.join(&entry.name), result);
            }
        }
    }
}

/// Removes a file, or a directory with what is in it. A link goes without its
/// target, and a path that is not there is not counted.
fn remove(path: &Path, result: &mut CleanupResult) {
    let options = RmOptions {
        recursive: true,
        force: false,
    };
    match get_fs_implementation().rm_sync(path, options) {
        Ok(()) => result.messages += 1,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            result.errors += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    fn write(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x").unwrap();
    }

    // The id is a path component, and the directory is CC's too.
    #[test]
    fn deleting_a_session_removes_only_its_own_data() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!("cometix-delete-{}", uuid::Uuid::new_v4()));
        let config = root.join("config");
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let gone = uuid::Uuid::new_v4().to_string();
        let kept = uuid::Uuid::new_v4().to_string();
        let files = |id: &str| {
            [
                format!("projects/p/{id}.jsonl"),
                format!("projects/p/{id}-1700000000000.cast"),
                format!("projects/p/{id}/tool-results/a.txt"),
                format!("projects/p/{id}/subagents/agent-x.jsonl"),
                format!("file-history/{id}/f"),
                format!("session-env/{id}/f"),
                format!("image-cache/{id}/1.png"),
                format!("debug/{id}.txt"),
            ]
            .map(|path| config.join(path))
        };
        for path in files(&gone).iter().chain(&files(&kept)) {
            write(path);
        }
        let memory = config.join("projects/p/memory/note.md");
        write(&memory);
        let outside = root.join("outside").join(format!("{gone}.jsonl"));
        write(&outside);
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("outside"), config.join("projects/linked")).unwrap();

        for id in ["", ".", "..", "../projects"] {
            assert!(delete_session(id).is_err(), "{id:?}");
        }
        let running = crate::bootstrap::state::get_session_id().to_uppercase();
        assert!(delete_session(&running).is_err());
        {
            let _closed = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "0");
            assert!(delete_session(&gone).is_err());
        }
        assert!(files(&gone).iter().all(|path| path.exists()));

        let result = delete_session(&gone).unwrap();

        assert_eq!(result.errors, 0);
        assert!(files(&gone).iter().all(|path| !path.exists()));
        assert!(files(&kept).iter().all(|path| path.exists()));
        assert!(memory.exists());
        assert!(outside.exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
