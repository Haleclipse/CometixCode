//! Rust module root for CC `commands/resume/`.
//!
//! `resume.rs::ResumeCommand` owns the corresponding command UI and
//! `filterResumableSessions`. This parent holds the CLI launch intent and the
//! `/resume <arg>` resolution to a session ID and log; filesystem enumeration
//! remains owned by `utils/session_storage.rs` and every load by
//! `utils/conversation_recovery.rs`. CLI resume is processed by
//! `utils::session_restore` before REPL mount, while in-session resume is
//! applied by `screens/repl.rs`. No launch props use Context and this module
//! never writes session data.

pub mod resume;

use self::resume::filter_resumable_sessions;
use crate::types::command::ResumeEntrypoint;
use crate::types::logs::LogOption;
use crate::utils::get_worktree_paths::get_worktree_paths;
use crate::utils::process_env::JsTruthy;
use crate::utils::session_storage::{self, get_session_id_from_log};
use std::fmt;

/// `/resume <arg>`'s failures: CC `ResumeResult` with `resumeHelpMessage`
/// (`resume.tsx:32-43`) and the empty-list message (`:252`). `NoQuery` is
/// the port's guard for an empty argument, which CC never resolves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResumeError {
    NoQuery,
    NoConversations,
    SessionNotFound { arg: String },
    MultipleMatches { arg: String, count: usize },
}

impl fmt::Display for ResumeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoQuery => write!(f, "No conversation id or search term provided"),
            Self::NoConversations => write!(f, "No conversations found to resume."),
            // CC resume.tsx:36-43 `resumeHelpMessage`, the arg in `chalk.bold`.
            Self::SessionNotFound { arg } => write!(
                f,
                "Session {} was not found.",
                chalk::Chalk::new().bold().apply(arg)
            ),
            Self::MultipleMatches { arg, count } => write!(
                f,
                "Found {count} sessions matching {}. Please use /resume to pick a specific session.",
                chalk::Chalk::new().bold().apply(arg)
            ),
        }
    }
}

#[cfg(test)]
/// Maps to: CC `getOriginalCwd()` — the one cwd authority for the resume
/// chain (`main.tsx:5115` feeds it to `getWorktreePaths`, and
/// `getStatOnlyLogsForWorktrees` anchors the project dir on it). The previous
/// `std::env::current_dir()` read diverged from the session-storage anchor
/// whenever the launch cwd and the pinned original cwd differ.
pub fn current_project_path() -> String {
    crate::bootstrap::state::get_original_cwd()
        .display()
        .to_string()
}

/// CLI interactive launch intent for `-c` / `-r`.
/// Consumed directly by main; never injected through Context.
#[derive(Clone, Debug)]
pub enum CliSessionLaunch {
    None,
    /// Bare `--resume` (or `--from-pr` assembled by main) → startup picker.
    OpenPicker {
        initial_search_query: Option<String>,
    },
    /// `-c` → resolve and restore the latest conversation after setup.
    Continue,
    /// `--resume <uuid|custom-title>` → resolve after setup.
    Resume {
        value: String,
    },
}

/// Resolve continue/resume argv into the IO-free launch intent consumed by
/// `main.rs::Main` after `showSetupScreens` completes.
///
/// Maps to: CC `main.tsx` continue (~4238) / resume (~4570). Session discovery
/// deliberately does not run here: official CC performs it after setup.
pub fn resolve_cli_session_launch(
    continue_session: bool,
    resume: Option<&str>,
) -> CliSessionLaunch {
    if continue_session {
        return CliSessionLaunch::Continue;
    }
    match resume {
        None => CliSessionLaunch::None,
        Some(arg) if arg.trim().is_empty() => CliSessionLaunch::OpenPicker {
            initial_search_query: None,
        },
        Some(arg) => CliSessionLaunch::Resume {
            value: arg.trim().to_string(),
        },
    }
}

/// Rust carrier for the `onResume(sessionId, log, entrypoint)` arguments
/// `/resume <arg>` resolves to (`resume.tsx:248-322`).
#[derive(Clone, Debug)]
pub struct ResolvedResume {
    pub session_id: String,
    /// Already full: a listed log went through `loadFullLog`.
    pub log: LogOption,
    pub entrypoint: ResumeEntrypoint,
}

