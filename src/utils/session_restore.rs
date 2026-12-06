//! Resume restore pipeline.
//! Maps to official `utils/sessionRestore.ts`: shared CLI startup and
//! in-session `/resume` state derivation, session identity switching, metadata
//! restoration, and non-fork transcript adoption.

use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

const TODO_WRITE_TOOL_NAME: &str = "TodoWrite";

/// Everything `restoreSessionStateFromLog` reconstructs, carried as one value.
///
/// Rust-only aggregate, no CC counterpart type: upstream restores each of these
/// into its own module-level store, so there is nothing to name. It lives here
/// because this module produces it (`:369`) and because most of its field types
/// are declared right below — parking it in `state/` gave the aggregate a home
/// in a family whose CC original never mentions it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResumeRestoreStores {
    pub session_id: Option<String>,
    pub project_path: Option<String>,
    pub entrypoint: Option<crate::types::command::ResumeEntrypoint>,
    pub turn_interruption_state: Option<crate::utils::conversation::TurnInterruptionState>,
    /// In-memory counterpart of official AppState.fileHistory restored by
    /// `restoreSessionStateFromLog`. Cometix does not copy backup files or
    /// write file-history records in this UI-only phase.
    pub file_history: Option<RestoredFileHistoryState>,
    /// Commit attribution payloads are ant-only upstream; keep the restored
    /// snapshots available without enabling git attribution side effects.
    pub attribution_snapshots: Vec<serde_json::Value>,
    /// Always replaced on resume, including empty inputs, to avoid stale
    /// context-collapse state leaking from the previous session.
    pub context_collapse: RestoredContextCollapseState,
    pub read_file_state: Vec<crate::utils::query_helpers::ReadFileStateEntry>,
    pub bash_tools: Vec<String>,
    /// Official SDK/non-interactive restore stores TodoWrite state by session
    /// id. Interactive Cometix only exposes this as an in-memory seam.
    pub todos_by_session: std::collections::BTreeMap<String, Vec<serde_json::Value>>,
    pub standalone_agent_context: Option<RestoredStandaloneAgentContext>,
    pub agent_setting: Option<String>,
    pub custom_title: Option<String>,
    pub tag: Option<String>,
    pub mode: Option<String>,
    pub worktree_session: Option<serde_json::Value>,
    pub pr_number: Option<u64>,
    pub pr_url: Option<String>,
    pub pr_repository: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RestoredFileHistoryState {
    /// Mirrors official `FileHistoryState.snapshots`. Backup paths are copied
    /// from the transcript payload and shortened relative to the restored cwd
    /// when possible; backup files are never copied or created here.
    pub snapshots: Vec<Value>,
    /// Deterministic Vec counterpart of official `trackedFiles: Set<string>`.
    pub tracked_files: Vec<String>,
    pub snapshot_sequence: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RestoredContextCollapseState {
    /// Mirrors official context-collapse persisted commit entries. The store is
    /// reset from the payload on every resume, even when this vector is empty.
    pub commits: Vec<Value>,
    pub snapshot: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoredStandaloneAgentContext {
    pub name: String,
    pub color: Option<String>,
}

/// Maps to: CC `utils/sessionRestore.ts:295-324` `ResumeLoadResult`.
/// `renderable_messages` is the documented retained-render projection of the
/// same official `messages` array.
#[derive(Clone, Debug, PartialEq)]
pub struct ResumeLoadResult {
    pub messages: Arc<Vec<crate::types::message::Message>>,
    pub renderable_messages: Arc<Vec<crate::types::message::RenderableMessage>>,
    /// The same messages as transcript JSON. The read-file and bash-tool
    /// extraction reads these: a round trip of the typed messages fills in
    /// timestamps and tool-result content the transcript never had.
    pub entries: Vec<Value>,
    pub turn_interruption_state: crate::utils::conversation::TurnInterruptionState,
    pub file_history_snapshots: Vec<Value>,
    pub attribution_snapshots: Vec<Value>,
    pub content_replacements: Vec<Value>,
    pub context_collapse_commits: Vec<Value>,
    pub context_collapse_snapshot: Option<Value>,
    pub session_id: Option<String>,
    /// Rust storage/launcher payload retained beside the official fields.
    pub project_path: Option<String>,
    pub entrypoint: Option<crate::types::command::ResumeEntrypoint>,
    pub agent_name: Option<String>,
    pub agent_color: Option<String>,
    pub agent_setting: Option<String>,
    pub custom_title: Option<String>,
    pub tag: Option<String>,
    pub mode: Option<String>,
    pub worktree_session: Option<Value>,
    pub pr_number: Option<u64>,
    pub pr_url: Option<String>,
    pub pr_repository: Option<String>,
    pub full_path: Option<String>,
    /// Rust typed restore-store payloads derived at the same load boundary.
    pub read_file_state: Vec<crate::utils::query_helpers::ReadFileStateEntry>,
    pub bash_tools: Vec<String>,
    pub todos: Vec<Value>,
}

/// Maps to: CC `utils/sessionRestore.ts:267-286` `ProcessedResume`.
/// Large immutable launch arrays are Arc-backed and cloned by reference.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcessedResume {
    pub messages: Arc<Vec<crate::types::message::Message>>,
    pub renderable_messages: Arc<Vec<crate::types::message::RenderableMessage>>,
    pub file_history_snapshots: Option<Arc<Vec<crate::utils::file_history::FileHistorySnapshot>>>,
    pub content_replacements:
        Option<Arc<Vec<crate::utils::tool_result_storage::ContentReplacementRecord>>>,
    pub agent_name: Option<Arc<str>>,
    pub agent_color: Option<Arc<str>>,
    pub restored_agent_def: Option<Arc<crate::tools::agent_tool::load_agents_dir::AgentDefinition>>,
    pub agent_definitions: Arc<crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult>,
    pub resume_restore_stores: Arc<ResumeRestoreStores>,
    /// CC `initialMessages[0].teamName` / `.agentName` — the transcript
    /// stamp (`sessionStorage.ts:1043-1044`) the loaded first message still
    /// carries (`removeExtraFields` keeps it), which
    /// `useSwarmInitialization.ts:40-48` reads to tell a resumed teammate
    /// session. Rust's typed `Message` has no stamp fields, so it rides here
    /// from the first transcript entry.
    pub first_message_team_info: crate::utils::session_storage::TeamInfo,
    restored_file_history: Option<Arc<crate::utils::file_history::FileHistoryState>>,
}

impl ProcessedResume {
    /// Maps to: CC `processResumedConversation`'s `initialState`
    /// (`utils/sessionRestore.ts:543-549`, in the result `:534-550`) before
    /// `launchRepl`. It writes
    /// AppState only, so it can run inside an updater; the bootstrap writes
    /// were made when the resume was processed (`restore_agent_from_session`).
    pub fn apply_to_app_state(&self, state: &mut crate::state::app_state_store::AppState) {
        state.agent_definitions = self.agent_definitions.clone();
        state.agent = self
            .restored_agent_def
            .as_ref()
            .map(|agent| agent.agent_type.clone());
        state.standalone_agent_context =
            self.resume_restore_stores.standalone_agent_context.clone();
        if let Some(file_history) = self.restored_file_history.as_ref() {
            state.file_history = file_history.clone();
        }
    }
}

/// Maps to: CC `utils/sessionRestore.ts:200-242` `restoreAgentFromSession`,
/// including its `setMainThreadAgentType` writes and the resumed agent's
/// model override (`:232-239`). The override is bootstrap state, not
/// AppState: the REPL's model is `useMainLoopModel()` (`REPL.tsx:1036`),
/// which reads AppState only, so in CC a resumed agent's model reaches
/// `getMainLoopModel()`'s readers (the headless engine, teammate spawns) but
/// not the REPL's queries — none of CC's three resume paths write
/// `mainLoopModel`.
pub fn restore_agent_from_session(
    agent_setting: Option<&str>,
    current_agent_definition: Option<
        Arc<crate::tools::agent_tool::load_agents_dir::AgentDefinition>,
    >,
    agent_definitions: &crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult,
) -> (
    Option<Arc<crate::tools::agent_tool::load_agents_dir::AgentDefinition>>,
    Option<String>,
) {
    if let Some(current) = current_agent_definition {
        return (Some(current), None);
    }
    // A session without an agent clears any stale main-thread type (`:213-217`).
    let Some(agent_setting) = agent_setting.filter(|setting| !setting.is_empty()) else {
        crate::bootstrap::state::set_main_thread_agent_type(None);
        return (None, None);
    };
    let Some(resumed_agent) = agent_definitions
        .active_agents
        .iter()
        .find(|agent| agent.agent_type == agent_setting)
        .cloned()
        .map(Arc::new)
    else {
        crate::utils::debug::log_for_debugging(&format!(
            "Resumed session had agent \"{agent_setting}\" but it is no longer available. Using default behavior."
        ));
        crate::bootstrap::state::set_main_thread_agent_type(None);
        return (None, None);
    };
    crate::bootstrap::state::set_main_thread_agent_type(Some(resumed_agent.agent_type.clone()));

    // `:232-239`: the agent's model, unless one was specified; both
    // truthiness tests are JS's, so an empty string counts as none.
    let override_set = matches!(
        crate::bootstrap::state::get_main_loop_model_override(),
        Some(Some(model)) if !model.is_empty()
    );
    if !override_set {
        if let Some(model) = resumed_agent
            .model
            .as_deref()
            .filter(|model| !model.is_empty() && *model != "inherit")
        {
            crate::bootstrap::state::set_main_loop_model_override(Some(Some(
                crate::utils::model::model::parse_user_specified_model(model),
            )));
        }
    }

    let agent_type = resumed_agent.agent_type.clone();
    (Some(resumed_agent), Some(agent_type))
}

fn append_resume_system_warning(
    model_messages: &mut Vec<crate::types::message::Message>,
    renderable_messages: &mut Vec<crate::types::message::RenderableMessage>,
    warning: String,
) {
    let uuid = uuid::Uuid::new_v4().to_string();
    let message = crate::types::message::SystemMessage::informational_with_uuid(
        uuid.clone(),
        warning,
        crate::types::message::SystemMessageLevel::Warning,
    );
    model_messages.push(crate::types::message::Message::System(message.clone()));
    renderable_messages.push(crate::types::message::RenderableMessage {
        uuid,
        kind: crate::types::message::RenderableMessageKind::System(message),
    });
}

/// Maps to: CC `utils/sessionRestore.ts:317-366` `restoreWorktreeForResume(...)`.
///
/// `Err` is `setCwd`'s throw, which CC lets escape to the resume caller.
pub fn restore_worktree_for_resume(worktree_session: Option<&Value>) -> Result<(), String> {
    if let Some(fresh) = crate::utils::worktree::get_current_worktree_session() {
        crate::utils::session_storage::save_worktree_state(
            crate::utils::worktree::worktree_session_to_persisted_json(&fresh),
        );
        return Ok(());
    }

    let Some(worktree_session) = worktree_session.filter(|value| !value.is_null()) else {
        return Ok(());
    };
    let Ok(worktree_session) =
        serde_json::from_value::<crate::utils::worktree::WorktreeSession>(worktree_session.clone())
    else {
        return Ok(());
    };
    if std::env::set_current_dir(&worktree_session.worktree_path).is_err() {
        // Preserve CC's tri-state: JSON null means the persisted worktree was
        // exited, while Rust None means this field was never touched.
        crate::utils::session_storage::save_worktree_state(Value::Null);
        return Ok(());
    }

    // CC `:352-353`: `setCwd(worktreePath)`, then `setOriginalCwd(getCwd())`
    // takes the realpath'd value. projectRoot is intentionally NOT set here
    // (`:354-358`).
    crate::utils::shell::set_cwd(Path::new(&worktree_session.worktree_path), None)?;
    crate::bootstrap::state::set_original_cwd(crate::utils::cwd::get_cwd());
    crate::utils::worktree::restore_worktree_session(Some(worktree_session));
    // The /resume slash command calls this mid-session after caches have been
    // populated against the old cwd. Cheap no-ops for the CLI-flag path
    // (caches aren't populated yet there). Maps to: CC `:359-365`.
    crate::utils::claudemd::clear_memory_file_caches();
    crate::constants::system_prompt_sections::clear_system_prompt_sections();
    crate::utils::plans::clear_plans_directory_cache();
    Ok(())
}

/// Maps to: CC `utils/sessionRestore.ts:368-400` `exitRestoredWorktree()`.
///
/// `Err` is `setCwd`'s throw, which CC lets escape to the `/resume` caller.
pub fn exit_restored_worktree() -> Result<(), String> {
    let Some(current) = crate::utils::worktree::get_current_worktree_session() else {
        return Ok(());
    };
    crate::utils::worktree::restore_worktree_session(None);
    // Worktree state changed, so cached prompt sections that reference it are
    // stale whether or not chdir succeeds below. Maps to: CC `:383-388`.
    crate::utils::claudemd::clear_memory_file_caches();
    crate::constants::system_prompt_sections::clear_system_prompt_sections();
    crate::utils::plans::clear_plans_directory_cache();
    if std::env::set_current_dir(&current.original_cwd).is_err() {
        // Original dir is gone (rare). Stay put — restoreWorktreeForResume
        // will cd into the target worktree next if there is one.
        return Ok(());
    }
    crate::utils::shell::set_cwd(Path::new(&current.original_cwd), None)?;
    crate::bootstrap::state::set_original_cwd(crate::utils::cwd::get_cwd());
    Ok(())
}

/// The `teamName` / `agentName` stamp on the first loaded message — CC
/// `useSwarmInitialization.ts:40-48` reads `initialMessages[0].teamName` /
/// `.agentName` (`'teamName' in firstMessage ? … : undefined`). `entries` are
/// the deserialized messages as transcript JSON, the same order and the same
/// first message as the typed ones.
fn first_message_team_info(entries: &[Value]) -> crate::utils::session_storage::TeamInfo {
    let first = entries.first();
    let field = |key: &str| {
        first
            .and_then(|entry| entry.get(key))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    };
    crate::utils::session_storage::TeamInfo {
        team_name: field("teamName"),
        agent_name: field("agentName"),
    }
}

/// Maps to: CC `utils/sessionRestore.ts:409-545`
/// `processResumedConversation` for the non-fork interactive path.
///
/// Rust-owned cost counters, session identity, metadata, worktree chdir, and
/// file adoption are live; model-usage context enrichment and resume telemetry remain seams.
pub fn process_resumed_conversation(
    mut result: ResumeLoadResult,
    current_agent_definition: Option<
        Arc<crate::tools::agent_tool::load_agents_dir::AgentDefinition>,
    >,
    mut agent_definitions: Arc<crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult>,
) -> Result<ProcessedResume, String> {
    // `if (feature('COORDINATOR_MODE'))` (`sessionRestore.ts:428`).
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::CoordinatorMode,
    ) && let Some(warning) =
        crate::coordinator::coordinator_mode::match_session_mode(result.mode.as_deref())
    {
        append_resume_system_warning(
            Arc::make_mut(&mut result.messages),
            Arc::make_mut(&mut result.renderable_messages),
            warning,
        );
        let cwd = crate::bootstrap::state::get_original_cwd();
        agent_definitions = Arc::new(
            crate::tools::agent_tool::load_agents_dir::get_agent_definitions_with_overrides(&cwd),
        );
    }

    // `if (sid)` (`sessionRestore.ts:441-442`): a truthy session ID.
    if let Some(session_id) = result.session_id.as_deref().filter(|id| !id.is_empty()) {
        let session_project_dir = result
            .full_path
            .as_deref()
            .and_then(|path| Path::new(path).parent())
            .map(Path::to_path_buf);
        crate::bootstrap::state::switch_session(session_id.to_string(), session_project_dir);
        crate::utils::asciicast::rename_recording_for_session();
        crate::utils::session_storage::reset_session_file_pointer();
        crate::cost_tracker::restore_cost_state_for_session(session_id);
        crate::utils::session_storage::restore_session_metadata(
            &crate::utils::session_storage::SessionMetadataCache {
                session_id: session_id.to_string(),
                custom_title: result.custom_title.clone(),
                tag: result.tag.clone(),
                agent_name: result.agent_name.clone(),
                agent_color: result.agent_color.clone(),
                agent_setting: result.agent_setting.clone(),
                mode: result.mode.clone(),
                worktree_session: result.worktree_session.clone(),
                last_prompt: None,
                pr_number: result.pr_number,
                pr_url: result.pr_url.clone(),
                pr_repository: result.pr_repository.clone(),
            },
        );
        restore_worktree_for_resume(result.worktree_session.as_ref())?;
        // CC writes no message here (`:474-487`): the resume hooks' messages
        // reach the file through the REPL's `useLogMessages`, once the
        // conversation grows past the initial messages (`REPL.tsx:5107`).
        crate::utils::session_storage::adopt_resumed_session_file()
            .map_err(|error| format!("Failed to adopt resumed session {session_id}: {error}"))?;
    }

    // CC restores the read-file state and the bash tools when the REPL mounts
    // (`REPL.tsx:2632` `restoreReadFileState(initialMessages,
    // getOriginalCwd())`, `:2609-2624`), after `restoreWorktreeForResume`
    // above has moved the original cwd into the session's worktree
    // (`sessionRestore.ts:352-353`).
    result.read_file_state = crate::utils::query_helpers::extract_read_files_from_messages(
        &result.entries,
        &crate::bootstrap::state::get_original_cwd()
            .display()
            .to_string(),
        crate::utils::file_state_cache::READ_FILE_STATE_CACHE_SIZE,
    );
    result.bash_tools =
        crate::utils::query_helpers::extract_bash_tools_from_messages(&result.entries);

    Ok(ProcessedResume::from_load_result(
        result,
        current_agent_definition,
        agent_definitions,
    ))
}

