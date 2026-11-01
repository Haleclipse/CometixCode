//! Rust module root for CC `commands/resume/`.
//!
//! `resume.rs::ResumeCommand` owns the corresponding command UI and
//! `filterResumableSessions`. This parent contains the typed Rust adapters that
//! load a listed lite `LogOption` or a session ID and
//! project persisted records into recovery;
//! filesystem enumeration itself remains owned by `utils/session_storage.rs`.
//! CLI resume is processed by `utils::session_restore` before REPL mount, while
//! in-session resume is applied by `screens/repl.rs`. No launch props use
//! Context and this module never writes session data.

pub mod resume;

use self::resume::filter_resumable_sessions;
use crate::types::command::ResumeEntrypoint;
use crate::types::logs::LogOption;
use crate::utils::conversation;
use crate::utils::get_worktree_paths::get_worktree_paths;
use crate::utils::process_env::JsTruthy;
use crate::utils::query_helpers;
use crate::utils::session_restore;
use crate::utils::session_storage::{self, get_session_id_from_log};
use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct ResumeTarget {
    pub session_id: String,
    pub project_path: Option<String>,
    pub entries: Vec<serde_json::Value>,
    pub turn_interruption_state: conversation::TurnInterruptionState,
    pub metadata: ResumeMetadata,
    pub entrypoint: Option<ResumeEntrypoint>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResumeMetadata {
    /// Native carrier for the original LogOption.messages kept alongside
    /// deserializeMessages in CC conversationRecovery.ts:540–556 and REPL.tsx:2359.
    /// Plan recovery must see interrupted tool_use blocks before filtering.
    pub original_messages: Option<Vec<serde_json::Value>>,
    pub session_id: Option<String>,
    pub file_history_snapshots: Vec<serde_json::Value>,
    pub attribution_snapshots: Vec<serde_json::Value>,
    pub content_replacements: Vec<serde_json::Value>,
    pub context_collapse_commits: Vec<serde_json::Value>,
    pub context_collapse_snapshot: Option<serde_json::Value>,
    pub skill_restore: conversation::SkillRestoreState,
    pub bash_tools: Vec<String>,
    pub todos: Vec<serde_json::Value>,
    pub agent_name: Option<String>,
    pub agent_color: Option<String>,
    pub agent_setting: Option<String>,
    pub custom_title: Option<String>,
    pub tag: Option<String>,
    pub mode: Option<String>,
    pub worktree_session: Option<serde_json::Value>,
    pub pr_number: Option<u64>,
    pub pr_url: Option<String>,
    pub pr_repository: Option<String>,
    pub full_path: Option<String>,
}

#[derive(Clone, Debug)]
struct ResumeLoad {
    entries: Vec<serde_json::Value>,
    turn_interruption_state: conversation::TurnInterruptionState,
    metadata: ResumeMetadata,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResumeError {
    NoQuery,
    NoConversations,
    SessionNotFound { arg: String },
    MultipleMatches { arg: String, count: usize },
    EmptySession { session_id: String },
}

impl fmt::Display for ResumeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoQuery => write!(f, "No conversation id or search term provided"),
            Self::NoConversations => write!(f, "No conversations found to resume."),
            Self::SessionNotFound { arg } => write!(f, "Session {arg} was not found."),
            Self::MultipleMatches { arg, count } => write!(
                f,
                "Found {count} sessions matching {arg}. Please use /resume to pick a specific session."
            ),
            Self::EmptySession { session_id } => {
                write!(f, "Session {session_id} has no transcript messages.")
            }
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

pub fn load_for_arg(project_path: &str, arg: &str) -> Result<ResumeTarget, ResumeError> {
    load_resolved_arg(resolve_arg(project_path, arg)?)
}

/// Rust carrier adaptation for the already-resolved LogOption versus direct
/// getLastSessionLog source in CC commands/resume/resume.tsx:265-294 and
/// utils/conversationRecovery.ts:520-523. The provenance must survive resolution:
/// a matching lite log and the UUID fallback have the same analytics entrypoint
/// but intentionally select different transcript leaves.
fn load_resolved_arg(resolved: ResolvedResume) -> Result<ResumeTarget, ResumeError> {
    let (project_path, loaded) = if let ResumeLogSource::LogOption(log) = &resolved.source {
        (log.project_path.clone(), load_full_log(log))
    } else {
        let session_id = &resolved.session_id;
        // CC getLastSessionLog:3918 deliberately projects fullPath through
        // getTranscriptPathForSession, although loadSessionFile reads using the
        // active project dir. These two source contracts are not interchangeable.
        let session_file = session_storage::get_transcript_path_for_session(session_id);
        let (session, entries) = match resolved.source {
            ResumeLogSource::DirectLog { session, entries } => (session, entries),
            ResumeLogSource::SessionId => session_storage::get_last_session_log(session_id)
                .ok_or_else(|| ResumeError::EmptySession {
                    session_id: session_id.clone(),
                })?,
            ResumeLogSource::LogOption(_) => unreachable!(),
        };
        // getLastSessionLog spreads convertToLogOption, not loadFullLog's
        // richer indexed metadata (sessionStorage.ts:2479-2524, 3906-3930).
        // Capture fields before deserialization and do not replace absence
        // with the index selection or standalone metadata records.
        let first = entries.first();
        let agent_name = first
            .and_then(|entry| entry.get("agentName"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let project_path = first
            .and_then(|entry| entry.get("cwd"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let metadata = build_resume_metadata(&session, &entries, &session_file, session_id);
        let mut loaded = deserialize_session_entries(entries, metadata);
        loaded.metadata.agent_name = agent_name;
        loaded.metadata.agent_color = None;
        loaded.metadata.mode = None;
        loaded.metadata.pr_number = None;
        loaded.metadata.pr_url = None;
        loaded.metadata.pr_repository = None;
        // getLastSessionLog keys these maps by the requested ID; only title
        // and tag above come from the final transcript message's sessionId.
        loaded.metadata.session_id = Some(session_id.clone());
        loaded.metadata.agent_setting = session.agent_settings.get(session_id).cloned();
        loaded.metadata.content_replacements = session
            .content_replacements
            .get(session_id)
            .cloned()
            .unwrap_or_default();
        loaded.metadata.worktree_session = session.worktree_states.get(session_id).cloned();
        loaded.metadata.context_collapse_commits = session
            .context_collapse_commits
            .iter()
            .filter(|entry| entry_session_id(entry) == Some(session_id.as_str()))
            .cloned()
            .collect();
        loaded.metadata.context_collapse_snapshot = session
            .context_collapse_snapshot
            .as_ref()
            .filter(|entry| entry_session_id(entry) == Some(session_id.as_str()))
            .cloned();
        (project_path, loaded)
    };
    Ok(ResumeTarget {
        session_id: resolved.session_id,
        project_path,
        entries: loaded.entries,
        turn_interruption_state: loaded.turn_interruption_state,
        metadata: loaded.metadata,
        entrypoint: Some(resolved.entrypoint),
    })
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

/// Maps to: CC `-c/--continue`, `loadConversationForResume(undefined)`
/// (`conversationRecovery.ts:487-506`): the newest log of
/// `loadMessageLogs()`, which lists the original cwd's project directory only.
/// Sessions of the repository's other worktrees are not candidates.
pub fn load_for_continue() -> Result<ResumeTarget, ResumeError> {
    let sessions = filter_resumable_sessions(session_storage::load_message_logs(None), None);
    let Some(latest) = sessions.first() else {
        return Err(ResumeError::NoConversations);
    };
    let mut target = load_for_picker_selection(latest);
    // CC's continue branch does not use `ResumeEntrypoint`; that union is
    // reserved for resume/fork analytics.
    target.entrypoint = None;
    Ok(target)
}

/// Maps to: CC `conversationRecovery.ts:513-519`, the `.jsonl` source of
/// `loadConversationForResume`: messages from `loadMessagesFromJsonlPath` and
/// the leaf's session ID (`metadata.session_id`, possibly none). There is no
/// LogOption, so no title/tag/file-history metadata and no plan copy. Empty
/// `entries` is CC's `messages: []`.
pub fn load_for_jsonl_file(path: &Path) -> ResumeTarget {
    let (messages, session_id) =
        crate::utils::conversation_recovery::load_messages_from_jsonl_path(path);
    // `restoreSkillStateFromMessages` runs for every source, before the
    // deserialization (`conversationRecovery.ts:556-558`).
    let skill_restore = conversation::restore_skill_state_from_messages(&messages);
    let deserialized = conversation::deserialize_messages_with_interrupt_detection(messages);
    let metadata = ResumeMetadata {
        session_id: session_id.clone(),
        skill_restore,
        bash_tools: query_helpers::extract_bash_tools_from_messages(&deserialized.messages),
        todos: session_restore::extract_todos_from_transcript(&deserialized.messages),
        ..ResumeMetadata::default()
    };
    ResumeTarget {
        session_id: session_id.unwrap_or_default(),
        project_path: None,
        entries: deserialized.messages,
        turn_interruption_state: deserialized.turn_interruption_state,
        metadata,
        entrypoint: Some(ResumeEntrypoint::CliFlag),
    }
}

/// Maps to: CC `main.tsx` direct `--resume <uuid|custom-title>` resolution.
pub fn load_for_cli_resume(project_path: &str, arg: &str) -> Result<ResumeTarget, ResumeError> {
    // `searchSessionsByCustomTitle` is same-repository/worktree aware, exactly
    // like `resolve_arg`; non-unique/no-match values are sent to the chooser by
    // `resolve_cli_session_launch` rather than treated as direct substring hits.
    // CLI UUID input reaches getLastSessionLog without the slash command's
    // prerequisite of a nonempty enriched list (conversationRecovery.ts:520).
    let mut resolved = if Uuid::parse_str(arg.trim()).is_ok() {
        ResolvedResume {
            session_id: arg.trim().to_string(),
            entrypoint: ResumeEntrypoint::SlashCommandSessionId,
            source: ResumeLogSource::SessionId,
        }
    } else {
        resolve_arg(project_path, arg)?
    };
    // CC utils/conversationRecovery.ts:520-523 receives a string for CLI UUID
    // resumes and calls getLastSessionLog even when the picker index has a hit.
    if resolved.entrypoint == ResumeEntrypoint::SlashCommandSessionId {
        resolved.source = ResumeLogSource::SessionId;
    }
    let mut target = load_resolved_arg(resolved)?;
    target.entrypoint = Some(ResumeEntrypoint::CliFlag);
    Ok(target)
}

/// A listed log through `loadFullLog` (which never fails,
/// `sessionStorage.ts:3052-3055`) and the deserialization of
/// `loadConversationForResume`; shared by the in-session picker, the startup
/// picker, `-c` and the preview. The session ID check of `handleSelect`
/// (`resume.tsx:131-135`) is the in-session picker's own.
pub fn load_for_picker_selection(log: &LogOption) -> ResumeTarget {
    let loaded = load_full_log(log);
    ResumeTarget {
        session_id: get_session_id_from_log(log).unwrap_or_default(),
        project_path: log.project_path.clone(),
        entries: loaded.entries,
        turn_interruption_state: loaded.turn_interruption_state,
        metadata: loaded.metadata,
        entrypoint: Some(ResumeEntrypoint::SlashCommandPicker),
    }
}

#[derive(Clone, Debug)]
struct ResolvedResume {
    session_id: String,
    entrypoint: ResumeEntrypoint,
    source: ResumeLogSource,
}

/// Necessary Rust carrier for CC's string session ID versus LogOption source
/// in utils/conversationRecovery.ts#loadConversationForResume:520-527.
#[derive(Clone, Debug)]
enum ResumeLogSource {
    SessionId,
    /// The slash fallback already awaited getLastSessionLog; transport that
    /// result instead of rereading the file or confusing existence with a log.
    DirectLog {
        session: session_storage::LoadedSession,
        entries: Vec<serde_json::Value>,
    },
    /// A listed lite log, loaded through `loadFullLog`.
    LogOption(LogOption),
}

/// Maps to: CC `commands/resume/resume.tsx:248-322`, `/resume <arg>`: the
/// same-repo picker list must not be empty; a valid UUID resumes the newest
/// listed log of that session, else `getLastSessionLog`; then the one exact
/// custom-title match (`searchSessionsByCustomTitle(arg, {exact: true})`;
/// `isCustomTitleEnabled()` is always true), several being an error.
fn resolve_arg(project_path: &str, arg: &str) -> Result<ResolvedResume, ResumeError> {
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
                entrypoint: ResumeEntrypoint::SlashCommandSessionId,
                source: ResumeLogSource::LogOption(log.clone()),
            });
        }

        if let Some((session, entries)) = session_storage::get_last_session_log(query) {
            return Ok(ResolvedResume {
                session_id: query.to_string(),
                entrypoint: ResumeEntrypoint::SlashCommandSessionId,
                source: ResumeLogSource::DirectLog { session, entries },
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
                entrypoint: ResumeEntrypoint::SlashCommandTitle,
                source: ResumeLogSource::LogOption(log.clone()),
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

/// Maps to: CC `utils/sessionStorage.ts:2949-3056` `loadFullLog` for a lite
/// log, then the deserialization `loadConversationForResume` runs on it. A
/// file that cannot be read loads empty, as the `catch` hands back the log.
/// With no messages, or no user/assistant leaf, the lite log comes back as
/// listed (`:2982-2996`): only what the listing read, so a session holding
/// nothing but metadata resumes without its agent color, mode or worktree.
/// Otherwise the session-scoped maps are read by the leaf's session ID, and a
/// leaf without one keeps the lite log's fields (`:3002-3050`). The resumed
/// session ID is the lite log's own (`getSessionIdFromLog`).
fn load_full_log(log: &LogOption) -> ResumeLoad {
    let lite = ResumeMetadata {
        session_id: get_session_id_from_log(log),
        file_history_snapshots: log.file_history_snapshots.clone().unwrap_or_default(),
        attribution_snapshots: log.attribution_snapshots.clone().unwrap_or_default(),
        content_replacements: log.content_replacements.clone().unwrap_or_default(),
        context_collapse_commits: log.context_collapse_commits.clone().unwrap_or_default(),
        context_collapse_snapshot: log.context_collapse_snapshot.clone(),
        agent_name: log.agent_name.clone(),
        agent_color: log.agent_color.clone(),
        agent_setting: log.agent_setting.clone(),
        custom_title: log.custom_title.clone(),
        tag: log.tag.clone(),
        mode: log.mode.clone(),
        worktree_session: log.worktree_session.clone(),
        pr_number: log.pr_number,
        pr_url: log.pr_url.clone(),
        pr_repository: log.pr_repository.clone(),
        full_path: log
            .full_path
            .as_ref()
            .map(|path| path.display().to_string()),
        ..ResumeMetadata::default()
    };
    // `:2956-2959`: a log without a file comes back as it is.
    let Some(full_path) = log.full_path.as_deref() else {
        return deserialize_session_entries(Vec::new(), lite);
    };
    let session = session_storage::load_session_structured_from_path(full_path);
    let Some(leaf_uuid) = session_storage::get_latest_leaf_uuid(&session) else {
        return deserialize_session_entries(Vec::new(), lite);
    };
    let transcript = session_storage::build_conversation_chain(&session, &leaf_uuid);
    let leaf_session_id = session
        .messages
        .get(&leaf_uuid)
        .and_then(|leaf| leaf.get("sessionId"))
        .and_then(serde_json::Value::as_str)
        .truthy();
    let metadata = ResumeMetadata {
        file_history_snapshots: build_file_history_snapshot_chain(
            &session.file_history_snapshots,
            &transcript,
        ),
        attribution_snapshots: session.attribution_snapshots.clone(),
        ..match leaf_session_id {
            Some(session_id) => ResumeMetadata {
                content_replacements: session
                    .content_replacements
                    .get(session_id)
                    .cloned()
                    .unwrap_or_default(),
                context_collapse_commits: session
                    .context_collapse_commits
                    .iter()
                    .filter(|entry| entry_session_id(entry) == Some(session_id))
                    .cloned()
                    .collect(),
                context_collapse_snapshot: session
                    .context_collapse_snapshot
                    .as_ref()
                    .filter(|entry| entry_session_id(entry) == Some(session_id))
                    .cloned(),
                agent_name: session.agent_names.get(session_id).cloned(),
                agent_color: session.agent_colors.get(session_id).cloned(),
                agent_setting: session.agent_settings.get(session_id).cloned(),
                custom_title: session.custom_titles.get(session_id).cloned(),
                tag: session.tags.get(session_id).cloned(),
                mode: session.modes.get(session_id).cloned(),
                worktree_session: session
                    .worktree_states
                    .get(session_id)
                    .cloned()
                    .or_else(|| log.worktree_session.clone()),
                pr_number: session.pr_numbers.get(session_id).copied(),
                pr_url: session.pr_urls.get(session_id).cloned(),
                pr_repository: session.pr_repositories.get(session_id).cloned(),
                ..lite
            },
            // `:3044-3049`: without a session ID the collapse state is dropped.
            None => ResumeMetadata {
                context_collapse_commits: Vec::new(),
                context_collapse_snapshot: None,
                ..lite
            },
        }
    };
    deserialize_session_entries(session_storage::remove_extra_fields(transcript), metadata)
}

/// Rust carrier adaptation for CC utils/conversationRecovery.ts#loadConversationForResume:
/// both the session-ID and LogOption branches feed the same deserialization
/// and restore-state extraction after selecting their source transcript. The
/// read-file state is not extracted here (CC's loader does not either); each
/// consumer does it at CC's point and base: a launch resume after the worktree
/// is restored (`REPL.tsx:2632`, `session_restore::process_resumed_conversation`),
/// print with `process.cwd()` (`print.ts:1151`, `cli::print::resumed_seed`),
/// an in-session `/resume` from the log's project path (`:2452`,
/// `screens/repl.rs` `resume`).
fn deserialize_session_entries(
    entries: Vec<serde_json::Value>,
    mut metadata: ResumeMetadata,
) -> ResumeLoad {
    // `restoreSkillStateFromMessages` and the plan copy read the log's
    // messages before they are deserialized (`conversationRecovery.ts:540-558`).
    metadata.skill_restore = conversation::restore_skill_state_from_messages(&entries);
    metadata.original_messages = Some(entries.clone());
    let deserialized = conversation::deserialize_messages_with_interrupt_detection(entries);
    metadata.bash_tools = query_helpers::extract_bash_tools_from_messages(&deserialized.messages);
    metadata.todos = session_restore::extract_todos_from_transcript(&deserialized.messages);

    // An empty conversation is resumed, not rejected (`conversationRecovery.ts:553-589`).
    ResumeLoad {
        entries: deserialized.messages,
        turn_interruption_state: deserialized.turn_interruption_state,
        metadata,
    }
}

/// The session-scoped reads of CC `getLastSessionLog`
/// (`sessionStorage.ts:3869-3930`), keyed by the final transcript message's
/// session ID; `load_resolved_arg` then rekeys the ones CC reads by the
/// requested ID.
fn build_resume_metadata(
    session: &session_storage::LoadedSession,
    conversation: &[serde_json::Value],
    path: &Path,
    fallback_session_id: &str,
) -> ResumeMetadata {
    let session_id = conversation
        .iter()
        .rev()
        .filter_map(|entry| entry.get("sessionId").and_then(|value| value.as_str()))
        .next()
        .unwrap_or(fallback_session_id)
        .to_string();

    ResumeMetadata {
        session_id: Some(session_id.clone()),
        file_history_snapshots: build_file_history_snapshot_chain(
            &session.file_history_snapshots,
            conversation,
        ),
        attribution_snapshots: session.attribution_snapshots.clone(),
        content_replacements: session
            .content_replacements
            .get(&session_id)
            .cloned()
            .unwrap_or_default(),
        context_collapse_commits: session
            .context_collapse_commits
            .iter()
            .filter(|entry| entry_session_id(entry) == Some(session_id.as_str()))
            .cloned()
            .collect(),
        context_collapse_snapshot: session
            .context_collapse_snapshot
            .as_ref()
            .and_then(|entry| {
                (entry_session_id(entry) == Some(session_id.as_str())).then(|| entry.clone())
            }),
        agent_name: session.agent_names.get(&session_id).cloned(),
        agent_color: session.agent_colors.get(&session_id).cloned(),
        agent_setting: session.agent_settings.get(&session_id).cloned(),
        custom_title: session.custom_titles.get(&session_id).cloned(),
        tag: session.tags.get(&session_id).cloned(),
        mode: session.modes.get(&session_id).cloned(),
        worktree_session: session.worktree_states.get(&session_id).cloned(),
        pr_number: session.pr_numbers.get(&session_id).copied(),
        pr_url: session.pr_urls.get(&session_id).cloned(),
        pr_repository: session.pr_repositories.get(&session_id).cloned(),
        full_path: Some(path.display().to_string()),
        ..ResumeMetadata::default()
    }
}

fn build_file_history_snapshot_chain(
    file_history_snapshots: &HashMap<String, serde_json::Value>,
    conversation: &[serde_json::Value],
) -> Vec<serde_json::Value> {
    let mut snapshots = Vec::new();
    let mut index_by_message_id: HashMap<String, usize> = HashMap::new();

    for message in conversation {
        let Some(uuid) = message.get("uuid").and_then(|value| value.as_str()) else {
            continue;
        };
        let Some(snapshot_message) = file_history_snapshots.get(uuid) else {
            continue;
        };
        let Some(snapshot) = snapshot_message.get("snapshot") else {
            continue;
        };
        let Some(message_id) = snapshot.get("messageId").and_then(|value| value.as_str()) else {
            continue;
        };

        let is_update = snapshot_message
            .get("isSnapshotUpdate")
            .and_then(|value| value.as_bool())
            == Some(true);
        if is_update {
            if let Some(index) = index_by_message_id.get(message_id).copied() {
                snapshots[index] = snapshot.clone();
                continue;
            }
        }

        index_by_message_id.insert(message_id.to_string(), snapshots.len());
        snapshots.push(snapshot.clone());
    }

    snapshots
}

fn entry_session_id(entry: &serde_json::Value) -> Option<&str> {
    entry.get("sessionId").and_then(|value| value.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;
    use std::time::SystemTime;

    /// The lite log the listing hands the picker for `path`.
    fn listed(path: &Path, session_id: &str) -> LogOption {
        LogOption {
            session_id: Some(session_id.to_string()),
            full_path: Some(path.to_path_buf()),
            is_lite: Some(false),
            ..LogOption::default()
        }
    }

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
    fn resume_entries_recover_orphaned_parallel_tool_results() {
        let path = std::env::temp_dir().join(format!(
            "cometix-resume-parallel-tools-{}.jsonl",
            Uuid::new_v4()
        ));
        let entries = vec![
            json!({
                "type": "assistant",
                "uuid": "a1",
                "parentUuid": null,
                "isSidechain": false,
                "message": {
                    "id": "msg_parallel",
                    "content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "first"}}]
                }
            }),
            json!({
                "type": "assistant",
                "uuid": "a2",
                "parentUuid": "a1",
                "isSidechain": false,
                "message": {
                    "id": "msg_parallel",
                    "content": [{"type": "tool_use", "id": "toolu_2", "name": "Bash", "input": {"command": "second"}}]
                }
            }),
            json!({
                "type": "user",
                "uuid": "r1",
                "parentUuid": "a1",
                "isSidechain": false,
                "timestamp": "2026-06-13T13:40:32.798Z",
                "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "first output", "is_error": false}]},
                "toolUseResult": {"stdout": "first output", "stderr": "", "interrupted": false, "isImage": false, "noOutputExpected": false}
            }),
            json!({
                "type": "user",
                "uuid": "r2",
                "parentUuid": "a2",
                "isSidechain": false,
                "timestamp": "2026-06-13T13:40:34.410Z",
                "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": "second output", "is_error": false}]},
                "toolUseResult": {"stdout": "second output", "stderr": "", "interrupted": false, "isImage": false, "noOutputExpected": false}
            }),
        ];
        let contents = entries
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&path, format!("{contents}\n")).unwrap();

        let loaded = load_full_log(&listed(&path, "session"));
        let _ = fs::remove_file(&path);
        assert_eq!(
            loaded.turn_interruption_state,
            conversation::TurnInterruptionState::InterruptedPrompt
        );
        let uuids = loaded
            .entries
            .iter()
            .filter_map(|entry| entry.get("uuid").and_then(|value| value.as_str()))
            .collect::<Vec<_>>();

        assert_eq!(&uuids[..4], &["a1", "a2", "r1", "r2"]);
        assert!(loaded.entries.iter().any(|entry| {
            entry.get("isMeta").and_then(|value| value.as_bool()) == Some(true)
                && entry
                    .get("message")
                    .and_then(|message| message.get("content"))
                    .and_then(|content| content.as_array())
                    .and_then(|blocks| blocks.first())
                    .and_then(|block| block.get("text"))
                    .and_then(|text| text.as_str())
                    == Some(conversation::CONTINUATION_MESSAGE)
        }));
        assert!(loaded.entries.iter().any(|entry| {
            entry
                .get("message")
                .and_then(|message| message.get("content"))
                .and_then(|content| content.as_array())
                .is_some_and(|blocks| {
                    blocks.iter().any(|block| {
                        block.get("type").and_then(|value| value.as_str()) == Some("text")
                            && block.get("text").and_then(|value| value.as_str())
                                == Some(conversation::NO_RESPONSE_REQUESTED)
                    })
                })
        }));
    }

    #[test]
    fn resume_load_preserves_official_restore_metadata_payloads() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        struct RestoreProject(String, Option<PathBuf>, PathBuf);
        impl Drop for RestoreProject {
            fn drop(&mut self) {
                crate::bootstrap::state::switch_session(self.0.clone(), self.1.clone());
                let _ = fs::remove_dir_all(&self.2);
            }
        }
        let fixture_dir = std::env::temp_dir().join(format!("resume-metadata-{}", Uuid::new_v4()));
        fs::create_dir_all(&fixture_dir).unwrap();
        let _restore = RestoreProject(
            crate::bootstrap::state::get_session_id(),
            crate::bootstrap::state::get_session_project_dir(),
            fixture_dir.clone(),
        );
        crate::bootstrap::state::switch_session(
            Uuid::new_v4().to_string(),
            Some(fixture_dir.clone()),
        );
        let session_id = "session-meta";
        let path = fixture_dir.join(format!("{session_id}.jsonl"));
        let entries = vec![
            json!({
                "type": "user",
                "uuid": "u1",
                "parentUuid": null,
                "sessionId": session_id,
                "cwd": "/transcript-project",
                "agentName": "TranscriptAgent",
                "timestamp": "2026-06-13T13:40:30.000Z",
                "message": {"role": "user", "content": "hello"}
            }),
            json!({
                "type": "attachment",
                "uuid": "skill-state-1",
                "parentUuid": "u1",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:40:30.250Z",
                "attachment": {
                    "type": "invoked_skills",
                    "skills": [{"name": "review", "path": "/skills/review", "content": "Use review rules."}]
                }
            }),
            json!({
                "type": "attachment",
                "uuid": "skill-listing-1",
                "parentUuid": "skill-state-1",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:40:30.500Z",
                "attachment": {"type": "skill_listing", "content": "review"}
            }),
            json!({
                "type": "assistant",
                "uuid": "a1",
                "parentUuid": "skill-listing-1",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:40:31.000Z",
                "message": {"id": "msg-1", "role": "assistant", "content": [{"type": "text", "text": "hi"}]}
            }),
            json!({
                "type": "assistant",
                "uuid": "a2",
                "parentUuid": "a1",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:40:32.000Z",
                "message": {"id": "msg-tools", "role": "assistant", "content": [
                    {"type": "tool_use", "id": "toolu_read", "name": "Read", "input": {"file_path": "src/lib.rs"}},
                    {"type": "tool_use", "id": "toolu_write", "name": "Write", "input": {"file_path": "README.md", "content": "updated readme"}},
                    {"type": "tool_use", "id": "toolu_bash", "name": "Bash", "input": {"command": "FOO=bar sudo git status"}},
                    {"type": "tool_use", "id": "toolu_todo", "name": "TodoWrite", "input": {"todos": [{"content": "restore task", "status": "pending", "activeForm": "Restoring task"}]}}
                ]}
            }),
            json!({
                "type": "user",
                "uuid": "u-tools",
                "parentUuid": "a2",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:40:33.000Z",
                "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_read", "content": "     1→fn main() {}\n<system-reminder>ignore</system-reminder>     2\tprintln!();", "is_error": false},
                    {"type": "tool_result", "tool_use_id": "toolu_write", "content": "ok", "is_error": false},
                    {"type": "tool_result", "tool_use_id": "toolu_bash", "content": "git status", "is_error": false},
                    {"type": "tool_result", "tool_use_id": "toolu_todo", "content": "ok", "is_error": false}
                ]}
            }),
            json!({
                "type": "file-history-snapshot",
                "messageId": "u1",
                "snapshot": {"messageId": "file-state", "paths": ["old.rs"]}
            }),
            json!({
                "type": "file-history-snapshot",
                "messageId": "a1",
                "isSnapshotUpdate": true,
                "snapshot": {"messageId": "file-state", "paths": ["new.rs"]}
            }),
            json!({
                "type": "attribution-snapshot",
                "messageId": "attr-1",
                "snapshot": {"entries": [{"path": "src/lib.rs", "author": "dev"}]}
            }),
            json!({
                "type": "attribution-snapshot",
                "messageId": "attr-1",
                "snapshot": {"entries": [{"path": "src/lib.rs", "author": "dev-latest"}]}
            }),
            json!({
                "type": "content-replacement",
                "sessionId": session_id,
                "replacements": [{"toolUseId": "toolu_1", "path": "big.txt"}]
            }),
            json!({
                "type": "marble-origami-commit",
                "sessionId": "other-session",
                "commit": "ignored"
            }),
            json!({
                "type": "marble-origami-commit",
                "sessionId": session_id,
                "commit": "kept"
            }),
            json!({
                "type": "marble-origami-snapshot",
                "sessionId": session_id,
                "snapshot": {"state": "current"}
            }),
            json!({"type": "custom-title", "sessionId": session_id, "customTitle": "Saved title"}),
            json!({"type": "tag", "sessionId": session_id, "tag": "work"}),
            json!({"type": "agent-name", "sessionId": session_id, "agentName": "ReviewBot"}),
            json!({"type": "agent-color", "sessionId": session_id, "agentColor": "blue"}),
            json!({"type": "agent-setting", "sessionId": session_id, "agentSetting": "reviewer"}),
            json!({"type": "mode", "sessionId": session_id, "mode": "normal"}),
            json!({"type": "worktree-state", "sessionId": session_id, "worktreeSession": {"worktreePath": "/repo-wt", "originalCwd": "/repo"}}),
            json!({"type": "pr-link", "sessionId": session_id, "prNumber": 42, "prUrl": "https://example.test/pr/42", "prRepository": "repo"}),
        ];
        let contents = entries
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&path, format!("{contents}\n")).unwrap();

        let loaded = load_full_log(&listed(&path, session_id));
        // getLastSessionLog -> convertToLogOption deliberately omits the
        // richer loadFullLog fields; preserve its first-message fields too.
        let direct = load_resolved_arg(ResolvedResume {
            session_id: session_id.to_string(),
            entrypoint: ResumeEntrypoint::SlashCommandSessionId,
            source: ResumeLogSource::SessionId,
        })
        .unwrap();
        assert_eq!(direct.project_path.as_deref(), Some("/transcript-project"));
        assert_eq!(
            direct.metadata.agent_name.as_deref(),
            Some("TranscriptAgent")
        );
        assert_eq!(direct.metadata.agent_color, None);
        assert_eq!(direct.metadata.mode, None);
        assert_eq!(direct.metadata.pr_number, None);
        assert_eq!(direct.metadata.pr_url, None);
        assert_eq!(direct.metadata.pr_repository, None);
        assert_eq!(direct.metadata.agent_setting.as_deref(), Some("reviewer"));
        assert_eq!(direct.metadata.custom_title.as_deref(), Some("Saved title"));
        assert_eq!(direct.metadata.tag.as_deref(), Some("work"));
        assert_eq!(
            direct.metadata.worktree_session,
            loaded.metadata.worktree_session
        );
        // Absence remains absent even when the index and standalone metadata
        // contain values; it is not a request for fallback to those values.
        let mut without_first_fields = entries.clone();
        without_first_fields[0]
            .as_object_mut()
            .unwrap()
            .remove("cwd");
        without_first_fields[0]
            .as_object_mut()
            .unwrap()
            .remove("agentName");
        without_first_fields.extend([
            json!({"type":"agent-setting","sessionId":"requested-id","agentSetting":"requested-agent"}),
            json!({"type":"content-replacement","sessionId":"requested-id","replacements":[{"toolUseId":"requested-tool","path":"requested.txt"}]}),
            json!({"type":"worktree-state","sessionId":"requested-id","worktreeSession":{"worktreePath":"/requested-wt"}}),
            json!({"type":"marble-origami-commit","sessionId":"requested-id","commit":"requested-commit"}),
            json!({"type":"marble-origami-snapshot","sessionId":"requested-id","snapshot":{"state":"requested"}}),
        ]);
        fs::write(
            &path,
            without_first_fields
                .iter()
                .map(serde_json::Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        fs::copy(&path, fixture_dir.join("requested-id.jsonl")).unwrap();
        let absent = load_resolved_arg(ResolvedResume {
            session_id: "requested-id".to_string(),
            entrypoint: ResumeEntrypoint::SlashCommandSessionId,
            source: ResumeLogSource::SessionId,
        })
        .unwrap();
        assert_eq!(absent.project_path, None);
        assert_eq!(absent.metadata.agent_name, None);
        assert_eq!(absent.metadata.session_id.as_deref(), Some("requested-id"));
        assert_eq!(
            absent.metadata.agent_setting.as_deref(),
            Some("requested-agent")
        );
        assert_eq!(
            absent.metadata.content_replacements[0]["toolUseId"],
            "requested-tool"
        );
        assert_eq!(
            absent.metadata.worktree_session.as_ref().unwrap()["worktreePath"],
            "/requested-wt"
        );
        assert_eq!(absent.metadata.context_collapse_commits.len(), 1);
        assert_eq!(
            absent.metadata.context_collapse_commits[0]["commit"],
            "requested-commit"
        );
        assert_eq!(
            absent.metadata.context_collapse_snapshot.as_ref().unwrap()["sessionId"],
            "requested-id"
        );
        assert_eq!(absent.metadata.custom_title.as_deref(), Some("Saved title"));
        assert_eq!(absent.metadata.tag.as_deref(), Some("work"));
        let _ = fs::remove_file(&path);
        let metadata = loaded.metadata;

        assert_eq!(metadata.session_id.as_deref(), Some(session_id));
        assert_eq!(metadata.file_history_snapshots.len(), 1);
        assert_eq!(
            metadata.file_history_snapshots[0]
                .get("paths")
                .and_then(|value| value.as_array())
                .and_then(|paths| paths.first())
                .and_then(|value| value.as_str()),
            Some("new.rs")
        );
        assert_eq!(metadata.attribution_snapshots.len(), 1);
        assert_eq!(
            metadata.attribution_snapshots[0]
                .get("messageId")
                .and_then(|value| value.as_str()),
            Some("attr-1")
        );
        assert_eq!(
            metadata.attribution_snapshots[0]
                .pointer("/snapshot/entries/0/author")
                .and_then(|value| value.as_str()),
            Some("dev-latest")
        );
        assert_eq!(metadata.content_replacements.len(), 1);
        assert_eq!(
            metadata.content_replacements[0]
                .get("toolUseId")
                .and_then(|value| value.as_str()),
            Some("toolu_1")
        );
        assert_eq!(metadata.context_collapse_commits.len(), 1);
        assert_eq!(
            metadata.context_collapse_commits[0]
                .get("commit")
                .and_then(|value| value.as_str()),
            Some("kept")
        );
        assert!(metadata.context_collapse_snapshot.is_some());
        assert!(metadata.skill_restore.suppress_next_skill_listing);
        assert_eq!(metadata.skill_restore.invoked_skills.len(), 1);
        assert_eq!(metadata.skill_restore.invoked_skills[0].name, "review");
        assert_eq!(
            metadata.skill_restore.invoked_skills[0].path,
            "/skills/review"
        );
        // The read-file state is extracted by each consumer, not here.
        assert_eq!(metadata.bash_tools, vec!["git".to_string()]);
        assert_eq!(metadata.todos.len(), 1);
        assert_eq!(
            metadata.todos[0]
                .get("content")
                .and_then(|value| value.as_str()),
            Some("restore task")
        );
        assert_eq!(
            metadata.todos[0]
                .get("activeForm")
                .and_then(|value| value.as_str()),
            Some("Restoring task")
        );
        assert_eq!(metadata.custom_title.as_deref(), Some("Saved title"));
        assert_eq!(metadata.tag.as_deref(), Some("work"));
        assert_eq!(metadata.agent_name.as_deref(), Some("ReviewBot"));
        assert_eq!(metadata.agent_color.as_deref(), Some("blue"));
        assert_eq!(metadata.agent_setting.as_deref(), Some("reviewer"));
        assert_eq!(metadata.mode.as_deref(), Some("normal"));
        assert!(metadata.worktree_session.is_some());
        assert_eq!(metadata.pr_number, Some(42));
        assert_eq!(
            metadata.pr_url.as_deref(),
            Some("https://example.test/pr/42")
        );
        assert_eq!(metadata.pr_repository.as_deref(), Some("repo"));
        assert_eq!(
            metadata.full_path.as_deref(),
            Some(path.to_string_lossy().as_ref())
        );
    }
    /// CC `--continue` (`conversationRecovery.ts:487-506` → `loadMessageLogs`,
    /// `sessionStorage.ts:2560-2561`) lists only the original cwd's project
    /// directory: a newer session from another worktree of the same repository
    /// is not continued.
    #[test]
    fn continue_reads_only_the_original_cwd_project_dir_like_official() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!("resume-continue-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let main = root.join("main");
        let worktree = root.join("wt");
        fs::create_dir_all(&main).unwrap();
        // Keep the host's git configuration, hooks and repository variables out.
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args([
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .args(args)
                .current_dir(&main)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "--quiet"]);
        git(&["commit", "--quiet", "--allow-empty", "-m", "init"]);
        git(&[
            "worktree",
            "add",
            "--quiet",
            worktree.to_str().unwrap(),
            "-b",
            "wt",
        ]);
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("config"));
        let _project = PinnedProjectDir::at(&main);

        let write = |project: &Path, id: &str, seconds: u64| {
            let path = session_storage::get_session_file_path(project.to_str().unwrap(), id);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let row = json!({"type":"user","uuid":format!("{id}-user"),"parentUuid":null,
                "sessionId":id,"cwd":project,"timestamp":"2026-10-29T01:00:00Z",
                "message":{"role":"user","content":"continue me"}});
            fs::write(&path, format!("{row}\n")).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
                .unwrap();
        };
        let own = Uuid::new_v4().to_string();
        let other = Uuid::new_v4().to_string();
        write(&main, &own, 1_700_000_000);
        write(&worktree, &other, 1_800_000_000);

        let main_path = main.to_str().unwrap();
        // The same-repo listing the picker uses (`loadSameRepoMessageLogs`)
        // does see the other worktree's newer session.
        let same_repo =
            session_storage::load_same_repo_message_logs(&get_worktree_paths(main_path))
                .first()
                .and_then(|log| log.session_id.clone());
        let continued = load_for_continue().map(|target| target.session_id);
        let _ = fs::remove_dir_all(&root);

        assert_eq!(same_repo.as_deref(), Some(other.as_str()));
        assert_eq!(continued.unwrap(), own);
    }

    #[test]
    fn resume_direct_lookup_and_empty_list_match_official_entrypoints() {
        // commands/resume/resume.tsx:252-293 vs conversationRecovery.ts:520;
        // sessionStorage.ts:3830 resolves UUIDs against the ACTIVE project dir.
        let _env = TEST_ENV_LOCK.lock().unwrap();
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
            load_for_arg(cwd, &id),
            Err(ResumeError::NoConversations)
        ));
        let cli = load_for_cli_resume(cwd, &id).unwrap();
        assert_eq!(cli.project_path.as_deref(), Some("/restored-cwd"));
        assert_eq!(cli.entries[0]["uuid"], "direct-message");
        assert_eq!(cli.entrypoint, Some(ResumeEntrypoint::CliFlag));
        let listed_id = Uuid::new_v4().to_string();
        let listed = session_storage::get_session_file_path(cwd, &listed_id);
        std::fs::create_dir_all(listed.parent().unwrap()).unwrap();
        let listed_row = json!({"type":"user","uuid":"listed-message","parentUuid":null,
            "sessionId":listed_id,"cwd":cwd,"timestamp":"2026-09-12T01:00:00Z",
            "message":{"role":"user","content":"indexed transcript"}});
        std::fs::write(listed, format!("{listed_row}\n")).unwrap();
        let direct = load_for_arg(cwd, &id).unwrap();
        assert_eq!(direct.entries[0]["uuid"], "direct-message");
        assert_eq!(
            direct.metadata.full_path,
            Some(
                session_storage::get_session_file_path(cwd, &id)
                    .display()
                    .to_string()
            )
        );
        assert_ne!(
            direct.metadata.full_path,
            Some(active.join(format!("{id}.jsonl")).display().to_string()),
            "CC sessionStorage.ts:3918 returns original-cwd fullPath separately from loadSessionFile's active directory"
        );
        assert_eq!(direct.project_path.as_deref(), Some("/restored-cwd"));
        let invalid_id = Uuid::new_v4().to_string();
        std::fs::write(active.join(format!("{invalid_id}.jsonl")), "{}\n").unwrap();
        assert!(
            matches!(
                load_for_arg(cwd, &invalid_id),
                Err(ResumeError::SessionNotFound { .. })
            ),
            "a file without a resumable log continues to the title/not-found branch"
        );
        let indexed = load_for_arg(cwd, &listed_id).unwrap();
        assert_eq!(indexed.entries[0]["uuid"], "listed-message");
    }
    #[test]
    fn resume_preserves_original_plan_messages_before_deserialization_matches_official() {
        // conversationRecovery.ts:540–556 recovers from log.messages before
        // deserializeMessages filters unresolved ExitPlanMode tool_use blocks.
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!("resume-plan-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _project = PinnedProjectDir::at(&root);
        let _remote = EnvVarGuard::set("CLAUDE_CODE_ENVIRONMENT_KIND", "byoc");
        let _simple = EnvVarGuard::set("CLAUDE_CODE_SIMPLE", "1");
        struct Restore(String, Option<PathBuf>, PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::bootstrap::state::switch_session(self.0.clone(), self.1.clone());
                crate::utils::plans::clear_plans_directory_cache();
                let _ = fs::remove_dir_all(&self.2);
            }
        }
        let _restore = Restore(
            crate::bootstrap::state::get_session_id(),
            crate::bootstrap::state::get_session_project_dir(),
            root.clone(),
        );
        crate::bootstrap::state::switch_session(Uuid::new_v4().to_string(), None);
        crate::utils::plans::clear_plans_directory_cache();
        let id = Uuid::new_v4().to_string();
        let path = session_storage::get_session_file_path(root.to_str().unwrap(), &id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let entries = [
            json!({"type":"user","uuid":"u","sessionId":id,"slug":"interrupted-plan",
                "cwd":root,"parentUuid":null,"timestamp":"2026-09-12T01:00:00Z",
                "message":{"role":"user","content":"plan"}}),
            json!({"type":"assistant","uuid":"a","sessionId":id,"slug":"interrupted-plan",
                "cwd":root,"parentUuid":"u","timestamp":"2026-09-12T01:00:01Z",
                "message":{"role":"assistant","content":[{"type":"tool_use","id":"pending",
                    "name":"ExitPlanMode","input":{"plan":"must survive interrupted permission"}}]}}),
        ];
        fs::write(
            path,
            entries
                .iter()
                .map(|row| format!("{row}\n"))
                .collect::<String>(),
        )
        .unwrap();
        let target = load_for_cli_resume(root.to_str().unwrap(), &id).unwrap();
        assert!(!target.entries.iter().any(|row| row["uuid"] == "a"));
        assert!(
            target
                .metadata
                .original_messages
                .as_ref()
                .unwrap()
                .iter()
                .any(|row| row["uuid"] == "a")
        );
        let plan_path = root.join("plans/interrupted-plan.md");
        assert!(!plan_path.exists());
        crate::utils::conversation_recovery::load_conversation_for_resume(&target).unwrap();
        assert_eq!(
            fs::read_to_string(plan_path).unwrap(),
            "must survive interrupted permission"
        );
        assert_eq!(
            crate::utils::plans::get_plan_slug(Some(&id)),
            "interrupted-plan"
        );
        crate::utils::plans::clear_plan_slug(Some(&id));
    }

    fn write_rows(rows: &[serde_json::Value]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("cometix-full-log-{}.jsonl", Uuid::new_v4()));
        let lines = rows
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&path, format!("{lines}\n")).unwrap();
        path
    }

    /// CC `loadFullLog` (`sessionStorage.ts:2982-2996`): with no
    /// user/assistant leaf the listed lite log comes back as it is, so a
    /// session holding only metadata (`/color red`, then exit) resumes with
    /// the listing's title and no agent color, mode or worktree.
    #[test]
    fn load_full_log_without_a_leaf_keeps_only_the_listed_fields() {
        let id = "listed-session";
        let path = write_rows(&[
            json!({"type": "custom-title", "sessionId": id, "customTitle": "File title"}),
            json!({"type": "agent-color", "sessionId": id, "agentColor": "red"}),
            json!({"type": "mode", "sessionId": id, "mode": "coordinator"}),
            json!({"type": "worktree-state", "sessionId": id,
                "worktreeSession": {"worktreePath": "/wt", "originalCwd": "/repo"}}),
            json!({"type": "content-replacement", "sessionId": id,
                "replacements": [{"toolUseId": "t", "path": "p"}]}),
            json!({"type": "system", "uuid": "s1", "parentUuid": null, "sessionId": id,
                "subtype": "informational", "content": "note",
                "timestamp": "2026-11-02T00:00:00.000Z"}),
        ]);
        let mut log = listed(&path, id);
        log.custom_title = Some("Listed title".to_string());
        log.tag = Some("listed-tag".to_string());

        let loaded = load_full_log(&log);
        let pathless = load_full_log(&LogOption {
            full_path: None,
            ..log.clone()
        });
        fs::remove_file(&path).ok();

        for loaded in [&loaded, &pathless] {
            assert!(loaded.entries.is_empty());
            let metadata = &loaded.metadata;
            assert_eq!(metadata.session_id.as_deref(), Some(id));
            assert_eq!(metadata.custom_title.as_deref(), Some("Listed title"));
            assert_eq!(metadata.tag.as_deref(), Some("listed-tag"));
            assert_eq!(metadata.agent_color, None);
            assert_eq!(metadata.mode, None);
            assert_eq!(metadata.worktree_session, None);
            assert!(metadata.content_replacements.is_empty());
        }
        assert_eq!(loaded.metadata.full_path, Some(path.display().to_string()));
        assert_eq!(pathless.metadata.full_path, None);
    }

    /// CC `loadFullLog` (`sessionStorage.ts:3002-3050`): the session-scoped
    /// maps are read by the leaf's session ID; a leaf without one keeps the
    /// listed fields and drops the collapse state. The resumed ID is the
    /// listed log's own (`getSessionIdFromLog`).
    #[test]
    fn load_full_log_reads_metadata_by_the_leaf_session_id() {
        let rows = |leaf_session: Option<&str>| {
            let mut user = json!({"type": "user", "uuid": "u1", "parentUuid": null,
                "timestamp": "2026-11-02T00:00:00.000Z",
                "message": {"role": "user", "content": "hello"}});
            if let Some(session) = leaf_session {
                user["sessionId"] = json!(session);
            }
            vec![
                user,
                json!({"type": "custom-title", "sessionId": "leaf", "customTitle": "Leaf title"}),
                json!({"type": "agent-color", "sessionId": "leaf", "agentColor": "blue"}),
                json!({"type": "marble-origami-commit", "sessionId": "leaf", "commit": "c"}),
            ]
        };
        let mut log = listed(&write_rows(&rows(Some("leaf"))), "listed");
        log.custom_title = Some("Listed title".to_string());
        let by_leaf = load_full_log(&log);
        fs::remove_file(log.full_path.as_ref().unwrap()).ok();
        log.full_path = Some(write_rows(&rows(None)));
        let no_leaf_session = load_full_log(&log);
        fs::remove_file(log.full_path.as_ref().unwrap()).ok();

        assert!(!by_leaf.entries.is_empty());
        assert_eq!(by_leaf.metadata.session_id.as_deref(), Some("listed"));
        assert_eq!(by_leaf.metadata.custom_title.as_deref(), Some("Leaf title"));
        assert_eq!(by_leaf.metadata.agent_color.as_deref(), Some("blue"));
        assert_eq!(by_leaf.metadata.context_collapse_commits.len(), 1);

        assert!(!no_leaf_session.entries.is_empty());
        assert_eq!(
            no_leaf_session.metadata.custom_title.as_deref(),
            Some("Listed title")
        );
        assert_eq!(no_leaf_session.metadata.agent_color, None);
        assert!(no_leaf_session.metadata.context_collapse_commits.is_empty());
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
        assert!(matches!(resolved.source, ResumeLogSource::LogOption(_)));
    }
}