/// Maps to: CC `commands/resume/resume.tsx:248-322`, `/resume <arg>`: the
/// same-repo picker list must not be empty; a valid UUID resumes the newest
/// listed log of that session, else `getLastSessionLog`; then the one exact
/// custom-title match (`searchSessionsByCustomTitle(arg, {exact: true})`;
/// `isCustomTitleEnabled()` is always true), several being an error.
pub fn resolve_arg(project_path: &str, arg: &str) -> Result<ResolvedResume, ResumeError> {
    let query = arg.trim();
    if query.is_empty() {
        return Err(ResumeError::NoQuery);
    }

    let worktree_paths = get_worktree_paths(project_path);
    let sessions = filter_resumable_sessions(
        session_storage::load_same_repo_message_logs(&worktree_paths),
        None,
    );
    if sessions.is_empty() {
        return Err(ResumeError::NoConversations);
    }
    if session_storage::validate_uuid(query) {
        // `:265-268`: newest first; a stable sort keeps list order on ties.
        let newest = sessions
            .iter()
            .filter(|session| get_session_id_from_log(session).as_deref() == Some(query))
            .fold(None::<&LogOption>, |newest, log| match newest {
                Some(newest) if newest.modified >= log.modified => Some(newest),
                _ => Some(log),
            });
        if let Some(log) = newest {
            return Ok(ResolvedResume {
                session_id: query.to_string(),
                log: session_storage::load_full_log(log),
                entrypoint: ResumeEntrypoint::SlashCommandSessionId,
            });
        }

        // `:276-283`: a session the enriched list dropped, read directly.
        if let Some(log) = session_storage::get_last_session_log(query) {
            return Ok(ResolvedResume {
                session_id: query.to_string(),
                log,
                entrypoint: ResumeEntrypoint::SlashCommandSessionId,
            });
        }
    }

    let title_matches = session_storage::search_sessions_by_custom_title(
        query,
        Some(session_storage::SearchSessionsByCustomTitleOptions {
            exact: true,
            limit: None,
        }),
    );
    if let [log] = title_matches.as_slice() {
        if let Some(session_id) = get_session_id_from_log(log).truthy() {
            return Ok(ResolvedResume {
                session_id,
                log: session_storage::load_full_log(log),
                entrypoint: ResumeEntrypoint::SlashCommandTitle,
            });
        }
    }
    if title_matches.len() > 1 {
        return Err(ResumeError::MultipleMatches {
            arg: query.to_string(),
            count: title_matches.len(),
        });
    }

    Err(ResumeError::SessionNotFound {
        arg: query.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::conversation_recovery::{ResumeSource, load_conversation_for_resume};
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;
    use uuid::Uuid;

    fn summary(id: &str, is_sidechain: bool, team_name: Option<&str>) -> LogOption {
        LogOption {
            session_id: Some(id.to_string()),
            first_prompt: "first prompt".to_string(),
            project_path: Some("/repo".to_string()),
            full_path: Some(PathBuf::from(format!("/repo/{id}.jsonl"))),
            is_sidechain,
            team_name: team_name.map(str::to_string),
            file_size: Some(1),
            is_lite: Some(false),
            ..LogOption::default()
        }
    }

    #[test]
    fn cli_session_launch_resolution_is_io_free_until_main_finishes_setup() {
        assert!(matches!(
            resolve_cli_session_launch(false, Some("find this session")),
            CliSessionLaunch::Resume { value } if value == "find this session"
        ));
        assert!(matches!(
            resolve_cli_session_launch(false, Some("")),
            CliSessionLaunch::OpenPicker {
                initial_search_query: None
            }
        ));
        assert!(matches!(
            resolve_cli_session_launch(true, Some("ignored")),
            CliSessionLaunch::Continue
        ));
    }

    #[test]
    fn filter_resumable_sessions_matches_official_current_and_sidechain_filter() {
        let logs = vec![
            summary("current", false, None),
            summary("side", true, None),
            summary("team", false, Some("agent")),
            summary("ok", false, None),
        ];

        let filtered = filter_resumable_sessions(logs, Some("current"));
        assert_eq!(
            filtered
                .iter()
                .map(|log| log.session_id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            vec!["team", "ok"]
        );
    }

    #[test]
    fn resume_direct_lookup_and_empty_list_match_official_entrypoints() {
        // commands/resume/resume.tsx:252-293 vs conversationRecovery.ts:520;
        // sessionStorage.ts:3830 resolves UUIDs against the ACTIVE project dir.
        let _env = TEST_ENV_LOCK.lock().unwrap();
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let root = std::env::temp_dir().join(format!("resume-lookup-{}", Uuid::new_v4()));
        let original = root.join("original");
        let active = root.join("active-session-dir");
        std::fs::create_dir_all(&original).unwrap();
        std::fs::create_dir_all(&active).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("config"));
        let _project = PinnedProjectDir::at(&original);
        struct Restore(String, Option<PathBuf>, PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::bootstrap::state::switch_session(self.0.clone(), self.1.clone());
                let _ = std::fs::remove_dir_all(&self.2);
            }
        }
        let _restore = Restore(
            crate::bootstrap::state::get_session_id(),
            crate::bootstrap::state::get_session_project_dir(),
            root.clone(),
        );
        crate::bootstrap::state::switch_session(Uuid::new_v4().to_string(), Some(active.clone()));
        let id = Uuid::new_v4().to_string();
        let row = json!({"type":"user","uuid":"direct-message","parentUuid":null,
            "sessionId":id,"cwd":"/restored-cwd","timestamp":"2026-09-12T01:00:00Z",
            "message":{"role":"user","content":"active directory transcript"}});
        std::fs::write(active.join(format!("{id}.jsonl")), format!("{row}\n")).unwrap();
        let cwd = original.to_str().unwrap();
        assert!(matches!(
            resolve_arg(cwd, &id),
            Err(ResumeError::NoConversations)
        ));
        // The `-r <uuid>` load (`getLastSessionLog`) reads it all the same.
        let cli =
            load_conversation_for_resume(Some(ResumeSource::SessionId(id.clone())), None).unwrap();
        assert_eq!(cli.project_path.as_deref(), Some("/restored-cwd"));
        assert_eq!(cli.entries[0]["uuid"], "direct-message");
        let listed_id = Uuid::new_v4().to_string();
        let listed = session_storage::get_session_file_path(cwd, &listed_id);
        std::fs::create_dir_all(listed.parent().unwrap()).unwrap();
        let listed_row = json!({"type":"user","uuid":"listed-message","parentUuid":null,
            "sessionId":listed_id,"cwd":cwd,"timestamp":"2026-09-12T01:00:00Z",
            "message":{"role":"user","content":"indexed transcript"}});
        std::fs::write(listed, format!("{listed_row}\n")).unwrap();
        let direct = resolve_arg(cwd, &id).unwrap();
        assert_eq!(direct.session_id, id);
        assert_eq!(direct.entrypoint, ResumeEntrypoint::SlashCommandSessionId);
        assert_eq!(direct.log.messages[0]["uuid"], "direct-message");
        assert_eq!(
            direct.log.full_path,
            Some(session_storage::get_session_file_path(cwd, &id))
        );
        assert_ne!(
            direct.log.full_path,
            Some(active.join(format!("{id}.jsonl"))),
            "CC sessionStorage.ts:3918 returns original-cwd fullPath separately from loadSessionFile's active directory"
        );
        assert_eq!(direct.log.project_path.as_deref(), Some("/restored-cwd"));
        let invalid_id = Uuid::new_v4().to_string();
        std::fs::write(active.join(format!("{invalid_id}.jsonl")), "{}\n").unwrap();
        assert!(
            matches!(
                resolve_arg(cwd, &invalid_id),
                Err(ResumeError::SessionNotFound { .. })
            ),
            "a file without a resumable log continues to the title/not-found branch"
        );
        // A listed log comes back loaded in full (`resume.tsx:271`).
        let indexed = resolve_arg(cwd, &listed_id).unwrap();
        assert_eq!(indexed.log.messages[0]["uuid"], "listed-message");
    }
    /// CC `resume.tsx:285-312`: `/resume <title>` takes the one exact match of
    /// `searchSessionsByCustomTitle(arg, {exact: true})` (lowercased and
    /// trimmed on both sides); several matches are an error.
    #[test]
    fn resume_by_title_uses_the_exact_custom_title_search() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!("cometix-resume-title-{}", Uuid::new_v4()));
        let cwd = root.join("repo");
        fs::create_dir_all(&cwd).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("config"));
        let _project = PinnedProjectDir::at(&cwd);
        let project = cwd.to_string_lossy().into_owned();
        let write = |index: u64, title: &str| {
            let id = format!("00000000-0000-4000-8000-{index:012}");
            let path = session_storage::get_session_file_path(&project, &id);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let user = json!({"type": "user", "uuid": format!("u{index}"), "parentUuid": null,
                "sessionId": id, "timestamp": "2026-11-02T00:00:00.000Z",
                "message": {"role": "user", "content": "hello"}});
            let title = json!({"type": "custom-title", "sessionId": id, "customTitle": title});
            fs::write(&path, format!("{user}\n{title}\n")).unwrap();
            id
        };
        write(1, " Release Notes ");
        write(2, "release notes");
        let unique = write(3, "Unique Title");

        let ambiguous = resolve_arg(&project, "RELEASE NOTES");
        let resolved = resolve_arg(&project, "unique title");
        fs::remove_dir_all(&root).ok();

        assert_eq!(
            ambiguous.unwrap_err(),
            ResumeError::MultipleMatches {
                arg: "RELEASE NOTES".to_string(),
                count: 2,
            }
        );
        let resolved = resolved.unwrap();
        assert_eq!(resolved.session_id, unique);
        assert_eq!(resolved.entrypoint, ResumeEntrypoint::SlashCommandTitle);
        // `resume.tsx:295`: the match is loaded in full.
        assert_eq!(resolved.log.messages[0]["uuid"], "u3");
    }
}