impl ProcessedResume {
    /// Rust retained-state carrier construction shared by CC
    /// `utils/sessionRestore.ts#processResumedConversation:461-544` and
    /// `screens/REPL.tsx#resume:2423-2457`. Session switching remains at each
    /// source caller; this boundary only transports restored state to the UI.
    pub(crate) fn from_load_result(
        result: ResumeLoadResult,
        current_agent_definition: Option<
            Arc<crate::tools::agent_tool::load_agents_dir::AgentDefinition>,
        >,
        agent_definitions: Arc<crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult>,
    ) -> Self {
        let file_history_snapshots = result
            .file_history_snapshots
            .iter()
            .filter_map(|snapshot| serde_json::from_value(snapshot.clone()).ok())
            .collect::<Vec<crate::utils::file_history::FileHistorySnapshot>>();
        let content_replacements =
            crate::utils::tool_result_storage::content_replacement_records_from_values(
                &result.content_replacements,
            );
        let (restored_agent_def, _) = restore_agent_from_session(
            result.agent_setting.as_deref(),
            current_agent_definition,
            &agent_definitions,
        );
        let standalone_agent_context = compute_standalone_agent_context(
            result.agent_name.as_deref(),
            result.agent_color.as_deref(),
        );

        let session_id = result.session_id.clone().unwrap_or_default();
        let mut todos_by_session = BTreeMap::new();
        if !result.todos.is_empty() {
            todos_by_session.insert(session_id.clone(), result.todos.clone());
        }
        let resume_restore_stores = Arc::new(ResumeRestoreStores {
            session_id: result.session_id.clone(),
            project_path: result.project_path.clone(),
            entrypoint: result.entrypoint,
            turn_interruption_state: Some(result.turn_interruption_state.clone()),
            file_history: file_history_restore_state_from_log(
                &result.file_history_snapshots,
                result.project_path.as_deref(),
            ),
            attribution_snapshots: result.attribution_snapshots.clone(),
            context_collapse: context_collapse_restore_state_from_log(
                &result.context_collapse_commits,
                result.context_collapse_snapshot.as_ref(),
            ),
            read_file_state: result.read_file_state.clone(),
            bash_tools: result.bash_tools.clone(),
            todos_by_session,
            standalone_agent_context,
            agent_setting: result.agent_setting.clone(),
            custom_title: result.custom_title.clone(),
            tag: result.tag.clone(),
            mode: result.mode.clone(),
            worktree_session: result.worktree_session.clone(),
            pr_number: result.pr_number,
            pr_url: result.pr_url.clone(),
            pr_repository: result.pr_repository.clone(),
        });

        // CC `restoreSessionStateFromLog` (`sessionRestore.ts:103-108`) sets the
        // file history only from non-empty snapshots, so an in-session resume
        // or fork without any keeps the live one. At launch an empty restore
        // equals the initial state (`useFileHistorySnapshotInit`).
        let mut restored_file_history = None;
        if !file_history_snapshots.is_empty() {
            crate::utils::file_history::file_history_restore_state_from_log(
                &file_history_snapshots,
                |state| restored_file_history = Some(Arc::new(state)),
            );
        }

        let first_message_team_info = first_message_team_info(&result.entries);

        ProcessedResume {
            messages: result.messages,
            renderable_messages: result.renderable_messages,
            file_history_snapshots: (!file_history_snapshots.is_empty())
                .then(|| Arc::new(file_history_snapshots)),
            content_replacements: (!content_replacements.is_empty())
                .then(|| Arc::new(content_replacements)),
            agent_name: result.agent_name.as_deref().map(Arc::<str>::from),
            agent_color: result
                .agent_color
                .as_deref()
                .filter(|color| *color != "default")
                .map(Arc::<str>::from),
            restored_agent_def,
            agent_definitions,
            resume_restore_stores,
            first_message_team_info,
            restored_file_history,
        }
    }
}

/// UI-safe counterpart of official `fileHistoryRestoreStateFromLog(...)`.
///
/// This rebuilds only the in-memory state shape used by future query/tool
/// seams. It does not check feature flags, copy backup files, notify IDEs, or
/// write session/file-history records.
///
/// The typed subsystem now lives in `utils::file_history`
/// (`file_history_restore_state_from_log` + `copy_file_history_for_resume`);
/// when resume wiring lands, these raw `Value` snapshots deserialize into
/// `file_history::FileHistorySnapshot` (same camelCase serde shape) and feed
/// `AppState.file_history`.
pub fn file_history_restore_state_from_log(
    file_history_snapshots: &[Value],
    cwd: Option<&str>,
) -> Option<RestoredFileHistoryState> {
    if file_history_snapshots.is_empty() {
        return None;
    }

    let cwd = cwd.filter(|value| !value.is_empty());
    let mut snapshots = Vec::with_capacity(file_history_snapshots.len());
    let mut tracked_files = BTreeSet::new();

    for snapshot in file_history_snapshots {
        let mut restored_snapshot = snapshot.clone();
        if let Some(backups) = restored_snapshot
            .get_mut("trackedFileBackups")
            .and_then(Value::as_object_mut)
        {
            let original_backups = std::mem::take(backups);
            let mut restored_backups = Map::new();
            for (path, backup) in original_backups {
                let tracking_path = maybe_shorten_file_path(&path, cwd);
                tracked_files.insert(tracking_path.clone());
                restored_backups.insert(tracking_path, backup);
            }
            *backups = restored_backups;
        }
        snapshots.push(restored_snapshot);
    }

    Some(RestoredFileHistoryState {
        snapshot_sequence: snapshots.len(),
        snapshots,
        tracked_files: tracked_files.into_iter().collect(),
    })
}

fn maybe_shorten_file_path(file_path: &str, cwd: Option<&str>) -> String {
    let Some(cwd) = cwd else {
        return file_path.to_string();
    };
    let path = Path::new(file_path);
    if !path.is_absolute() {
        return file_path.to_string();
    }

    path.strip_prefix(Path::new(cwd))
        .map(|relative| relative.to_string_lossy().to_string())
        .unwrap_or_else(|_| file_path.to_string())
}

/// UI-safe counterpart of official context-collapse `restoreFromEntries(...)`.
/// The caller should replace any previous in-memory store with this result;
/// empty inputs intentionally clear stale commits/snapshots.
pub fn context_collapse_restore_state_from_log(
    commits: &[Value],
    snapshot: Option<&Value>,
) -> RestoredContextCollapseState {
    RestoredContextCollapseState {
        commits: commits.to_vec(),
        snapshot: snapshot.cloned(),
    }
}

/// Mirrors official `computeStandaloneAgentContext(...)` for resume metadata.
pub fn compute_standalone_agent_context(
    agent_name: Option<&str>,
    agent_color: Option<&str>,
) -> Option<RestoredStandaloneAgentContext> {
    let agent_name = agent_name.filter(|value| !value.is_empty());
    let agent_color = agent_color.filter(|value| !value.is_empty());
    if agent_name.is_none() && agent_color.is_none() {
        return None;
    }

    Some(RestoredStandaloneAgentContext {
        name: agent_name.unwrap_or_default().to_string(),
        color: agent_color
            .filter(|color| *color != "default")
            .map(str::to_string),
    })
}

/// Mirrors `extractTodosFromTranscript(...)` in `utils/sessionRestore.ts`.
/// Official Claude Code scans assistant messages from newest to oldest and
/// hydrates todos from the last `TodoWrite` tool_use input. Keep this as a
/// read-only payload seam for resume until the full AppState todo store exists.
pub fn extract_todos_from_transcript(messages: &[Value]) -> Vec<Value> {
    for message in messages.iter().rev() {
        if message.get("type").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(blocks) = message
            .get("message")
            .and_then(|message| message.get("content"))
            .and_then(Value::as_array)
        else {
            continue;
        };

        let Some(tool_use) = blocks.iter().find(|block| {
            block.get("type").and_then(Value::as_str) == Some("tool_use")
                && block.get("name").and_then(Value::as_str) == Some(TODO_WRITE_TOOL_NAME)
        }) else {
            continue;
        };

        let Some(input) = tool_use.get("input").and_then(Value::as_object) else {
            return Vec::new();
        };
        // Maps to: CC `sessionRestore.ts:87-90` —
        // `TodoListSchema().safeParse(input.todos)`, falling back to `[]` on
        // failure. The rules (non-empty content/activeForm, closed status set)
        // belong to `utils/todo/types.rs`; this used to re-implement them here.
        let todos = input.get("todos").cloned().unwrap_or(Value::Null);
        return crate::utils::zod::safe_parse(
            crate::utils::todo::types::todo_list_schema(),
            &todos,
        )
        .ok()
        .and_then(|parsed| parsed.as_array().cloned())
        .unwrap_or_default();
    }

    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{
        EnvVarGuard, FeatureOverrideGuard, PinnedProjectDir, TEST_ENV_LOCK,
    };
    use serde_json::json;

    /// CC `useSwarmInitialization.ts:40-48`: the pair comes off the FIRST
    /// message only, each field on its own; a later message's stamp, or a
    /// non-string value, is no name.
    #[test]
    fn the_resumed_team_stamp_is_read_off_the_first_message() {
        let info = first_message_team_info(&[
            json!({"type": "user", "teamName": "alpha", "agentName": "reviewer"}),
            json!({"type": "assistant", "teamName": "beta", "agentName": "writer"}),
        ]);
        assert_eq!(info.team_name.as_deref(), Some("alpha"));
        assert_eq!(info.agent_name.as_deref(), Some("reviewer"));

        let leader = first_message_team_info(&[
            json!({"type": "user", "teamName": "alpha"}),
            json!({"type": "user", "teamName": "alpha", "agentName": "reviewer"}),
        ]);
        assert_eq!(leader.team_name.as_deref(), Some("alpha"));
        assert_eq!(leader.agent_name, None);

        assert_eq!(
            first_message_team_info(&[json!({"teamName": 1, "agentName": null})]),
            crate::utils::session_storage::TeamInfo::default()
        );
        assert_eq!(
            first_message_team_info(&[]),
            crate::utils::session_storage::TeamInfo::default()
        );
    }

    /// CC `sessionRestore.ts:343-353`, `:392-399`: each side chdirs, writes
    /// the cwd state through `setCwd`, then `setOriginalCwd(getCwd())`; the
    /// project root is never touched.
    #[test]
    fn restore_worktree_for_resume_and_exit_restored_worktree_match_official_cwd_flow() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let previous_cwd = std::env::current_dir().unwrap();
        let previous_worktree = crate::utils::worktree::get_current_worktree_session();
        let root =
            std::env::temp_dir().join(format!("cometix-restore-worktree-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let original = root.join("original");
        let worktree = root.join("worktree");
        std::fs::create_dir_all(&original).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::env::set_current_dir(&original).unwrap();
        let _project = PinnedProjectDir::at(&original);
        crate::utils::worktree::restore_worktree_session(None);
        let session = crate::utils::worktree::WorktreeSession {
            original_cwd: original.to_string_lossy().to_string(),
            worktree_path: worktree.to_string_lossy().to_string(),
            worktree_name: "restored".to_string(),
            session_id: "session-worktree".to_string(),
            ..crate::utils::worktree::WorktreeSession::default()
        };
        let cwd_slots = || {
            (
                std::env::current_dir().unwrap(),
                crate::utils::cwd::get_cwd(),
                crate::bootstrap::state::get_original_cwd(),
                crate::bootstrap::state::get_project_root(),
            )
        };

        let persisted = serde_json::to_value(&session).unwrap();
        restore_worktree_for_resume(Some(&persisted)).unwrap();
        let restored = (
            cwd_slots(),
            crate::utils::worktree::get_current_worktree_session(),
        );
        exit_restored_worktree().unwrap();
        let exited = (
            cwd_slots(),
            crate::utils::worktree::get_current_worktree_session(),
        );

        std::env::set_current_dir(previous_cwd).unwrap();
        crate::utils::worktree::restore_worktree_session(previous_worktree);
        let _ = std::fs::remove_dir_all(root);
        assert_eq!(
            (restored, exited),
            (
                (
                    (
                        worktree.clone(),
                        worktree.clone(),
                        worktree.clone(),
                        original.clone()
                    ),
                    Some(session)
                ),
                (
                    (
                        original.clone(),
                        original.clone(),
                        original.clone(),
                        original.clone()
                    ),
                    None
                ),
            )
        );
    }

    /// CC `sessionRestore.ts:343-353`: after the chdir succeeds, `setCwd`
    /// resolves a relative `worktreePath` against the new process cwd
    /// (`Shell.ts:448-450`); when that misses, its throw escapes
    /// `restoreWorktreeForResume` before the session is restored.
    #[test]
    fn restore_worktree_for_resume_matches_official_set_cwd_throw() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let previous_cwd = std::env::current_dir().unwrap();
        let previous_worktree = crate::utils::worktree::get_current_worktree_session();
        let root = std::env::temp_dir().join(format!(
            "cometix-restore-worktree-throw-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(root.join("rel-wt")).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        std::env::set_current_dir(&root).unwrap();
        let _project = PinnedProjectDir::at(&root);
        crate::utils::worktree::restore_worktree_session(None);
        let persisted = json!({
            "originalCwd": root,
            "worktreePath": "rel-wt",
            "worktreeName": "rel-wt",
            "sessionId": "session-worktree"
        });

        let result = restore_worktree_for_resume(Some(&persisted));
        let observed = (
            result,
            crate::utils::worktree::get_current_worktree_session(),
            crate::bootstrap::state::get_cwd_state(),
            crate::bootstrap::state::get_original_cwd(),
        );
        std::env::set_current_dir(previous_cwd).unwrap();
        crate::utils::worktree::restore_worktree_session(previous_worktree);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(
            observed,
            (
                Err(format!(
                    "Path \"{}\" does not exist",
                    root.join("rel-wt").join("rel-wt").display()
                )),
                None,
                root.clone(),
                root,
            )
        );
    }

    #[test]
    fn restore_worktree_for_resume_keeps_fresh_startup_worktree_precedence() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let previous_cwd = std::env::current_dir().unwrap();
        let previous_worktree = crate::utils::worktree::get_current_worktree_session();
        let root = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        crate::utils::session_storage::clear_session_metadata();
        let fresh = crate::utils::worktree::WorktreeSession {
            original_cwd: root.to_string_lossy().to_string(),
            worktree_path: root.join("fresh").to_string_lossy().to_string(),
            worktree_name: "fresh".to_string(),
            session_id: "fresh-session".to_string(),
            ..crate::utils::worktree::WorktreeSession::default()
        };
        crate::utils::worktree::restore_worktree_session(Some(fresh.clone()));
        let stale = serde_json::json!({
            "originalCwd": root,
            "worktreePath": root.join("stale"),
            "worktreeName": "stale",
            "sessionId": "stale-session"
        });

        restore_worktree_for_resume(Some(&stale)).unwrap();

        assert_eq!(
            crate::utils::worktree::get_current_worktree_session(),
            Some(fresh.clone())
        );
        assert_eq!(
            crate::utils::session_storage::get_current_session_metadata().worktree_session,
            Some(crate::utils::worktree::worktree_session_to_persisted_json(
                &fresh
            ))
        );
        crate::utils::session_storage::clear_session_metadata();
        std::env::set_current_dir(previous_cwd).unwrap();
        crate::utils::worktree::restore_worktree_session(previous_worktree);
    }

    #[test]
    fn restore_worktree_for_resume_marks_missing_directory_as_exited() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let previous_cwd = std::env::current_dir().unwrap();
        let previous_worktree = crate::utils::worktree::get_current_worktree_session();
        let root =
            std::env::temp_dir().join(format!("cometix-missing-worktree-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        std::env::set_current_dir(&root).unwrap();
        let _project = PinnedProjectDir::at(&root);
        crate::utils::worktree::restore_worktree_session(None);
        crate::utils::session_storage::clear_session_metadata();
        let persisted = serde_json::json!({
            "originalCwd": root,
            "worktreePath": root.join("deleted"),
            "worktreeName": "deleted",
            "sessionId": "session-worktree"
        });
        crate::utils::session_storage::restore_session_metadata(
            &crate::utils::session_storage::SessionMetadataCache {
                session_id: "session-worktree".to_string(),
                worktree_session: Some(persisted.clone()),
                ..crate::utils::session_storage::SessionMetadataCache::default()
            },
        );

        restore_worktree_for_resume(Some(&persisted)).unwrap();

        assert_eq!(std::env::current_dir().unwrap(), root);
        assert_eq!(
            crate::utils::session_storage::get_current_session_metadata().worktree_session,
            Some(Value::Null)
        );
        assert!(crate::utils::worktree::get_current_worktree_session().is_none());

        crate::utils::session_storage::clear_session_metadata();
        std::env::set_current_dir(previous_cwd).unwrap();
        crate::utils::worktree::restore_worktree_session(previous_worktree);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn file_history_restore_state_rebuilds_tracked_files_without_copying_backups() {
        let snapshots = vec![json!({
            "messageId": "message-1",
            "trackedFileBackups": {
                "/tmp/project/src/lib.rs": {
                    "backupFileName": "src-lib-v1",
                    "version": 1,
                    "backupTime": "2026-06-29T00:00:00.000Z"
                },
                "/var/tmp/outside.txt": {
                    "backupFileName": null,
                    "version": 1,
                    "backupTime": "2026-06-29T00:00:00.000Z"
                }
            },
            "timestamp": "2026-06-29T00:00:00.000Z"
        })];

        let restored = file_history_restore_state_from_log(&snapshots, Some("/tmp/project"))
            .expect("snapshots should restore");

        assert_eq!(restored.snapshot_sequence, 1);
        assert_eq!(
            restored.tracked_files,
            vec!["/var/tmp/outside.txt".to_string(), "src/lib.rs".to_string()]
        );
        let backups = restored.snapshots[0]
            .get("trackedFileBackups")
            .and_then(Value::as_object)
            .expect("tracked backups should remain object");
        assert!(backups.contains_key("src/lib.rs"));
        assert!(backups.contains_key("/var/tmp/outside.txt"));
        assert_eq!(backups.get("/tmp/project/src/lib.rs"), None);
    }

    #[test]
    fn context_collapse_restore_state_empty_input_clears_stale_store_shape() {
        let restored = context_collapse_restore_state_from_log(&[], None);

        assert!(restored.commits.is_empty());
        assert!(restored.snapshot.is_none());
    }

    #[test]
    fn standalone_agent_context_matches_official_default_color_rule() {
        assert_eq!(
            compute_standalone_agent_context(Some("worker"), Some("default")),
            Some(RestoredStandaloneAgentContext {
                name: "worker".to_string(),
                color: None,
            })
        );
        assert_eq!(
            compute_standalone_agent_context(None, Some("green")),
            Some(RestoredStandaloneAgentContext {
                name: String::new(),
                color: Some("green".to_string()),
            })
        );
        assert_eq!(compute_standalone_agent_context(None, None), None);
    }

    #[test]
    fn extract_todos_from_transcript_uses_latest_todowrite_like_official() {
        let messages = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{
                    "type": "tool_use",
                    "name": "TodoWrite",
                    "input": {"todos": [{"content": "old", "status": "completed", "activeForm": "Reviewing old task"}]}
                }]}
            }),
            json!({
                "type": "user",
                "message": {"content": "ignored"}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{
                    "type": "tool_use",
                    "name": "TodoWrite",
                    "input": {"todos": [{"content": "new", "status": "pending", "activeForm": "Reviewing new task"}]}
                }]}
            }),
        ];

        let todos = extract_todos_from_transcript(&messages);
        assert_eq!(todos.len(), 1);
        assert_eq!(todos[0].get("content").and_then(Value::as_str), Some("new"));
        assert_eq!(
            todos[0].get("activeForm").and_then(Value::as_str),
            Some("Reviewing new task")
        );
    }

    #[test]
    fn extract_todos_from_transcript_rejects_invalid_latest_todolist_like_official() {
        let messages = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{
                    "type": "tool_use",
                    "name": "TodoWrite",
                    "input": {"todos": [{"content": "old", "status": "completed", "activeForm": "Done"}]}
                }]}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{
                    "type": "tool_use",
                    "name": "TodoWrite",
                    "input": {"todos": [{"content": "new", "status": "pending"}]}
                }]}
            }),
        ];

        assert!(extract_todos_from_transcript(&messages).is_empty());
    }

    #[test]
    fn extract_todos_from_transcript_returns_empty_for_non_object_input() {
        let messages = vec![json!({
            "type": "assistant",
            "message": {"content": [{
                "type": "tool_use",
                "name": "TodoWrite",
                "input": null
            }]}
        })];

        assert!(extract_todos_from_transcript(&messages).is_empty());
    }

    fn test_agent(
        agent_type: &str,
        model: Option<&str>,
    ) -> crate::tools::agent_tool::load_agents_dir::AgentDefinition {
        let mut agent = crate::tools::agent_tool::load_agents_dir::AgentDefinition::new(
            agent_type,
            "test agent",
            crate::tools::agent_tool::load_agents_dir::AgentDefinitionSource::ProjectSettings,
        );
        agent.model = model.map(str::to_string);
        agent
    }

    #[test]
    fn restore_agent_from_session_matches_official_initial_agent_precedence() {
        let current = Arc::new(test_agent("cli-agent", Some("opus")));
        let definitions = crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult {
            active_agents: vec![test_agent("resume-agent", Some("sonnet"))],
            all_agents: vec![test_agent("resume-agent", Some("sonnet"))],
            failed_files: Vec::new(),
            allowed_agent_types: None,
        };

        let (resolved, resumed_type) =
            restore_agent_from_session(Some("resume-agent"), Some(current.clone()), &definitions);

        assert_eq!(resolved.as_deref(), Some(current.as_ref()));
        assert_eq!(resumed_type, None);
    }

    /// CC `sessionRestore.ts:208-230`: the CLI agent leaves the main-thread
    /// agent type alone; a session without an agent (falsy, so `""` too) or
    /// with one no longer defined clears it; a defined one sets it.
    #[test]
    fn restore_agent_from_session_sets_the_main_thread_agent_type_like_official() {
        let definitions = crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult {
            active_agents: vec![test_agent("resume-agent", None)],
            all_agents: vec![test_agent("resume-agent", None)],
            failed_files: Vec::new(),
            allowed_agent_types: None,
        };
        let restore = |setting: Option<&str>, current: Option<&str>| {
            crate::bootstrap::state::set_main_thread_agent_type(Some("stale".to_string()));
            let current = current.map(|agent_type| Arc::new(test_agent(agent_type, None)));
            let (resolved, resumed_type) =
                restore_agent_from_session(setting, current, &definitions);
            (
                resolved.map(|agent| agent.agent_type.clone()),
                resumed_type,
                crate::bootstrap::state::get_main_thread_agent_type(),
            )
        };
        let stale = Some("stale".to_string());
        let resume_agent = Some("resume-agent".to_string());

        assert_eq!(
            restore(Some("resume-agent"), Some("cli-agent")),
            (Some("cli-agent".to_string()), None, stale)
        );
        assert_eq!(restore(None, None), (None, None, None));
        assert_eq!(restore(Some(""), None), (None, None, None));
        assert_eq!(restore(Some("gone-agent"), None), (None, None, None));
        assert_eq!(
            restore(Some("resume-agent"), None),
            (resume_agent.clone(), resume_agent.clone(), resume_agent)
        );
    }

    #[test]
    fn process_resumed_conversation_switches_and_adopts_the_selected_transcript() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let root = std::env::temp_dir().join(format!(
            "cometix-process-resume-adopt-{}",
            uuid::Uuid::new_v4()
        ));
        let project_dir = root.join("project-dir");
        let session_id = "process-adopt-session";
        let path = project_dir.join(format!("{session_id}.jsonl"));
        std::fs::create_dir_all(&project_dir).unwrap();
        let entry = json!({
            "type":"user",
            "uuid":"process-adopt-root",
            "parentUuid":null,
            "timestamp":"2026-07-12T00:00:00Z",
            "sessionId":session_id,
            "teamName":"alpha",
            "agentName":"reviewer",
            "message":{"role":"user","content":"resume and adopt"}
        });
        std::fs::write(&path, format!("{entry}\n")).unwrap();
        crate::utils::session_storage::clear_session_metadata();
        let loaded = crate::utils::conversation_recovery::load_conversation_for_resume(
            Some(crate::utils::conversation_recovery::ResumeSource::Log(
                crate::types::logs::LogOption {
                    session_id: Some(session_id.to_string()),
                    project_path: Some("/logical/project".to_string()),
                    messages: vec![entry],
                    custom_title: Some("Adopted through process".to_string()),
                    full_path: Some(path.clone()),
                    ..crate::types::logs::LogOption::default()
                },
            )),
            None,
        )
        .unwrap();
        let processed = process_resumed_conversation(
            loaded,
            None,
            Arc::new(crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult::default()),
        )
        .unwrap();
        // The first message's team stamp reaches the REPL's props, where
        // `useSwarmInitialization` reads `initialMessages[0]`.
        let stamp = crate::utils::session_storage::TeamInfo {
            team_name: Some("alpha".to_string()),
            agent_name: Some("reviewer".to_string()),
        };
        assert_eq!(processed.first_message_team_info, stamp);
        let mut props = crate::screens::repl::ReplProps::default();
        props.apply_processed_resume(&processed);
        assert_eq!(props.first_message_team_info, stamp);
        assert_eq!(crate::bootstrap::state::get_session_id(), session_id);
        assert_eq!(
            crate::bootstrap::state::get_session_project_dir().as_deref(),
            Some(project_dir.as_path())
        );
        assert_eq!(
            crate::utils::session_storage::current_session_file_for_test().as_deref(),
            Some(path.as_path())
        );
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("Adopted through process")
        );

        crate::utils::session_storage::clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = std::fs::remove_dir_all(root);
    }

    /// CC restores the read-file state when the REPL mounts (`REPL.tsx:2632`),
    /// after `restoreWorktreeForResume` moved the original cwd into the
    /// session's worktree, so a relative Read `file_path` resolves there, not
    /// in the launch directory.
    #[test]
    fn launch_resume_read_file_state_follows_the_restored_worktree() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let previous_cwd = std::env::current_dir().unwrap();
        let previous_worktree = crate::utils::worktree::get_current_worktree_session();
        let root = std::env::temp_dir().join(format!(
            "cometix-resume-read-state-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let original = root.join("original");
        let worktree = root.join("worktree");
        let project_dir = root.join("project-dir");
        for dir in [&original, &worktree, &project_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::env::set_current_dir(&original).unwrap();
        let _project = PinnedProjectDir::at(&original);
        crate::utils::worktree::restore_worktree_session(None);

        let session_id = "resume-read-state-session";
        let path = project_dir.join(format!("{session_id}.jsonl"));
        let entries = vec![
            json!({
                "type":"assistant",
                "uuid":"read-state-assistant",
                "parentUuid":null,
                "timestamp":"2026-07-12T00:00:00Z",
                "sessionId":session_id,
                "message":{"role":"assistant","content":[
                    {"type":"tool_use","id":"read-1","name":"Read","input":{"file_path":"rel.txt"}}
                ]}
            }),
            json!({
                "type":"user",
                "uuid":"read-state-user",
                "parentUuid":"read-state-assistant",
                "timestamp":"2026-07-12T00:00:01Z",
                "sessionId":session_id,
                "message":{"role":"user","content":[
                    {"type":"tool_result","tool_use_id":"read-1","content":"     1→hello"}
                ]}
            }),
            // CC skips a result whose message has no timestamp
            // (`queryHelpers.ts:445`); a typed round trip would invent one.
            json!({
                "type":"assistant",
                "uuid":"undated-assistant",
                "parentUuid":"read-state-user",
                "timestamp":"2026-07-12T00:00:02Z",
                "sessionId":session_id,
                "message":{"role":"assistant","content":[
                    {"type":"tool_use","id":"read-2","name":"Read","input":{"file_path":"undated.txt"}}
                ]}
            }),
            json!({
                "type":"user",
                "uuid":"undated-user",
                "parentUuid":"undated-assistant",
                "sessionId":session_id,
                "message":{"role":"user","content":[
                    {"type":"tool_result","tool_use_id":"read-2","content":"     1→undated"}
                ]}
            }),
        ];
        std::fs::write(
            &path,
            entries
                .iter()
                .map(|entry| format!("{entry}\n"))
                .collect::<String>(),
        )
        .unwrap();
        crate::utils::session_storage::clear_session_metadata();
        let mut loaded = crate::utils::conversation_recovery::load_conversation_for_resume(
            Some(crate::utils::conversation_recovery::ResumeSource::Log(
                crate::types::logs::LogOption {
                    session_id: Some(session_id.to_string()),
                    project_path: Some(original.display().to_string()),
                    messages: entries,
                    full_path: Some(path.clone()),
                    ..crate::types::logs::LogOption::default()
                },
            )),
            None,
        )
        .unwrap();
        loaded.worktree_session = Some(
            serde_json::to_value(crate::utils::worktree::WorktreeSession {
                original_cwd: original.to_string_lossy().to_string(),
                worktree_path: worktree.to_string_lossy().to_string(),
                worktree_name: "restored".to_string(),
                session_id: session_id.to_string(),
                ..crate::utils::worktree::WorktreeSession::default()
            })
            .unwrap(),
        );

        let processed = process_resumed_conversation(
            loaded,
            None,
            Arc::new(crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult::default()),
        )
        .unwrap();
        let worktree_cwd = crate::bootstrap::state::get_original_cwd();
        let read_paths = processed
            .resume_restore_stores
            .read_file_state
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();

        crate::utils::session_storage::clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        std::env::set_current_dir(previous_cwd).unwrap();
        crate::utils::worktree::restore_worktree_session(previous_worktree);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(worktree_cwd, worktree);
        assert_eq!(
            read_paths,
            vec![worktree.join("rel.txt").display().to_string()]
        );
    }

    /// CC `processResumedConversation` writes no message
    /// (`sessionRestore.ts:474-487`): the resume hooks' messages reach the
    /// file through the REPL's `useLogMessages` once the conversation grows
    /// (`REPL.tsx:5107`). A context the transcript may keep
    /// (`CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT`) is among the resumed
    /// messages but not yet in the file.
    #[cfg(not(windows))]
    #[test]
    fn launch_resume_writes_no_hook_message_before_the_conversation_grows() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = [
            EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1"),
            EnvVarGuard::set("CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT", "1"),
            EnvVarGuard::unset("CLAUDE_CODE_SIMPLE"),
        ];
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        crate::utils::process_runtime::initialize_test_process_runtime();
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let root = std::env::temp_dir().join(format!(
            "cometix-resume-no-early-hook-write-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let session_id = "resume-no-early-hook-write";
        let path = root.join(format!("{session_id}.jsonl"));
        let entries = vec![json!({
            "type":"user",
            "uuid":"resume-user",
            "parentUuid":null,
            "timestamp":"2026-07-12T00:00:00Z",
            "sessionId":session_id,
            "message":{"role":"user","content":"resume me"}
        })];
        std::fs::write(&path, format!("{}\n", entries[0])).unwrap();
        crate::utils::hooks::hooks_config_snapshot::capture_hooks_config_snapshot(
            &crate::utils::settings::SettingsJson {
                hooks: Some(json!({
                    "SessionStart": [{"matcher": "resume", "hooks": [{
                        "type": "command",
                        "command": r#"printf '%s' '{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"resume-context-marker"}}'"#,
                        "timeout": 5
                    }]}]
                })),
                ..crate::utils::settings::SettingsJson::default()
            },
            None,
            false,
        );
        crate::utils::session_storage::clear_session_metadata();

        let loaded = crate::utils::conversation_recovery::load_conversation_for_resume(
            Some(crate::utils::conversation_recovery::ResumeSource::Log(
                crate::types::logs::LogOption {
                    session_id: Some(session_id.to_string()),
                    messages: entries,
                    full_path: Some(path.clone()),
                    ..crate::types::logs::LogOption::default()
                },
            )),
            None,
        )
        .unwrap();
        let processed = process_resumed_conversation(
            loaded,
            None,
            Arc::new(crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult::default()),
        )
        .unwrap();
        futures::executor::block_on(crate::utils::session_storage::flush_session_storage())
            .unwrap();
        let written = std::fs::read_to_string(&path).unwrap();

        crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();
        crate::utils::session_storage::clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = std::fs::remove_dir_all(&root);

        assert!(processed.messages.iter().any(|message| matches!(
            message,
            crate::types::message::Message::Attachment(hook)
                if hook.attachment_type() == "hook_additional_context"
        )));
        assert!(!written.contains("resume-context-marker"), "{written}");
    }

    /// `sessionRestore.ts:428`: the resumed session's mode is matched only
    /// under the COORDINATOR_MODE build feature. The production build
    /// (`build.ts:115`, off) leaves a coordinator session's mode alone — no
    /// switch, no warning; with the feature on, the resume enters it.
    #[test]
    fn a_resumed_coordinator_session_switches_mode_only_under_the_build_feature() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let _coordinator = EnvVarGuard::unset("CLAUDE_CODE_COORDINATOR_MODE");
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let resume = || {
            let loaded = crate::utils::conversation_recovery::load_conversation_for_resume(
                Some(crate::utils::conversation_recovery::ResumeSource::Log(
                    crate::types::logs::LogOption {
                        session_id: Some("coordinator-session".to_string()),
                        messages: vec![json!({
                            "type": "user",
                            "timestamp": "2026-07-12T00:00:00.000Z",
                            "message": {"role": "user", "content": "resume me"}
                        })],
                        mode: Some("coordinator".to_string()),
                        ..crate::types::logs::LogOption::default()
                    },
                )),
                None,
            )
            .unwrap();
            let processed = process_resumed_conversation(
                loaded,
                None,
                Arc::new(
                    crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult::default(),
                ),
            )
            .expect("resume should process");
            let warned = format!("{:?}", processed.messages)
                .contains("Entered coordinator mode to match resumed session.");
            let switched = crate::utils::process_env::var("CLAUDE_CODE_COORDINATOR_MODE").is_some();
            (warned, switched)
        };

        let production = resume();
        let dev = {
            let _feature = FeatureOverrideGuard::set(
                crate::utils::feature_flags::FeatureFlag::CoordinatorMode,
                true,
            );
            resume()
        };

        crate::utils::session_storage::clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        assert_eq!(production, (false, false));
        assert_eq!(dev, (true, true));
    }

    #[test]
    fn processed_resume_sets_the_agent_model_override_and_applies_app_state_only() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let previous_override = crate::bootstrap::state::get_main_loop_model_override();
        crate::bootstrap::state::set_main_loop_model_override(None);

        let resume_agent = test_agent("resume-agent", Some("sonnet"));
        let definitions = Arc::new(
            crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult {
                active_agents: vec![resume_agent.clone()],
                all_agents: vec![resume_agent],
                failed_files: Vec::new(),
                allowed_agent_types: None,
            },
        );
        let loaded = crate::utils::conversation_recovery::load_conversation_for_resume(
            Some(crate::utils::conversation_recovery::ResumeSource::Log(
                crate::types::logs::LogOption {
                    session_id: Some("resume-agent-session".to_string()),
                    messages: vec![json!({
                        "type": "user",
                        "timestamp": "2026-07-12T00:00:00.000Z",
                        "message": {"role": "user", "content": "resume me"}
                    })],
                    agent_setting: Some("resume-agent".to_string()),
                    agent_name: Some("Restored Name".to_string()),
                    agent_color: Some("default".to_string()),
                    ..crate::types::logs::LogOption::default()
                },
            )),
            None,
        )
        .unwrap();
        let processed =
            process_resumed_conversation(loaded, None, definitions).expect("resume should process");
        // `restoreAgentFromSession` ran while the resume was processed.
        let agent_model = Some(Some(
            crate::utils::model::model::parse_user_specified_model("sonnet"),
        ));
        assert_eq!(
            crate::bootstrap::state::get_main_loop_model_override(),
            agent_model
        );

        // Applying it writes AppState only: `mainLoopModel` stays what it
        // was (CC's resume paths never write it), and the override is not
        // touched.
        crate::bootstrap::state::set_main_loop_model_override(Some(Some("marker".to_string())));
        let mut state = crate::state::app_state_store::AppState {
            main_loop_model: Some("saved-model".to_string()),
            ..crate::state::app_state_store::AppState::default()
        };
        processed.apply_to_app_state(&mut state);

        assert_eq!(
            processed
                .restored_agent_def
                .as_ref()
                .map(|agent| agent.agent_type.as_str()),
            Some("resume-agent")
        );
        assert_eq!(state.agent.as_deref(), Some("resume-agent"));
        assert_eq!(state.main_loop_model.as_deref(), Some("saved-model"));
        assert_eq!(
            crate::bootstrap::state::get_main_loop_model_override(),
            Some(Some("marker".to_string()))
        );
        assert_eq!(
            state
                .standalone_agent_context
                .as_ref()
                .map(|context| (context.name.as_str(), context.color.as_deref())),
            Some(("Restored Name", None))
        );

        crate::bootstrap::state::set_main_loop_model_override(previous_override);
    }

    /// CC `sessionRestore.ts:232-239`: a resumed agent's model becomes the
    /// main loop override unless one is set — an empty string is none, as
    /// JS's `!` reads it — and only when the agent has a model other than
    /// `inherit`. The CLI agent and an agent no longer defined set none.
    #[test]
    fn restore_agent_from_session_sets_the_agent_model_override_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let previous_override = crate::bootstrap::state::get_main_loop_model_override();
        let restore = |agent_model: Option<&str>,
                       setting: &str,
                       current: Option<&str>,
                       before: Option<Option<&str>>| {
            let definitions = crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult {
                active_agents: vec![test_agent("resume-agent", agent_model)],
                all_agents: vec![test_agent("resume-agent", agent_model)],
                failed_files: Vec::new(),
                allowed_agent_types: None,
            };
            crate::bootstrap::state::set_main_loop_model_override(
                before.map(|model| model.map(str::to_string)),
            );
            let current = current.map(|agent_type| Arc::new(test_agent(agent_type, Some("opus"))));
            restore_agent_from_session(Some(setting), current, &definitions);
            crate::bootstrap::state::get_main_loop_model_override()
        };
        let sonnet = Some(Some(
            crate::utils::model::model::parse_user_specified_model("sonnet"),
        ));

        assert_eq!(restore(Some("sonnet"), "resume-agent", None, None), sonnet);
        assert_eq!(
            restore(Some("sonnet"), "resume-agent", None, Some(None)),
            sonnet
        );
        assert_eq!(
            restore(Some("sonnet"), "resume-agent", None, Some(Some(""))),
            sonnet
        );
        assert_eq!(
            restore(Some("sonnet"), "resume-agent", None, Some(Some("explicit"))),
            Some(Some("explicit".to_string()))
        );
        assert_eq!(restore(None, "resume-agent", None, None), None);
        assert_eq!(restore(Some(""), "resume-agent", None, None), None);
        assert_eq!(restore(Some("inherit"), "resume-agent", None, None), None);
        assert_eq!(
            restore(Some("sonnet"), "resume-agent", Some("cli-agent"), None),
            None
        );
        assert_eq!(restore(Some("sonnet"), "gone-agent", None, None), None);

        crate::bootstrap::state::set_main_loop_model_override(previous_override);
    }
}
