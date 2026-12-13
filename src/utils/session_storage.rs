//! Maps to `utils/sessionStorage.ts` and `utils/sessionStoragePortable.ts`.
//!
//! Session JSONL persistence: one `.jsonl` file per session.
//!
//! ## File path
//!
//! `~/.claude/projects/${sanitizedProjectPath}/${sessionId}.jsonl`
//!
//! ## JSONL shape
//!
//! Each line is a JSON object. The top-level `type` field selects the entry kind.
//!
//! ### Transcript messages that participate in the `parentUuid` chain
//!
//! - `user`
//! - `assistant`
//! - `attachment`
//! - `system`
//!
//! ### Session metadata entries the loader reads (`loadTranscriptFile`)
//!
//! - `summary`, `custom-title`, `tag`, `agent-name`, `agent-color`,
//!   `agent-setting`, `mode`, `worktree-state`, `pr-link`: last wins
//! - `file-history-snapshot`, `attribution-snapshot`, `content-replacement`,
//!   `marble-origami-commit`, `marble-origami-snapshot`
//!
//! `ai-title`, `last-prompt`, `task-summary`, `speculation-accept` and
//! `queue-operation` are not read by the loader.
//!
//! ## Implemented parity
//!
//! - [x] Path calculation: sanitize, hash, and project-dir lookup.
//! - [x] Session list loading with lite head/tail metadata reads.
//! - [x] Per-file `Project` write queues, per-entry completion, 100 ms scheduled
//!       drain, 100 MB chunks, and awaited `flushSessionStorage` barriers.
//! - [x] Compact-boundary-aware reads with byte-level marker scans and chunking.
//! - [x] Structured load that splits all known entry kinds into parity maps.
//! - [x] Leaf UUID computation and conversation-chain reconstruction.
//! - [x] Attribution-snapshot restore payload collection.
//! - [x] `resolveSessionFilePath` exact, prefix-fallback, and global scanning.
//! - [x] `recordTranscript` seam with message-set dedup and parent chain advance.
//! - [x] `logicalParentUuid` write seam for compact boundaries.
//! - [x] `saveCustomTitle`, `saveTag`, and `saveAgentName` seams.
//! - [x] `reAppendSessionMetadata` tail refresh and metadata re-append seam.
//! - [x] `scanPreBoundaryMetadata` streaming marker scan with carry buffer.
//! - [x] `applyPreservedSegmentRelinks` boundary collection, walk verification,
//!       relink, prune, and stale-usage zeroing.
//! - [x] `applySnipRemovals` removal replay and survivor parent relinking.
//! - [x] Legacy progress bridge for transcripts written before #24099.
//!
//! ## Extended parity checklist
//!
//! - [x] Subagent transcript path/subdir and queued sidechain writes.
//! - [x] Agent metadata path/read/write seam under the session write policy.
//! - [x] Runtime subagent transcript and agent metadata writes.
//! - [x] Write queue and flush parity for the async `recordTranscript` path.
//! - [x] `shouldSkipPersistence` gates for cleanupPeriodDays=0,
//!       `--no-session-persistence`, and `CLAUDE_CODE_SKIP_PROMPT_HISTORY`.
//! - [x] Tracked `removeTranscriptMessage` tombstones with 64 KB tail splice,
//!       bounded slow rewrite, and fire-and-forget/flush ordering.
//! - [x] Canonical path and NFC normalization parity.
//! - [x] Worktree fallback via git worktree path discovery.
//! - [ ] Remote ingress/internal-event persistence.
//!       Retention cleanup belongs to CC `utils/cleanup.ts`, not this module.
//! - [x] Progressive `SessionLogResult` / `enrichLogs` loading.
//! - [x] Batch stat-only session discovery.
//!
//! The former hard-disabled write seam now follows CC's queued `Project` writer;
//! CC's synchronous rename/materialize/cleanup helpers are serialized by that
//! same owner before writing inline.

use crate::types::logs::{LogOption, sort_logs};
use crate::utils::process_env::JsTruthy;
use crate::utils::string_utils::{JsTrim, js_parse_int};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};
#[cfg(test)]
use std::sync::{Mutex, OnceLock};
use unicode_normalization::UnicodeNormalization;

// Constants matching the official sessionStorage read path.

const MAX_TOMBSTONE_REWRITE_BYTES: u64 = 50 * 1024 * 1024;
const FLUSH_INTERVAL_MS: u64 = 100;
const MAX_CHUNK_BYTES: usize = 100 * 1024 * 1024;

/// Session persistence is implemented and enabled in normal builds.
pub const SESSION_WRITE_ENABLED: bool = true;

/// Rust policy adapter; CC callsites use `Project.shouldSkipPersistence()`.
pub fn is_session_write_enabled() -> bool {
    !Project::should_skip_persistence()
}

/// Private Rust transport for CC `Project.scheduleDrain()` / `activeDrain`.
enum ProjectWriteCommand {
    EnqueueWrite {
        path: PathBuf,
        entry: serde_json::Value,
        resolve: async_channel::Sender<()>,
    },
    /// L1 transport for CC's mutation of a queued assistant's message object.
    PatchAssistantDelta {
        path: PathBuf,
        uuid: String,
        stop_reason: serde_json::Value,
        usage: serde_json::Value,
    },
    AppendEntryToFile {
        path: PathBuf,
        entry: serde_json::Value,
        reply: std::sync::mpsc::SyncSender<Result<(), String>>,
    },
    RemoveMessageByUuid {
        path: PathBuf,
        target_uuid: String,
        reply: async_channel::Sender<Result<(), String>>,
    },
    Flush {
        reply: async_channel::Sender<Result<(), String>>,
    },
}

/// Maps to: CC `utils/sessionStorage.ts` `Project` write-queue subset.
struct Project {
    sender: std::sync::mpsc::Sender<ProjectWriteCommand>,
    current_session_meta: RwLock<CurrentSessionMeta>,
}

impl Project {
    /// Maps to: CC `Project.shouldSkipPersistence()`.
    fn should_skip_persistence() -> bool {
        if !SESSION_WRITE_ENABLED
            || crate::bootstrap::state::is_session_persistence_disabled()
            || crate::utils::env_utils::is_env_truthy(
                crate::utils::process_env::var("CLAUDE_CODE_SKIP_PROMPT_HISTORY").as_deref(),
            )
        {
            return true;
        }
        // Unit/component tests must opt in so unrelated harnesses cannot mutate
        // fixtures or a developer's real sessions. Production writes by default.
        #[cfg(test)]
        {
            !crate::utils::env_utils::is_env_truthy(
                crate::utils::process_env::var("COMETIX_WRITE_ENABLED").as_deref(),
            )
        }
        #[cfg(not(test))]
        {
            crate::utils::env_utils::is_env_defined_falsy(
                crate::utils::process_env::var("COMETIX_WRITE_ENABLED").as_deref(),
            )
        }
    }

    fn new() -> Self {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("cometix-session-writer".to_string())
            .spawn(move || Project::schedule_drain(receiver))
            .expect("failed to start Project write queue");
        Self {
            sender,
            current_session_meta: RwLock::new(CurrentSessionMeta::default()),
        }
    }

    /// Maps to: CC `Project.enqueueWrite(filePath, entry)`.
    fn enqueue_write(
        &self,
        path: PathBuf,
        entry: &serde_json::Value,
    ) -> anyhow::Result<async_channel::Receiver<()>> {
        let (resolve, written) = async_channel::bounded(1);
        self.sender
            .send(ProjectWriteCommand::EnqueueWrite {
                path,
                entry: entry.clone(),
                resolve,
            })
            .map_err(|_| anyhow::anyhow!("Project write queue stopped"))?;
        Ok(written)
    }

    /// Maps to: CC `Project.flush()`.
    async fn flush(&self) -> anyhow::Result<()> {
        let (reply, receiver) = async_channel::bounded(1);
        self.sender
            .send(ProjectWriteCommand::Flush { reply })
            .map_err(|_| anyhow::anyhow!("Project write queue stopped"))?;
        receiver
            .recv()
            .await
            .map_err(|_| anyhow::anyhow!("Project dropped flush response"))?
            .map_err(anyhow::Error::msg)
    }
}

/// Maps to: CC `getProject()` (`sessionStorage.ts:443-467`): the first call
/// creates the Project and registers its exit cleanup, once. Exits run the
/// registry (`cleanup_registry::exit_process`, and `graceful_shutdown` for
/// SIGTERM, SIGHUP, print's SIGINT and the end of the interactive UI), so
/// neither the REPL nor print flushes on its own way out. As in CC, an
/// interactive session's SIGINT and the UI's `process.exit` paths (the resume
/// picker, `exitWithError`) exit without it (`main.tsx:887-895`,
/// `graceful_shutdown::RenderExit::ProcessExit`).
static PROJECT: LazyLock<Project> = LazyLock::new(|| {
    let project = Project::new();
    crate::utils::cleanup_registry::register_cleanup(|| async {
        // Flush queued writes first, then re-append session metadata
        // (customTitle, tag) so they always appear in the last 64KB tail
        // window `readLiteMetadata` reads. A failed flush skips the
        // re-append, as CC's rejected `await project?.flush()` does.
        if let Err(error) = get_project().flush().await {
            crate::utils::debug::log_for_debugging(&format!(
                "Failed to flush session storage during shutdown: {error}"
            ));
            return;
        }
        // Best-effort, like CC's try/catch around `reAppendSessionMetadata`.
        if let Err(error) = re_append_session_metadata() {
            crate::utils::debug::log_for_debugging(&format!(
                "Failed to re-append session metadata during shutdown: {error}"
            ));
        }
    });
    project
});

/// Maps to: CC `getProject()`.
fn get_project() -> &'static Project {
    &PROJECT
}

impl Project {
    /// Maps to CC's timer-backed `Project.scheduleDrain()`; a dedicated Rust
    /// actor replaces the JS event-loop timer while retaining its 100 ms batch.
    fn schedule_drain(receiver: std::sync::mpsc::Receiver<ProjectWriteCommand>) {
        use std::sync::mpsc::RecvTimeoutError;

        let mut queues =
            HashMap::<PathBuf, Vec<(serde_json::Value, async_channel::Sender<()>)>>::new();
        let mut drain_deadline = Option::<std::time::Instant>::None;
        let mut pending_errors = Vec::<String>::new();

        loop {
            let command = match drain_deadline {
                Some(deadline) => {
                    let timeout = deadline.saturating_duration_since(std::time::Instant::now());
                    match receiver.recv_timeout(timeout) {
                        Ok(command) => Some(command),
                        Err(RecvTimeoutError::Timeout) => {
                            pending_errors.extend(Self::drain_write_queue(&mut queues));
                            drain_deadline = None;
                            None
                        }
                        Err(RecvTimeoutError::Disconnected) => {
                            let _ = Self::drain_write_queue(&mut queues);
                            break;
                        }
                    }
                }
                None => match receiver.recv() {
                    Ok(command) => Some(command),
                    Err(_) => {
                        let _ = Self::drain_write_queue(&mut queues);
                        break;
                    }
                },
            };

            let Some(command) = command else {
                continue;
            };
            match command {
                ProjectWriteCommand::EnqueueWrite {
                    path,
                    entry,
                    resolve,
                } => {
                    queues.entry(path).or_default().push((entry, resolve));
                    if drain_deadline.is_none() {
                        drain_deadline = Some(
                            std::time::Instant::now()
                                + std::time::Duration::from_millis(FLUSH_INTERVAL_MS),
                        );
                    }
                }
                ProjectWriteCommand::PatchAssistantDelta {
                    path,
                    uuid,
                    stop_reason,
                    usage,
                } => {
                    if let Some(entries) = queues.get_mut(&path) {
                        if let Some((entry, _)) = entries.iter_mut().rev().find(|(entry, _)| {
                            entry.get("uuid").and_then(serde_json::Value::as_str) == Some(&uuid)
                                && entry.get("type").and_then(serde_json::Value::as_str)
                                    == Some("assistant")
                        }) {
                            if let Some(message) = entry
                                .get_mut("message")
                                .and_then(serde_json::Value::as_object_mut)
                            {
                                message.insert("stop_reason".to_string(), stop_reason);
                                message.insert("usage".to_string(), usage);
                            }
                        }
                    }
                }
                ProjectWriteCommand::AppendEntryToFile { path, entry, reply } => {
                    pending_errors.extend(Self::drain_write_queue(&mut queues));
                    drain_deadline = None;
                    match serde_json::to_vec(&entry) {
                        Ok(mut line) => {
                            line.push(b'\n');
                            if let Err(error) = Self::append_to_file(&path, &line) {
                                pending_errors.push(format!("{}: {error}", path.display()));
                            }
                        }
                        Err(error) => {
                            pending_errors.push(format!("{}: {error}", path.display()));
                        }
                    }
                    let result = if pending_errors.is_empty() {
                        Ok(())
                    } else {
                        Err(std::mem::take(&mut pending_errors).join("; "))
                    };
                    let _ = reply.send(result);
                }
                ProjectWriteCommand::RemoveMessageByUuid {
                    path,
                    target_uuid,
                    reply,
                } => {
                    pending_errors.extend(Self::drain_write_queue(&mut queues));
                    drain_deadline = None;
                    Self::remove_message_by_uuid(&path, &target_uuid);
                    // CC swallows removeMessageByUuid file errors. Queue errors
                    // remain pending for the next explicit `flush()` barrier.
                    let _ = reply.send_blocking(Ok(()));
                }
                ProjectWriteCommand::Flush { reply } => {
                    pending_errors.extend(Self::drain_write_queue(&mut queues));
                    drain_deadline = None;
                    let result = if pending_errors.is_empty() {
                        Ok(())
                    } else {
                        Err(std::mem::take(&mut pending_errors).join("; "))
                    };
                    let _ = reply.send_blocking(result);
                }
            }
        }
    }

    /// Maps to: CC `Project.drainWriteQueue()`.
    fn drain_write_queue(
        queues: &mut HashMap<PathBuf, Vec<(serde_json::Value, async_channel::Sender<()>)>>,
    ) -> Vec<String> {
        let batches = std::mem::take(queues);
        let mut errors = Vec::new();
        for (path, entries) in batches {
            let mut chunk = Vec::<u8>::new();
            let mut resolvers = Vec::<async_channel::Sender<()>>::new();
            for (entry, resolve) in entries {
                let mut line = match serde_json::to_vec(&entry) {
                    Ok(line) => line,
                    Err(error) => {
                        errors.push(format!("{}: {error}", path.display()));
                        continue;
                    }
                };
                line.push(b'\n');
                if !chunk.is_empty() && chunk.len().saturating_add(line.len()) >= MAX_CHUNK_BYTES {
                    match Self::append_to_file(&path, &chunk) {
                        Ok(()) => {
                            for resolver in resolvers.drain(..) {
                                let _ = resolver.send_blocking(());
                            }
                        }
                        Err(error) => {
                            errors.push(format!("{}: {error}", path.display()));
                            resolvers.clear();
                        }
                    }
                    chunk.clear();
                }
                chunk.extend_from_slice(&line);
                resolvers.push(resolve);
            }
            if !chunk.is_empty() {
                match Self::append_to_file(&path, &chunk) {
                    Ok(()) => {
                        for resolver in resolvers {
                            let _ = resolver.send_blocking(());
                        }
                    }
                    Err(error) => errors.push(format!("{}: {error}", path.display())),
                }
            }
        }
        errors
    }

    /// Maps to: CC `Project.appendToFile(filePath, data)`.
    fn append_to_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        use std::io::Write;

        fn open(path: &Path) -> std::io::Result<std::fs::File> {
            let mut options = std::fs::OpenOptions::new();
            options.create(true).append(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options.open(path)
        }

        let mut file = match open(path) {
            Ok(file) => file,
            Err(_) => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                open(path)?
            }
        };
        file.write_all(bytes)
    }

    /// Maps to: CC `Project.removeMessageByUuid(targetUuid)`.
    fn remove_message_by_uuid(path: &Path, target_uuid: &str) {
        use std::io::Write;

        let mut file_size = 0u64;
        let fast_path = (|| -> std::io::Result<bool> {
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)?;
            file_size = file.metadata()?.len();
            if file_size == 0 {
                return Ok(true);
            }

            let chunk_len = file_size.min(LITE_READ_BUF_SIZE) as usize;
            let tail_start = file_size - chunk_len as u64;
            let mut tail = vec![0u8; chunk_len];
            file.seek(SeekFrom::Start(tail_start))?;
            let bytes_read = file.read(&mut tail)?;
            tail.truncate(bytes_read);

            let needle = format!(
                "\"uuid\":{}",
                serde_json::Value::String(target_uuid.to_string())
            );
            let needle = needle.as_bytes();
            let Some(match_idx) = tail
                .windows(needle.len())
                .rposition(|window| window == needle)
            else {
                return Ok(false);
            };

            let previous_newline = tail[..match_idx].iter().rposition(|byte| *byte == b'\n');
            if previous_newline.is_none() && tail_start != 0 {
                return Ok(false);
            }
            let line_start = previous_newline.map_or(0, |index| index + 1);
            let after_needle = match_idx + needle.len();
            let line_end = tail[after_needle..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes_read, |index| after_needle + index + 1);
            let absolute_line_start = tail_start + line_start as u64;

            file.set_len(absolute_line_start)?;
            if line_end < bytes_read {
                file.seek(SeekFrom::Start(absolute_line_start))?;
                file.write_all(&tail[line_end..bytes_read])?;
            }
            Ok(true)
        })();

        match fast_path {
            Ok(true) => return,
            Ok(false) => {}
            Err(_) => return,
        }

        if file_size > MAX_TOMBSTONE_REWRITE_BYTES {
            crate::utils::debug::log_for_debugging(&format!(
                "Skipping tombstone removal: session file too large ({})",
                crate::utils::format::format_file_size(file_size)
            ));
            return;
        }

        let Ok(content) = std::fs::read_to_string(path) else {
            return;
        };
        let lines = content
            .split('\n')
            .filter(|line| {
                if line.trim().is_empty() {
                    return true;
                }
                crate::utils::json::parse_json_value(line)
                    .ok()
                    .and_then(|entry| {
                        entry
                            .get("uuid")
                            .and_then(serde_json::Value::as_str)
                            .map(|uuid| uuid != target_uuid)
                    })
                    .unwrap_or(true)
            })
            .collect::<Vec<_>>();
        let _ = std::fs::write(path, lines.join("\n"));
    }
}

/// Maps to: CC exported `flushSessionStorage()`.
pub async fn flush_session_storage() -> anyhow::Result<()> {
    get_project().flush().await
}

/// Maps to: CC exported `removeTranscriptMessage(targetUuid)`.
///
/// Command registration is synchronous, like JavaScript async functions before
/// their first `await`; callers may intentionally discard the returned future
/// and a later `flushSessionStorage()` still observes the tracked mutation.
pub fn remove_transcript_message(
    target_uuid: &str,
) -> impl std::future::Future<Output = anyhow::Result<()>> + Send + 'static {
    let target_uuid = target_uuid.to_string();
    let pending: anyhow::Result<Option<async_channel::Receiver<Result<(), String>>>> = (|| {
        if !is_session_write_enabled() {
            return Ok(None);
        }
        let Some(path) = get_project()
            .current_session_meta
            .read()
            .map_err(|_| anyhow::anyhow!("session metadata lock poisoned"))?
            .session_file
            .clone()
        else {
            return Ok(None);
        };
        let (reply, response) = async_channel::bounded(1);
        get_project()
            .sender
            .send(ProjectWriteCommand::RemoveMessageByUuid {
                path,
                target_uuid,
                reply,
            })
            .map_err(|_| anyhow::anyhow!("Project write queue stopped"))?;
        Ok(Some(response))
    })();

    // CC `removeMessageByUuid` (sessionStorage.ts:871-…) rewrites the file
    // only; the session message set keeps the uuid, so a later
    // `recordTranscript` still treats the message as recorded.
    async move {
        let Some(response) = pending? else {
            return Ok(());
        };
        response
            .recv()
            .await
            .map_err(|_| anyhow::anyhow!("Project dropped removeMessageByUuid response"))?
            .map_err(anyhow::Error::msg)
    }
}

/// Maps to CC `utils/sessionStorage.ts` `recordFileHistorySnapshot(...)`.
pub fn record_file_history_snapshot(
    message_id: &str,
    snapshot: &crate::utils::file_history::FileHistorySnapshot,
    is_snapshot_update: bool,
) -> anyhow::Result<()> {
    if !is_session_write_enabled() {
        return Ok(());
    }
    let session_id = crate::bootstrap::state::get_session_id();
    let entry = serde_json::json!({
        "type": "file-history-snapshot",
        "messageId": message_id,
        "snapshot": snapshot,
        "isSnapshotUpdate": is_snapshot_update,
    });
    append_entry(
        &crate::bootstrap::state::get_original_cwd().to_string_lossy(),
        &session_id,
        &entry,
    )
}

/// Maps to CC `utils/sessionStorage.ts` `recordContentReplacement(...)`.
pub fn record_content_replacement(
    records: &[crate::utils::tool_result_storage::ContentReplacementRecord],
    agent_id: Option<&str>,
) -> anyhow::Result<()> {
    if !is_session_write_enabled() || records.is_empty() {
        return Ok(());
    }
    let session_id = crate::bootstrap::state::get_session_id();
    let entry = serde_json::json!({
        "type":"content-replacement",
        "sessionId":session_id,
        "agentId":agent_id,
        "replacements":records,
    });
    append_entry(
        &crate::bootstrap::state::get_original_cwd().to_string_lossy(),
        &session_id,
        &entry,
    )
}

const LITE_READ_BUF_SIZE: u64 = 65536;
const SKIP_PRECOMPACT_THRESHOLD: u64 = 5 * 1024 * 1024;
const TRANSCRIPT_READ_CHUNK_SIZE: usize = 1024 * 1024;
const MAX_SANITIZED_LENGTH: usize = 200;
const MAX_FIRST_PROMPT_CHARS: usize = 200;
/// Maps to: CC `sessionStoragePortable.ts:484-487`, quoted so
/// `"microcompact_boundary"` does not match.
const COMPACT_BOUNDARY_MARKER: &[u8] = b"\"compact_boundary\"";

/// Maps to CC `utils/sessionStorage.ts` module-level
/// `agentTranscriptSubdirs` used by `getAgentTranscriptPath(...)`.
static AGENT_TRANSCRIPT_SUBDIRS: LazyLock<RwLock<HashMap<String, String>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

// JSONL entry types.

pub const TRANSCRIPT_TYPES: &[&str] = &["user", "assistant", "attachment", "system"];
pub const SUBTYPE_COMPACT_BOUNDARY: &str = "compact_boundary";

// Structured load result.

/// Maps to: CC `utils/sessionStorage.ts:3475-3495`, the result of
/// `loadTranscriptFile`. `messages` holds every transcript message, compact
/// boundaries included (a boundary is the root of the chain after it);
/// `message_order` is the JS Map's insertion order (a repeated uuid keeps its
/// first position and takes the last value).
#[derive(Debug, Clone, Default)]
pub struct LoadedSession {
    pub messages: HashMap<String, serde_json::Value>,
    pub message_order: Vec<String>,
    pub summaries: HashMap<String, String>,
    pub custom_titles: HashMap<String, String>,
    pub tags: HashMap<String, String>,
    pub agent_names: HashMap<String, String>,
    pub agent_colors: HashMap<String, String>,
    pub agent_settings: HashMap<String, String>,
    pub modes: HashMap<String, String>,
    pub worktree_states: HashMap<String, serde_json::Value>,
    pub pr_numbers: HashMap<String, u64>,
    pub pr_urls: HashMap<String, String>,
    pub pr_repositories: HashMap<String, String>,
    pub file_history_snapshots: HashMap<String, serde_json::Value>,
    /// Attribution snapshots — maps to attributionSnapshots.
    pub attribution_snapshots: Vec<serde_json::Value>,
    pub content_replacements: HashMap<String, Vec<serde_json::Value>>,
    pub agent_content_replacements: HashMap<String, Vec<serde_json::Value>>,
    pub context_collapse_commits: Vec<serde_json::Value>,
    pub context_collapse_snapshot: Option<serde_json::Value>,
    pub leaf_uuids: HashSet<String>,
}

// Path utilities.

#[cfg(test)]
static TEST_PROJECTS_DIR_OVERRIDE: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

#[cfg(test)]
fn test_projects_dir_override() -> &'static Mutex<Option<PathBuf>> {
    TEST_PROJECTS_DIR_OVERRIDE.get_or_init(|| Mutex::new(None))
}

#[cfg(test)]
fn test_projects_dir_override_guard() -> std::sync::MutexGuard<'static, Option<PathBuf>> {
    test_projects_dir_override()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
pub struct TestProjectsDirOverrideGuard {
    previous: Option<PathBuf>,
}

#[cfg(test)]
impl Drop for TestProjectsDirOverrideGuard {
    fn drop(&mut self) {
        let mut override_path = test_projects_dir_override_guard();
        *override_path = self.previous.take();
    }
}

#[cfg(test)]
pub fn set_test_projects_dir_override(path: impl Into<PathBuf>) -> TestProjectsDirOverrideGuard {
    let mut override_path = test_projects_dir_override_guard();
    let previous = override_path.replace(path.into());
    TestProjectsDirOverrideGuard { previous }
}

pub fn get_projects_dir() -> PathBuf {
    #[cfg(test)]
    {
        if let Some(path) = test_projects_dir_override_guard().clone() {
            return path;
        }
    }

    crate::utils::env_utils::get_claude_config_home_dir().join("projects")
}

/// Maps to: CC `sessionStoragePortable.ts` `sanitizePath(name)`.
pub fn sanitize_path(name: &str) -> String {
    let sanitized = name
        .encode_utf16()
        .map(|unit| {
            if (b'a' as u16..=b'z' as u16).contains(&unit)
                || (b'A' as u16..=b'Z' as u16).contains(&unit)
                || (b'0' as u16..=b'9' as u16).contains(&unit)
            {
                (unit as u8) as char
            } else {
                '-'
            }
        })
        .collect::<String>();
    if sanitized.len() <= MAX_SANITIZED_LENGTH {
        return sanitized;
    }

    format!(
        "{}-{}",
        &sanitized[..MAX_SANITIZED_LENGTH],
        simple_hash(name)
    )
}

/// Maps to: CC `utils/sessionStoragePortable.ts:295-297` `simpleHash`.
fn simple_hash(value: &str) -> String {
    let hash = crate::utils::hash::djb2_hash(value);
    let mut value = if hash < 0 {
        -(hash as i64)
    } else {
        hash as i64
    } as u64;
    let mut base36 = Vec::new();
    if value == 0 {
        base36.push('0');
    } else {
        const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        while value > 0 {
            base36.push(DIGITS[(value % 36) as usize] as char);
            value /= 36;
        }
        base36.reverse();
    }
    base36.into_iter().collect()
}

/// Maps to: CC `sessionStorage.ts` / portable `getProjectDir(projectDir)`.
pub fn get_project_dir(project_dir: &str) -> PathBuf {
    get_projects_dir().join(sanitize_path(project_dir))
}

pub fn get_session_file_path(project_path: &str, session_id: &str) -> PathBuf {
    get_project_dir(project_path).join(format!("{session_id}.jsonl"))
}

/// Maps to CC `utils/sessionStorage.ts` `setAgentTranscriptSubdir(...)`.
pub fn set_agent_transcript_subdir(agent_id: &str, subdir: impl Into<String>) {
    if let Ok(mut subdirs) = AGENT_TRANSCRIPT_SUBDIRS.write() {
        subdirs.insert(agent_id.to_string(), subdir.into());
    }
}

/// Maps to CC `utils/sessionStorage.ts` `clearAgentTranscriptSubdir(...)`.
pub fn clear_agent_transcript_subdir(agent_id: &str) {
    if let Ok(mut subdirs) = AGENT_TRANSCRIPT_SUBDIRS.write() {
        subdirs.remove(agent_id);
    }
}

/// The project directory that owns every subagent artifact of the active
/// session.
///
/// Maps to: CC `getSessionProjectDir() ?? getProjectDir(getOriginalCwd())`
/// (`sessionStorage.ts:250`) — the same pair `getTranscriptPath` (`:203`) and
/// `getRemoteAgentsDir` (`:321`) read, with CC's own comment on `:248-250`
/// spelling out the invariant: "subagent transcripts live under the session
/// dir, so if the session transcript is at sessionProjectDir, subagent
/// transcripts are too."
///
/// This must NOT be derived from a run cwd. CC enters an AsyncLocalStorage cwd
/// override for the whole AgentTool run (`AgentTool.tsx:916-917`
/// `cwdOverridePath ? runWithCwdOverride(cwdOverridePath, fn) : fn()`, applied
/// at `:1000` around the async lifecycle and `:1065` around the sync path; also
/// `resumeAgent.ts:228` for the resumed-worktree path), yet `getOriginalCwd`
/// and `getSessionProjectDir` are bootstrap state that the override never
/// touches — so a worktree-isolated agent still writes under the ORIGINAL
/// project dir. Routing on the run cwd instead put the transcript under
/// `projects/<sanitized worktree>` while `writeAgentMetadata` and the resume
/// reader kept looking under the original, and resume failed with "No
/// transcript found for agent ID".
fn agent_artifacts_project_dir() -> PathBuf {
    crate::bootstrap::state::get_session_project_dir().unwrap_or_else(|| {
        get_project_dir(&crate::bootstrap::state::get_original_cwd().to_string_lossy())
    })
}

/// Maps to CC `utils/sessionStorage.ts` `getAgentTranscriptPath(...)`
/// (`:252-256`) once the project dir is resolved.
fn agent_transcript_path_in(project_dir: &Path, session_id: &str, agent_id: &str) -> PathBuf {
    let base = project_dir.join(session_id).join("subagents");
    let base = AGENT_TRANSCRIPT_SUBDIRS
        .read()
        .ok()
        .and_then(|subdirs| subdirs.get(agent_id).cloned())
        .map(|subdir| base.join(subdir))
        .unwrap_or(base);
    base.join(format!("agent-{agent_id}.jsonl"))
}

/// Maps to CC `utils/sessionStorage.ts` `getAgentTranscriptPath(...)` with
/// explicit project/session inputs for deterministic tests.
///
/// CC has no such overload — `getAgentTranscriptPath` is always the active
/// session's. Only use this for a session that is provably not the active one
/// (otherwise it bypasses [`agent_artifacts_project_dir`] and re-opens the
/// split-root bug).
pub fn get_agent_transcript_path_for_session(
    project_path: &str,
    session_id: &str,
    agent_id: &str,
) -> PathBuf {
    agent_transcript_path_in(&get_project_dir(project_path), session_id, agent_id)
}

/// Maps to CC `utils/sessionStorage.ts` `getAgentTranscriptPath(agentId)`
/// (`:247-257`) using the active bootstrap session id.
pub fn get_agent_transcript_path(agent_id: &str) -> PathBuf {
    agent_transcript_path_in(
        &agent_artifacts_project_dir(),
        &crate::bootstrap::state::get_session_id(),
        agent_id,
    )
}

fn get_agent_metadata_path_for_session(
    project_path: &str,
    session_id: &str,
    agent_id: &str,
) -> PathBuf {
    get_agent_transcript_path_for_session(project_path, session_id, agent_id)
        .with_extension("meta.json")
}

fn get_agent_metadata_path(agent_id: &str) -> PathBuf {
    get_agent_transcript_path(agent_id).with_extension("meta.json")
}

/// Maps to CC `utils/sessionStorage.ts` `AgentMetadata`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMetadata {
    pub agent_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Maps to CC `utils/sessionStorage.ts` `writeAgentMetadata(...)`.
///
/// Writes the same `agent-<id>.meta.json` sidecar when session persistence is
/// enabled by the repository policy.
pub fn write_agent_metadata_for_session(
    project_path: &str,
    session_id: &str,
    agent_id: &str,
    metadata: &AgentMetadata,
) -> anyhow::Result<()> {
    if !is_session_write_enabled() {
        tracing::info!("[READ_ONLY] write_agent_metadata: session writes are disabled");
        return Ok(());
    }
    let path = get_agent_metadata_path_for_session(project_path, session_id, agent_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string(metadata)?)?;
    Ok(())
}

pub fn write_agent_metadata(agent_id: &str, metadata: &AgentMetadata) -> anyhow::Result<()> {
    if !is_session_write_enabled() {
        tracing::info!("[READ_ONLY] write_agent_metadata: session writes are disabled");
        return Ok(());
    }
    let path = get_agent_metadata_path(agent_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string(metadata)?)?;
    Ok(())
}

/// Maps to CC `utils/sessionStorage.ts` `readAgentMetadata(...)`.
pub fn read_agent_metadata_for_session(
    project_path: &str,
    session_id: &str,
    agent_id: &str,
) -> anyhow::Result<Option<AgentMetadata>> {
    let path = get_agent_metadata_path_for_session(project_path, session_id, agent_id);
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(Some(crate::utils::json::parse_json_as(&raw)?))
}

pub fn read_agent_metadata(agent_id: &str) -> anyhow::Result<Option<AgentMetadata>> {
    let path = get_agent_metadata_path(agent_id);
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(Some(crate::utils::json::parse_json_as(&raw)?))
}

/// Maps to CC `utils/sessionStorage.ts#getAgentTranscript` return shape.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentTranscript {
    pub messages: Vec<crate::types::message::Message>,
    pub content_replacements: Vec<serde_json::Value>,
}

/// Maps to CC `utils/sessionStorage.ts#getAgentTranscript` with explicit
/// project/session inputs for deterministic tests.
pub fn get_agent_transcript_for_session(
    project_path: &str,
    session_id: &str,
    agent_id: &str,
) -> Option<AgentTranscript> {
    let path = get_agent_transcript_path_for_session(project_path, session_id, agent_id);
    get_agent_transcript_from_path(&path, agent_id)
}

/// Maps to CC `utils/sessionStorage.ts#getAgentTranscript`.
pub fn get_agent_transcript(agent_id: &str) -> Option<AgentTranscript> {
    let path = get_agent_transcript_path(agent_id);
    get_agent_transcript_from_path(&path, agent_id)
}

/// The read half of [`get_agent_transcript`], for a caller that resolved
/// `getAgentTranscriptPath` itself at CC's evaluation point (`:4194`, before
/// the first await) and reads off-thread.
pub(crate) fn get_agent_transcript_from_path(
    path: &Path,
    agent_id: &str,
) -> Option<AgentTranscript> {
    let session = load_session_structured_from_path(path);
    let agent_message_uuids = session
        .message_order
        .iter()
        .filter(|uuid| {
            session.messages.get(*uuid).is_some_and(|message| {
                message.get("agentId").and_then(|value| value.as_str()) == Some(agent_id)
                    && message
                        .get("isSidechain")
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false)
            })
        })
        .cloned()
        .collect::<Vec<_>>();
    if agent_message_uuids.is_empty() {
        return None;
    }
    let parent_uuids = agent_message_uuids
        .iter()
        .filter_map(|uuid| session.messages.get(uuid))
        .filter_map(|message| message.get("parentUuid").and_then(|value| value.as_str()))
        .map(str::to_string)
        .collect::<HashSet<_>>();
    // CC `findLatestMessage(agentMessages, msg => !parentUuids.has(msg.uuid))`
    // (sessionStorage.ts:4209-4214): the newest leaf by timestamp, not the
    // last one in the file — parallel tool results each end a branch.
    let leaf_uuid = find_latest_message(
        agent_message_uuids
            .iter()
            .filter_map(|uuid| session.messages.get(uuid)),
        |message| {
            message
                .get("uuid")
                .and_then(|value| value.as_str())
                .is_some_and(|uuid| !parent_uuids.contains(uuid))
        },
    )
    .and_then(|message| message.get("uuid").and_then(|value| value.as_str()))
    .map(str::to_string)?;
    let messages = build_conversation_chain(&session, &leaf_uuid)
        .into_iter()
        .filter(|message| message.get("agentId").and_then(|value| value.as_str()) == Some(agent_id))
        .filter_map(agent_transcript_entry_to_message)
        .collect::<Vec<_>>();
    if messages.is_empty() {
        return None;
    }
    Some(AgentTranscript {
        messages,
        content_replacements: session
            .agent_content_replacements
            .get(agent_id)
            .cloned()
            .unwrap_or_default(),
    })
}

fn agent_transcript_entry_to_message(
    entry: serde_json::Value,
) -> Option<crate::types::message::Message> {
    match entry.get("type").and_then(|value| value.as_str())? {
        "user" => {
            let mut content = transcript_user_content_blocks(
                entry
                    .pointer("/message/content")
                    .unwrap_or(&serde_json::Value::Null),
                entry.get("isMeta").and_then(|value| value.as_bool()) == Some(true),
            );
            if let Some(tool_use_result) = entry.get("toolUseResult").cloned() {
                if let Some(crate::types::message::UserContent::ToolResult(result)) =
                    content.iter_mut().find(|content| {
                        matches!(content, crate::types::message::UserContent::ToolResult(_))
                    })
                {
                    result.tool_use_result = Some(tool_use_result);
                }
            }
            Some(crate::types::message::Message::User(
                crate::types::message::UserMessage {
                    uuid: transcript_entry_uuid(&entry),
                    timestamp: transcript_entry_timestamp(&entry),
                    content,
                    is_compact_summary: entry
                        .get("isCompactSummary")
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false),
                    plan_content: None,
                    image_paste_ids: None,
                    // CC persists the whole envelope (`types/message.ts:50-62`);
                    // read the real values from the transcript entry.
                    is_visible_in_transcript_only: entry
                        .get("isVisibleInTranscriptOnly")
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false),
                    mcp_meta: entry.get("mcpMeta").cloned(),
                    source_tool_assistant_uuid: entry
                        .get("sourceToolAssistantUUID")
                        .and_then(|value| value.as_str())
                        .map(str::to_string),
                    permission_mode: entry
                        .get("permissionMode")
                        .and_then(|value| value.as_str())
                        .map(str::to_string),
                    origin: entry.get("origin").cloned(),
                    summarize_metadata: entry
                        .get("summarizeMetadata")
                        .cloned()
                        .and_then(|value| serde_json::from_value(value).ok()),
                },
            ))
        }
        "assistant" => {
            let mut content = transcript_assistant_content_blocks(
                entry
                    .pointer("/message/content")
                    .unwrap_or(&serde_json::Value::Null),
            );
            content.push(crate::types::message::AssistantContent::MessageIdentity(
                crate::types::message::AssistantMessageIdentity {
                    // No uuid here: the row's uuid is the envelope, set on
                    // `AssistantMessage.uuid` below via `transcript_entry_uuid`.
                    // CC spreads one uuid per message (`sessionStorage.ts:1048`).
                    request_id: entry
                        .get("requestId")
                        .or_else(|| entry.get("request_id"))
                        .and_then(|value| value.as_str())
                        .map(str::to_string),
                    api_message_id: entry
                        .pointer("/message/id")
                        .and_then(|value| value.as_str())
                        .map(str::to_string),
                    // CC persists these on the envelope (`types/message.ts:41-44`).
                    is_api_error_message: entry
                        .get("isApiErrorMessage")
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false),
                    api_error: entry.get("apiError").cloned(),
                    error: entry.get("error").cloned(),
                    error_details: entry
                        .get("errorDetails")
                        .and_then(|value| value.as_str())
                        .map(str::to_string),
                },
            ));
            Some(crate::types::message::Message::Assistant(
                crate::types::message::AssistantMessage {
                    uuid: transcript_entry_uuid(&entry),
                    timestamp: transcript_entry_timestamp(&entry),
                    content,
                    model: entry
                        .pointer("/message/model")
                        .and_then(|value| value.as_str())
                        .map(str::to_string),
                    stop_reason: entry
                        .pointer("/message/stop_reason")
                        .cloned()
                        .and_then(|value| serde_json::from_value(value).ok()),
                    usage: entry
                        .pointer("/message/usage")
                        .cloned()
                        .and_then(|value| serde_json::from_value(value).ok()),
                },
            ))
        }
        "system" => Some(crate::types::message::Message::System(
            // Shared wire→union adapter (batch D1): subtype and per-subtype
            // fields survive the round trip instead of collapsing to a text
            // row.
            crate::utils::conversation_recovery::system_message_from_entry(
                &entry,
                transcript_entry_uuid(&entry),
                transcript_entry_timestamp(&entry),
            ),
        )),
        "attachment" => Some(crate::types::message::Message::Attachment(
            // Typed at the seam (batch D2); unrecognized payloads ride
            // `Attachment::Unknown`, and the verbatim wire form is kept so
            // fields the typed enum does not declare survive a round-trip the
            // way CC's plain JS object does. Hook attachments are no
            // exception: CC has no other carrier for them.
            crate::types::message::AttachmentMessage::from_wire_payload(
                transcript_entry_uuid(&entry),
                transcript_entry_timestamp(&entry),
                entry.get("attachment")?.clone(),
            ),
        )),
        _ => None,
    }
}

/// Real identity from the cold session entry; mint only when absent (C3a).
fn transcript_entry_uuid(entry: &serde_json::Value) -> String {
    entry
        .get("uuid")
        .and_then(|value| value.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
}

fn transcript_entry_timestamp(entry: &serde_json::Value) -> chrono::DateTime<chrono::Utc> {
    entry
        .get("timestamp")
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_else(chrono::Utc::now)
}

fn transcript_user_content_blocks(
    value: &serde_json::Value,
    is_meta: bool,
) -> Vec<crate::types::message::UserContent> {
    let blocks = value.as_array().map(Vec::as_slice).unwrap_or(&[]);
    blocks
        .iter()
        .filter_map(
            |block| match block.get("type").and_then(|value| value.as_str()) {
                // CC reads the block back as written: its other keys with
                // it, and one whose `text` is not a string whole.
                Some("text") => Some(crate::types::message::UserContent::from_content_block(
                    block.clone(),
                    is_meta,
                )),
                Some("image") => Some(crate::types::message::UserContent::from_image_block(block.clone(), is_meta)),
                // A plain base64 document as the typed variants; any other
                // (URL, text or content source, extra fields) whole.
                Some("document") => Some(crate::types::message::UserContent::from_content_block(
                    block.clone(),
                    is_meta,
                )),
                Some("tool_result") => Some(crate::types::message::UserContent::ToolResult(
                    crate::types::message::ToolResult {
                        tool_use_id: crate::types::ids::ToolUseId(
                            block
                                .get("tool_use_id")
                                .and_then(|value| value.as_str())
                                .unwrap_or_default()
                                .to_string(),
                        ),
                        content: block
                            .get("content")
                            .and_then(|value| value.as_str().map(str::to_string))
                            .unwrap_or_default(),
                        is_error: block
                            .get("is_error")
                            .and_then(|value| value.as_bool())
                            .unwrap_or(false),
                        content_blocks: block
                            .get("content")
                            .and_then(serde_json::Value::as_array)
                            .map(|blocks| {
                                blocks
                                    .iter()
                                    .map(crate::types::message::ToolResultContentBlock::from_structured_value)
                                    .collect()
                            })
                            .unwrap_or_default(),
                        tool_use_result: None,
                    },
                )),
                // Any other block the user message held, as recorded — CC
                // resumes the message as it was written.
                Some(_) => Some(crate::types::message::UserContent::from_content_block(
                    block.clone(),
                    is_meta,
                )),
                None => None,
            },
        )
        .collect()
}

fn transcript_assistant_content_blocks(
    value: &serde_json::Value,
) -> Vec<crate::types::message::AssistantContent> {
    let blocks = value.as_array().map(Vec::as_slice).unwrap_or(&[]);
    blocks
        .iter()
        .filter_map(
            |block| match block.get("type").and_then(|value| value.as_str()) {
                Some("text") => Some(crate::types::message::AssistantContent::Text(
                    crate::types::message::TextBlockParam::with_block_keys(
                        block
                            .get("text")
                            .and_then(|value| value.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        block.as_object()?,
                    ),
                )),
                // CC reads the block back as written: its `signature` (`null`
                // or left out too) and other keys with it.
                Some("thinking") => Some(crate::types::message::AssistantContent::Thinking(
                    crate::types::message::ThinkingBlockParam::from_transcript_block(
                        block.as_object()?,
                    ),
                )),
                Some("redacted_thinking") => {
                    Some(crate::types::message::AssistantContent::RedactedThinking {
                        data: block
                            .get("data")
                            .and_then(|value| value.as_str())
                            .unwrap_or_default()
                            .to_string(),
                    })
                }
                Some("tool_use") => Some(crate::types::message::AssistantContent::ToolUse(
                    transcript_tool_use_block(block),
                )),
                Some("server_tool_use") => {
                    Some(crate::types::message::AssistantContent::ServerToolUse(
                        transcript_tool_use_block(block),
                    ))
                }
                // One the typed shape cannot hold is read back as written.
                Some("web_search_tool_result") => Some(
                    match (
                        block.get("tool_use_id").and_then(|value| value.as_str()),
                        block.get("content"),
                    ) {
                        (Some(tool_use_id), Some(content)) => {
                            crate::types::message::AssistantContent::WebSearchToolResult {
                                tool_use_id: crate::types::ids::ToolUseId(tool_use_id.to_string()),
                                content: content.clone(),
                            }
                        }
                        _ => crate::types::message::AssistantContent::Raw(block.clone()),
                    },
                ),
                // CC `AdvisorToolResultBlock` (`utils/advisor.ts:16-32`); a
                // block the typed shape cannot hold is read back as written.
                Some("advisor_tool_result") => Some(
                    crate::types::message::AssistantContent::from_advisor_block(block),
                ),
                // CC's message is the row as written, so a block of a type the
                // port has no variant for comes back unchanged
                // (`claude.ts:2037-2050`).
                Some(_) => Some(crate::types::message::AssistantContent::Raw(block.clone())),
                None => None,
            },
        )
        .collect()
}

fn transcript_tool_use_block(block: &serde_json::Value) -> crate::types::message::ToolUseBlock {
    crate::types::message::ToolUseBlock {
        id: crate::types::ids::ToolUseId(
            block
                .get("id")
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_string(),
        ),
        name: block
            .get("name")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string(),
        input: block
            .get("input")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({})),
    }
}

// Lite session list.

const INITIAL_ENRICH_COUNT: usize = 50;

/// Maps to: CC `utils/sessionStorage.ts::SessionLogResult`.
#[derive(Clone, Debug, Default)]
pub struct SessionLogResult {
    pub logs: Vec<LogOption>,
    pub all_stat_logs: Vec<LogOption>,
    pub next_index: usize,
}

/// Maps to: CC `enrichLogs(...)` return value.
#[derive(Clone, Debug, Default)]
pub struct EnrichLogsResult {
    pub logs: Vec<LogOption>,
    pub next_index: usize,
}

/// Maps to: CC `utils/sessionStorage.ts:2927-2934` `getSessionIdFromLog`: a
/// lite log's own session ID, else the first message's.
pub fn get_session_id_from_log(log: &LogOption) -> Option<String> {
    if let Some(session_id) = log.session_id.as_deref().truthy() {
        return Some(session_id.to_string());
    }
    log.messages
        .first()
        .and_then(|message| message.get("sessionId"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

/// Maps to: CC `utils/sessionStorage.ts:2940-2942` `isLiteLog`: no messages
/// and a session ID; the `isLite` flag is not consulted.
pub fn is_lite_log(log: &LogOption) -> bool {
    log.messages.is_empty() && log.session_id.is_some()
}

/// Maps to: CC `utils/sessionStorage.ts:2949-3056` `loadFullLog`: a lite
/// log with its transcript chain and session-scoped metadata. A log that is
/// already full, has no file, cannot be read, has no messages or no
/// user/assistant leaf comes back as it is; otherwise the maps are read by
/// the leaf's session ID, and a leaf without one keeps the log's own fields.
pub fn load_full_log(log: &LogOption) -> LogOption {
    if !is_lite_log(log) {
        return log.clone();
    }
    let Some(session_file) = log.full_path.as_deref() else {
        return log.clone();
    };
    let session = load_session_structured_from_path(session_file);
    if session.messages.is_empty() {
        return log.clone();
    }
    let Some(leaf_uuid) = get_latest_leaf_uuid(&session) else {
        return log.clone();
    };
    let leaf = &session.messages[&leaf_uuid];
    let transcript = build_conversation_chain(&session, &leaf_uuid);
    // The leaf's session ID: forked sessions copy chain[0] from the source,
    // but metadata entries are keyed by the current session.
    let session_id = leaf
        .get("sessionId")
        .and_then(serde_json::Value::as_str)
        .truthy();
    let by_session = |map: &HashMap<String, String>, own: &Option<String>| match session_id {
        Some(session_id) => map.get(session_id).cloned(),
        None => own.clone(),
    };
    let first = transcript.first();
    LogOption {
        first_prompt: extract_first_prompt(&transcript),
        message_count: count_visible_messages(&transcript),
        summary: session.summaries.get(&leaf_uuid).cloned(),
        custom_title: by_session(&session.custom_titles, &log.custom_title),
        tag: by_session(&session.tags, &log.tag),
        agent_name: by_session(&session.agent_names, &log.agent_name),
        agent_color: by_session(&session.agent_colors, &log.agent_color),
        agent_setting: by_session(&session.agent_settings, &log.agent_setting),
        mode: by_session(&session.modes, &log.mode),
        worktree_session: match session_id.and_then(|id| session.worktree_states.get(id)) {
            Some(worktree) => Some(worktree.clone()),
            None => log.worktree_session.clone(),
        },
        pr_number: match session_id {
            Some(session_id) => session.pr_numbers.get(session_id).copied(),
            None => log.pr_number,
        },
        pr_url: by_session(&session.pr_urls, &log.pr_url),
        pr_repository: by_session(&session.pr_repositories, &log.pr_repository),
        git_branch: leaf
            .get("gitBranch")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .or_else(|| log.git_branch.clone()),
        is_sidechain: first
            .and_then(|message| message.get("isSidechain"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(log.is_sidechain),
        team_name: first
            .and_then(|message| message.get("teamName"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .or_else(|| log.team_name.clone()),
        leaf_uuid: Some(leaf_uuid.clone()),
        file_history_snapshots: Some(build_file_history_snapshot_chain(
            &session.file_history_snapshots,
            &transcript,
        )),
        attribution_snapshots: Some(session.attribution_snapshots.clone()),
        content_replacements: match session_id {
            Some(session_id) => Some(
                session
                    .content_replacements
                    .get(session_id)
                    .cloned()
                    .unwrap_or_default(),
            ),
            None => log.content_replacements.clone(),
        },
        // Filtered to the resumed session's entries, in commit order.
        context_collapse_commits: session_id.map(|session_id| {
            session
                .context_collapse_commits
                .iter()
                .filter(|entry| entry.get("sessionId").and_then(|v| v.as_str()) == Some(session_id))
                .cloned()
                .collect()
        }),
        context_collapse_snapshot: session_id.and_then(|session_id| {
            session
                .context_collapse_snapshot
                .as_ref()
                .filter(|entry| entry.get("sessionId").and_then(|v| v.as_str()) == Some(session_id))
                .cloned()
        }),
        messages: remove_extra_fields(transcript),
        ..log.clone()
    }
}

/// Maps to: CC `utils/sessionStorage.ts:2248-2272`
/// `buildFileHistorySnapshotChain`: the snapshots of the chain's messages, a
/// truthy `isSnapshotUpdate` replacing the earlier one of the same
/// `messageId`. That ID is a `Map` key whatever its type, so it is keyed by
/// its JSON text, a missing one as `undefined`. A missing or `null`
/// `snapshot` throws in CC; it is skipped here.
fn build_file_history_snapshot_chain(
    file_history_snapshots: &HashMap<String, serde_json::Value>,
    conversation: &[serde_json::Value],
) -> Vec<serde_json::Value> {
    let mut snapshots = Vec::new();
    let mut index_by_message_id: HashMap<Option<String>, usize> = HashMap::new();
    for message in conversation {
        let Some(snapshot_message) = message
            .get("uuid")
            .and_then(|value| value.as_str())
            .and_then(|uuid| file_history_snapshots.get(uuid))
        else {
            continue;
        };
        let Some(snapshot) = snapshot_message
            .get("snapshot")
            .filter(|snapshot| !snapshot.is_null())
        else {
            continue;
        };
        let message_id = snapshot.get("messageId").map(serde_json::Value::to_string);
        let existing_index = if snapshot_message
            .get("isSnapshotUpdate")
            .is_some_and(crate::utils::zod::js_to_boolean)
        {
            index_by_message_id.get(&message_id).copied()
        } else {
            None
        };
        match existing_index {
            Some(index) => snapshots[index] = snapshot.clone(),
            None => {
                index_by_message_id.insert(message_id, snapshots.len());
                snapshots.push(snapshot.clone());
            }
        }
    }
    snapshots
}

/// Maps to: CC `utils/sessionStorage.ts:2479-2524` `convertToLogOption`: a
/// full log of `transcript`, dated by its first and last messages. A
/// timestamp that does not parse reads as the epoch (CC gets an invalid
/// `Date`).
#[allow(clippy::too_many_arguments)]
fn convert_to_log_option(
    transcript: Vec<serde_json::Value>,
    value: i64,
    summary: Option<String>,
    custom_title: Option<String>,
    file_history_snapshots: Option<Vec<serde_json::Value>>,
    tag: Option<String>,
    full_path: Option<PathBuf>,
    attribution_snapshots: Option<Vec<serde_json::Value>>,
    agent_setting: Option<String>,
    content_replacements: Option<Vec<serde_json::Value>>,
) -> LogOption {
    let field = |message: Option<&serde_json::Value>, key: &str| {
        message
            .and_then(|message| message.get(key))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let first = transcript.first();
    let last = transcript.last();
    let date_of = |message: Option<&serde_json::Value>| {
        field(message, "timestamp")
            .and_then(|timestamp| chrono::DateTime::parse_from_rfc3339(&timestamp).ok())
            .map(std::time::SystemTime::from)
            .unwrap_or(std::time::UNIX_EPOCH)
    };
    LogOption {
        date: field(last, "timestamp").unwrap_or_default(),
        full_path,
        value,
        created: date_of(first),
        modified: date_of(last),
        first_prompt: extract_first_prompt(&transcript),
        message_count: count_visible_messages(&transcript),
        is_sidechain: first
            .and_then(|message| message.get("isSidechain"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        team_name: field(first, "teamName"),
        agent_name: field(first, "agentName"),
        agent_setting,
        leaf_uuid: field(last, "uuid"),
        summary,
        custom_title,
        tag,
        file_history_snapshots,
        attribution_snapshots,
        content_replacements,
        git_branch: field(last, "gitBranch"),
        project_path: field(first, "cwd"),
        messages: remove_extra_fields(transcript),
        ..LogOption::default()
    }
}

/// Maps to: CC `utils/sessionStorage.ts:125-126` `SKIP_FIRST_PROMPT_PATTERN`.
static SKIP_FIRST_PROMPT_PATTERN: LazyLock<regress::Regex> = LazyLock::new(|| {
    regress::Regex::new(r"^(?:\s*<[a-z][\w-]*[\s>]|\[Request interrupted by user[^\]]*\])")
        .expect("valid first-prompt skip pattern")
});

/// Maps to: CC `utils/sessionStorage.ts:1725-1740` `extractFirstPrompt`.
fn extract_first_prompt(transcript: &[serde_json::Value]) -> String {
    match get_first_meaningful_user_message_text_content(transcript) {
        Some(text) => {
            truncate_prompt_text(text.replace('\n', " ").js_trim(), MAX_FIRST_PROMPT_CHARS)
        }
        None => "No prompt".to_string(),
    }
}

/// Maps to: CC `utils/sessionStorage.ts:1746-1812`
/// `getFirstMeaningfulUserMessageTextContent`: the first user text that is
/// not meta, a compact summary, a built-in or argument-less slash command, or
/// a skipped tag; a custom command with arguments reads as `"/cmd args"` and
/// bash input as `"! input"`.
fn get_first_meaningful_user_message_text_content<'a>(
    transcript: impl IntoIterator<Item = &'a serde_json::Value>,
) -> Option<String> {
    let truthy = |message: &serde_json::Value, key: &str| {
        message
            .get(key)
            .is_some_and(crate::utils::zod::js_to_boolean)
    };
    for message in transcript {
        if message.get("type").and_then(|v| v.as_str()) != Some("user")
            || truthy(message, "isMeta")
            || truthy(message, "isCompactSummary")
        {
            continue;
        }
        let Some(content) = message
            .get("message")
            .and_then(|message| message.get("content"))
            .filter(|content| crate::utils::zod::js_to_boolean(content))
        else {
            continue;
        };
        let texts = match content {
            serde_json::Value::String(text) => vec![text.clone()],
            serde_json::Value::Array(blocks) => blocks
                .iter()
                .filter(|block| block.get("type").and_then(|v| v.as_str()) == Some("text"))
                .filter_map(|block| block.get("text").and_then(|v| v.as_str()))
                .map(str::to_string)
                .collect(),
            _ => Vec::new(),
        };
        for text in texts.into_iter().filter(|text| !text.is_empty()) {
            // Each `extractTag` test is JS truthiness, so an empty tag
            // falls through.
            if let Some(command_name_tag) =
                crate::utils::messages::extract_tag(&text, crate::constants::xml::COMMAND_NAME_TAG)
                    .truthy()
            {
                let command_name = command_name_tag
                    .strip_prefix('/')
                    .unwrap_or(&command_name_tag);
                if crate::commands::built_in_command_names().contains(command_name) {
                    continue;
                }
                let command_args = crate::utils::messages::extract_tag(
                    &text,
                    crate::constants::xml::COMMAND_ARGS_TAG,
                )
                .map(|args| args.js_trim().to_string())
                .unwrap_or_default();
                if command_args.is_empty() {
                    continue;
                }
                return Some(format!("{command_name_tag} {command_args}"));
            }
            if let Some(bash_input) =
                crate::utils::messages::extract_tag(&text, crate::constants::xml::BASH_INPUT_TAG)
                    .truthy()
            {
                return Some(format!("! {bash_input}"));
            }
            if SKIP_FIRST_PROMPT_PATTERN.find(&text).is_some() {
                continue;
            }
            return Some(text);
        }
    }
    None
}

/// Maps to: CC `utils/sessionStorage.ts:2453-2477` `countVisibleMessages`:
/// user messages with visible content (not meta; text, image or document
/// blocks, or non-blank string content) and assistant messages with
/// non-blank text.
fn count_visible_messages(transcript: &[serde_json::Value]) -> usize {
    transcript
        .iter()
        .filter(
            |message| match message.get("type").and_then(|v| v.as_str()) {
                Some("user") => has_visible_user_content(message),
                Some("assistant") => has_visible_assistant_content(message),
                _ => false,
            },
        )
        .count()
}

/// Maps to: CC `utils/sessionStorage.ts:2399-2424` `hasVisibleUserContent`.
fn has_visible_user_content(message: &serde_json::Value) -> bool {
    if message
        .get("isMeta")
        .is_some_and(crate::utils::zod::js_to_boolean)
    {
        return false;
    }
    match message
        .get("message")
        .and_then(|message| message.get("content"))
    {
        Some(serde_json::Value::String(text)) => !text.js_trim().is_empty(),
        Some(serde_json::Value::Array(blocks)) => blocks.iter().any(|block| {
            matches!(
                block.get("type").and_then(|v| v.as_str()),
                Some("text" | "image" | "document")
            )
        }),
        _ => false,
    }
}

/// Maps to: CC `utils/sessionStorage.ts:2430-2443` `hasVisibleAssistantContent`.
fn has_visible_assistant_content(message: &serde_json::Value) -> bool {
    message
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(serde_json::Value::as_array)
        .is_some_and(|blocks| {
            blocks.iter().any(|block| {
                block.get("type").and_then(|v| v.as_str()) == Some("text")
                    && block
                        .get("text")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|text| !text.js_trim().is_empty())
            })
        })
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

/// Read-only synchronous projection of CC `loadMessageLogs(limit)`
/// (`sessionStorage.ts:3939-3956`): `fetchLogs` (`:2559-2566`) lists only
/// `getProjectDir(getOriginalCwd())`, no other worktree's sessions; then
/// `enrichLogs`, `sortLogs` and the renumbering of `value`.
pub fn load_message_logs(limit: Option<usize>) -> Vec<LogOption> {
    let cwd = crate::bootstrap::state::get_original_cwd()
        .to_string_lossy()
        .into_owned();
    let all_logs = get_session_files_lite(&get_project_dir(&cwd), limit, Some(&cwd));
    let mut logs = enrich_logs(&all_logs, 0, all_logs.len()).logs;
    sort_logs(&mut logs);
    for (index, log) in logs.iter_mut().enumerate() {
        log.value = index as i64;
    }
    logs
}

/// Maps to: CC `loadSameRepoMessageLogs` (`sessionStorage.ts:4073-4084`):
/// the first `INITIAL_ENRICH_COUNT` enriched logs of the progressive load.
pub fn load_same_repo_message_logs(worktree_paths: &[String]) -> Vec<LogOption> {
    load_same_repo_message_logs_progressive(worktree_paths).logs
}

/// Maps to: CC `loadAllProjectsMessageLogs` (`sessionStorage.ts:3963-3976`)
/// without `skipIndex` (only the unported /insights passes it).
pub fn load_all_projects_message_logs() -> Vec<LogOption> {
    load_all_projects_message_logs_progressive().logs
}

/// Maps to: CC `loadSameRepoMessageLogsProgressive`
/// (`sessionStorage.ts:4086-4110`).
pub fn load_same_repo_message_logs_progressive(worktree_paths: &[String]) -> SessionLogResult {
    let all_stat_logs = get_stat_only_logs_for_worktrees(worktree_paths);
    let mut enriched = enrich_logs(&all_stat_logs, 0, INITIAL_ENRICH_COUNT);
    for (index, log) in enriched.logs.iter_mut().enumerate() {
        log.value = index as i64;
    }
    SessionLogResult {
        logs: enriched.logs,
        all_stat_logs,
        next_index: enriched.next_index,
    }
}

/// Maps to: CC `loadAllProjectsMessageLogsProgressive`
/// (`sessionStorage.ts:4018-4049`): every project directory's lite logs,
/// without a project path, deduplicated by session.
pub fn load_all_projects_message_logs_progressive() -> SessionLogResult {
    let Ok(entries) = std::fs::read_dir(get_projects_dir()) else {
        return SessionLogResult::default();
    };
    let mut raw_logs = Vec::new();
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            raw_logs.extend(get_session_files_lite(&entry.path(), None, None));
        }
    }
    let all_stat_logs = deduplicate_logs_by_session_id(raw_logs);
    let mut enriched = enrich_logs(&all_stat_logs, 0, INITIAL_ENRICH_COUNT);
    for (index, log) in enriched.logs.iter_mut().enumerate() {
        log.value = index as i64;
    }
    SessionLogResult {
        logs: enriched.logs,
        all_stat_logs,
        next_index: enriched.next_index,
    }
}

/// Maps to: CC `enrichLogs(allLogs, startIndex, count)`.
pub fn enrich_logs(all_logs: &[LogOption], start_index: usize, count: usize) -> EnrichLogsResult {
    let mut logs = Vec::new();
    let mut index = start_index.min(all_logs.len());
    while index < all_logs.len() && logs.len() < count {
        let log = all_logs[index].clone();
        index += 1;
        if let Some(enriched) = enrich_log(log) {
            logs.push(enriched);
        }
    }
    EnrichLogsResult {
        logs,
        next_index: index,
    }
}

/// Test fixture helper: every enriched lite log of `project_path`'s project
/// directory.
#[cfg(test)]
pub fn list_sessions(project_path: &str) -> Vec<LogOption> {
    let stat_logs =
        get_session_files_lite(&get_project_dir(project_path), None, Some(project_path));
    enrich_logs(&stat_logs, 0, stat_logs.len()).logs
}

/// Rust representation of CC `searchSessionsByCustomTitle`'s optional options.
#[derive(Clone, Copy, Debug, Default)]
pub struct SearchSessionsByCustomTitleOptions {
    pub limit: Option<isize>,
    pub exact: bool,
}

/// Maps to: CC `utils/sessionStorage.ts:3065-3106`
/// `searchSessionsByCustomTitle`: every same-repo lite log enriched (not the
/// picker's first page), matched by its JS-lowercased, trimmed custom title.
pub fn search_sessions_by_custom_title(
    query: &str,
    options: Option<SearchSessionsByCustomTitleOptions>,
) -> Vec<LogOption> {
    let options = options.unwrap_or_default();
    let cwd = crate::bootstrap::state::get_original_cwd()
        .to_string_lossy()
        .into_owned();
    let worktree_paths = crate::utils::get_worktree_paths::get_worktree_paths(&cwd);
    let all_stat_logs = get_stat_only_logs_for_worktrees(&worktree_paths);
    let logs = enrich_logs(&all_stat_logs, 0, all_stat_logs.len()).logs;
    let normalize = |value: &str| value.to_lowercase().js_trim().to_string();
    let normalized_query = normalize(query);
    let mut matching = Vec::<LogOption>::new();
    let mut by_id = HashMap::<String, usize>::new();
    for log in logs {
        let Some(title) = log.custom_title.as_deref().map(normalize) else {
            continue;
        };
        if title.is_empty()
            || !(if options.exact {
                title == normalized_query
            } else {
                title.contains(&normalized_query)
            })
        {
            continue;
        }
        let Some(session_id) = get_session_id_from_log(&log).truthy() else {
            continue;
        };
        if let Some(&index) = by_id.get(&session_id) {
            if log.modified > matching[index].modified {
                matching[index] = log;
            }
        } else {
            by_id.insert(session_id, matching.len());
            matching.push(log);
        }
    }
    matching.sort_by(|a, b| b.modified.cmp(&a.modified));
    if let Some(limit) = options.limit.filter(|limit| *limit != 0) {
        let end = if limit < 0 {
            matching.len().saturating_sub(limit.unsigned_abs())
        } else {
            limit as usize
        };
        matching.truncate(end);
    }
    matching
}

/// Maps to: CC `getStatOnlyLogsForWorktrees` (`sessionStorage.ts:4113-4182`):
/// the lite logs of every project directory that belongs to one of the
/// worktrees (the longest sanitized prefix wins), deduplicated by session.
/// With one worktree, or an unreadable projects directory, only the original
/// cwd's project. An all-miss prefix scan is an empty list, not that fallback.
/// On Windows prefixes and directory names compare lowercased (drive letters
/// differ in case between `git worktree list` and stored paths).
fn get_stat_only_logs_for_worktrees(worktree_paths: &[String]) -> Vec<LogOption> {
    let cwd = crate::bootstrap::state::get_original_cwd()
        .to_string_lossy()
        .into_owned();
    if worktree_paths.len() <= 1 {
        return get_session_files_lite(&get_project_dir(&cwd), None, Some(&cwd));
    }
    let fold = |name: String| {
        if cfg!(windows) {
            name.to_lowercase()
        } else {
            name
        }
    };

    let projects_dir = get_projects_dir();
    let Ok(entries) = std::fs::read_dir(&projects_dir) else {
        return get_session_files_lite(&get_project_dir(&cwd), None, Some(&cwd));
    };

    let mut indexed = worktree_paths
        .iter()
        .map(|path| (path.clone(), fold(sanitize_path(path))))
        .collect::<Vec<_>>();
    indexed.sort_by(|a, b| b.1.len().cmp(&a.1.len()));

    let mut all_logs = Vec::new();
    let mut seen_dirs = HashSet::new();
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let dir_name = fold(entry.file_name().to_string_lossy().to_string());
        if seen_dirs.contains(&dir_name) {
            continue;
        }
        for (worktree_path, prefix) in &indexed {
            if dir_name == *prefix || dir_name.starts_with(&format!("{prefix}-")) {
                seen_dirs.insert(dir_name.clone());
                all_logs.extend(get_session_files_lite(
                    &entry.path(),
                    None,
                    Some(worktree_path),
                ));
                break;
            }
        }
    }
    deduplicate_logs_by_session_id(all_logs)
}

/// Maps to: CC `getSessionFilesLite` (`sessionStorage.ts:4975-5016`) with
/// `getSessionFilesWithMtime` (`:4526-4569`): every regular file (a symlink
/// is not one) named `<uuid>.jsonl`, newest mtime first, a truthy `limit`
/// keeping that many, built as lite logs, by `sortLogs` and numbered. The
/// times are Node's `Stats` dates, whole milliseconds: `mtime`, and
/// `birthtime` as `created` (the epoch where the file system keeps none).
fn get_session_files_lite(
    project_dir: &Path,
    limit: Option<usize>,
    project_path: Option<&str>,
) -> Vec<LogOption> {
    let Ok(entries) = std::fs::read_dir(project_dir) else {
        return Vec::new();
    };
    let mut files = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let session_id = name.strip_suffix(".jsonl")?.to_string();
            if !validate_uuid(&session_id) {
                return None;
            }
            let path = entry.path();
            let stats = crate::utils::fs_operations::FsStats::from(std::fs::metadata(&path).ok()?);
            let modified = stats.mtime().ok()?;
            let created = stats.birthtime().unwrap_or(std::time::UNIX_EPOCH);
            Some((session_id, path, modified, created, stats.size))
        })
        .collect::<Vec<_>>();
    files.sort_by(|a, b| b.2.cmp(&a.2));
    if let Some(limit) = limit.filter(|limit| *limit > 0) {
        files.truncate(limit);
    }

    let mut logs = files
        .into_iter()
        .map(|(session_id, path, modified, created, size)| LogOption {
            date: chrono::DateTime::<chrono::Utc>::from(modified)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            is_lite: Some(true),
            full_path: Some(path),
            created,
            modified,
            file_size: Some(size),
            session_id: Some(session_id),
            project_path: project_path.map(str::to_string),
            ..LogOption::default()
        })
        .collect::<Vec<_>>();
    sort_logs(&mut logs);
    for (index, log) in logs.iter_mut().enumerate() {
        log.value = index as i64;
    }
    logs
}

/// Maps to: CC `utils/sessionStorage.ts:5023-5070` `enrichLog`: the lite log
/// with its head/tail metadata, or `None` for a sidechain or team session.
/// Only these fields are read; a lite log carries no agent name or color.
fn enrich_log(log: LogOption) -> Option<LogOption> {
    if log.is_lite != Some(true) {
        return Some(log);
    }
    let Some(full_path) = log.full_path.as_deref() else {
        return Some(log);
    };
    let lite = read_lite_metadata(full_path, log.file_size.unwrap_or(0));
    let mut enriched = LogOption {
        is_lite: Some(false),
        first_prompt: lite.first_prompt,
        git_branch: lite.git_branch,
        is_sidechain: lite.is_sidechain,
        team_name: lite.team_name,
        custom_title: lite.custom_title,
        summary: lite.summary,
        tag: lite.tag,
        agent_setting: lite.agent_setting,
        pr_number: lite.pr_number,
        pr_url: lite.pr_url,
        pr_repository: lite.pr_repository,
        project_path: lite.project_path.or(log.project_path.clone()),
        ..log
    };
    // CC order (`:5049-5069`): placeholder first, then the sidechain and
    // team filters.
    if enriched.first_prompt.is_empty() && enriched.custom_title.as_deref().truthy().is_none() {
        enriched.first_prompt = "(session)".to_string();
    }
    if enriched.is_sidechain {
        return None;
    }
    if enriched.team_name.as_deref().truthy().is_some() {
        return None;
    }
    Some(enriched)
}

/// Maps to: CC `utils/sessionStorage.ts:4955-4968`
/// `deduplicateLogsBySessionId`: the newest log of each session, by
/// `sortLogs` and numbered. Equal keys keep the `Map`'s insertion order.
fn deduplicate_logs_by_session_id(sessions: Vec<LogOption>) -> Vec<LogOption> {
    let mut deduped = Vec::<LogOption>::new();
    let mut index_by_id = HashMap::<String, usize>::new();
    for session in sessions {
        let Some(session_id) = session.session_id.as_deref().truthy().map(str::to_string) else {
            continue;
        };
        match index_by_id.get(&session_id) {
            Some(&index) => {
                if session.modified > deduped[index].modified {
                    deduped[index] = session;
                }
            }
            None => {
                index_by_id.insert(session_id, deduped.len());
                deduped.push(session);
            }
        }
    }
    let mut sessions = deduped;
    sort_logs(&mut sessions);
    for (index, log) in sessions.iter_mut().enumerate() {
        log.value = index as i64;
    }
    sessions
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

struct LiteMetadata {
    first_prompt: String,
    custom_title: Option<String>,
    summary: Option<String>,
    tag: Option<String>,
    agent_setting: Option<String>,
    git_branch: Option<String>,
    project_path: Option<String>,
    is_sidechain: bool,
    team_name: Option<String>,
    pr_number: Option<u64>,
    pr_url: Option<String>,
    pr_repository: Option<String>,
}

fn empty_lite_metadata() -> LiteMetadata {
    LiteMetadata {
        first_prompt: String::new(),
        custom_title: None,
        summary: None,
        tag: None,
        agent_setting: None,
        git_branch: None,
        project_path: None,
        is_sidechain: false,
        team_name: None,
        pr_number: None,
        pr_url: None,
        pr_repository: None,
    }
}

/// Read the first and last fixed windows of a JSONL file, then extract the
/// same lite metadata that the official resume picker uses for LogOption rows.
fn read_lite_metadata(path: &Path, file_size: u64) -> LiteMetadata {
    let mut result = empty_lite_metadata();
    let Some((head, tail)) = read_head_and_tail_strings(path, file_size) else {
        return result;
    };

    result.is_sidechain =
        head.contains("\"isSidechain\":true") || head.contains("\"isSidechain\": true");
    result.project_path = extract_json_string_field(&head, "cwd");
    result.team_name = extract_json_string_field(&head, "teamName");
    result.agent_setting = extract_json_string_field(&head, "agentSetting");

    // CC `:4760-4765` chains with `||`: an empty string moves on.
    result.first_prompt = extract_last_json_string_field(&tail, "lastPrompt")
        .truthy()
        .or_else(|| Some(extract_first_prompt_from_chunk(&head)).truthy())
        .or_else(|| {
            Some(extract_json_string_field_prefix(
                &head,
                "content",
                MAX_FIRST_PROMPT_CHARS,
            ))
            .truthy()
        })
        .or_else(|| {
            Some(extract_json_string_field_prefix(
                &head,
                "text",
                MAX_FIRST_PROMPT_CHARS,
            ))
            .truthy()
        })
        .unwrap_or_default();

    result.custom_title = extract_last_json_string_field(&tail, "customTitle")
        .or_else(|| extract_last_json_string_field(&head, "customTitle"))
        .or_else(|| extract_last_json_string_field(&tail, "aiTitle"))
        .or_else(|| extract_last_json_string_field(&head, "aiTitle"));
    result.summary = extract_last_json_string_field(&tail, "summary");
    result.tag = extract_last_json_string_field(&tail, "tag");
    result.git_branch = extract_last_json_string_field(&tail, "gitBranch")
        .or_else(|| extract_json_string_field(&head, "gitBranch"));
    result.pr_url = extract_last_json_string_field(&tail, "prUrl");
    result.pr_repository = extract_last_json_string_field(&tail, "prRepository");
    // CC `sessionStorage.ts:4782-4797`. A string field is `parseInt(…, 10)
    // || undefined`; failing that, the 14 UTF-16 units after the last
    // `"prNumber":` are trimmed and `parseInt`ed, kept when `> 0`. A number
    // past u64 saturates.
    let pr_number_from_string = extract_last_json_string_field(&tail, "prNumber")
        .truthy()
        .map(|value| js_parse_int(&value, Some(10)))
        .filter(|number| !number.is_nan() && *number != 0.0);
    result.pr_number = match pr_number_from_string {
        // CC keeps a negative one and skips the fallback; the integer PR
        // number cannot hold it, so it is unset.
        Some(number) => (number > 0.0).then_some(number as u64),
        None => tail.rfind("\"prNumber\":").and_then(|index| {
            let mut units = 0;
            let after_colon = tail[index + "\"prNumber\":".len()..]
                .chars()
                .take_while(|ch| {
                    units += ch.len_utf16();
                    units <= 14
                })
                .collect::<String>();
            let number = js_parse_int(after_colon.js_trim(), Some(10));
            (number > 0.0).then_some(number as u64)
        }),
    };

    result
}

fn read_head_and_tail_strings(path: &Path, file_size: u64) -> Option<(String, String)> {
    if file_size == 0 {
        return None;
    }

    let mut file = std::fs::File::open(path).ok()?;
    let head_size = file_size.min(LITE_READ_BUF_SIZE) as usize;
    let mut head_buf = vec![0u8; head_size];
    file.read_exact(&mut head_buf).ok()?;
    let head = String::from_utf8_lossy(&head_buf).to_string();

    if file_size <= LITE_READ_BUF_SIZE {
        return Some((head.clone(), head));
    }

    let tail_offset = file_size - LITE_READ_BUF_SIZE;
    let mut tail_buf = vec![0u8; LITE_READ_BUF_SIZE as usize];
    file.seek(SeekFrom::Start(tail_offset)).ok()?;
    file.read_exact(&mut tail_buf).ok()?;
    let tail = String::from_utf8_lossy(&tail_buf).to_string();
    Some((head, tail))
}

/// Maps to: CC `utils/sessionStorage.ts:4818-4914` `extractFirstPromptFromChunk`.
/// A non-empty text that normalizes to nothing ends the scan with that empty
/// string, while commands and skipped tags keep it going.
fn extract_first_prompt_from_chunk(chunk: &str) -> String {
    let mut command_fallback: Option<String> = None;

    for line in chunk.lines() {
        if !line.contains("\"type\":\"user\"") && !line.contains("\"type\": \"user\"") {
            continue;
        }
        // CC `sessionStorage.ts:4831-4833`: unlike `extractFirstPromptFromHead`,
        // the lite scan keeps compact summaries.
        if line.contains("\"tool_result\"")
            || line.contains("\"isMeta\":true")
            || line.contains("\"isMeta\": true")
        {
            continue;
        }

        let Ok(entry) = crate::utils::json::parse_json_value(line) else {
            continue;
        };
        if entry.get("type").and_then(|value| value.as_str()) != Some("user") {
            continue;
        }

        let Some(content) = entry
            .get("message")
            .and_then(|message| message.get("content"))
        else {
            continue;
        };
        let texts = user_text_blocks(content);
        for text in texts {
            if text.is_empty() {
                continue;
            }
            let result = text.replace('\n', " ").js_trim().to_string();

            if let Some(command_name_tag) = crate::utils::messages::extract_tag(
                &result,
                crate::constants::xml::COMMAND_NAME_TAG,
            )
            .truthy()
            {
                let command_name = command_name_tag
                    .strip_prefix('/')
                    .unwrap_or(&command_name_tag);
                let command_args = crate::utils::messages::extract_tag(
                    &result,
                    crate::constants::xml::COMMAND_ARGS_TAG,
                )
                .map(|args| args.js_trim().to_string())
                .unwrap_or_default();
                if crate::commands::built_in_command_names().contains(command_name)
                    || command_args.is_empty()
                {
                    command_fallback.get_or_insert(command_name_tag);
                    continue;
                }
                return format!("{command_name_tag} {command_args}");
            }

            if let Some(bash_input) =
                crate::utils::messages::extract_tag(&result, crate::constants::xml::BASH_INPUT_TAG)
                    .truthy()
            {
                return format!("! {bash_input}");
            }

            // The PROACTIVE/KAIROS tick-session fallback (`:4890-4894`,
            // `:4911-4912`) is not ported.
            if SKIP_FIRST_PROMPT_PATTERN.find(&result).is_some() {
                continue;
            }

            return truncate_prompt_text(&result, MAX_FIRST_PROMPT_CHARS);
        }
    }

    command_fallback.unwrap_or_default()
}

fn user_text_blocks(content: &serde_json::Value) -> Vec<String> {
    if let Some(text) = content.as_str() {
        return vec![text.to_string()];
    }

    content
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter(|block| block.get("type").and_then(|value| value.as_str()) == Some("text"))
                .filter_map(|block| block.get("text").and_then(|value| value.as_str()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Maps to: CC `utils/sessionStoragePortable.ts:53-76` `extractJsonStringField`.
/// The patterns are tried in turn: the first terminated `"key":"` match wins
/// over an earlier `"key": "` one.
fn extract_json_string_field(text: &str, key: &str) -> Option<String> {
    for pattern in [format!("\"{key}\":\""), format!("\"{key}\": \"")] {
        let Some(idx) = text.find(&pattern) else {
            continue;
        };
        let value_start = idx + pattern.len();
        if let Some(value_end) = json_string_end(text, value_start) {
            return Some(unescape_json_string(&text[value_start..value_end]));
        }
    }
    None
}

/// Maps to: CC `utils/sessionStoragePortable.ts:82-111`
/// `extractLastJsonStringField`. Each pattern is scanned in turn, resuming
/// after the closing quote, and the last value set wins, so any terminated
/// `"key": "` match beats a later `"key":"` one.
fn extract_last_json_string_field(text: &str, key: &str) -> Option<String> {
    let mut last_value = None;
    for pattern in [format!("\"{key}\":\""), format!("\"{key}\": \"")] {
        let mut search_from = 0;
        while let Some(relative_idx) = text.get(search_from..).and_then(|rest| rest.find(&pattern))
        {
            let value_start = search_from + relative_idx + pattern.len();
            let Some(value_end) = json_string_end(text, value_start) else {
                break;
            };
            last_value = Some(unescape_json_string(&text[value_start..value_end]));
            search_from = value_end + 1;
        }
    }
    last_value
}

fn json_string_end(text: &str, value_start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = value_start;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i = i.saturating_add(2),
            b'\"' => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Maps to: CC `utils/sessionStoragePortable.ts:39-46` `unescapeJsonString`.
/// `JSON.parse` keeps a lone surrogate escape (a title cut inside an emoji);
/// [`crate::utils::json::parse_json_value`] projects it to U+FFFD.
fn unescape_json_string(raw: &str) -> String {
    if !raw.contains('\\') {
        return raw.to_string();
    }
    match crate::utils::json::parse_json_value(&format!("\"{raw}\"")) {
        Ok(serde_json::Value::String(value)) => value,
        _ => raw.to_string(),
    }
}

/// Maps to: CC `utils/sessionStorage.ts:4921-4949` `extractJsonStringFieldPrefix`:
/// up to `max_len` UTF-16 units of the first pattern's raw value (an escape
/// counts once and is kept as written), with the two-character `\n` and `\t`
/// sequences turned into spaces, JS-trimmed. The first pattern found decides,
/// even when its value is empty.
fn extract_json_string_field_prefix(text: &str, key: &str, max_len: usize) -> String {
    for pattern in [format!("\"{key}\":\""), format!("\"{key}\": \"")] {
        let Some(idx) = text.find(&pattern) else {
            continue;
        };
        let units = text[idx + pattern.len()..]
            .encode_utf16()
            .collect::<Vec<_>>();
        let mut i = 0;
        let mut collected = 0;
        while i < units.len() && collected < max_len {
            if units[i] == u16::from(b'\\') {
                i += 2;
                collected += 1;
                continue;
            }
            if units[i] == u16::from(b'"') {
                break;
            }
            i += 1;
            collected += 1;
        }
        let raw = String::from_utf16_lossy(&units[..i.min(units.len())]);
        return raw
            .replace("\\n", " ")
            .replace("\\t", " ")
            .js_trim()
            .to_string();
    }
    String::new()
}

/// CC's `if (result.length > 200) result = result.slice(0, 200).trim() + '…'`:
/// the length and the slice count UTF-16 units, and a surrogate pair cut in
/// half leaves U+FFFD.
fn truncate_prompt_text(text: &str, max_units: usize) -> String {
    let units = text.encode_utf16().collect::<Vec<_>>();
    if units.len() <= max_units {
        return text.to_string();
    }
    format!(
        "{}…",
        String::from_utf16_lossy(&units[..max_units]).js_trim()
    )
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

/// Maps to: CC `Project.appendEntry(entry, sessionId)`.
fn append_entry(
    project_path: &str,
    session_id: &str,
    entry: &serde_json::Value,
) -> anyhow::Result<()> {
    if !is_session_write_enabled() {
        tracing::info!("[READ_ONLY] append_entry: session writes are disabled");
        return Ok(());
    }

    let path = if session_id == crate::bootstrap::state::get_session_id() {
        let mut meta = get_project()
            .current_session_meta
            .write()
            .map_err(|_| anyhow::anyhow!("session metadata lock poisoned"))?;
        let Some(path) = meta.session_file.clone() else {
            // Maps to CC `Project.pendingEntries`: metadata/attachments do not
            // create a session file before the first user/assistant message.
            meta.pending_entries.push(entry.clone());
            return Ok(());
        };
        path
    } else {
        let path = get_session_file_path(project_path, session_id);
        if !path.is_file() {
            crate::utils::debug::log_for_debugging(&format!(
                "append_entry: session file not found for other session {session_id}"
            ));
            return Ok(());
        }
        path
    };
    let entry_type = entry.get("type").and_then(serde_json::Value::as_str);
    let agent_id = entry.get("agentId").and_then(serde_json::Value::as_str);
    let path = if agent_id.is_some()
        && (entry_type == Some("content-replacement")
            || entry
                .get("isSidechain")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false))
    {
        let agent_id = agent_id.expect("checked above");
        // CC `Project.appendEntry` routes both flavours through the ZERO-ARG
        // `getAgentTranscriptPath(entry.agentId)` (`sessionStorage.ts:1205` for
        // `content-replacement`, `:1227` for agent sidechain messages), which
        // owns the project dir itself and never sees the caller's project path.
        // Same shape as `active_session_file_path` below: the CC-shaped owner
        // for the active session, the explicit pair only for the other-session
        // writes Rust supports and CC has no overload for.
        if session_id == crate::bootstrap::state::get_session_id() {
            get_agent_transcript_path(agent_id)
        } else {
            get_agent_transcript_path_for_session(project_path, session_id, agent_id)
        }
    } else {
        path
    };
    let is_agent_sidechain = agent_id.is_some()
        && entry
            .get("isSidechain")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
    let message_set = is_transcript_message(entry).then(|| get_session_messages(session_id));
    let mut message_set = message_set
        .as_ref()
        .map(|set| set.write().unwrap_or_else(|error| error.into_inner()));
    let uuid = entry.get("uuid").and_then(serde_json::Value::as_str);
    if !is_agent_sidechain
        && let (Some(set), Some(uuid)) = (&message_set, uuid)
        && set.contains(uuid)
    {
        return Ok(());
    }
    // CC intentionally discards the per-entry promise here (`void enqueueWrite`);
    // `Project.flush()` remains the durability barrier.
    let _ = get_project().enqueue_write(path, entry)?;
    if !is_agent_sidechain && let (Some(set), Some(uuid)) = (&mut message_set, uuid) {
        set.insert(uuid.to_string());
    }
    Ok(())
}

fn active_session_file_path(project_path: &str, session_id: &str) -> PathBuf {
    if session_id == crate::bootstrap::state::get_session_id() {
        if let Some(path) = get_project()
            .current_session_meta
            .read()
            .ok()
            .and_then(|meta| meta.session_file.clone())
        {
            return path;
        }
        if let Some(project_dir) = crate::bootstrap::state::get_session_project_dir() {
            return project_dir.join(format!("{session_id}.jsonl"));
        }
    }
    get_session_file_path(project_path, session_id)
}

/// Maps to: CC's intentionally synchronous `appendEntryToFile()` used by
/// rename, materialization metadata, and cleanup metadata re-append.
fn append_entry_to_file(path: &Path, entry: &serde_json::Value) -> anyhow::Result<()> {
    if !is_session_write_enabled() {
        return Ok(());
    }
    // Serialize this synchronous CC boundary through the same actor as queued
    // writes. This preserves JS event-loop ordering without changing the
    // exported `appendEntryToFile` semantics into an asynchronous protocol.
    let (reply, response) = std::sync::mpsc::sync_channel(1);
    get_project()
        .sender
        .send(ProjectWriteCommand::AppendEntryToFile {
            path: path.to_path_buf(),
            entry: entry.clone(),
            reply,
        })
        .map_err(|_| anyhow::anyhow!("Project write queue stopped"))?;
    response
        .recv()
        .map_err(|_| anyhow::anyhow!("Project dropped appendEntryToFile response"))?
        .map_err(anyhow::Error::msg)
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

/// What the read half of CC `loadTranscriptFile` hands its parse loop: the
/// bytes to parse, and the pre-boundary metadata lines recovered when the
/// large-file reader truncated a prefix.
struct TranscriptRead {
    buf: Vec<u8>,
    metadata_lines: Option<Vec<String>>,
}

/// Maps to: CC `utils/sessionStorage.ts:3533-3579`, the read half of
/// `loadTranscriptFile`. A file above `SKIP_PRECOMPACT_THRESHOLD` goes through
/// the chunked reader (attribution snapshots stripped, a compact boundary
/// without a preserved segment truncating in-stream, the pre-boundary
/// metadata recovered); any other file, and every file when
/// `CLAUDE_CODE_DISABLE_PRECOMPACT_SKIP` is truthy ("load everything, skip
/// nothing", `:3568-3571`), is read whole and parsed whole. Dead fork
/// branches are excised before parsing only from a large buffer without a
/// preserved segment (`keepAllLeaves`, for the unported /insights, is
/// absent). Errors propagate; the caller swallows them as CC's `try` does.
fn read_transcript_for_parse(path: &Path) -> std::io::Result<TranscriptRead> {
    let skip_disabled = || {
        crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("CLAUDE_CODE_DISABLE_PRECOMPACT_SKIP").as_deref(),
        )
    };
    let mut buf = None;
    let mut metadata_lines = None;
    let mut has_preserved_segment = false;
    if !skip_disabled() {
        let size = std::fs::metadata(path)?.len();
        if size > SKIP_PRECOMPACT_THRESHOLD {
            let scan = read_transcript_for_load(path, size)?;
            has_preserved_segment = scan.has_preserved_segment;
            if scan.boundary_start_offset > 0 {
                metadata_lines = Some(scan_pre_boundary_metadata(
                    path,
                    scan.boundary_start_offset,
                )?);
            }
            buf = Some(scan.post_boundary_buf);
        }
    }
    let mut buf = match buf {
        Some(buf) => buf,
        None => std::fs::read(path)?,
    };
    if !has_preserved_segment && !skip_disabled() && buf.len() as u64 > SKIP_PRECOMPACT_THRESHOLD {
        buf = walk_chain_before_parse(buf);
    }
    Ok(TranscriptRead {
        buf,
        metadata_lines,
    })
}

#[derive(Debug)]
struct TranscriptLoadScan {
    boundary_start_offset: u64,
    post_boundary_buf: Vec<u8>,
    has_preserved_segment: bool,
}

const ATTR_SNAP_PREFIX: &[u8] = b"{\"type\":\"attribution-snapshot\"";
const SYSTEM_PREFIX: &[u8] = b"{\"type\":\"system\"";
const LF_BYTE: u8 = b'\n';
const BOUNDARY_SEARCH_BOUND: usize = 256;

/// Maps to: CC `sessionStoragePortable.ts:557-569` `LoadState`. `last_snap`
/// is `lastSnapSrc` as an owned copy; `straddle_snap` is the attribution
/// snapshot `processStraddle` found across the chunk seam (what
/// `straddleSnapCarryLen`/`straddleSnapTailEnd` index into the carry and the
/// chunk).
struct TranscriptLoadState {
    out: Vec<u8>,
    boundary_start_offset: u64,
    has_preserved_segment: bool,
    last_snap: Option<Vec<u8>>,
    buf_file_off: u64,
    carry: Vec<u8>,
    straddle_snap: Option<Vec<u8>>,
}

/// Maps to: CC `sessionStoragePortable.ts:717-793` `readTranscriptForLoad`,
/// one forward read in `TRANSCRIPT_READ_CHUNK_SIZE` chunks. The surviving
/// (last) attribution snapshot is appended at the end.
fn read_transcript_for_load(path: &Path, file_size: u64) -> std::io::Result<TranscriptLoadScan> {
    let mut file = std::fs::File::open(path)?;
    let mut s = TranscriptLoadState {
        out: Vec::with_capacity((file_size as usize).min(8 * 1024 * 1024)),
        boundary_start_offset: 0,
        has_preserved_segment: false,
        last_snap: None,
        buf_file_off: 0,
        carry: Vec::new(),
        straddle_snap: None,
    };
    let mut chunk = vec![0u8; TRANSCRIPT_READ_CHUNK_SIZE];
    let mut file_pos = 0u64;
    while file_pos < file_size {
        let to_read = ((file_size - file_pos) as usize).min(TRANSCRIPT_READ_CHUNK_SIZE);
        let bytes_read = match file.read(&mut chunk[..to_read]) {
            Ok(bytes_read) => bytes_read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if bytes_read == 0 {
            break;
        }
        file_pos += bytes_read as u64;
        let chunk = &chunk[..bytes_read];

        let chunk_off = process_straddle(&mut s, chunk);
        let buf = if s.carry.is_empty() {
            chunk[chunk_off..].to_vec()
        } else {
            let mut buf = std::mem::take(&mut s.carry);
            buf.extend_from_slice(&chunk[chunk_off..]);
            buf
        };

        let (last_snap, trail_start) = scan_chunk_lines(&mut s, &buf);
        // captureSnap: an in-buffer snapshot is later in the file than the
        // straddling one.
        if let Some((start, end)) = last_snap {
            s.last_snap = Some(buf[start..end].to_vec());
        } else if let Some(snap) = s.straddle_snap.take() {
            s.last_snap = Some(snap);
        }
        s.carry = buf[trail_start..].to_vec();
        s.buf_file_off += trail_start as u64;
    }

    // finalizeOutput: the final line has no newline; it is not checked for a
    // compact boundary.
    if !s.carry.is_empty() {
        if s.carry.starts_with(ATTR_SNAP_PREFIX) {
            s.last_snap = Some(std::mem::take(&mut s.carry));
        } else {
            s.out.extend_from_slice(&s.carry);
        }
    }
    if let Some(snap) = s.last_snap {
        if s.out.last().is_some_and(|byte| *byte != LF_BYTE) {
            s.out.push(LF_BYTE);
        }
        s.out.extend_from_slice(&snap);
    }

    Ok(TranscriptLoadScan {
        boundary_start_offset: s.boundary_start_offset,
        post_boundary_buf: s.out,
        has_preserved_segment: s.has_preserved_segment,
    })
}

/// Maps to: CC `sessionStoragePortable.ts:571-611` `processStraddle`, the line
/// spanning the chunk seam. Returns how much of `chunk` it consumed; 0 leaves
/// the carry to be joined with the chunk and scanned as one buffer, so a
/// boundary whose carry is shorter than an attribution-snapshot prefix is
/// recognized there. A longer straddling carry is checked for a compact
/// boundary only when it starts with `{"type":"system"`, which the boundaries
/// CC writes (`{"parentUuid":` first) never do: such a boundary is not
/// recognized, so nothing is truncated and more is loaded, as in CC.
fn process_straddle(s: &mut TranscriptLoadState, chunk: &[u8]) -> usize {
    s.straddle_snap = None;
    if s.carry.is_empty() {
        return 0;
    }
    let Some(first_nl) = memchr::memchr(LF_BYTE, chunk) else {
        return 0;
    };
    let tail_end = first_nl + 1;
    if s.carry.starts_with(ATTR_SNAP_PREFIX) {
        let mut snap = s.carry.clone();
        snap.extend_from_slice(&chunk[..tail_end]);
        s.straddle_snap = Some(snap);
        s.last_snap = None;
    } else if s.carry.len() < ATTR_SNAP_PREFIX.len() {
        // Too short to rule out an attribution snapshot.
        return 0;
    } else {
        if s.carry.starts_with(SYSTEM_PREFIX) {
            let line = format!(
                "{}{}",
                String::from_utf8_lossy(&s.carry),
                String::from_utf8_lossy(&chunk[..first_nl])
            );
            match parse_boundary_line(&line) {
                Some(true) => s.has_preserved_segment = true,
                Some(false) => {
                    s.out.clear();
                    s.boundary_start_offset = s.buf_file_off;
                    s.has_preserved_segment = false;
                    s.last_snap = None;
                }
                None => {}
            }
        }
        s.out.extend_from_slice(&s.carry);
        s.out.extend_from_slice(&chunk[..tail_end]);
    }
    s.buf_file_off += (s.carry.len() + tail_end) as u64;
    s.carry.clear();
    tail_end
}

/// Maps to: CC `sessionStoragePortable.ts:613-661` `scanChunkLines`: strips
/// attribution snapshots and truncates the output on a compact boundary
/// without a preserved segment. The marker counts only where it starts within
/// the first `BOUNDARY_SEARCH_BOUND` bytes of a line ending in `\n`; what
/// follows the last newline is the next carry. Returns the last attribution
/// snapshot's range in `buf` and where the carry starts.
fn scan_chunk_lines(s: &mut TranscriptLoadState, buf: &[u8]) -> (Option<(usize, usize)>, usize) {
    let mut boundary_at = find_bytes(buf, COMPACT_BOUNDARY_MARKER, 0);
    let mut run_start = 0;
    let mut line_start = 0;
    let mut last_snap = None;
    let mut nl = memchr::memchr(LF_BYTE, buf);
    while let Some(newline) = nl {
        let line_end = newline + 1;
        if boundary_at.is_some_and(|at| at < line_start) {
            boundary_at = find_bytes(buf, COMPACT_BOUNDARY_MARKER, line_start);
        }
        if buf[line_start..line_end].starts_with(ATTR_SNAP_PREFIX) {
            s.out.extend_from_slice(&buf[run_start..line_start]);
            last_snap = Some((line_start, line_end));
            run_start = line_end;
        } else if let Some(at) = boundary_at.filter(|at| {
            *at >= line_start && *at < (line_start + BOUNDARY_SEARCH_BOUND).min(line_end)
        }) {
            match parse_boundary_line(&String::from_utf8_lossy(&buf[line_start..newline])) {
                // A preserved segment does not truncate: its messages are
                // already in the output.
                Some(true) => s.has_preserved_segment = true,
                Some(false) => {
                    s.out.clear();
                    s.boundary_start_offset = s.buf_file_off + line_start as u64;
                    s.has_preserved_segment = false;
                    s.last_snap = None;
                    last_snap = None;
                    s.straddle_snap = None;
                    run_start = line_start;
                }
                None => {}
            }
            boundary_at = find_bytes(
                buf,
                COMPACT_BOUNDARY_MARKER,
                at + COMPACT_BOUNDARY_MARKER.len(),
            );
        }
        line_start = line_end;
        nl = memchr::memchr(LF_BYTE, &buf[line_start..]).map(|offset| line_start + offset);
    }
    s.out.extend_from_slice(&buf[run_start..line_start]);
    (last_snap, line_start)
}

/// Maps to: CC `sessionStoragePortable.ts:493-511` `parseBoundaryLine`:
/// `Some(has_preserved_segment)` for a real compact boundary (the marker can
/// appear inside user content), `None` otherwise. The segment counts by
/// JavaScript truthiness (`Boolean(...)`).
fn parse_boundary_line(line: &str) -> Option<bool> {
    let parsed = crate::utils::json::parse_json_value(line).ok()?;
    is_compact_boundary(&parsed).then(|| {
        js_value_truthy(
            parsed
                .get("compactMetadata")
                .and_then(|metadata| metadata.get("preservedSegment")),
        )
    })
}

/// JavaScript truthiness of a JSON value; `None` is `undefined`.
fn js_value_truthy(value: Option<&serde_json::Value>) -> bool {
    match value {
        None | Some(serde_json::Value::Null) | Some(serde_json::Value::Bool(false)) => false,
        Some(serde_json::Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(serde_json::Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    find_bytes(haystack, needle, 0).is_some()
}

fn find_bytes(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() || from > haystack.len() {
        return None;
    }
    memchr::memmem::find(&haystack[from..], needle).map(|pos| from + pos)
}

#[derive(Clone, Debug)]
struct MessageLineIndex {
    start: usize,
    end: usize,
    parent_start: Option<usize>,
}

fn walk_chain_before_parse(buf: Vec<u8>) -> Vec<u8> {
    const PARENT_PREFIX: &[u8] = b"{\"parentUuid\":";
    const UUID_KEY: &[u8] = b"\"uuid\":\"";
    const SIDECHAIN_TRUE: &[u8] = b"\"isSidechain\":true";
    const UUID_LEN: usize = 36;
    const TS_SUFFIX: &[u8] = b"\",\"timestamp\":\"";

    let mut msg_idx: Vec<MessageLineIndex> = Vec::new();
    let mut meta_ranges: Vec<(usize, usize)> = Vec::new();
    let mut uuid_to_slot: HashMap<String, usize> = HashMap::new();

    let mut pos = 0usize;
    while pos < buf.len() {
        let line_end = match memchr::memchr(LF_BYTE, &buf[pos..]) {
            Some(nl) => pos + nl + 1,
            None => buf.len(),
        };
        if line_end > pos + PARENT_PREFIX.len() && buf[pos..].starts_with(PARENT_PREFIX) {
            let parent_start = (buf.get(pos + PARENT_PREFIX.len()) == Some(&b'\"'))
                .then_some(pos + PARENT_PREFIX.len() + 1);
            if let Some(uuid_start) = top_level_uuid_start(&buf, pos, line_end, UUID_KEY, TS_SUFFIX)
            {
                if uuid_start + UUID_LEN <= line_end {
                    let uuid = String::from_utf8_lossy(&buf[uuid_start..uuid_start + UUID_LEN])
                        .to_string();
                    uuid_to_slot.insert(uuid, msg_idx.len());
                    msg_idx.push(MessageLineIndex {
                        start: pos,
                        end: line_end,
                        parent_start,
                    });
                } else {
                    meta_ranges.push((pos, line_end));
                }
            } else {
                meta_ranges.push((pos, line_end));
            }
        } else {
            meta_ranges.push((pos, line_end));
        }
        pos = line_end;
    }

    let Some(mut slot) = msg_idx
        .iter()
        .rposition(|line| !contains_bytes(&buf[line.start..line.end], SIDECHAIN_TRUE))
    else {
        return buf;
    };

    let mut seen_slots = HashSet::new();
    let mut chain_starts = HashSet::new();
    let mut chain_bytes = 0usize;
    loop {
        if !seen_slots.insert(slot) {
            break;
        }
        let line = &msg_idx[slot];
        chain_starts.insert(line.start);
        chain_bytes += line.end.saturating_sub(line.start);
        let Some(parent_start) = line.parent_start else {
            break;
        };
        if parent_start + UUID_LEN > buf.len() {
            break;
        }
        let parent =
            String::from_utf8_lossy(&buf[parent_start..parent_start + UUID_LEN]).to_string();
        let Some(parent_slot) = uuid_to_slot.get(&parent).copied() else {
            break;
        };
        slot = parent_slot;
    }

    if buf.len().saturating_sub(chain_bytes) < (buf.len() >> 1) {
        return buf;
    }

    let mut out =
        Vec::with_capacity(chain_bytes + meta_ranges.iter().map(|(s, e)| e - s).sum::<usize>());
    let mut meta_idx = 0usize;
    for line in &msg_idx {
        while meta_idx < meta_ranges.len() && meta_ranges[meta_idx].0 < line.start {
            let (start, end) = meta_ranges[meta_idx];
            out.extend_from_slice(&buf[start..end]);
            meta_idx += 1;
        }
        if chain_starts.contains(&line.start) {
            out.extend_from_slice(&buf[line.start..line.end]);
        }
    }
    while meta_idx < meta_ranges.len() {
        let (start, end) = meta_ranges[meta_idx];
        out.extend_from_slice(&buf[start..end]);
        meta_idx += 1;
    }
    out
}

fn top_level_uuid_start(
    buf: &[u8],
    line_start: usize,
    line_end: usize,
    uuid_key: &[u8],
    ts_suffix: &[u8],
) -> Option<usize> {
    const UUID_LEN: usize = 36;
    let mut first_any = None;
    let mut suffix_candidates = Vec::new();
    let mut from = line_start;

    while let Some(next) = find_bytes(&buf[..line_end], uuid_key, from) {
        first_any.get_or_insert(next);
        let after = next + uuid_key.len() + UUID_LEN;
        if after + ts_suffix.len() <= line_end && &buf[after..after + ts_suffix.len()] == ts_suffix
        {
            suffix_candidates.push(next);
        }
        from = next + uuid_key.len();
    }

    let key_pos = match suffix_candidates.len() {
        0 => first_any?,
        1 => suffix_candidates[0],
        _ => pick_depth_one_uuid_candidate(buf, line_start, &suffix_candidates),
    };
    Some(key_pos + uuid_key.len())
}

fn pick_depth_one_uuid_candidate(buf: &[u8], line_start: usize, candidates: &[usize]) -> usize {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escape_next = false;
    let mut candidate_index = 0usize;
    let mut i = line_start;

    while candidate_index < candidates.len() && i < buf.len() {
        if i == candidates[candidate_index] {
            if depth == 1 && !in_string {
                return candidates[candidate_index];
            }
            candidate_index += 1;
        }

        match buf[i] {
            b'\\' if in_string && !escape_next => escape_next = true,
            b'\"' if !escape_next => in_string = !in_string,
            b'{' if !in_string => depth += 1,
            b'}' if !in_string => depth -= 1,
            _ => escape_next = false,
        }
        if !matches!(buf[i], b'\\') {
            escape_next = false;
        }
        i += 1;
    }

    *candidates.last().expect("candidate list is non-empty")
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

/// Maps to: CC `utils/sessionStorage.ts:4478-4517` `findUnresolvedToolUse`:
/// the assistant message of this session's transcript holding the tool use
/// `tool_use_id`, unless a user message holds its result. Messages are read
/// in the transcript's order (`messages.values()`); a later assistant message
/// holding the same tool use replaces an earlier one, and a result anywhere
/// ends the search. A transcript that cannot be read finds nothing. The
/// entry is returned as loaded, as CC's is.
pub(crate) fn find_unresolved_tool_use(tool_use_id: &str) -> Option<serde_json::Value> {
    let session = load_session_structured_from_path(&get_transcript_path(None));
    let blocks_of = |message: &serde_json::Value| {
        message
            .pointer("/message/content")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let mut tool_use_message = None;
    for uuid in &session.message_order {
        let Some(message) = session.messages.get(uuid) else {
            continue;
        };
        match message.get("type").and_then(serde_json::Value::as_str) {
            Some("assistant") => {
                if blocks_of(message).iter().any(|block| {
                    block.get("type").and_then(serde_json::Value::as_str) == Some("tool_use")
                        && block.get("id").and_then(serde_json::Value::as_str) == Some(tool_use_id)
                }) {
                    tool_use_message = Some(message.clone());
                }
            }
            Some("user") => {
                if blocks_of(message).iter().any(|block| {
                    block.get("type").and_then(serde_json::Value::as_str) == Some("tool_result")
                        && block.get("tool_use_id").and_then(serde_json::Value::as_str)
                            == Some(tool_use_id)
                }) {
                    return None;
                }
            }
            _ => {}
        }
    }
    tool_use_message
}

pub fn load_session_structured(project_path: &str, session_id: &str) -> LoadedSession {
    let path = get_session_file_path(project_path, session_id);
    load_session_structured_from_path(&path)
}

/// Maps to: CC `utils/sessionStorage.ts:3472-3813` `loadTranscriptFile`
/// (without `keepAllLeaves`, whose only caller is the unported /insights). A
/// file that cannot be read loads empty, as CC's `try` swallows the error;
/// the preserved-segment relinks, the snip removals and the leaves run after
/// it either way.
pub fn load_session_structured_from_path(path: &Path) -> LoadedSession {
    let mut session = LoadedSession::default();
    if let Ok(read) = read_transcript_for_parse(path) {
        // CC `:3581-3612`: the pre-boundary metadata lines fill only the
        // session-scoped maps, before the main pass overwrites them.
        if let Some(lines) = read.metadata_lines.filter(|lines| !lines.is_empty()) {
            for entry in crate::utils::json::parse_jsonl(lines.join("\n").as_bytes()) {
                apply_session_metadata_entry(&mut session, &entry);
            }
        }
        let mut progress_bridge: HashMap<String, Option<String>> = HashMap::new();
        for entry in crate::utils::json::parse_jsonl(&read.buf) {
            load_transcript_entry(&mut session, &mut progress_bridge, entry);
        }
    }

    apply_preserved_segment_relinks(&mut session);
    apply_snip_removals(&mut session);
    session.leaf_uuids = compute_leaf_uuids(&session.messages, &session.message_order);
    session
}

/// Maps to: CC `utils/sessionStorage.ts:3625-3699`, one entry of the main
/// pass of `loadTranscriptFile`.
fn load_transcript_entry(
    session: &mut LoadedSession,
    progress_bridge: &mut HashMap<String, Option<String>>,
    mut entry: serde_json::Value,
) {
    let Some(entry_type) = entry
        .get("type")
        .and_then(|v| v.as_str())
        .map(str::to_string)
    else {
        return;
    };

    // CC `:3629-3641` (`isLegacyProgressEntry`): bridge legacy progress
    // entries out of old parentUuid chains, resolving through consecutive
    // progress entries.
    if entry_type == "progress" {
        if let Some(uuid) = entry.get("uuid").and_then(|v| v.as_str()) {
            let parent = entry
                .get("parentUuid")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let resolved_parent = parent
                .as_ref()
                .and_then(|parent_uuid| progress_bridge.get(parent_uuid).cloned())
                .unwrap_or(parent);
            progress_bridge.insert(uuid.to_string(), resolved_parent);
        }
        return;
    }

    // CC `:3642-3657` (`isTranscriptMessage`): user, assistant, attachment and
    // system messages, compact boundaries among them, go into the map.
    if matches!(
        entry_type.as_str(),
        "user" | "assistant" | "attachment" | "system"
    ) {
        let bridged_parent = entry
            .get("parentUuid")
            .and_then(|v| v.as_str())
            .and_then(|parent_uuid| progress_bridge.get(parent_uuid).cloned());
        if let Some(parent) = bridged_parent {
            if let Some(object) = entry.as_object_mut() {
                object.insert(
                    "parentUuid".to_string(),
                    parent
                        .map(serde_json::Value::String)
                        .unwrap_or(serde_json::Value::Null),
                );
            }
        }
        // Prior marble-origami-commit entries reference messages that won't
        // be in the post-boundary chain.
        if is_compact_boundary(&entry) {
            session.context_collapse_commits.clear();
            session.context_collapse_snapshot = None;
        }
        let Some(uuid) = entry
            .get("uuid")
            .and_then(|v| v.as_str())
            .map(str::to_string)
        else {
            return;
        };
        // `Map.set`: a uuid seen before keeps its position, takes the value.
        if session.messages.insert(uuid.clone(), entry).is_none() {
            session.message_order.push(uuid);
        }
        return;
    }

    if apply_session_metadata_entry(session, &entry) {
        return;
    }

    let session_id_val = entry
        .get("sessionId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    match entry_type.as_str() {
        // ── Metadata: file-history-snapshot ──
        "file-history-snapshot" => {
            if let Some(msg_id) = entry.get("messageId").and_then(|v| v.as_str()) {
                session
                    .file_history_snapshots
                    .insert(msg_id.to_string(), entry.clone());
            }
        }

        // ── Metadata: content-replacement (append) ──
        // Subagent decisions key by a truthy agentId (sidechain resume);
        // main-thread decisions key by sessionId (/resume).
        "content-replacement" => {
            let key = entry
                .get("agentId")
                .and_then(|v| v.as_str())
                .filter(|agent_id| !agent_id.is_empty())
                .map(String::from);
            if let Some(replacements) = entry.get("replacements") {
                let target = match key {
                    Some(agent_id) => session
                        .agent_content_replacements
                        .entry(agent_id)
                        .or_default(),
                    None => session
                        .content_replacements
                        .entry(session_id_val)
                        .or_default(),
                };
                if let Some(items) = replacements.as_array() {
                    target.extend(items.iter().cloned());
                } else {
                    target.push(replacements.clone());
                }
            }
        }

        "marble-origami-commit" => {
            session.context_collapse_commits.push(entry.clone());
        }

        // ── Metadata: marble-origami-snapshot (last-wins) ──
        "marble-origami-snapshot" => {
            session.context_collapse_snapshot = Some(entry.clone());
        }

        "attribution-snapshot" => {
            insert_attribution_snapshot(&mut session.attribution_snapshots, entry);
        }

        // Every other entry type is ignored, as in CC.
        _ => {}
    }
}

/// Maps to: CC `utils/sessionStorage.ts:3590-3610` and `:3658-3677`, the
/// session-scoped entries both passes of `loadTranscriptFile` read: `summary`
/// by a truthy `leafUuid`, the rest by a truthy `sessionId`. Each value is
/// written as given, so a later entry without it clears the key (a
/// `worktree-state` of `null`, "exited the worktree", is kept), and `pr-link`
/// sets its three maps together. CC's `Map.set(id, undefined)` keeps the key
/// and every `get` reads it back absent; the one `has` is `loadFullLog`'s
/// worktree check, which then falls back to the lite log's `worktreeSession`,
/// never set on a listed log, so the same absent value. Returns whether
/// `entry` was one of them.
fn apply_session_metadata_entry(session: &mut LoadedSession, entry: &serde_json::Value) -> bool {
    fn set_text(map: &mut HashMap<String, String>, key: &str, value: Option<&serde_json::Value>) {
        match value.and_then(|value| value.as_str()) {
            Some(text) => {
                map.insert(key.to_string(), text.to_string());
            }
            None => {
                map.remove(key);
            }
        }
    }
    let entry_type = entry.get("type").and_then(|v| v.as_str());
    if entry_type == Some("summary") {
        if let Some(leaf_uuid) = entry
            .get("leafUuid")
            .and_then(|v| v.as_str())
            .filter(|leaf_uuid| !leaf_uuid.is_empty())
        {
            set_text(&mut session.summaries, leaf_uuid, entry.get("summary"));
            return true;
        }
        return false;
    }
    let Some(session_id) = entry
        .get("sessionId")
        .and_then(|v| v.as_str())
        .filter(|session_id| !session_id.is_empty())
    else {
        return false;
    };
    match entry_type {
        Some("custom-title") => set_text(
            &mut session.custom_titles,
            session_id,
            entry.get("customTitle"),
        ),
        Some("tag") => set_text(&mut session.tags, session_id, entry.get("tag")),
        Some("agent-name") => {
            set_text(&mut session.agent_names, session_id, entry.get("agentName"))
        }
        Some("agent-color") => set_text(
            &mut session.agent_colors,
            session_id,
            entry.get("agentColor"),
        ),
        Some("agent-setting") => set_text(
            &mut session.agent_settings,
            session_id,
            entry.get("agentSetting"),
        ),
        Some("mode") => set_text(&mut session.modes, session_id, entry.get("mode")),
        Some("worktree-state") => match entry.get("worktreeSession") {
            Some(state) => {
                session
                    .worktree_states
                    .insert(session_id.to_string(), state.clone());
            }
            None => {
                session.worktree_states.remove(session_id);
            }
        },
        Some("pr-link") => {
            match entry.get("prNumber").and_then(|v| v.as_u64()) {
                Some(number) => {
                    session.pr_numbers.insert(session_id.to_string(), number);
                }
                None => {
                    session.pr_numbers.remove(session_id);
                }
            }
            set_text(&mut session.pr_urls, session_id, entry.get("prUrl"));
            set_text(
                &mut session.pr_repositories,
                session_id,
                entry.get("prRepository"),
            );
        }
        _ => return false,
    }
    true
}

fn insert_attribution_snapshot(snapshots: &mut Vec<serde_json::Value>, entry: serde_json::Value) {
    let Some(message_id) = entry
        .get("messageId")
        .and_then(|value| value.as_str())
        .map(str::to_string)
    else {
        return;
    };

    if let Some(existing) = snapshots.iter_mut().find(|snapshot| {
        snapshot.get("messageId").and_then(|value| value.as_str()) == Some(message_id.as_str())
    }) {
        *existing = entry;
    } else {
        snapshots.push(entry);
    }
}

/// Maps to: CC `utils/sessionStorage.ts:1982-2039` `applySnipRemovals`.
fn apply_snip_removals(session: &mut LoadedSession) {
    let mut to_delete: HashSet<String> = HashSet::new();
    for entry in session.messages.values() {
        collect_snip_removed_uuids(entry, &mut to_delete);
    }
    if to_delete.is_empty() {
        return;
    }

    let mut deleted_parent: HashMap<String, Option<String>> = HashMap::new();
    let mut removed_count = 0usize;
    for uuid in &to_delete {
        let Some(entry) = session.messages.remove(uuid) else {
            continue;
        };
        removed_count += 1;
        deleted_parent.insert(
            uuid.clone(),
            entry
                .get("parentUuid")
                .and_then(|value| value.as_str())
                .map(str::to_string),
        );
    }

    let mut relinked_count = 0usize;
    let survivor_uuids = session.message_order.clone();
    for uuid in survivor_uuids {
        let parent = session
            .messages
            .get(&uuid)
            .and_then(|message| message.get("parentUuid"))
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let Some(parent_uuid) = parent else {
            continue;
        };
        if !to_delete.contains(&parent_uuid) {
            continue;
        }

        let resolved_parent = resolve_snip_parent(&parent_uuid, &to_delete, &mut deleted_parent);
        if let Some(message) = session.messages.get_mut(&uuid) {
            if let Some(object) = message.as_object_mut() {
                object.insert(
                    "parentUuid".to_string(),
                    resolved_parent
                        .map(serde_json::Value::String)
                        .unwrap_or(serde_json::Value::Null),
                );
            }
        }
        relinked_count += 1;
    }

    session
        .message_order
        .retain(|uuid| session.messages.contains_key(uuid));
    crate::services::analytics::log_event(
        "tengu_snip_resume_filtered",
        serde_json::json!({
            "removed_count": removed_count,
            "relinked_count": relinked_count,
        }),
    );
}

fn collect_snip_removed_uuids(entry: &serde_json::Value, to_delete: &mut HashSet<String>) {
    let Some(removed) = entry
        .get("snipMetadata")
        .and_then(|metadata| metadata.get("removedUuids"))
        .and_then(|value| value.as_array())
    else {
        return;
    };

    for uuid in removed.iter().filter_map(|value| value.as_str()) {
        to_delete.insert(uuid.to_string());
    }
}

fn resolve_snip_parent(
    start: &str,
    to_delete: &HashSet<String>,
    deleted_parent: &mut HashMap<String, Option<String>>,
) -> Option<String> {
    let mut path = Vec::new();
    let mut current = Some(start.to_string());
    while let Some(uuid) = current.clone() {
        if !to_delete.contains(&uuid) {
            break;
        }
        path.push(uuid.clone());
        current = deleted_parent.get(&uuid).cloned().unwrap_or(None);
    }
    for uuid in path {
        deleted_parent.insert(uuid, current.clone());
    }
    current
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

/// Maps to: CC `utils/sessionStorage.ts:3707-3790`, the leaves of
/// `loadTranscriptFile`: from each terminal message (one nothing points to),
/// walk back to the nearest user/assistant message; a terminal attachment or
/// system message does not anchor resume by itself. Under
/// `tengu_pebble_leaf_prune` an ancestor that has a user/assistant child is
/// mid-conversation and is no leaf.
fn compute_leaf_uuids(
    messages: &HashMap<String, serde_json::Value>,
    order: &[String],
) -> HashSet<String> {
    let is_user_or_assistant = |msg: &serde_json::Value| {
        matches!(
            msg.get("type").and_then(|v| v.as_str()),
            Some("user" | "assistant")
        )
    };
    fn parent_of(msg: &serde_json::Value) -> Option<&str> {
        msg.get("parentUuid")
            .and_then(|v| v.as_str())
            .filter(|parent| !parent.is_empty())
    }
    let mut parent_uuids: HashSet<&str> = HashSet::new();
    for msg in messages.values() {
        if let Some(parent) = msg.get("parentUuid").and_then(|v| v.as_str()) {
            parent_uuids.insert(parent);
        }
    }
    let prune = crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::PebbleLeafPrune,
    );
    let has_user_assistant_child: HashSet<&str> = if prune {
        messages
            .values()
            .filter(|msg| is_user_or_assistant(msg))
            .filter_map(parent_of)
            .collect()
    } else {
        HashSet::new()
    };

    let mut leaves = HashSet::new();
    let mut has_cycle = false;
    for terminal_uuid in order
        .iter()
        .filter(|uuid| !parent_uuids.contains(uuid.as_str()))
    {
        let mut seen = HashSet::new();
        let mut current = Some(terminal_uuid.as_str());
        while let Some(uuid) = current {
            let Some(msg) = messages.get(uuid) else {
                break;
            };
            if !seen.insert(uuid.to_string()) {
                has_cycle = true;
                break;
            }
            if is_user_or_assistant(msg) {
                if !has_user_assistant_child.contains(uuid) {
                    leaves.insert(uuid.to_string());
                }
                break;
            }
            current = parent_of(msg);
        }
    }

    if has_cycle {
        crate::services::analytics::log_event(
            "tengu_transcript_parent_cycle",
            serde_json::json!({}),
        );
    }
    leaves
}

pub fn remove_extra_fields(messages: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    messages
        .into_iter()
        .map(|mut msg| {
            if let Some(obj) = msg.as_object_mut() {
                obj.remove("isSidechain");
                obj.remove("parentUuid");
            }
            msg
        })
        .collect()
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

pub fn build_conversation_chain(
    session: &LoadedSession,
    leaf_uuid: &str,
) -> Vec<serde_json::Value> {
    let mut transcript = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut current = Some(leaf_uuid.to_string());

    while let Some(uuid) = current {
        if seen.contains(&uuid) {
            tracing::warn!("Cycle detected in parentUuid chain at message {uuid}");
            break;
        }

        let Some(msg) = session.messages.get(&uuid) else {
            break;
        };

        seen.insert(uuid);
        transcript.push(msg.clone());
        current = msg
            .get("parentUuid")
            .and_then(|v| v.as_str())
            .map(String::from);
    }

    transcript.reverse();
    recover_orphaned_parallel_tool_results(session, transcript, seen)
}

/// `recoverOrphanedParallelToolResults()`。
fn recover_orphaned_parallel_tool_results(
    session: &LoadedSession,
    chain: Vec<serde_json::Value>,
    mut seen: HashSet<String>,
) -> Vec<serde_json::Value> {
    let chain_assistants = chain
        .iter()
        .filter(|msg| msg.get("type").and_then(|v| v.as_str()) == Some("assistant"))
        .collect::<Vec<_>>();
    if chain_assistants.is_empty() {
        return chain;
    }

    // Anchor = last on-chain member of each sibling group.
    let mut anchor_by_msg_id: HashMap<String, String> = HashMap::new();
    for assistant in &chain_assistants {
        let msg_id = assistant
            .get("message")
            .and_then(|m| m.get("id"))
            .and_then(|v| v.as_str());
        let uuid = assistant.get("uuid").and_then(|v| v.as_str());
        if let (Some(msg_id), Some(uuid)) = (msg_id, uuid) {
            anchor_by_msg_id.insert(msg_id.to_string(), uuid.to_string());
        }
    }

    // O(n) precompute. Iterate message_order to match JS Map insertion order;
    // stable timestamp sort then preserves JSONL write order on ties.
    let mut siblings_by_msg_id: HashMap<String, Vec<String>> = HashMap::new();
    let mut tool_results_by_asst: HashMap<String, Vec<String>> = HashMap::new();
    for uuid in &session.message_order {
        let Some(msg) = session.messages.get(uuid) else {
            continue;
        };
        match msg.get("type").and_then(|v| v.as_str()) {
            Some("assistant") => {
                if let Some(msg_id) = msg
                    .get("message")
                    .and_then(|m| m.get("id"))
                    .and_then(|v| v.as_str())
                {
                    siblings_by_msg_id
                        .entry(msg_id.to_string())
                        .or_default()
                        .push(uuid.clone());
                }
            }
            Some("user") => {
                let parent_uuid = msg.get("parentUuid").and_then(|v| v.as_str());
                let has_tool_result = msg
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_array())
                    .is_some_and(|blocks| {
                        blocks.iter().any(|block| {
                            block.get("type").and_then(|v| v.as_str()) == Some("tool_result")
                        })
                    });
                if let (Some(parent_uuid), true) = (parent_uuid, has_tool_result) {
                    tool_results_by_asst
                        .entry(parent_uuid.to_string())
                        .or_default()
                        .push(uuid.clone());
                }
            }
            _ => {}
        }
    }

    let mut processed_groups: HashSet<String> = HashSet::new();
    let mut inserts: HashMap<String, Vec<serde_json::Value>> = HashMap::new();
    let mut recovered_count = 0usize;

    for assistant in chain_assistants {
        let Some(msg_id) = assistant
            .get("message")
            .and_then(|m| m.get("id"))
            .and_then(|v| v.as_str())
        else {
            continue;
        };
        if !processed_groups.insert(msg_id.to_string()) {
            continue;
        }

        let group = siblings_by_msg_id.get(msg_id).cloned().unwrap_or_else(|| {
            assistant
                .get("uuid")
                .and_then(|v| v.as_str())
                .map(|uuid| vec![uuid.to_string()])
                .unwrap_or_default()
        });

        let mut orphaned_siblings = group
            .iter()
            .filter(|uuid| !seen.contains(*uuid))
            .filter_map(|uuid| session.messages.get(uuid).cloned())
            .collect::<Vec<_>>();

        let mut orphaned_tool_results = Vec::new();
        for member_uuid in &group {
            let Some(tool_results) = tool_results_by_asst.get(member_uuid) else {
                continue;
            };
            for tool_result_uuid in tool_results {
                if !seen.contains(tool_result_uuid) {
                    if let Some(tool_result) = session.messages.get(tool_result_uuid) {
                        orphaned_tool_results.push(tool_result.clone());
                    }
                }
            }
        }

        if orphaned_siblings.is_empty() && orphaned_tool_results.is_empty() {
            continue;
        }

        orphaned_siblings.sort_by(|a, b| {
            let ta = a.get("timestamp").and_then(|v| v.as_str()).unwrap_or("");
            let tb = b.get("timestamp").and_then(|v| v.as_str()).unwrap_or("");
            ta.cmp(tb)
        });
        orphaned_tool_results.sort_by(|a, b| {
            let ta = a.get("timestamp").and_then(|v| v.as_str()).unwrap_or("");
            let tb = b.get("timestamp").and_then(|v| v.as_str()).unwrap_or("");
            ta.cmp(tb)
        });

        let Some(anchor_uuid) = anchor_by_msg_id.get(msg_id) else {
            continue;
        };
        let mut recovered = Vec::new();
        recovered.extend(orphaned_siblings);
        recovered.extend(orphaned_tool_results);
        for message in &recovered {
            if let Some(uuid) = message.get("uuid").and_then(|v| v.as_str()) {
                seen.insert(uuid.to_string());
            }
        }
        recovered_count += recovered.len();
        inserts.insert(anchor_uuid.clone(), recovered);
    }

    if recovered_count == 0 {
        return chain;
    }

    let mut result = Vec::with_capacity(chain.len() + recovered_count);
    for message in chain {
        let uuid = message
            .get("uuid")
            .and_then(|v| v.as_str())
            .map(String::from);
        result.push(message);
        if let Some(uuid) = uuid {
            if let Some(recovered) = inserts.remove(&uuid) {
                result.extend(recovered);
            }
        }
    }
    result
}

/// `findLatestMessage(messages.values(), msg => leafUuids.has(msg.uuid) && ... )`。
pub fn get_latest_leaf_uuid(session: &LoadedSession) -> Option<String> {
    find_latest_message(
        session
            .message_order
            .iter()
            .filter_map(|uuid| session.messages.get(uuid)),
        |message| {
            message
                .get("uuid")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|uuid| session.leaf_uuids.contains(uuid))
                && matches!(
                    message.get("type").and_then(serde_json::Value::as_str),
                    Some("user" | "assistant")
                )
        },
    )
    .and_then(|message| message.get("uuid")?.as_str().map(str::to_string))
}

/// Maps to: CC `utils/sessionStorage.ts#findLatestMessage:2046-2061`.
/// Persisted transcript timestamps are ISO-8601 strings. Parse them to JS Date
/// millisecond precision rather than comparing different UTC offsets as text.
/// Invalid/missing timestamps never beat -Infinity, and ties keep Map order.
fn find_latest_message<'a>(
    messages: impl IntoIterator<Item = &'a serde_json::Value>,
    predicate: impl Fn(&serde_json::Value) -> bool,
) -> Option<&'a serde_json::Value> {
    let mut latest = None;
    let mut max_time = i64::MIN;
    for message in messages {
        if !predicate(message) {
            continue;
        }
        let Some(timestamp) = message.get("timestamp").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Ok(time) = chrono::DateTime::parse_from_rfc3339(timestamp) else {
            continue;
        };
        let time = time.timestamp_millis();
        if time > max_time {
            max_time = time;
            latest = Some(message);
        }
    }
    latest
}

/// Maps to: CC `utils/sessionStorage.ts:401-411` `sessionIdExists`: a
/// `statSync` of `<getProjectDir(getOriginalCwd())>/<id>.jsonl` through
/// `getFsImplementation()`. `sessionProjectDir` is not consulted.
pub fn session_id_exists(session_id: &str) -> bool {
    let project_dir =
        get_project_dir(&crate::bootstrap::state::get_original_cwd().to_string_lossy());
    let session_file = project_dir.join(format!("{session_id}.jsonl"));
    crate::utils::fs_operations::get_fs_implementation()
        .stat_sync(&session_file)
        .is_ok()
}

/// Maps to: CC `utils/sessionStorage.ts#loadSessionFile:3818-3836` path expression.
/// Exposed only to transport the same resolved file into the Rust selection carrier.
pub(crate) fn load_session_file_path(session_id: &str) -> PathBuf {
    crate::bootstrap::state::get_session_project_dir()
        .unwrap_or_else(|| {
            get_project_dir(&crate::bootstrap::state::get_original_cwd().to_string_lossy())
        })
        .join(format!("{session_id}.jsonl"))
}

/// Maps to: CC `utils/sessionStorage.ts#loadSessionFile:3818-3836`.
fn load_session_file(session_id: &str) -> LoadedSession {
    load_session_structured_from_path(&load_session_file_path(session_id))
}

type SessionMessageSet = std::sync::Arc<RwLock<HashSet<String>>>;
/// Maps to: CC `getSessionMessages`' session-ID-keyed memo cache (:3842-3848).
static SESSION_MESSAGES_CACHE: LazyLock<RwLock<HashMap<String, SessionMessageSet>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

fn get_session_messages(session_id: &str) -> SessionMessageSet {
    let mut cache = SESSION_MESSAGES_CACHE
        .write()
        .unwrap_or_else(|error| error.into_inner());
    cache
        .entry(session_id.to_string())
        .or_insert_with(|| {
            std::sync::Arc::new(RwLock::new(
                load_session_file(session_id).messages.into_keys().collect(),
            ))
        })
        .clone()
}

/// Maps to: CC `clearSessionMessagesCache:3854-3856`.
pub fn clear_session_messages_cache() {
    SESSION_MESSAGES_CACHE
        .write()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
}

/// Maps to: CC `doesMessageExistInSession:3861-3867`.
pub fn does_message_exist_in_session(session_id: &str, message_uuid: &str) -> bool {
    get_session_messages(session_id)
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .contains(message_uuid)
}

/// Maps to: CC `utils/sessionStorage.ts:3869-3932` `getLastSessionLog`: a
/// full log of the chain ending at the newest non-sidechain message, through
/// `convertToLogOption`. Title and tag are keyed by that message's session
/// ID, the rest by the requested one.
pub fn get_last_session_log(session_id: &str) -> Option<LogOption> {
    let session = load_session_file(session_id);
    if session.messages.is_empty() {
        return None;
    }
    SESSION_MESSAGES_CACHE
        .write()
        .unwrap_or_else(|error| error.into_inner())
        .entry(session_id.to_string())
        .or_insert_with(|| {
            std::sync::Arc::new(RwLock::new(session.messages.keys().cloned().collect()))
        });
    let last = find_latest_message(
        session
            .message_order
            .iter()
            .filter_map(|uuid| session.messages.get(uuid)),
        |message| {
            !message
                .get("isSidechain")
                .is_some_and(crate::utils::zod::js_to_boolean)
        },
    )?;
    let uuid = last.get("uuid")?.as_str()?;
    let last_session_id = last.get("sessionId").and_then(serde_json::Value::as_str);
    let transcript = build_conversation_chain(&session, uuid);
    let file_history_snapshots =
        build_file_history_snapshot_chain(&session.file_history_snapshots, &transcript);
    let by_last_session = |map: &HashMap<String, String>| {
        last_session_id.and_then(|last_session_id| map.get(last_session_id).cloned())
    };
    let mut log = convert_to_log_option(
        transcript,
        0,
        session.summaries.get(uuid).cloned(),
        by_last_session(&session.custom_titles),
        Some(file_history_snapshots),
        by_last_session(&session.tags),
        Some(get_transcript_path_for_session(session_id)),
        Some(session.attribution_snapshots.clone()),
        session.agent_settings.get(session_id).cloned(),
        Some(
            session
                .content_replacements
                .get(session_id)
                .cloned()
                .unwrap_or_default(),
        ),
    );
    log.worktree_session = session.worktree_states.get(session_id).cloned();
    log.context_collapse_commits = Some(
        session
            .context_collapse_commits
            .iter()
            .filter(|entry| entry.get("sessionId").and_then(|v| v.as_str()) == Some(session_id))
            .cloned()
            .collect(),
    );
    log.context_collapse_snapshot = session
        .context_collapse_snapshot
        .as_ref()
        .filter(|entry| entry.get("sessionId").and_then(|v| v.as_str()) == Some(session_id))
        .cloned();
    Some(log)
}

// ════════════════════════════════════════════════════════════
// Helpers
// ════════════════════════════════════════════════════════════

fn is_compact_boundary(entry: &serde_json::Value) -> bool {
    entry.get("type").and_then(|v| v.as_str()) == Some("system")
        && entry.get("subtype").and_then(|v| v.as_str()) == Some(SUBTYPE_COMPACT_BOUNDARY)
}

/// Maps to: CC `utils/uuid.ts:12-17` `validateUuid`
/// (`/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i`).
pub fn validate_uuid(s: &str) -> bool {
    if s.len() != 36 {
        return false;
    }
    s.chars().enumerate().all(|(i, c)| {
        if i == 8 || i == 13 || i == 18 || i == 23 {
            c == '-'
        } else {
            c.is_ascii_hexdigit()
        }
    })
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

#[derive(Debug, Clone)]
pub struct ResolvedSessionFile {
    pub file_path: PathBuf,
    pub project_path: Option<String>,
    pub file_size: u64,
}

/// Maps to: CC `sessionStoragePortable.ts` `canonicalizePath(dir)`:
/// `fs/promises` `realpath` (Win32 spelling), then NFC.
pub fn canonicalize_path(dir: &str) -> String {
    crate::utils::fs_operations::native::realpath(Path::new(dir))
        .unwrap_or_else(|_| PathBuf::from(dir))
        .to_string_lossy()
        .nfc()
        .collect()
}

pub fn resolve_session_file_path(
    session_id: &str,
    dir: Option<&str>,
) -> Option<ResolvedSessionFile> {
    let file_name = format!("{session_id}.jsonl");

    if let Some(dir_str) = dir {
        let canonical = canonicalize_path(dir_str);

        let project_dir = find_project_dir(&canonical);
        if let Some(ref pd) = project_dir {
            let file_path = pd.join(&file_name);
            if let Ok(meta) = std::fs::metadata(&file_path) {
                if meta.len() > 0 {
                    return Some(ResolvedSessionFile {
                        file_path,
                        project_path: Some(canonical.clone()),
                        file_size: meta.len(),
                    });
                }
            }
        }

        // Worktree fallback — sessions may live under a different worktree root.
        for worktree_path in
            crate::utils::get_worktree_paths_portable::get_worktree_paths_portable(&canonical)
        {
            if worktree_path == canonical {
                continue;
            }
            let Some(project_dir) = find_project_dir(&worktree_path) else {
                continue;
            };
            let file_path = project_dir.join(&file_name);
            if let Ok(meta) = std::fs::metadata(&file_path) {
                if meta.len() > 0 {
                    return Some(ResolvedSessionFile {
                        file_path,
                        project_path: Some(worktree_path),
                        file_size: meta.len(),
                    });
                }
            }
        }

        return None;
    }

    let projects_dir = get_projects_dir();
    let Ok(entries) = std::fs::read_dir(&projects_dir) else {
        return None;
    };

    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let file_path = entry.path().join(&file_name);
        if let Ok(meta) = std::fs::metadata(&file_path) {
            if meta.len() > 0 {
                return Some(ResolvedSessionFile {
                    file_path,
                    project_path: None,
                    file_size: meta.len(),
                });
            }
        }
    }

    None
}

/// Maps to: CC `sessionStoragePortable.ts` `findProjectDir(projectPath)`.
fn find_project_dir(project_path: &str) -> Option<PathBuf> {
    let sanitized = sanitize_path(project_path);
    let exact = get_projects_dir().join(&sanitized);
    if exact.is_dir() {
        return Some(exact);
    }
    if sanitized.len() <= MAX_SANITIZED_LENGTH {
        return None;
    }

    let prefix = format!("{}-", &sanitized[..MAX_SANITIZED_LENGTH]);
    let entries = std::fs::read_dir(get_projects_dir()).ok()?;
    entries.flatten().find_map(|entry| {
        let is_directory = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        (is_directory && entry.file_name().to_string_lossy().starts_with(&prefix))
            .then(|| entry.path())
    })
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

/// Maps to: CC `utils/sessionStorage.ts#recordTranscript:1408-1448`.
pub fn record_transcript(
    project_path: &str,
    session_id: &str,
    messages: &[serde_json::Value],
    starting_parent_uuid_hint: Option<&str>,
    session_stamp: &SessionStamp,
) -> anyhow::Result<Option<String>> {
    if !is_session_write_enabled() {
        tracing::info!("[READ_ONLY] record_transcript: session writes are disabled");
        return Ok(starting_parent_uuid_hint.map(String::from));
    }

    let message_set = get_session_messages(session_id);
    let existing_uuids = message_set
        .read()
        .unwrap_or_else(|error| error.into_inner());

    let mut new_messages: Vec<&serde_json::Value> = Vec::new();
    let mut starting_parent_uuid = starting_parent_uuid_hint.map(String::from);
    let mut seen_new_message = false;

    for msg in messages {
        let uuid = msg.get("uuid").and_then(|v| v.as_str()).unwrap_or("");

        if existing_uuids.contains(uuid) {
            if !seen_new_message && is_chain_participant(msg) {
                starting_parent_uuid = Some(uuid.to_string());
            }
        } else {
            new_messages.push(msg);
            seen_new_message = true;
        }
    }
    drop(existing_uuids);

    if !new_messages.is_empty() {
        insert_message_chain(
            project_path,
            session_id,
            &new_messages,
            starting_parent_uuid.as_deref(),
            None,
            false,
            session_stamp,
        )?;
    }

    let last_recorded = new_messages
        .iter()
        .rev()
        .find(|m| is_chain_participant(m))
        .and_then(|m| m.get("uuid").and_then(|v| v.as_str()).map(String::from));

    Ok(last_recorded.or(starting_parent_uuid))
}

/// Maps to CC `utils/sessionStorage.ts` `recordSidechainTranscript(...)` at the
/// `insertMessageChain` half only (`:1456-1461`).
///
/// Safety boundary: this preserves the official sidechain persistence seam for
/// AgentTool/runAgent persistence path; messages are stamped with
/// `isSidechain: true` and `agentId` when the write policy is enabled.
///
/// `messages` must ALREADY be filtered. CC's `recordSidechainTranscript` runs
/// `cleanMessagesForLogging` (`:1457`) → `isLoggableMessage` (`:4351-4367`)
/// before it reaches `insertMessageChain`, and that filter is the privacy
/// boundary: progress is never persisted, and non-`ant` builds withhold every
/// attachment except `hook_additional_context` behind
/// `CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT`. Typed callers must go through
/// [`record_typed_sidechain_transcript`], which owns both halves; handing raw
/// entries straight to this function skips the filter (that is exactly how the
/// AgentTool sidechain writer came to persist SubagentStart hook output with no
/// env gate at all).
///
/// Returns nothing, like CC. `recordSidechainTranscript` is `async function
/// (...) { await getProject().insertMessageChain(...) }` (`:1451-1462`) and
/// `insertMessageChain` itself ends after its loop with no `return`
/// (`:999-1082`) — the "last recorded uuid" computation lives in
/// `recordTranscript` (`:1516-1528`), a DIFFERENT function, for
/// `useLogMessages`. The sidechain cursor is owned by the caller
/// (`runAgent.ts:745` / `:801-803`, `forkedAgent.ts:536-539` / `:594-596`) and
/// is derived from the messages handed IN, never from what the write did with
/// them. This used to return the last written chain participant, and
/// [`SidechainTranscriptRecorder`] adopted it as its cursor — which silently
/// pinned the cursor whenever a write failed or the privacy filter emptied the
/// batch.
pub fn record_sidechain_transcript(
    project_path: &str,
    session_id: &str,
    messages: &[serde_json::Value],
    agent_id: &str,
    starting_parent_uuid: Option<&str>,
    session_stamp: &SessionStamp,
) -> anyhow::Result<()> {
    if !is_session_write_enabled() {
        tracing::info!("[READ_ONLY] record_sidechain_transcript: session writes are disabled");
        return Ok(());
    }

    let message_refs = messages.iter().collect::<Vec<_>>();
    insert_message_chain(
        project_path,
        session_id,
        &message_refs,
        starting_parent_uuid,
        Some(agent_id),
        true,
        session_stamp,
    )
}

/// Typed adapter for CC `recordSidechainTranscript(messages, agentId,
/// lastRecordedUuid)` (`sessionStorage.ts:1451-1462`) used by
/// `utils/forkedAgent.ts:531`/`:588` and `tools/AgentTool/runAgent.ts:735`/`:794`.
///
/// Conversion remains owned by session storage so forked-agent callers do not
/// duplicate the JSONL message envelope or parent-chain rules.
///
/// `stamp_cwd` is the `getCwd()` CC reads inside `insertMessageChain` on every
/// call (`sessionStorage.ts:1059`): `ALS store ?? global cwd`
/// (`utils/cwd.ts:20-21, 26-32`), where the AgentTool run is wrapped in
/// `runWithCwdOverride(cwdOverridePath, fn)` (`AgentTool.tsx:917`;
/// `resumeAgent.ts:228` for the resumed worktree). The caller reads it where
/// CC calls `recordSidechainTranscript`, inside the run's scope —
/// [`SidechainTranscriptRecorder`] does so for every record — so a
/// worktree-isolated agent's entries carry the WORKTREE in their `cwd` field.
///
/// It stops at the stamp. CC's ALS override does not reach `getOriginalCwd` or
/// `getSessionProjectDir`, so routing stays with
/// [`agent_artifacts_project_dir`] and the file lands under the original
/// project dir — the same one `write_agent_metadata` and the resume reader
/// use. Feeding this value into `project_path` (as this function used to)
/// split the root from the readers and lost the transcript.
pub fn record_typed_sidechain_transcript(
    messages: &[crate::types::message::Message],
    agent_id: &str,
    starting_parent_uuid: Option<&str>,
    stamp_cwd: &std::path::Path,
) -> anyhow::Result<()> {
    if messages.is_empty() {
        return Ok(());
    }
    // CC `recordSidechainTranscript` also runs `cleanMessagesForLogging`
    // (sessionStorage.ts:1456-1457), so what arrives here is a superset of what
    // lands on disk. Two producers reach it:
    //
    // - forked agents record assistant|user|progress (forkedAgent.ts:582-597),
    //   and `isLoggableMessage` (:4351-4352) drops the progress on every
    //   audience;
    // - AgentTool records its `initialMessages` once (runAgent.ts:735), and
    //   those END with the SubagentStart `hook_additional_context` attachment
    //   when a hook produced context (:546-554). Attachments survive this
    //   filter on `ant` builds and are withheld on every other one (:4357-4366)
    //   unless `CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT` is set.
    //
    // The attachments the query LOOP yields never arrive: `runAgent.ts:771-790`
    // yields them and `continue`s without recording, and `isRecordableMessage`
    // (:231-246) would reject them anyway. Anything that does arrive from the
    // loop already passed that gate in the caller.
    let entries = typed_messages_as_transcript_values(messages);
    // CC `recordSidechainTranscript` takes no project path: `getProject()`
    // owns it (`:1456`). Same value `record_typed_messages_with_team` passes —
    // the routing that matters for sidechain entries is resolved downstream by
    // `agent_artifacts_project_dir`, and `materialize_session_file` likewise
    // prefers `get_session_project_dir()`.
    let project_path = crate::bootstrap::state::get_original_cwd()
        .display()
        .to_string();
    let session_id = crate::bootstrap::state::get_session_id();
    let stamp = SessionStamp::new(&session_id, stamp_cwd, None);
    record_sidechain_transcript(
        &project_path,
        &session_id,
        &entries,
        agent_id,
        starting_parent_uuid,
        &stamp,
    )
}

pub struct SessionStamp {
    pub session_id: String,
    pub cwd: String,
    pub version: String,
    pub git_branch: Option<String>,
    pub user_type: String,
    pub entrypoint: Option<String>,
    pub slug: Option<String>,
    /// CC `TranscriptMessage.teamName` / `.agentName`
    /// (sessionStorage.ts:1043-1044), sourced from the logging effect's
    /// `teamContext`. The session-list reader pulls `teamName` out of the file
    /// head (`session_lite_summary`, CC :4752) to tell team sessions apart, so
    /// leaving it unset made every team session look like a plain one.
    pub team_name: Option<String>,
    pub agent_name: Option<String>,
}

impl SessionStamp {
    /// Maps to: CC `Project.insertMessageChain`'s stamp
    /// (`sessionStorage.ts:1012-1021`, `:1056-1064`): `gitBranch` is
    /// `getBranch()` (always a string, `'HEAD'` outside a repository), `slug`
    /// is `getPlanSlugCache().get(sessionId)` (never generated here), `cwd` is
    /// `getCwd()`. The caller passes `cwd` because the sidechain writer stamps
    /// the `getCwd()` read in the agent's scope.
    ///
    /// `entrypoint` is `getEntrypoint()` (`:423-425`), the raw
    /// `process.env.CLAUDE_CODE_ENTRYPOINT` that `initializeEntrypoint`
    /// (`main.tsx:804-829`, `main.rs#initialize_entrypoint`) sets at startup.
    pub fn new(session_id: &str, cwd: &Path, team_info: Option<&TeamInfo>) -> Self {
        Self {
            session_id: session_id.to_string(),
            cwd: cwd.to_string_lossy().into_owned(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            git_branch: Some(crate::utils::git::get_branch()),
            user_type: crate::utils::build_profile::build_audience()
                .as_str()
                .to_string(),
            entrypoint: crate::utils::process_env::var("CLAUDE_CODE_ENTRYPOINT"),
            slug: crate::utils::plans::get_plan_slug_cache()
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(session_id)
                .cloned(),
            team_name: team_info.and_then(|info| info.team_name.clone()),
            agent_name: team_info.and_then(|info| info.agent_name.clone()),
        }
    }
}

/// Maps to: CC `TeamInfo` (sessionStorage.ts:1386-1389), the optional pair
/// `recordTranscript` stamps onto every entry it writes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct TeamInfo {
    pub team_name: Option<String>,
    pub agent_name: Option<String>,
}

/// Maps to: CC `recordTranscript(messages, teamInfo, startingParentUuidHint)`
/// (`utils/sessionStorage.ts:1408-1448`) on the typed union.
///
/// CC filters (`cleanMessagesForLogging`, :1414), then walks the messages
/// against the session set: recorded ones form the prefix that moves the
/// starting parent, the rest are written (:1416-1430). The walk runs here on
/// the typed messages, so only the new ones are converted to wire entries —
/// a caller that hands the whole history every time pays one set lookup per
/// recorded message, as CC does, not a conversion. [`record_transcript`]
/// then writes them under the parent the walk found.
///
/// Takes an iterator so a caller whose CC array is a filtered view of the
/// one it holds (the QueryEngine's `messages` beside `mutableMessages`) hands
/// it over without copying the messages.
pub fn record_typed_messages_with_team<'a>(
    messages: impl IntoIterator<Item = &'a crate::types::message::Message>,
    team_info: Option<&TeamInfo>,
    starting_parent_uuid_hint: Option<&str>,
) -> anyhow::Result<Option<String>> {
    if !is_session_write_enabled() {
        return Ok(starting_parent_uuid_hint.map(String::from));
    }
    let session_id = crate::bootstrap::state::get_session_id();
    let project_path = crate::bootstrap::state::get_original_cwd()
        .display()
        .to_string();
    let mut starting_parent_uuid = starting_parent_uuid_hint.map(String::from);
    let mut new_messages = Vec::new();
    {
        let message_set = get_session_messages(&session_id);
        let recorded = message_set
            .read()
            .unwrap_or_else(|error| error.into_inner());
        for message in messages
            .into_iter()
            .filter(|message| is_loggable_message(message))
        {
            let uuid = message.uuid();
            if recorded.contains(uuid) {
                // Every loggable message is a chain participant
                // (`isChainParticipant` only excludes progress, :154-156).
                if new_messages.is_empty() {
                    starting_parent_uuid = Some(uuid.to_string());
                }
            } else {
                new_messages.push(message);
            }
        }
    }
    // Converted after the set's lock is released: `append_entry` takes it for
    // writing, and a large batch (images) should not hold other writers up.
    // A loggable message always converts, so the walk above saw the same
    // messages as new.
    let entries = new_messages
        .into_iter()
        .filter_map(|message| typed_message_entry(message).map(|(entry, _)| entry))
        .collect::<Vec<_>>();
    // The file is routed by the original cwd; the entries carry `getCwd()`
    // (`sessionStorage.ts:1059`).
    let stamp = SessionStamp::new(&session_id, &crate::utils::cwd::get_cwd(), team_info);
    record_transcript(
        &project_path,
        &session_id,
        &entries,
        starting_parent_uuid.as_deref(),
        &stamp,
    )
}

/// Maps to: CC `services/api/claude.ts:2229-2248` mutation of the message held by
/// `Project.enqueueWrite` (`utils/sessionStorage.ts:606-686`).
/// L1 actor transport: patch only an already-enqueued entry. Before the effect,
/// the history mutation supplies the final values; after drain, a miss retains
/// CC's accepted lazy-serialization race. This never selects a parent or writes.
pub fn apply_assistant_delta_to_queued_record(
    uuid: &str,
    stop_reason: Option<crate::types::message::StopReason>,
    usage: Option<crate::types::message::TokenUsage>,
) -> anyhow::Result<()> {
    if !is_session_write_enabled() {
        return Ok(());
    }
    let session_id = crate::bootstrap::state::get_session_id();
    let path = active_session_file_path(
        &crate::bootstrap::state::get_original_cwd().to_string_lossy(),
        &session_id,
    );
    get_project()
        .sender
        .send(ProjectWriteCommand::PatchAssistantDelta {
            path,
            uuid: uuid.to_string(),
            stop_reason: serde_json::to_value(stop_reason)?,
            usage: serde_json::to_value(usage)?,
        })
        .map_err(|_| anyhow::anyhow!("Project write queue stopped"))
}

/// One agent run's sidechain transcript writer: CC's `lastRecordedUuid`
/// parent cursor (`runAgent.ts:745`, `forkedAgent.ts:536-539`) plus the
/// assistant record parked un-written so `message_delta`'s write-back still
/// reaches `agent-<id>.jsonl`.
///
/// Maps to: the object identity CC's write queue depends on.
/// `recordSidechainTranscript` (`sessionStorage.ts:1451-1462`) is handed the
/// very `Message` the stream yielded — `cleanMessagesForLogging` `.filter`s
/// the array (`:4454`) and `insertMessageChain`'s `{ ...msg }` (`:1046`)
/// copies `.message` as a POINTER — and `drainWriteQueue` stringifies that
/// entry `FLUSH_INTERVAL_MS = 100` later (`:567`, `:606`, `:658`). So
/// `claude.ts:2244-2248`'s post-yield `lastMsg.message.usage = usage` /
/// `.stop_reason = stopReason` still lands in the file, and CC says so in its
/// own words at `:2235-2243`: "Use direct property mutation, not object
/// replacement. The transcript write queue holds a reference to
/// message.message and serializes it lazily (100ms flush interval). Object
/// replacement (`{ ...lastMsg.message, usage }`) would disconnect the queued
/// reference; direct mutation ensures the transcript captures the final
/// values."
///
/// The one CC branch that DOES detach is
/// `transformMessagesForExternalTranscript` (`:4396-4447`, non-`ant` only),
/// and only for a message that is `isVirtual` or that had a REPL tool
/// use/result stripped; it also drops a user or assistant whose content
/// array is empty (`filtered.length === 0 → []`), and every other message
/// returns as `[m]`, unchanged. None of `isVirtual`, the REPL tool, or that
/// transform exists in this port, and no Rust producer records an empty
/// content array, so the identity-preserving branch is the whole surface here.
///
/// Subagents are on that exact path, not merely inheriting it from the main
/// loop: `runAgent.ts:750` and `forkedAgent.ts:546` both drive `query()`, and
/// `query`'s only model call is `deps.callModel` (`query.ts:659`), bound to
/// `queryModelWithStreaming` (`query/deps.ts:23`, `:35`) — the generator
/// defined at `claude.ts:752` that owns the `message_delta` arm.
///
/// Cometix serializes at enqueue (`enqueue_write` clones the `Value`), so the
/// deferral has to be explicit: the assistant record is parked here, the
/// `AssistantDelta` write-back patches it, and the next record — or the run's
/// exit — materializes it. Arrival order survives because nothing else can be
/// written while a record is parked.
///
/// Each agent owns its parked record because agent runs are concurrent.
/// The main session instead patches its queued entries via the Project actor.
/// One recorder per run keeps the park and cursor private; runs only meet
/// in the ordered, per-path write queue.
///
/// The race CC accepts is kept: if a run ends between the assistant message
/// and its `message_delta`, the parked record is written with the pre-delta
/// values, exactly as CC's 100 ms drain does when it wins that race.
pub struct SidechainTranscriptRecorder {
    agent_id: String,
    last_recorded_uuid: Option<String>,
    parked_assistant: Option<ParkedSidechainRecord>,
}

/// A parked assistant record and the cursor value and cwd as they stood when
/// the record was made.
///
/// The parent CANNOT be re-read from `last_recorded_uuid` at write time: CC
/// advances the cursor the moment the message is handed to
/// `recordSidechainTranscript` (`runAgent.ts:794-803` — the `await` is on the
/// write, the assignment that follows is unconditional for non-progress), so by
/// the time this port materializes the parked record the cursor is already the
/// parked message's OWN uuid and the row would name itself as its parent. The
/// cwd is likewise the `getCwd()` of that call (`sessionStorage.ts:1059`), not
/// of the later write.
struct ParkedSidechainRecord {
    message: crate::types::message::Message,
    parent_uuid: Option<String>,
    stamp_cwd: PathBuf,
}

impl SidechainTranscriptRecorder {
    /// Maps to: CC `runAgent.ts:735` + `:745` / `forkedAgent.ts:531` +
    /// `:536-539` — record the run's initial messages, then seed the parent
    /// cursor.
    ///
    /// The seed is the LAST INPUT message's uuid (`initialMessages.at(-1)?.uuid
    /// ?? null`), not the last row the write produced. The two differ whenever
    /// `cleanMessagesForLogging` drops the tail: on a non-`ant` build whose
    /// SubagentStart hook produced context, `initialMessages` ends with the
    /// `hook_additional_context` attachment (`runAgent.ts:546-554`), the filter
    /// withholds it (`:4357-4366`), and CC still parents the first loop message
    /// to that never-written uuid. Reproducing that is the point: the reader is
    /// a leaf-to-root `parentUuid` walk on both sides (CC `getAgentTranscript`
    /// `:4210-4224`, [`get_agent_transcript_from_path`]), so a cursor the port
    /// "repaired" would reconstruct a DIFFERENT prefix than CC does from the
    /// same run.
    ///
    /// Both writes are fire-and-forget in CC (`.catch(err =>
    /// logForDebugging(...))`), and the cursor is assigned outside that promise
    /// — a failed write never holds it back.
    ///
    /// This and [`Self::record`] read `getCwd()` for the stamp on every call,
    /// as `insertMessageChain` does (`sessionStorage.ts:1059`), so they must
    /// run inside the run's scope.
    pub fn start(agent_id: &str, initial_messages: &[crate::types::message::Message]) -> Self {
        let mut recorder = Self {
            agent_id: agent_id.to_string(),
            last_recorded_uuid: None,
            parked_assistant: None,
        };
        recorder.write(initial_messages, None, &crate::utils::cwd::get_cwd());
        recorder.last_recorded_uuid = initial_messages
            .last()
            .map(|message| message.uuid().to_string());
        recorder
    }

    /// Maps to: CC `runAgent.ts:794-803` / `forkedAgent.ts:583-596` — the
    /// per-message record inside the query loop, and the cursor advance that
    /// follows it.
    ///
    /// The cursor becomes this message's own uuid unless the message is
    /// progress (`if (message.type !== 'progress')`, `:801-803`) — progress is
    /// written to no JSONL at all and nothing chains TO it
    /// (`isChainParticipant`, `:154-156`).
    ///
    /// Assistant records are parked (see the type doc); everything else is
    /// written straight through, but only AFTER any parked record, so the
    /// JSONL order still matches arrival order. A parked record that is
    /// displaced this way can no longer be `newMessages.at(-1)`, so its
    /// values are already final — CC `claude.ts:2244` only ever mutates the
    /// last yielded per-block assistant.
    ///
    /// The caller is expected to have applied CC's `isRecordableMessage` gate
    /// (`runAgent.ts:231-246`) already; this type owns the chain, not the
    /// admission rule.
    pub fn record(&mut self, message: &crate::types::message::Message) {
        self.flush();
        let parent_uuid = self.last_recorded_uuid.clone();
        let stamp_cwd = crate::utils::cwd::get_cwd();
        if !matches!(message, crate::types::message::Message::Progress(_)) {
            self.last_recorded_uuid = Some(message.uuid().to_string());
        }
        if matches!(message, crate::types::message::Message::Assistant(_)) {
            self.parked_assistant = Some(ParkedSidechainRecord {
                message: message.clone(),
                parent_uuid,
                stamp_cwd,
            });
        } else {
            self.write(
                std::slice::from_ref(message),
                parent_uuid.as_deref(),
                &stamp_cwd,
            );
        }
    }

    /// Maps to: CC `claude.ts:2244-2248` reaching the queued transcript entry.
    /// After the delta the values are final, which is the moment CC's lazy
    /// stringify observes, so the record is written immediately afterwards.
    pub fn apply_assistant_delta(
        &mut self,
        uuid: &str,
        stop_reason: Option<crate::types::message::StopReason>,
        usage: Option<crate::types::message::TokenUsage>,
    ) {
        if let Some(crate::types::message::Message::Assistant(assistant)) = self
            .parked_assistant
            .as_mut()
            .map(|parked| &mut parked.message)
        {
            if assistant.uuid == uuid {
                assistant.stop_reason = stop_reason;
                assistant.usage = usage;
            }
        }
        self.flush();
    }

    /// Materialize the parked record. Must run on every exit of the run that
    /// owns this recorder — CC's queue drains on its own timer no matter how
    /// `runAgent` returns, so an abort or a backgrounding handoff still leaves
    /// the last assistant row on disk.
    ///
    /// The row is written with the parent the cursor held when the record was
    /// PARKED, which is what CC's `startingParentUuid` argument carried at that
    /// same instant; the live cursor has moved on by now.
    pub fn flush(&mut self) {
        let Some(parked) = self.parked_assistant.take() else {
            return;
        };
        self.write(
            std::slice::from_ref(&parked.message),
            parked.parent_uuid.as_deref(),
            &parked.stamp_cwd,
        );
    }

    /// CC `lastRecordedUuid` — the parent for the next entry in this chain.
    pub fn last_recorded_uuid(&self) -> Option<&str> {
        self.last_recorded_uuid.as_deref()
    }

    /// CC's `recordSidechainTranscript(messages, agentId, lastRecordedUuid)`
    /// call itself, and nothing else. It cannot move the cursor: CC's returns
    /// `void` (`sessionStorage.ts:1451-1462`) and the assignment that follows
    /// each call site reads the message, not the write
    /// (`runAgent.ts:801-803`).
    fn write(
        &self,
        messages: &[crate::types::message::Message],
        parent_uuid: Option<&str>,
        stamp_cwd: &Path,
    ) {
        if messages.is_empty() {
            return;
        }
        // CC `runAgent.ts:735-737` / `:798-800`: fire-and-forget, the failure
        // path is `logForDebugging` and the run continues.
        if let Err(error) =
            record_typed_sidechain_transcript(messages, &self.agent_id, parent_uuid, stamp_cwd)
        {
            tracing::debug!(
                agent_id = %self.agent_id,
                error = %error,
                "failed to record sidechain transcript"
            );
        }
    }
}

/// Maps to: CC `Project.materializeSessionFile()`.
fn materialize_session_file(project_path: &str, session_id: &str) -> anyhow::Result<PathBuf> {
    let (path, pending_entries, was_materialized) = {
        let mut meta = get_project()
            .current_session_meta
            .write()
            .map_err(|_| anyhow::anyhow!("session metadata lock poisoned"))?;
        if let Some(path) = meta.session_file.clone() {
            (path, Vec::new(), false)
        } else {
            let path = crate::bootstrap::state::get_session_project_dir()
                .map(|dir| dir.join(format!("{session_id}.jsonl")))
                .unwrap_or_else(|| get_session_file_path(project_path, session_id));
            meta.session_file = Some(path.clone());
            (path, std::mem::take(&mut meta.pending_entries), true)
        }
    };

    if was_materialized {
        let mut cache = get_current_session_metadata();
        re_append_session_metadata_inner(project_path, &mut cache, false)?;
        for pending in pending_entries {
            append_entry(project_path, session_id, &pending)?;
        }
    }
    Ok(path)
}

/// Maps to: CC `cleanMessagesForLogging(messages)` (sessionStorage.ts:4450-4461)
/// — the `isLoggableMessage` filter every `insertMessageChain` caller runs
/// before the write, applied to the typed union.
pub(crate) fn typed_messages_as_transcript_values(
    messages: &[crate::types::message::Message],
) -> Vec<serde_json::Value> {
    messages
        .iter()
        .filter_map(|message| typed_message_entry(message).map(|(entry, _)| entry))
        .collect()
}

/// Wire object for one system message entry — the union→wire half of the
/// batch-D1 adapter pair (`conversation_recovery::system_message_from_entry`
/// is the inverse). Field names are the runtime shapes the CC factories write
/// (`utils/messages.ts:4335-4603`), which is what CC persists: its wire IS the
/// message object.
pub(crate) fn system_entry_json(
    message: &crate::types::message::SystemMessage,
    uuid: &str,
) -> serde_json::Value {
    use crate::types::message::{SystemMessage, SystemMessageLevel};

    fn level_str(level: SystemMessageLevel) -> &'static str {
        match level {
            SystemMessageLevel::Info => "info",
            SystemMessageLevel::Warning => "warning",
            SystemMessageLevel::Error => "error",
            SystemMessageLevel::Suggestion => "suggestion",
        }
    }

    let mut entry = serde_json::json!({
        "type": "system",
        "uuid": uuid,
        "timestamp": message.timestamp().to_rfc3339(),
        "subtype": message.subtype(),
        "isMeta": message.base().is_meta,
    });
    let object = entry
        .as_object_mut()
        .expect("typed system entry is an object");
    let mut set = |key: &str, value: serde_json::Value| {
        object.insert(key.to_string(), value);
    };
    match message {
        SystemMessage::Informational {
            content,
            level,
            tool_use_id,
            prevent_continuation,
            ..
        } => {
            set("content", serde_json::json!(content));
            set("level", serde_json::json!(level_str(*level)));
            if let Some(tool_use_id) = tool_use_id {
                set("toolUseID", serde_json::json!(tool_use_id));
            }
            // CC spreads the key in only when truthy (`:4350`).
            if prevent_continuation.unwrap_or(false) {
                set("preventContinuation", serde_json::json!(true));
            }
        }
        SystemMessage::ApiError {
            error,
            retry_in_ms,
            retry_attempt,
            max_retries,
            ..
        } => {
            // `createSystemAPIErrorMessage` constants/fields (`:4585-4603`).
            set("level", serde_json::json!("error"));
            set("error", serde_json::json!(error));
            set("retryInMs", serde_json::json!(retry_in_ms));
            set("retryAttempt", serde_json::json!(retry_attempt));
            set("maxRetries", serde_json::json!(max_retries));
        }
        SystemMessage::LocalCommand { content, .. } => {
            set("content", serde_json::json!(content));
            set("level", serde_json::json!("info"));
        }
        SystemMessage::PermissionRetry {
            content, commands, ..
        } => {
            set("content", serde_json::json!(content));
            set("commands", serde_json::json!(commands));
            set("level", serde_json::json!("info"));
        }
        SystemMessage::BridgeStatus {
            content,
            url,
            upgrade_nudge,
            ..
        } => {
            set("content", serde_json::json!(content));
            set("url", serde_json::json!(url));
            if let Some(upgrade_nudge) = upgrade_nudge {
                set("upgradeNudge", serde_json::json!(upgrade_nudge));
            }
        }
        SystemMessage::ScheduledTaskFire { content, .. } => {
            set("content", serde_json::json!(content));
        }
        SystemMessage::StopHookSummary {
            hook_count,
            hook_infos,
            hook_errors,
            prevented_continuation,
            stop_reason,
            has_output,
            level,
            tool_use_id,
            hook_label,
            total_duration_ms,
            ..
        } => {
            set("hookCount", serde_json::json!(hook_count));
            set(
                "hookInfos",
                serde_json::Value::Array(
                    hook_infos
                        .iter()
                        .map(|info| {
                            let mut item = serde_json::Map::new();
                            if let Some(command) = &info.command {
                                item.insert("command".to_string(), serde_json::json!(command));
                            }
                            if let Some(prompt_text) = &info.prompt_text {
                                item.insert(
                                    "promptText".to_string(),
                                    serde_json::json!(prompt_text),
                                );
                            }
                            if let Some(duration_ms) = info.duration_ms {
                                item.insert(
                                    "durationMs".to_string(),
                                    serde_json::json!(duration_ms),
                                );
                            }
                            if let Some(output) = &info.output {
                                item.insert("output".to_string(), serde_json::json!(output));
                            }
                            if let Some(error) = &info.error {
                                item.insert("error".to_string(), serde_json::json!(error));
                            }
                            if info.prevented_continuation {
                                item.insert(
                                    "preventedContinuation".to_string(),
                                    serde_json::json!(true),
                                );
                            }
                            serde_json::Value::Object(item)
                        })
                        .collect(),
                ),
            );
            set("hookErrors", serde_json::json!(hook_errors));
            set(
                "preventedContinuation",
                serde_json::json!(prevented_continuation),
            );
            if let Some(stop_reason) = stop_reason {
                set("stopReason", serde_json::json!(stop_reason));
            }
            set("hasOutput", serde_json::json!(has_output));
            set("level", serde_json::json!(level_str(*level)));
            if let Some(tool_use_id) = tool_use_id {
                set("toolUseID", serde_json::json!(tool_use_id));
            }
            if let Some(hook_label) = hook_label {
                set("hookLabel", serde_json::json!(hook_label));
            }
            if let Some(total_duration_ms) = total_duration_ms {
                set("totalDurationMs", serde_json::json!(total_duration_ms));
            }
        }
        SystemMessage::TurnDuration {
            duration_ms,
            budget_tokens,
            budget_limit,
            budget_nudges,
            message_count,
            ..
        } => {
            set("durationMs", serde_json::json!(duration_ms));
            if let Some(budget_tokens) = budget_tokens {
                set("budgetTokens", serde_json::json!(budget_tokens));
            }
            if let Some(budget_limit) = budget_limit {
                set("budgetLimit", serde_json::json!(budget_limit));
            }
            if let Some(budget_nudges) = budget_nudges {
                set("budgetNudges", serde_json::json!(budget_nudges));
            }
            if let Some(message_count) = message_count {
                set("messageCount", serde_json::json!(message_count));
            }
        }
        SystemMessage::AwaySummary { content, .. } => {
            set("content", serde_json::json!(content));
        }
        SystemMessage::MemorySaved { written_paths, .. } => {
            set("writtenPaths", serde_json::json!(written_paths));
        }
        SystemMessage::CompactBoundary {
            compact_metadata,
            logical_parent_uuid,
            ..
        } => {
            if let Some(parent) = logical_parent_uuid {
                set("logicalParentUuid", serde_json::json!(parent));
            }
            // Factory constants (`:4540-4544`).
            set("content", serde_json::json!("Conversation compacted"));
            set("level", serde_json::json!("info"));
            set("compactMetadata", serde_json::json!(compact_metadata));
        }
        SystemMessage::MicrocompactBoundary {
            microcompact_metadata,
            ..
        } => {
            // Factory constants (`:4570-4574`).
            set("content", serde_json::json!("Context microcompacted"));
            set("level", serde_json::json!("info"));
            set(
                "microcompactMetadata",
                serde_json::json!(microcompact_metadata),
            );
        }
        SystemMessage::AgentsKilled { .. } | SystemMessage::FileSnapshot { .. } => {}
        SystemMessage::ApiMetrics {
            ttft_ms,
            otps,
            is_p50,
            hook_duration_ms,
            turn_duration_ms,
            tool_duration_ms,
            classifier_duration_ms,
            tool_count,
            hook_count,
            classifier_count,
            config_write_count,
            ..
        } => {
            if let Some(ttft_ms) = ttft_ms {
                set("ttftMs", serde_json::Value::Number(ttft_ms.clone()));
            }
            if let Some(otps) = otps {
                set("otps", serde_json::Value::Number(otps.clone()));
            }
            if let Some(is_p50) = is_p50 {
                set("isP50", serde_json::json!(is_p50));
            }
            if let Some(hook_duration_ms) = hook_duration_ms {
                set("hookDurationMs", serde_json::json!(hook_duration_ms));
            }
            if let Some(turn_duration_ms) = turn_duration_ms {
                set("turnDurationMs", serde_json::json!(turn_duration_ms));
            }
            if let Some(tool_duration_ms) = tool_duration_ms {
                set("toolDurationMs", serde_json::json!(tool_duration_ms));
            }
            if let Some(classifier_duration_ms) = classifier_duration_ms {
                set(
                    "classifierDurationMs",
                    serde_json::json!(classifier_duration_ms),
                );
            }
            if let Some(tool_count) = tool_count {
                set("toolCount", serde_json::json!(tool_count));
            }
            if let Some(hook_count) = hook_count {
                set("hookCount", serde_json::json!(hook_count));
            }
            if let Some(classifier_count) = classifier_count {
                set("classifierCount", serde_json::json!(classifier_count));
            }
            if let Some(config_write_count) = config_write_count {
                set("configWriteCount", serde_json::json!(config_write_count));
            }
        }
        SystemMessage::Thinking { content, .. } => {
            set("content", serde_json::json!(content));
        }
    }
    entry
}

/// A message as the object CC holds it — the entry its transcript line is
/// made of before the chain fields are added — or `None` for one CC never
/// persists (progress). What CC spreads into an SDK message it yields
/// unnormalized (`queryHelpers.ts:334-338`).
pub(crate) fn message_entry_json(
    message: &crate::types::message::Message,
) -> Option<serde_json::Value> {
    typed_message_entry(message).map(|(entry, _)| entry)
}

/// Union→wire entry for one message, or `None` for messages CC never
/// persists. Mirrors CC `isLoggableMessage` (`utils/sessionStorage.ts:4351-4352`):
/// progress returns `false` there, and the `Transcript` type
/// (`sessionStorage.ts:101-106`) excludes progress from every JSONL write at
/// the type level. "Progress messages are NOT transcript messages. They are
/// ephemeral UI state and must not be persisted to the JSONL or participate
/// in the parentUuid chain" (`sessionStorage.ts:134-137`, CC #14373/#23537).
fn typed_message_entry(
    message: &crate::types::message::Message,
) -> Option<(serde_json::Value, String)> {
    use crate::types::message::{AssistantContent, Message, UserContent};

    // CC persists each message under its own uuid: `recordTranscript` dedups
    // with `messageSet.has(m.uuid)` (sessionStorage.ts:1416-1428) and chains
    // `parentUuid` from it. Minting a fresh uuid here made every write look
    // new — the dedup could never hit, so a message recorded from two paths
    // landed twice, and re-recording an existing prefix (which the logging
    // effect does on its first non-ignored pass) rewrote it under new ids and
    // re-parented the chain. That holds for an empty uuid too: an SDK
    // history message can carry `"uuid": ""` (`toInternalMessages` keeps it,
    // `print.ts:4044-4046`), and CC writes it under `""` once, after which
    // the set has `""` and every later record skips it.
    let entry_uuid = message.uuid().to_string();
    match message {
        Message::User(message) => {
            let is_meta = message.content.iter().any(|block| {
                matches!(
                    block,
                    UserContent::MetaText(_)
                        | UserContent::MetaImage { .. }
                        | UserContent::RawImage { is_meta: true, .. }
                        | UserContent::MetaDocument { .. }
                        | UserContent::RawBlock { is_meta: true, .. }
                )
            });
            let content = message
                .content
                .iter()
                .map(|block| match block {
                    // CC writes `...message` (`sessionStorage.ts:1039-1062`).
                    UserContent::Text(text) | UserContent::MetaText(text) => text.to_block(),
                    UserContent::RawImage { block, .. } | UserContent::RawBlock { block, .. } => {
                        block.clone()
                    }
                    UserContent::Image { media_type, data }
                    | UserContent::MetaImage { media_type, data } => serde_json::json!({
                        "type":"image",
                        "source":{"type":"base64","media_type":media_type,"data":data}
                    }),
                    UserContent::Document { media_type, data }
                    | UserContent::MetaDocument { media_type, data } => serde_json::json!({
                        "type":"document",
                        "source":{"type":"base64","media_type":media_type,"data":data}
                    }),
                    UserContent::ToolResult(result) => serde_json::json!({
                        "type":"tool_result",
                        "tool_use_id":result.tool_use_id.0,
                        "content": if result.content_blocks.is_empty() {
                            serde_json::Value::String(result.content.clone())
                        } else {
                            serde_json::to_value(&result.content_blocks).unwrap_or_default()
                        },
                        "is_error":result.is_error
                    }),
                })
                .collect::<Vec<_>>();
            let mut entry = serde_json::json!({
                "type":"user",
                "uuid":entry_uuid,
                "timestamp":message.timestamp.to_rfc3339(),
                "isCompactSummary":message.is_compact_summary,
                "message":{"role":"user","content":content}
            });
            if is_meta {
                entry
                    .as_object_mut()
                    .expect("typed user entry is an object")
                    .insert("isMeta".to_string(), serde_json::Value::Bool(true));
            }
            if let Some(tool_use_result) = message.content.iter().find_map(|block| match block {
                UserContent::ToolResult(result) => result.tool_use_result.clone(),
                _ => None,
            }) {
                entry
                    .as_object_mut()
                    .expect("typed user entry is an object")
                    .insert("toolUseResult".to_string(), tool_use_result);
            }
            // CC persists the whole envelope (`types/message.ts:50-62`);
            // absent optional fields stay off the wire, matching
            // JSON.stringify dropping `undefined` members.
            {
                let envelope = entry
                    .as_object_mut()
                    .expect("typed user entry is an object");
                if message.is_visible_in_transcript_only {
                    envelope.insert(
                        "isVisibleInTranscriptOnly".to_string(),
                        serde_json::Value::Bool(true),
                    );
                }
                if let Some(mcp_meta) = &message.mcp_meta {
                    envelope.insert("mcpMeta".to_string(), mcp_meta.clone());
                }
                if let Some(source_uuid) = &message.source_tool_assistant_uuid {
                    envelope.insert(
                        "sourceToolAssistantUUID".to_string(),
                        serde_json::Value::String(source_uuid.clone()),
                    );
                }
                if let Some(mode) = &message.permission_mode {
                    envelope.insert(
                        "permissionMode".to_string(),
                        serde_json::Value::String(mode.clone()),
                    );
                }
                if let Some(origin) = &message.origin {
                    envelope.insert("origin".to_string(), origin.clone());
                }
                if let Some(metadata) = &message.summarize_metadata {
                    if let Ok(value) = serde_json::to_value(metadata) {
                        envelope.insert("summarizeMetadata".to_string(), value);
                    }
                }
            }
            Some((entry, entry_uuid))
        }
        Message::Assistant(message) => {
            let identity = message.identity();
            // The ENVELOPE uuid, like every other arm — CC has exactly one uuid
            // per message and `insertMessageChain` spreads it (`...message`,
            // sessionStorage.ts:1048) so the row and the chain cursor
            // (`parentUuid = message.uuid`, `:1067`) are that same value.
            //
            // This arm used to prefer `identity.uuid`, on the assumption this
            // file's reader guarantees (`agent_transcript_entry_to_message`
            // restores the row uuid into BOTH the identity block and the
            // envelope field), but no producer holds to it: each mints the
            // two independently (`AssistantMessageIdentity::new` at
            // `types/message.rs:340` always calls `Uuid::new_v4`, and so does
            // `Default`), so `claude.rs:3825-3827` — the streamed per-block
            // assistant — carried two unrelated uuids and the JSONL row was
            // written under the one NOBODY ELSE holds. Every join against a
            // live row broke silently: `REPL.tsx:3521-3525`'s tombstone removal
            // (`repl.rs:3883` `remove_transcript_message(message.uuid())`)
            // could never match its row, so a streaming/model-fallback retry
            // left the discarded per-block assistants on disk to be replayed on
            // resume.
            let assistant_uuid = entry_uuid;
            let api_message_id = identity
                .and_then(|identity| identity.api_message_id.clone())
                .unwrap_or_else(|| format!("msg_{assistant_uuid}"));
            let content = message
                .content
                .iter()
                .filter(|block| !matches!(block, AssistantContent::MessageIdentity(_)))
                .map(|block| match block {
                    // CC writes `...message` (`sessionStorage.ts:1038-1062`).
                    AssistantContent::Text(text) => text.to_block(),
                    AssistantContent::Thinking(thinking) => thinking.to_block(),
                    AssistantContent::RedactedThinking { data } => serde_json::json!({
                        "type":"redacted_thinking","data":data
                    }),
                    AssistantContent::ToolUse(tool) => serde_json::json!({
                        "type":"tool_use","id":tool.id.0,"name":tool.name,"input":tool.input
                    }),
                    AssistantContent::ServerToolUse(tool) => serde_json::json!({
                        "type":"server_tool_use","id":tool.id.0,"name":tool.name,"input":tool.input
                    }),
                    AssistantContent::WebSearchToolResult { tool_use_id, content } => serde_json::json!({
                        "type":"web_search_tool_result","tool_use_id":tool_use_id.0,"content":content
                    }),
                    // Restore the original block shape (CC utils/advisor.ts:
                    // 16-32) — writing it as a plain text block lost the id and
                    // the content discriminant on every round-trip.
                    AssistantContent::Advisor {
                        tool_use_id,
                        content,
                    } => serde_json::json!({
                        "type":"advisor_tool_result",
                        "tool_use_id":tool_use_id.0,
                        "content":content
                    }),
                    AssistantContent::Raw(block) => block.clone(),
                    AssistantContent::MessageIdentity(_) => {
                        unreachable!("assistant identity was filtered from transcript content")
                    }
                })
                .collect::<Vec<_>>();
            let mut entry = serde_json::json!({
                "type":"assistant",
                "uuid":assistant_uuid,
                "timestamp":message.timestamp.to_rfc3339(),
                "message":{
                    "id":api_message_id,
                    "type":"message",
                    "role":"assistant",
                    "content":content,
                    "model":message.model,
                    "stop_reason":message.stop_reason,
                    "usage":message.usage
                }
            });
            if let Some(identity) = identity {
                let object = entry
                    .as_object_mut()
                    .expect("typed assistant entry is an object");
                if let Some(request_id) = identity.request_id.clone() {
                    object.insert(
                        "requestId".to_string(),
                        serde_json::Value::String(request_id),
                    );
                }
                // CC writes the whole message object, so the API-error
                // envelope fields (`types/message.ts:41-44`) persist; the
                // readers above restore them on resume.
                if identity.is_api_error_message {
                    object.insert(
                        "isApiErrorMessage".to_string(),
                        serde_json::Value::Bool(true),
                    );
                }
                if let Some(api_error) = identity.api_error.clone() {
                    object.insert("apiError".to_string(), api_error);
                }
                if let Some(error) = identity.error.clone() {
                    object.insert("error".to_string(), error);
                }
                if let Some(error_details) = identity.error_details.clone() {
                    object.insert(
                        "errorDetails".to_string(),
                        serde_json::Value::String(error_details),
                    );
                }
            }
            Some((entry, assistant_uuid))
        }
        Message::System(message) => Some((system_entry_json(message, &entry_uuid), entry_uuid)),
        Message::Attachment(message) => {
            // CC `isLoggableMessage` (sessionStorage.ts:4351-4367) — the other
            // half of the rule whose `progress` arm is implemented below; the
            // gate itself lives in `attachment_type_is_withheld` because every
            // attachment-typed row takes it, not just this arm.
            if attachment_type_is_withheld(attachment_transcript_type(message)) {
                return None;
            }
            let payload = message.payload_for_transcript();
            Some((
                serde_json::json!({
                    "type":"attachment",
                    "uuid":entry_uuid,
                    "timestamp":message.timestamp.to_rfc3339(),
                    // Verbatim when this came off a transcript, so undeclared
                    // fields are not dropped on the way back out.
                    "attachment":payload
                }),
                entry_uuid,
            ))
        }
        // CC never writes progress to any JSONL: both `insertMessageChain`
        // callers (`recordTranscript` sessionStorage.ts:1414/1433,
        // `recordSidechainTranscript` :1451-1462) run
        // `cleanMessagesForLogging`, whose `isLoggableMessage` filter drops
        // `type === 'progress'` (:4351-4352). The read side only bridges
        // pre-#24099 legacy entries out of the parentUuid chain
        // (`progressBridge`, :3616-3645) and never loads them
        // (`isTranscriptMessage`, :139-145). The earlier `data: null`
        // stepping-stone entry is gone with this arm.
        Message::Progress(_) => None,
    }
}

/// The attachment half of CC `isLoggableMessage`
/// (`utils/sessionStorage.ts:4351-4367`). Attachments are withheld from
/// non-ant transcripts; the source's own comment gives the reason: "they have
/// sensitive info for training that we don't want exposed to the public". The
/// single exception is hook output, and only behind the env flag, because it
/// is user-configured content that is useful on resume.
///
/// `getUserType() !== 'ant'` maps to the build audience here — the same
/// projection `record_transcript`'s `user_type` field already uses. Note it
/// is a compile-time feature rather than CC's runtime lookup; the tests cover
/// both audiences in one build through `test_env::AudienceOverrideGuard`.
///
/// Hook output takes it like every other attachment: a hook result at CC
/// runtime is an attachment message (`createAttachmentMessage`,
/// utils/attachments.ts:3201-3210; hooks.ts:2168-2716,
/// sessionStart.ts:164-171), and CC keys the filter on the wire type
/// (sessionStorage.ts:4357).
fn attachment_type_is_withheld(attachment_type: &str) -> bool {
    if crate::utils::build_profile::build_audience().is_internal() {
        return false;
    }
    let keep_hook_context = crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT").as_deref(),
    );
    !(attachment_type == "hook_additional_context" && keep_hook_context)
}

/// The `attachment.type` the written row carries: the verbatim payload's
/// when the attachment came off a transcript, else the typed one's.
fn attachment_transcript_type(message: &crate::types::message::AttachmentMessage) -> &str {
    message
        .wire_payload
        .as_ref()
        .and_then(|payload| payload.get("type"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_else(|| message.attachment_type())
}

/// Maps to: CC `isLoggableMessage` (sessionStorage.ts:4351-4367) on the typed
/// union: progress is never written, and attachments only per
/// [`attachment_type_is_withheld`]. Checked before any conversion so
/// `recordTranscript`'s dedup walk only ever sees loggable messages, as
/// `cleanMessagesForLogging` runs first there (:1414).
pub(crate) fn is_loggable_message(message: &crate::types::message::Message) -> bool {
    match message {
        crate::types::message::Message::Progress(_) => false,
        crate::types::message::Message::Attachment(attachment) => {
            !attachment_type_is_withheld(attachment_transcript_type(attachment))
        }
        _ => true,
    }
}

/// Maps to: CC `utils/sessionStorage.ts#isTranscriptMessage`.
/// Progress and session metadata never enter a fork's transcript message set.
pub fn is_transcript_message(entry: &serde_json::Value) -> bool {
    matches!(
        entry.get("type").and_then(serde_json::Value::as_str),
        Some("user" | "assistant" | "attachment" | "system")
    )
}

fn is_chain_participant(msg: &serde_json::Value) -> bool {
    msg.get("type").and_then(|v| v.as_str()) != Some("progress")
}

/// Maps to: CC `EPHEMERAL_PROGRESS_TYPES` / `isEphemeralToolProgress`
/// (`utils/sessionStorage.ts:180-196`) — high-frequency tool progress ticks
/// that `REPL.tsx:3468-3494` replaces in place instead of appending.
/// `powershell_progress` has no Rust producer (no PowerShell tool) and the
/// PROACTIVE/KAIROS-gated `sleep_progress` member has no producer in the CC
/// tree either (ant-only/DCE) — both kept for wire fidelity.
pub fn is_ephemeral_tool_progress(data_type: &str) -> bool {
    matches!(
        data_type,
        "bash_progress" | "powershell_progress" | "mcp_progress"
    )
}

fn insert_message_chain(
    project_path: &str,
    session_id: &str,
    messages: &[&serde_json::Value],
    starting_parent_uuid: Option<&str>,
    agent_id: Option<&str>,
    is_sidechain: bool,
    stamp: &SessionStamp,
) -> anyhow::Result<()> {
    let mut parent_uuid: Option<String> = starting_parent_uuid.map(String::from);

    if session_id == crate::bootstrap::state::get_session_id()
        && messages.iter().any(|message| {
            matches!(
                message.get("type").and_then(serde_json::Value::as_str),
                Some("user" | "assistant")
            )
        })
    {
        materialize_session_file(project_path, session_id)?;
    }

    for msg in messages {
        let msg_type = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let is_boundary = msg_type == "system"
            && msg.get("subtype").and_then(|v| v.as_str()) == Some(SUBTYPE_COMPACT_BOUNDARY);
        // CC `insertMessageChain` (sessionStorage.ts:1029-1037): a tool result
        // hangs off the assistant that called the tool, set when it was
        // created, rather than off whatever was written just before it.
        let effective_parent_uuid = msg_type
            .eq("user")
            .then(|| msg.get("sourceToolAssistantUUID"))
            .flatten()
            .and_then(serde_json::Value::as_str)
            .filter(|uuid| !uuid.is_empty())
            .map(String::from)
            .or_else(|| parent_uuid.clone());

        let mut entry = (*msg).clone();
        if let Some(obj) = entry.as_object_mut() {
            // `parentUuid` must be the first serialized key. CC's bounded
            // large-transcript walker relies on the stable JSONL prefix.
            let original = std::mem::take(obj);
            let mut ordered = serde_json::Map::new();
            ordered.insert(
                "parentUuid".to_string(),
                if is_boundary {
                    serde_json::Value::Null
                } else {
                    effective_parent_uuid
                        .as_ref()
                        .map(|parent| serde_json::Value::String(parent.clone()))
                        .unwrap_or(serde_json::Value::Null)
                },
            );
            if is_boundary {
                ordered.insert(
                    "logicalParentUuid".to_string(),
                    original
                        .get("logicalParentUuid")
                        .cloned()
                        .unwrap_or_else(|| {
                            parent_uuid
                                .as_ref()
                                .map(|parent| serde_json::Value::String(parent.clone()))
                                .unwrap_or(serde_json::Value::Null)
                        }),
                );
            }
            ordered.extend(
                original
                    .into_iter()
                    .filter(|(key, _)| key != "parentUuid" && key != "logicalParentUuid"),
            );
            *obj = ordered;

            obj.insert(
                "sessionId".to_string(),
                serde_json::Value::String(stamp.session_id.clone()),
            );
            obj.insert(
                "cwd".to_string(),
                serde_json::Value::String(stamp.cwd.clone()),
            );
            obj.insert(
                "version".to_string(),
                serde_json::Value::String(stamp.version.clone()),
            );
            obj.insert(
                "userType".to_string(),
                serde_json::Value::String(stamp.user_type.clone()),
            );
            // After the spread, so an unset entrypoint (`undefined`) drops a
            // carried one too.
            match &stamp.entrypoint {
                Some(entrypoint) => {
                    obj.insert(
                        "entrypoint".to_string(),
                        serde_json::Value::String(entrypoint.clone()),
                    );
                }
                None => {
                    obj.shift_remove("entrypoint");
                }
            }
            if let Some(ref team_name) = stamp.team_name {
                obj.insert(
                    "teamName".to_string(),
                    serde_json::Value::String(team_name.clone()),
                );
            }
            if let Some(ref agent_name) = stamp.agent_name {
                obj.insert(
                    "agentName".to_string(),
                    serde_json::Value::String(agent_name.clone()),
                );
            }
            if let Some(ref branch) = stamp.git_branch {
                obj.insert(
                    "gitBranch".to_string(),
                    serde_json::Value::String(branch.clone()),
                );
            }
            if let Some(ref slug) = stamp.slug {
                obj.insert("slug".to_string(), serde_json::Value::String(slug.clone()));
            }
            if is_sidechain {
                obj.insert("isSidechain".to_string(), serde_json::Value::Bool(true));
                if let Some(agent_id) = agent_id {
                    obj.insert(
                        "agentId".to_string(),
                        serde_json::Value::String(agent_id.to_string()),
                    );
                }
            }
        }

        append_entry(project_path, session_id, &entry)?;

        if is_chain_participant(msg) {
            if let Some(uuid) = msg.get("uuid").and_then(|v| v.as_str()) {
                parent_uuid = Some(uuid.to_string());
            }
        }
    }

    // CC :1071-1081: cache this batch's user prompt for
    // `reAppendSessionMetadata`, so the resume picker shows what the user was
    // last doing; overwritten on every batch that has one.
    if !is_sidechain && session_id == crate::bootstrap::state::get_session_id() {
        if let Some(text) = get_first_meaningful_user_message_text_content(messages.iter().copied())
        {
            let flat = text.replace('\n', " ");
            let last_prompt = truncate_prompt_text(flat.js_trim(), 200);
            if let Ok(mut meta) = get_project().current_session_meta.write() {
                meta.last_prompt = Some(last_prompt);
            }
        }
    }

    Ok(())
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

pub fn save_custom_title(
    session_id: &str,
    custom_title: &str,
    full_path: Option<&Path>,
) -> anyhow::Result<()> {
    let entry = serde_json::json!({
        "type": "custom-title",
        "customTitle": custom_title,
        "sessionId": session_id,
    });
    let path = full_path.map(Path::to_path_buf).unwrap_or_else(|| {
        active_session_file_path(
            &crate::bootstrap::state::get_original_cwd().to_string_lossy(),
            session_id,
        )
    });
    append_entry_to_file(&path, &entry)?;
    if session_id == crate::bootstrap::state::get_session_id() {
        cache_session_title(custom_title);
    }
    Ok(())
}

/// Maps to: CC `sessionStorage.ts:2667-2673` `saveAiGeneratedTitle`.
///
/// A distinct `ai-title` entry (vs reusing `custom-title`) is load-bearing:
/// readers prefer the `customTitle` field, so a user rename always wins;
/// resume metadata re-append only carries `custom-title` entries, so a stale
/// AI title never clobbers a mid-session rename; and the current-session
/// title cache stays rename-owned.
pub fn save_ai_generated_title(session_id: &str, ai_title: &str) -> anyhow::Result<()> {
    let entry = serde_json::json!({
        "type": "ai-title",
        "aiTitle": ai_title,
        "sessionId": session_id,
    });
    let path = active_session_file_path(
        &crate::bootstrap::state::get_original_cwd().to_string_lossy(),
        session_id,
    );
    append_entry_to_file(&path, &entry)
}

/// Maps to CC speculation acceptance JSONL bookkeeping.
pub fn record_speculation_accept(time_saved_ms: u64) -> anyhow::Result<()> {
    let session_id = crate::bootstrap::state::get_session_id();
    let path = active_session_file_path(
        &crate::bootstrap::state::get_original_cwd().to_string_lossy(),
        &session_id,
    );
    append_entry_to_file(
        &path,
        &serde_json::json!({
            "type": "speculation-accept",
            "timestamp": chrono::Utc::now().to_rfc3339(),
            "timeSavedMs": time_saved_ms,
        }),
    )
}

pub fn save_tag(project_path: &str, session_id: &str, tag: &str) -> anyhow::Result<()> {
    let entry = serde_json::json!({
        "type": "tag",
        "tag": tag,
        "sessionId": session_id,
    });
    let path = active_session_file_path(project_path, session_id);
    append_entry_to_file(&path, &entry)?;
    if session_id == crate::bootstrap::state::get_session_id() {
        if let Ok(mut meta) = get_project().current_session_meta.write() {
            meta.tag = (!tag.is_empty()).then(|| tag.to_string());
        }
    }
    Ok(())
}

/// Maps to: CC `utils/sessionStorage.ts:2819-2839`
/// `saveAgentName(sessionId, agentName, fullPath?)`. Rename may target an
/// adopted cross-project transcript, so the
/// optional concrete path must take precedence over cwd-derived storage.
pub fn save_agent_name(
    session_id: &str,
    agent_name: &str,
    full_path: Option<&Path>,
) -> anyhow::Result<()> {
    let entry = serde_json::json!({
        "type": "agent-name",
        "agentName": agent_name,
        "sessionId": session_id,
    });
    let path = full_path.map(Path::to_path_buf).unwrap_or_else(|| {
        active_session_file_path(
            &crate::bootstrap::state::get_original_cwd().to_string_lossy(),
            session_id,
        )
    });
    append_entry_to_file(&path, &entry)?;
    if session_id == crate::bootstrap::state::get_session_id() {
        if let Ok(mut meta) = get_project().current_session_meta.write() {
            meta.agent_name = Some(agent_name.to_string());
        }
        crate::utils::concurrent_sessions::update_session_name(Some(agent_name));
    }
    Ok(())
}

/// Maps to: CC `utils/sessionStorage.ts#saveAgentColor:2838-2854`.
pub fn save_agent_color(
    session_id: &str,
    agent_color: &str,
    full_path: Option<&Path>,
) -> anyhow::Result<()> {
    let path = full_path.map(Path::to_path_buf).unwrap_or_else(|| {
        // CC getTranscriptPathForSession:207-225 uses the active session's
        // project directory, not a possibly stale materialization pointer.
        if session_id == crate::bootstrap::state::get_session_id() {
            get_transcript_path(None)
        } else {
            get_session_file_path(
                &crate::bootstrap::state::get_original_cwd().to_string_lossy(),
                session_id,
            )
        }
    });
    append_entry_to_file(
        &path,
        &serde_json::json!({
            "type": "agent-color",
            "agentColor": agent_color,
            "sessionId": session_id,
        }),
    )?;
    if session_id == crate::bootstrap::state::get_session_id() {
        if let Ok(mut meta) = get_project().current_session_meta.write() {
            meta.agent_color = Some(agent_color.to_string());
        }
    }
    // CC :2853 logEvent('tengu_agent_color_set', {}) is covered by the
    // established analytics exclusion; local persistence/cache remain live.
    Ok(())
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

#[derive(Clone, Debug, Default)]
pub struct SessionMetadataCache {
    pub session_id: String,
    pub custom_title: Option<String>,
    pub tag: Option<String>,
    pub agent_name: Option<String>,
    pub agent_color: Option<String>,
    pub agent_setting: Option<String>,
    pub mode: Option<String>,
    pub worktree_session: Option<serde_json::Value>,
    pub last_prompt: Option<String>,
    pub pr_number: Option<u64>,
    pub pr_url: Option<String>,
    pub pr_repository: Option<String>,
}

/// Process-level cache mirroring CC `getProject()` session metadata fields
/// (`currentSessionTitle`, `currentSessionTag`, …, `sessionFile`).
#[derive(Clone, Debug, Default)]
struct CurrentSessionMeta {
    title: Option<String>,
    tag: Option<String>,
    agent_name: Option<String>,
    agent_color: Option<String>,
    last_prompt: Option<String>,
    agent_setting: Option<String>,
    mode: Option<String>,
    worktree: Option<serde_json::Value>,
    pr_number: Option<u64>,
    pr_url: Option<String>,
    pr_repository: Option<String>,
    /// Maps to: CC `project.sessionFile` — null until first materialize / adopt.
    session_file: Option<PathBuf>,
    /// Maps to: CC `Project.pendingEntries` before first user/assistant.
    pending_entries: Vec<serde_json::Value>,
}

/// Maps to: CC `clearSessionMetadata()`.
///
/// Clears cached title/tag/agent/mode/worktree/PR so `/clear`'s new session
/// does not inherit the previous session's identity.
pub fn clear_session_metadata() {
    if let Ok(mut meta) = get_project().current_session_meta.write() {
        *meta = CurrentSessionMeta::default();
    }
}

/// Maps to: CC `resetSessionFilePointer()`.
///
/// After `regenerateSessionId`, the new JSONL is created lazily on the first
/// user/assistant message — clear the in-memory pointer so exit cleanup does
/// not re-append metadata onto the old file.
pub fn reset_session_file_pointer() {
    if let Ok(mut meta) = get_project().current_session_meta.write() {
        meta.session_file = None;
        meta.pending_entries.clear();
    }
}

/// Maps to: CC `restoreSessionMetadata(meta)`.
pub fn restore_session_metadata(cache: &SessionMetadataCache) {
    if let Ok(mut meta) = get_project().current_session_meta.write() {
        // `??=` is load-bearing: a startup `--name` title wins over the title
        // restored from the selected transcript.
        if meta.title.is_none() {
            meta.title = cache.custom_title.clone().filter(|title| !title.is_empty());
        }
        if cache.tag.is_some() {
            meta.tag = cache.tag.clone().filter(|tag| !tag.is_empty());
        }
        if cache.agent_name.is_some() {
            meta.agent_name = cache.agent_name.clone();
        }
        if cache.agent_color.is_some() {
            meta.agent_color = cache.agent_color.clone();
        }
        if cache.agent_setting.is_some() {
            meta.agent_setting = cache.agent_setting.clone();
        }
        if cache.mode.is_some() {
            meta.mode = cache.mode.clone();
        }
        if cache.worktree_session.is_some() {
            meta.worktree = cache.worktree_session.clone();
        }
        if cache.pr_number.is_some() {
            meta.pr_number = cache.pr_number;
        }
        if cache.pr_url.is_some() {
            meta.pr_url = cache.pr_url.clone();
        }
        if cache.pr_repository.is_some() {
            meta.pr_repository = cache.pr_repository.clone();
        }
    }
}

/// Maps to: CC `adoptResumedSessionFile()`.
pub fn adopt_resumed_session_file() -> anyhow::Result<()> {
    let session_id = crate::bootstrap::state::get_session_id();
    let path = crate::bootstrap::state::get_session_project_dir()
        .map(|dir| dir.join(format!("{session_id}.jsonl")))
        .unwrap_or_else(|| {
            get_session_file_path(
                &crate::bootstrap::state::get_original_cwd().to_string_lossy(),
                &session_id,
            )
        });
    if let Ok(mut meta) = get_project().current_session_meta.write() {
        meta.session_file = Some(path);
        meta.pending_entries.clear();
    }
    let mut cache = get_current_session_metadata();
    re_append_session_metadata_inner("", &mut cache, true)
}

/// Maps to: CC `saveMode(mode)` — cache-only until materialize/exit re-append.
pub fn save_mode(mode: &str) {
    if let Ok(mut meta) = get_project().current_session_meta.write() {
        meta.mode = Some(mode.to_string());
    }
}

/// Maps to: CC `saveAgentSetting(agentSetting)` — cache-only; materialized on
/// first user message via `materializeSessionFile`.
pub fn save_agent_setting(agent_setting: impl Into<String>) {
    if let Ok(mut meta) = get_project().current_session_meta.write() {
        meta.agent_setting = Some(agent_setting.into());
    }
}

/// Maps to: CC `saveWorktreeState(session)` — cache-only until materialize/exit.
pub fn save_worktree_state(worktree_session: serde_json::Value) {
    if let Ok(mut meta) = get_project().current_session_meta.write() {
        meta.worktree = Some(worktree_session);
    }
}

/// Maps to: CC `cacheSessionTitle` / project `currentSessionTitle` setter.
pub fn cache_session_title(custom_title: impl Into<String>) {
    if let Ok(mut meta) = get_project().current_session_meta.write() {
        meta.title = Some(custom_title.into());
    }
}

/// Maps to: CC `getCurrentSessionTitle(sessionId)` (`sessionStorage.ts:2739-2747`):
/// the cached title, for the current session only (the only one cached).
pub fn get_current_session_title(session_id: &str) -> Option<String> {
    if session_id != crate::bootstrap::state::get_session_id() {
        return None;
    }
    get_project()
        .current_session_meta
        .read()
        .ok()
        .and_then(|meta| meta.title.clone())
}

/// Snapshot of the process-level session metadata cache (for tests / UI).
pub fn get_current_session_metadata() -> SessionMetadataCache {
    let meta = get_project()
        .current_session_meta
        .read()
        .map(|m| m.clone())
        .unwrap_or_default();
    SessionMetadataCache {
        session_id: crate::bootstrap::state::get_session_id(),
        custom_title: meta.title,
        tag: meta.tag,
        agent_name: meta.agent_name,
        agent_color: meta.agent_color,
        agent_setting: meta.agent_setting,
        mode: meta.mode,
        worktree_session: meta.worktree,
        last_prompt: meta.last_prompt,
        pr_number: meta.pr_number,
        pr_url: meta.pr_url,
        pr_repository: meta.pr_repository,
    }
}

/// Test helper: seed metadata fields without disk writes.
#[cfg(test)]
pub fn set_current_session_metadata_for_test(
    title: Option<&str>,
    tag: Option<&str>,
    agent_name: Option<&str>,
    session_file: Option<PathBuf>,
) {
    if let Ok(mut meta) = get_project().current_session_meta.write() {
        meta.title = title.map(str::to_string);
        meta.tag = tag.map(str::to_string);
        meta.agent_name = agent_name.map(str::to_string);
        meta.session_file = session_file;
    }
}

/// Test helper: whether the session file pointer is set.
#[cfg(test)]
pub fn current_session_file_for_test() -> Option<PathBuf> {
    get_project()
        .current_session_meta
        .read()
        .ok()
        .and_then(|m| m.session_file.clone())
}

/// Maps to CC `utils/sessionStorage.ts#linkSessionToPR`.
pub fn link_session_to_pr(
    session_id: &str,
    pr_number: u64,
    pr_url: &str,
    pr_repository: &str,
    full_path: Option<&Path>,
) -> anyhow::Result<()> {
    if !is_session_write_enabled() {
        anyhow::bail!("session persistence is disabled by COMETIX_WRITE_ENABLED=0");
    }
    let path = full_path.map(Path::to_path_buf).unwrap_or_else(|| {
        get_session_file_path(
            &crate::bootstrap::state::get_original_cwd().to_string_lossy(),
            session_id,
        )
    });
    append_entry_to_file(
        &path,
        &serde_json::json!({
            "type": "pr-link",
            "sessionId": session_id,
            "prNumber": pr_number,
            "prUrl": pr_url,
            "prRepository": pr_repository,
            "timestamp": chrono::Utc::now().to_rfc3339(),
        }),
    )?;
    if session_id == crate::bootstrap::state::get_session_id() {
        if let Ok(mut meta) = get_project().current_session_meta.write() {
            meta.pr_number = Some(pr_number);
            meta.pr_url = Some(pr_url.to_string());
            meta.pr_repository = Some(pr_repository.to_string());
        }
    }
    Ok(())
}

/// Maps to CC `utils/sessionStorage.ts#getTranscriptPath()` with Rust's
/// explicit agent context in place of the source AsyncLocal lookup.
pub fn get_transcript_path(agent_id: Option<&str>) -> PathBuf {
    if let Some(agent_id) = agent_id.filter(|id| !id.is_empty()) {
        return get_agent_transcript_path(agent_id);
    }
    // CC :202-205 honors switchActiveSession's project directory even before
    // the native materialization/adoption cache has a session_file pointer.
    if let Some(project_dir) = crate::bootstrap::state::get_session_project_dir() {
        return project_dir.join(format!(
            "{}.jsonl",
            crate::bootstrap::state::get_session_id()
        ));
    }
    let project_path = crate::bootstrap::state::get_original_cwd()
        .display()
        .to_string();
    get_session_file_path(&project_path, &crate::bootstrap::state::get_session_id())
}

/// Maps to: CC `utils/sessionStorage.ts#getTranscriptPathForSession`.
pub fn get_transcript_path_for_session(session_id: &str) -> PathBuf {
    if session_id == crate::bootstrap::state::get_session_id() {
        return get_transcript_path(None);
    }
    get_session_file_path(
        &crate::bootstrap::state::get_original_cwd().to_string_lossy(),
        session_id,
    )
}

/// Maps to: CC exported `reAppendSessionMetadata()` used by graceful exit.
pub fn re_append_session_metadata() -> anyhow::Result<()> {
    let has_session_file = get_project()
        .current_session_meta
        .read()
        .map(|meta| meta.session_file.is_some())
        .unwrap_or(false);
    if !has_session_file {
        return Ok(());
    }
    let mut cache = get_current_session_metadata();
    let project_path = crate::bootstrap::state::get_original_cwd()
        .display()
        .to_string();
    re_append_session_metadata_inner(&project_path, &mut cache, false)
}

fn re_append_session_metadata_inner(
    project_path: &str,
    cache: &mut SessionMetadataCache,
    skip_title_refresh: bool,
) -> anyhow::Result<()> {
    let path = active_session_file_path(project_path, &cache.session_id);
    let file_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);

    if file_size > 0 {
        refresh_cache_from_tail(&path, file_size, cache, skip_title_refresh);
    }
    if cache.session_id == crate::bootstrap::state::get_session_id() {
        replace_current_session_metadata_from_cache(cache);
    }

    let sid = cache.session_id.clone();
    let mut entries = Vec::new();

    // `if (this.currentSessionLastPrompt)`: an empty prompt is not written.
    if let Some(prompt) = cache
        .last_prompt
        .as_ref()
        .filter(|prompt| !prompt.is_empty())
    {
        entries.push(serde_json::json!({
            "type": "last-prompt",
            "lastPrompt": prompt,
            "sessionId": sid,
        }));
    }
    if let Some(ref title) = cache.custom_title {
        entries.push(serde_json::json!({
            "type": "custom-title",
            "customTitle": title,
            "sessionId": sid,
        }));
    }
    if let Some(ref tag) = cache.tag {
        entries.push(serde_json::json!({
            "type": "tag",
            "tag": tag,
            "sessionId": sid,
        }));
    }
    if let Some(ref name) = cache.agent_name {
        entries.push(serde_json::json!({
            "type": "agent-name",
            "agentName": name,
            "sessionId": sid,
        }));
    }
    if let Some(ref color) = cache.agent_color {
        entries.push(serde_json::json!({
            "type": "agent-color",
            "agentColor": color,
            "sessionId": sid,
        }));
    }
    if let Some(ref setting) = cache.agent_setting {
        entries.push(serde_json::json!({
            "type": "agent-setting",
            "agentSetting": setting,
            "sessionId": sid,
        }));
    }
    if let Some(ref mode) = cache.mode {
        entries.push(serde_json::json!({
            "type": "mode",
            "mode": mode,
            "sessionId": sid,
        }));
    }
    if let Some(ref worktree_session) = cache.worktree_session {
        entries.push(serde_json::json!({
            "type": "worktree-state",
            "worktreeSession": worktree_session,
            "sessionId": sid,
        }));
    }
    if let (Some(number), Some(url), Some(repository)) =
        (cache.pr_number, &cache.pr_url, &cache.pr_repository)
    {
        entries.push(serde_json::json!({
            "type": "pr-link",
            "sessionId": sid,
            "prNumber": number,
            "prUrl": url,
            "prRepository": repository,
            "timestamp": chrono::Utc::now().to_rfc3339(),
        }));
    }

    for entry in entries {
        append_entry_to_file(&path, &entry)?;
    }
    Ok(())
}

fn replace_current_session_metadata_from_cache(cache: &SessionMetadataCache) {
    if let Ok(mut meta) = get_project().current_session_meta.write() {
        meta.title = cache.custom_title.clone();
        meta.tag = cache.tag.clone();
        meta.agent_name = cache.agent_name.clone();
        meta.agent_color = cache.agent_color.clone();
        meta.last_prompt = cache.last_prompt.clone();
        meta.agent_setting = cache.agent_setting.clone();
        meta.mode = cache.mode.clone();
        meta.worktree = cache.worktree_session.clone();
        meta.pr_number = cache.pr_number;
        meta.pr_url = cache.pr_url.clone();
        meta.pr_repository = cache.pr_repository.clone();
    }
}

fn refresh_cache_from_tail(
    path: &Path,
    file_size: u64,
    cache: &mut SessionMetadataCache,
    skip_title_refresh: bool,
) {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return,
    };

    let tail_size = file_size.min(LITE_READ_BUF_SIZE) as usize;
    let tail_offset = file_size - tail_size as u64;

    if file.seek(SeekFrom::Start(tail_offset)).is_err() {
        return;
    }

    let mut buf = vec![0u8; tail_size];
    if file.read_exact(&mut buf).is_err() {
        return;
    }

    let tail_str = String::from_utf8_lossy(&buf);

    if !skip_title_refresh {
        for line in tail_str.lines().rev() {
            // custom-title
            if line.starts_with("{\"type\":\"custom-title\"") {
                if let Ok(entry) = crate::utils::json::parse_json_value(line) {
                    if let Some(title) = entry.get("customTitle").and_then(|v| v.as_str()) {
                        cache.custom_title = if title.is_empty() {
                            None
                        } else {
                            Some(title.to_string())
                        };
                    }
                }
                break;
            }
        }
    }

    for line in tail_str.lines().rev() {
        if line.starts_with("{\"type\":\"tag\"") {
            if let Ok(entry) = crate::utils::json::parse_json_value(line) {
                if let Some(tag) = entry.get("tag").and_then(|v| v.as_str()) {
                    cache.tag = if tag.is_empty() {
                        None
                    } else {
                        Some(tag.to_string())
                    };
                }
            }
            break;
        }
    }
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

/// Maps to: CC `utils/sessionStorage.ts:1839-1956`
/// `applyPreservedSegmentRelinks`. Positions are `message_order` indices, so a
/// compact boundary counts as an entry. With no boundary carrying a (truthy)
/// `preservedSegment` nothing changes: the pre-boundary history stays in the
/// map for readers such as `findUnresolvedToolUse`, and the chain from the
/// new leaf stops at the boundary anyway. Otherwise, when the last such
/// boundary is also the absolute last one and its tail walks back to its head
/// through messages in the map, the head is relinked to the anchor, the
/// anchor's other children to the tail, and the preserved assistants' usage
/// zeroed; a broken walk changes nothing. Then everything physically before
/// the absolute last boundary that is not preserved is deleted (all of it
/// when the segment is stale).
pub fn apply_preserved_segment_relinks(session: &mut LoadedSession) {
    let mut last_seg: Option<serde_json::Value> = None;
    let mut last_seg_boundary_idx = None;
    let mut absolute_last_boundary_idx = None;
    for (index, uuid) in session.message_order.iter().enumerate() {
        let Some(entry) = session.messages.get(uuid) else {
            continue;
        };
        if is_compact_boundary(entry) {
            absolute_last_boundary_idx = Some(index);
            let seg = entry
                .get("compactMetadata")
                .and_then(|metadata| metadata.get("preservedSegment"));
            if js_value_truthy(seg) {
                last_seg = seg.cloned();
                last_seg_boundary_idx = Some(index);
            }
        }
    }
    let (Some(seg), Some(absolute_last_boundary_idx)) = (last_seg, absolute_last_boundary_idx)
    else {
        return;
    };
    // Stale (a boundary without a segment came after): no relink, prune at the
    // absolute last boundary, or the stale chain becomes a phantom leaf.
    let seg_is_live = last_seg_boundary_idx == Some(absolute_last_boundary_idx);
    let head_uuid = seg.get("headUuid");
    let tail_uuid = seg.get("tailUuid");
    let anchor_uuid = seg.get("anchorUuid");
    let in_transcript = |session: &LoadedSession, uuid: Option<&serde_json::Value>| {
        uuid.and_then(|uuid| uuid.as_str())
            .is_some_and(|uuid| session.messages.contains_key(uuid))
    };

    let mut preserved_uuids: HashSet<String> = HashSet::new();
    if seg_is_live {
        // Validate tail→head before mutating, so malformed metadata changes
        // nothing; every step, the head included, must be a message.
        let mut walk_seen: HashSet<String> = HashSet::new();
        let mut cur = tail_uuid
            .and_then(|uuid| uuid.as_str())
            .filter(|uuid| session.messages.contains_key(*uuid))
            .map(str::to_string);
        let mut reached_head = false;
        while let Some(uuid) = cur {
            if !walk_seen.insert(uuid.clone()) {
                break;
            }
            preserved_uuids.insert(uuid.clone());
            if head_uuid.and_then(|head| head.as_str()) == Some(uuid.as_str()) {
                reached_head = true;
                break;
            }
            cur = session
                .messages
                .get(&uuid)
                .and_then(|message| message.get("parentUuid"))
                .and_then(|parent| parent.as_str())
                .filter(|parent| !parent.is_empty() && session.messages.contains_key(*parent))
                .map(str::to_string);
        }
        if !reached_head {
            // CC's known cause: a mid-turn attachment pushed to the messages
            // but never recorded before the process restarted. Resume then
            // loads the full pre-compact history.
            crate::services::analytics::log_event(
                "tengu_relink_walk_broken",
                serde_json::json!({
                    "tailInTranscript": in_transcript(session, tail_uuid),
                    "headInTranscript": in_transcript(session, head_uuid),
                    "anchorInTranscript": in_transcript(session, anchor_uuid),
                    "walkSteps": walk_seen.len(),
                    "transcriptSize": session.messages.len(),
                }),
            );
            return;
        }

        let head_key = head_uuid.and_then(|head| head.as_str());
        if let Some(head) = head_key.and_then(|head| session.messages.get_mut(head)) {
            if let Some(object) = head.as_object_mut() {
                object.insert(
                    "parentUuid".to_string(),
                    anchor_uuid.cloned().unwrap_or(serde_json::Value::Null),
                );
            }
        }
        // Tail-splice: the anchor's other children now follow the tail
        // (`===` on the raw values: a missing parent equals a missing anchor).
        let anchor_children: Vec<String> = session
            .messages
            .iter()
            .filter(|(uuid, message)| {
                message.get("parentUuid") == anchor_uuid && head_key != Some(uuid.as_str())
            })
            .map(|(uuid, _)| uuid.clone())
            .collect();
        for uuid in anchor_children {
            if let Some(object) = session
                .messages
                .get_mut(&uuid)
                .and_then(|message| message.as_object_mut())
            {
                object.insert(
                    "parentUuid".to_string(),
                    tail_uuid.cloned().unwrap_or(serde_json::Value::Null),
                );
            }
        }
        // The on-disk usage reflects the pre-compact context; left in place it
        // makes resume compact again at once. The other usage fields stay.
        // (CC throws on an assistant entry without `message`; it is skipped.)
        for uuid in &preserved_uuids {
            let Some(message) = session.messages.get_mut(uuid) else {
                continue;
            };
            if message.get("type").and_then(|v| v.as_str()) != Some("assistant") {
                continue;
            }
            let Some(inner) = message
                .get_mut("message")
                .and_then(|inner| inner.as_object_mut())
            else {
                continue;
            };
            const STALE_USAGE: [&str; 4] = [
                "input_tokens",
                "output_tokens",
                "cache_creation_input_tokens",
                "cache_read_input_tokens",
            ];
            match inner
                .get_mut("usage")
                .and_then(|usage| usage.as_object_mut())
            {
                Some(usage) => {
                    for key in STALE_USAGE {
                        usage.insert(key.to_string(), serde_json::json!(0));
                    }
                }
                None => {
                    inner.insert(
                        "usage".to_string(),
                        serde_json::Value::Object(
                            STALE_USAGE
                                .iter()
                                .map(|key| (key.to_string(), serde_json::json!(0)))
                                .collect(),
                        ),
                    );
                }
            }
        }
    }

    // Prune everything physically before the absolute last boundary that is
    // not preserved (all of it when the segment is stale).
    let to_delete: Vec<String> = session.message_order[..absolute_last_boundary_idx]
        .iter()
        .filter(|uuid| !preserved_uuids.contains(uuid.as_str()))
        .cloned()
        .collect();
    for uuid in &to_delete {
        session.messages.remove(uuid);
    }
    session
        .message_order
        .retain(|uuid| session.messages.contains_key(uuid));
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

const METADATA_MARKERS: &[&[u8]] = &[
    b"\"type\":\"summary\"",
    b"\"type\":\"custom-title\"",
    b"\"type\":\"tag\"",
    b"\"type\":\"agent-name\"",
    b"\"type\":\"agent-color\"",
    b"\"type\":\"agent-setting\"",
    b"\"type\":\"mode\"",
    b"\"type\":\"worktree-state\"",
    b"\"type\":\"pr-link\"",
];

const MAX_CARRY_SIZE: usize = 64 * 1024;
/// Longest marker is 22 bytes; +1 for the leading `{` = 23 (CC
/// `sessionStorage.ts:3125-3126`).
const METADATA_PREFIX_BOUND: usize = 25;
/// Node `fs.createReadStream`'s default `highWaterMark`: the chunks CC's
/// metadata scan sees, and so where its carries fall.
const READ_STREAM_CHUNK_SIZE: usize = 64 * 1024;

/// Maps to: CC `utils/sessionStorage.ts:3128-3147` `resolveMetadataBuf`.
/// `None` means the carry spans the whole chunk. The carry is joined with
/// the chunk only when it may be a metadata line (shorter than the prefix
/// bound, or a marker right after its `{`); otherwise the rest of its line is
/// skipped.
fn resolve_metadata_buf(carry: Option<Vec<u8>>, chunk: &[u8]) -> Option<Vec<u8>> {
    let Some(mut carry) = carry.filter(|carry| !carry.is_empty()) else {
        return Some(chunk.to_vec());
    };
    let may_be_metadata = carry.len() < METADATA_PREFIX_BOUND
        || (carry[0] == b'{'
            && METADATA_MARKERS
                .iter()
                .any(|marker| carry.get(1..1 + marker.len()) == Some(*marker)));
    if may_be_metadata {
        carry.extend_from_slice(chunk);
        return Some(carry);
    }
    let first_nl = chunk.iter().position(|byte| *byte == LF_BYTE)?;
    Some(chunk[first_nl + 1..].to_vec())
}

/// Maps to: CC `utils/sessionStorage.ts:3157-3224` `scanPreBoundaryMetadata`,
/// a forward scan of `[0, end_offset)` keeping only the lines that hold a
/// metadata marker. A chunk without any marker is skipped without splitting
/// lines; a carry over `MAX_CARRY_SIZE` (mid message content) is dropped.
/// Lines decode lossily, as `Buffer#toString('utf-8')` does.
pub fn scan_pre_boundary_metadata(path: &Path, end_offset: u64) -> std::io::Result<Vec<String>> {
    let mut file = std::fs::File::open(path)?;
    let has_marker = |bytes: &[u8]| {
        METADATA_MARKERS
            .iter()
            .any(|marker| find_bytes(bytes, marker, 0).is_some())
    };
    let mut metadata_lines: Vec<String> = Vec::new();
    let mut carry: Option<Vec<u8>> = None;
    let mut chunk = vec![0u8; READ_STREAM_CHUNK_SIZE];
    let mut offset: u64 = 0;

    while offset < end_offset {
        let to_read = ((end_offset - offset) as usize).min(READ_STREAM_CHUNK_SIZE);
        let mut filled = 0;
        while filled < to_read {
            match file.read(&mut chunk[filled..to_read]) {
                Ok(0) => break,
                Ok(bytes_read) => filled += bytes_read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        if filled == 0 {
            break;
        }
        offset += filled as u64;

        let Some(buf) = resolve_metadata_buf(carry.take(), &chunk[..filled]) else {
            continue;
        };
        let next_carry = if has_marker(&buf) {
            let mut line_start = 0;
            while let Some(newline) = buf[line_start..]
                .iter()
                .position(|byte| *byte == LF_BYTE)
                .map(|position| line_start + position)
            {
                if has_marker(&buf[line_start..newline]) {
                    metadata_lines
                        .push(String::from_utf8_lossy(&buf[line_start..newline]).into_owned());
                }
                line_start = newline + 1;
            }
            buf[line_start..].to_vec()
        } else {
            match buf.iter().rposition(|byte| *byte == LF_BYTE) {
                Some(last_nl) => buf[last_nl + 1..].to_vec(),
                None => buf,
            }
        };
        carry = (next_carry.len() <= MAX_CARRY_SIZE).then_some(next_carry);
    }

    // The final line, without a newline at `end_offset`.
    if let Some(carry) = carry.filter(|carry| !carry.is_empty() && has_marker(carry)) {
        metadata_lines.push(String::from_utf8_lossy(&carry).into_owned());
    }
    Ok(metadata_lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{
        AudienceOverrideGuard, EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK, audience_tests,
    };
    use serde_json::{Value, json};
    use std::fs;
    use uuid::Uuid;

    /// CC writes the message as it is (`sessionStorage.ts:1038-1062`) and
    /// reads it back unchanged: an assistant text block keeps its other
    /// keys through the transcript, read back by the subagent reader too.
    #[test]
    fn a_text_block_s_keys_go_through_the_transcript() {
        let block = json!({"type": "text", "text": "cited", "citations": [{
            "type": "char_location", "cited_text": "c", "document_index": 0,
            "document_title": null, "end_char_index": 1, "file_id": null,
            "start_char_index": 0
        }]});
        let content = crate::types::message::AssistantContent::Text(
            crate::types::message::TextBlockParam::with_block_keys(
                "cited".to_string(),
                block.as_object().unwrap(),
            ),
        );
        let message = crate::types::message::Message::Assistant(
            crate::services::api::claude::assistant_message_for_completed_block(
                content,
                None,
                None,
                Some("msg_cited".to_string()),
                None,
                None,
            ),
        );
        let (entry, _) = typed_message_entry(&message).unwrap();
        assert_eq!(entry["message"]["content"][0], block);
        let read = transcript_assistant_content_blocks(&entry["message"]["content"]);
        assert!(
            matches!(
                &read[..],
                [crate::types::message::AssistantContent::Text(text)] if text.to_block() == block
            ),
            "{read:?}"
        );
    }

    /// A block kept as it came is written as it is, key order included, and
    /// read back unchanged by both readers; so is an advisor result the typed
    /// shape cannot hold, which the subagent reader used to drop, and a web
    /// search result without its id, which it gave an empty one.
    #[test]
    fn a_kept_block_goes_through_the_transcript_as_it_came() {
        use crate::types::message::AssistantContent;
        let kept = r#"{"type":"compaction","z":null,"content":"earlier","a":[1]}"#;
        let odd_advisor =
            json!({"type": "advisor_tool_result", "tool_use_id": "s", "content": {"k": 1}});
        let idless_search = json!({"type": "web_search_tool_result", "content": []});
        let message =
            crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
                uuid: Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![
                    AssistantContent::Raw(serde_json::from_str(kept).unwrap()),
                    AssistantContent::Raw(odd_advisor.clone()),
                    AssistantContent::Raw(idless_search.clone()),
                ],
                model: Some("claude-test".to_string()),
                stop_reason: None,
                usage: None,
            });
        let (entry, _) = typed_message_entry(&message).unwrap();
        assert_eq!(
            serde_json::to_string(&entry["message"]["content"][0]).unwrap(),
            kept
        );
        assert_eq!(entry["message"]["content"][1], odd_advisor);
        assert_eq!(entry["message"]["content"][2], idless_search);

        let expected = vec![
            AssistantContent::Raw(serde_json::from_str(kept).unwrap()),
            AssistantContent::Raw(odd_advisor),
            AssistantContent::Raw(idless_search),
        ];
        assert_eq!(
            transcript_assistant_content_blocks(&entry["message"]["content"]),
            expected
        );
        let restored = crate::utils::conversation::into_typed_messages(vec![entry]);
        assert!(
            matches!(
                restored.as_slice(),
                [crate::types::message::Message::Assistant(assistant)]
                    if assistant.content.iter()
                        .filter(|content| !matches!(content, AssistantContent::MessageIdentity(_)))
                        .cloned()
                        .collect::<Vec<_>>() == expected
            ),
            "{restored:?}"
        );
    }

    /// A thinking block goes through the transcript as it is held
    /// (`sessionStorage.ts:1039-1062`, `:3614-3646`): its `signature` a
    /// string, `null` or left out, and its other keys, in order, read back
    /// by both readers.
    #[test]
    fn a_thinking_block_s_keys_go_through_the_transcript() {
        use crate::types::message::{AssistantContent, ThinkingBlockParam};
        for raw in [
            r#"{"type":"thinking","thinking":"t","signature":null,"k":1}"#,
            r#"{"type":"thinking","thinking":"t","k":1}"#,
        ] {
            let value: serde_json::Value = serde_json::from_str(raw).unwrap();
            let content = AssistantContent::Thinking(ThinkingBlockParam::with_block_keys(
                "t".to_string(),
                value.as_object().unwrap(),
            ));
            let message = crate::types::message::Message::Assistant(
                crate::types::message::AssistantMessage {
                    uuid: Uuid::new_v4().to_string(),
                    timestamp: chrono::Utc::now(),
                    content: vec![content.clone()],
                    model: Some("claude-test".to_string()),
                    stop_reason: None,
                    usage: None,
                },
            );
            let (entry, _) = typed_message_entry(&message).unwrap();
            assert_eq!(
                serde_json::to_string(&entry["message"]["content"][0]).unwrap(),
                raw
            );
            assert_eq!(
                transcript_assistant_content_blocks(&entry["message"]["content"]),
                vec![content.clone()]
            );
            let restored = crate::utils::conversation::into_typed_messages(vec![entry]);
            assert!(
                matches!(
                    restored.as_slice(),
                    [crate::types::message::Message::Assistant(assistant)]
                        if assistant.content.first() == Some(&content)
                ),
                "{restored:?}"
            );
        }
    }

    /// CC writes a user message as it holds it (`sessionStorage.ts:1039-1062`)
    /// and reads it back unchanged: a text block, meta or not, keeps its other
    /// keys in order through the transcript, read back by both readers.
    #[test]
    fn a_user_text_block_s_keys_go_through_the_transcript() {
        use crate::types::message::{TextBlockParam, UserContent};
        let block =
            r#"{"type":"text","text":"hi","cache_control":{"type":"ephemeral"},"citations":null}"#;
        let object: serde_json::Value = serde_json::from_str(block).unwrap();
        let carrier =
            TextBlockParam::with_block_keys("hi".to_string(), object.as_object().unwrap());
        for content in [
            UserContent::Text(carrier.clone()),
            UserContent::MetaText(carrier.clone()),
        ] {
            let is_meta = matches!(content, UserContent::MetaText(_));
            let mut user = crate::utils::messages::create_user_message("x".to_string());
            user.content = vec![content.clone()];
            let message = crate::types::message::Message::User(user);
            let (entry, _) = typed_message_entry(&message).unwrap();
            assert_eq!(
                serde_json::to_string(&entry["message"]["content"][0]).unwrap(),
                block
            );
            assert_eq!(
                transcript_user_content_blocks(&entry["message"]["content"], is_meta),
                vec![content.clone()]
            );
            let restored = crate::utils::conversation::into_typed_messages(vec![entry]);
            assert!(
                matches!(
                    restored.as_slice(),
                    [crate::types::message::Message::User(user)] if user.content == vec![content.clone()]
                ),
                "{restored:?}"
            );
        }
        // One whose `text` is not a string is read back whole, as the main
        // reader reads it.
        for odd in [
            json!({"type": "text", "text": 5, "k": 1}),
            json!({"type": "text"}),
        ] {
            assert_eq!(
                transcript_user_content_blocks(&json!([odd.clone()]), true),
                vec![UserContent::RawBlock {
                    block: odd,
                    is_meta: true
                }]
            );
        }
    }

    #[test]
    fn save_agent_color_matches_official_target_cache_and_error_order() {
        // CC sessionStorage.ts:2838-2854: explicit path wins, current-only
        // cache, and append failures prevent cache changes.
        struct Restore {
            session_id: String,
            project_dir: Option<PathBuf>,
            meta: CurrentSessionMeta,
            root: PathBuf,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                *get_project().current_session_meta.write().unwrap() = self.meta.clone();
                crate::bootstrap::state::switch_session(&self.session_id, self.project_dir.clone());
                let _ = fs::remove_dir_all(&self.root);
            }
        }
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        let restore = Restore {
            session_id: crate::bootstrap::state::get_session_id(),
            project_dir: crate::bootstrap::state::get_session_project_dir(),
            meta: get_project().current_session_meta.read().unwrap().clone(),
            root: std::env::temp_dir().join(format!("cometix-save-color-{}", Uuid::new_v4())),
        };
        clear_session_metadata();
        crate::bootstrap::state::switch_session("color-active", Some(restore.root.clone()));
        let current = restore.root.join("color-active.jsonl");
        let stale = restore.root.join("stale-session-file.jsonl");
        get_project()
            .current_session_meta
            .write()
            .unwrap()
            .session_file = Some(stale.clone());
        assert_eq!(get_transcript_path(None), current);
        save_agent_color("color-active", "blue", None).unwrap();
        assert!(current.exists());
        assert!(!stale.exists());
        assert_eq!(
            get_current_session_metadata().agent_color.as_deref(),
            Some("blue")
        );

        let other = restore.root.join("other-project/explicit.jsonl");
        save_agent_color("color-other", "green", Some(&other)).unwrap();
        save_agent_color("color-other", "default", Some(&other)).unwrap();
        assert_eq!(
            get_current_session_metadata().agent_color.as_deref(),
            Some("blue")
        );
        let rows: Vec<Value> = fs::read_to_string(&other)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            rows,
            vec![
                json!({"type":"agent-color", "agentColor":"green", "sessionId":"color-other"}),
                json!({"type":"agent-color", "agentColor":"default", "sessionId":"color-other"}),
            ]
        );
        save_agent_color("color-active", "default", Some(&current)).unwrap();
        assert_eq!(
            get_current_session_metadata().agent_color.as_deref(),
            Some("default")
        );
        assert!(save_agent_color("color-active", "red", Some(&restore.root)).is_err());
        assert_eq!(
            get_current_session_metadata().agent_color.as_deref(),
            Some("default")
        );
    }

    /// CC keeps `AdvisorToolResultBlock` whole (utils/advisor.ts:16-32): the
    /// `tool_use_id` says which `server_tool_use` this answers, and the content
    /// union's tag picks the renderer (Message.tsx:467). Flattening it to a
    /// text block dropped the id and turned redacted/error results into empty
    /// strings — and wrote a block CC never emits.
    #[test]
    fn advisor_blocks_round_trip_all_three_content_shapes() {
        use crate::types::message::{AdvisorResult, AssistantContent};

        for content in [
            AdvisorResult::Result {
                text: "advice".to_string(),
            },
            AdvisorResult::Redacted {
                encrypted_content: "ciphertext".to_string(),
            },
            AdvisorResult::Error {
                error_code: "advisor_unavailable".to_string(),
            },
        ] {
            let block = AssistantContent::Advisor {
                tool_use_id: crate::types::ids::ToolUseId("toolu_advisor".to_string()),
                content: content.clone(),
            };
            let message = crate::types::message::Message::Assistant(
                crate::types::message::AssistantMessage {
                    uuid: "assistant-advisor".to_string(),
                    timestamp: chrono::Utc::now(),
                    content: vec![block],
                    model: None,
                    stop_reason: None,
                    usage: None,
                },
            );

            let (entry, _) = typed_message_entry(&message).expect("loggable");
            let written = entry
                .get("message")
                .and_then(|message| message.get("content"))
                .and_then(Value::as_array)
                .and_then(|blocks| blocks.first())
                .expect("content block");

            assert_eq!(
                written.get("type").and_then(Value::as_str),
                Some("advisor_tool_result"),
                "the wire tag survives instead of degrading to text"
            );
            assert_eq!(
                written.get("tool_use_id").and_then(Value::as_str),
                Some("toolu_advisor")
            );
            // The content union round-trips through its own tag.
            let parsed: AdvisorResult =
                serde_json::from_value(written.get("content").expect("content").clone())
                    .expect("content union");
            assert_eq!(parsed, content);
        }
    }

    /// CC stamps `teamName`/`agentName` onto every entry it writes
    /// (sessionStorage.ts:1043-1044) and the session-list reader pulls
    /// `teamName` back out of the file head (`session_lite_summary`, CC :4752)
    /// to tell team sessions apart from plain ones. Cometix had the read side
    /// but never wrote the field.
    #[test]
    fn transcript_entry_carries_team_stamp_when_supplied() {
        let stamped = SessionStamp {
            session_id: "session".to_string(),
            cwd: "/tmp/project".to_string(),
            version: "test".to_string(),
            git_branch: None,
            user_type: "external".to_string(),
            entrypoint: Some("test".to_string()),
            slug: None,
            team_name: Some("squad".to_string()),
            agent_name: Some("explorer".to_string()),
        };
        assert_eq!(stamped.team_name.as_deref(), Some("squad"));
        assert_eq!(stamped.agent_name.as_deref(), Some("explorer"));

        // CC passes `teamInfo` only from the logging effect; every other
        // caller omits it, which must stay unstamped.
        let team_info = TeamInfo {
            team_name: Some("squad".to_string()),
            agent_name: Some("explorer".to_string()),
        };
        assert_eq!(
            team_info.team_name.clone(),
            stamped.team_name.clone(),
            "the effect's TeamInfo is what lands on the stamp"
        );
        assert_eq!(
            TeamInfo::default(),
            TeamInfo {
                team_name: None,
                agent_name: None
            }
        );
    }

    audience_tests!(#[test] fn transcript_entry_uuid_is_the_message_uuid_across_kinds);

    /// CC writes each message under its own uuid — `recordTranscript` dedups on
    /// `messageSet.has(m.uuid)` (sessionStorage.ts:1416-1428) and chains
    /// `parentUuid` from it. Minting a fresh uuid per write silently broke
    /// both: the dedup could never hit, so a message reachable from two record
    /// paths landed twice, and re-recording an existing prefix rewrote it under
    /// new ids and re-parented the chain.
    fn transcript_entry_uuid_is_the_message_uuid_across_kinds(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        use crate::types::message::{
            Attachment, AttachmentMessage, Message, SystemBase, SystemMessage, UserContent,
            UserMessage,
        };

        let user = Message::User(UserMessage {
            uuid: "user-uuid".to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![UserContent::Text("hi".to_string().into())],
            is_compact_summary: false,
            plan_content: None,
            image_paste_ids: None,
            is_visible_in_transcript_only: false,
            mcp_meta: None,
            source_tool_assistant_uuid: None,
            permission_mode: None,
            origin: None,
            summarize_metadata: None,
        });
        let system = Message::System(SystemMessage::Informational {
            base: SystemBase::with_uuid("system-uuid"),
            content: "note".to_string(),
            level: crate::types::message::SystemMessageLevel::Info,
            prevent_continuation: None,
            tool_use_id: None,
        });
        let attachment = Message::Attachment(AttachmentMessage {
            uuid: "attachment-uuid".to_string(),
            timestamp: chrono::Utc::now(),
            attachment: Attachment::CompactionReminder,
            wire_payload: None,
        });

        for message in [user, system, attachment] {
            let expected = message.uuid().to_string();
            // CC `isLoggableMessage` withholds attachments from non-ant
            // transcripts (sessionStorage.ts:4357-4366), so on an external
            // build there is no entry to check. Assert that this is the ONLY
            // message kind that may go missing, and only on that build.
            let Some((entry, uuid)) = typed_message_entry(&message) else {
                assert!(
                    matches!(message, Message::Attachment(_))
                        && !crate::utils::build_profile::build_audience().is_internal(),
                    "only attachments, and only on an external build, are unloggable here"
                );
                continue;
            };
            assert_eq!(uuid, expected);
            assert_eq!(
                entry.get("uuid").and_then(Value::as_str),
                Some(expected.as_str()),
                "the written entry carries the same uuid the dedup keys on"
            );
            // Stable across calls, which is what makes a second record a no-op.
            let (_, again) = typed_message_entry(&message).expect("loggable");
            assert_eq!(again, expected);
        }
    }

    fn build_session(entries: Vec<Value>) -> LoadedSession {
        let mut session = LoadedSession::default();
        for entry in entries {
            let Some(uuid) = entry.get("uuid").and_then(|value| value.as_str()) else {
                continue;
            };
            session.message_order.push(uuid.to_string());
            session.messages.insert(uuid.to_string(), entry);
        }
        session.leaf_uuids = compute_leaf_uuids(&session.messages, &session.message_order);
        session
    }

    fn uuids(messages: &[Value]) -> Vec<&str> {
        messages
            .iter()
            .filter_map(|message| message.get("uuid").and_then(|value| value.as_str()))
            .collect()
    }

    #[test]
    fn typed_meta_prompt_preserves_official_is_meta_jsonl_roundtrip() {
        let message = crate::types::message::Message::User(crate::types::message::UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::MetaText(
                "hidden command expansion".to_string().into(),
            )],
            is_compact_summary: false,
            plan_content: None,
            image_paste_ids: None,
            is_visible_in_transcript_only: false,
            mcp_meta: None,
            source_tool_assistant_uuid: None,
            permission_mode: None,
            origin: None,
            summarize_metadata: None,
        });
        let (entry, _) = typed_message_entry(&message).expect("loggable message");
        assert_eq!(entry["isMeta"], true);
        assert_eq!(entry["message"]["content"][0]["type"], "text");
        assert_eq!(
            entry["message"]["content"][0]["text"],
            "hidden command expansion"
        );

        let restored = crate::utils::conversation::into_typed_messages(vec![entry]);
        assert!(matches!(
            restored.as_slice(),
            [crate::types::message::Message::User(user)]
                if matches!(
                    user.content.as_slice(),
                    [crate::types::message::UserContent::MetaText(text)]
                        if text == "hidden command expansion"
                )
        ));
    }

    #[test]
    fn typed_progress_message_is_never_persisted_like_official_is_loggable_message() {
        // CC `isLoggableMessage` (utils/sessionStorage.ts:4351-4352) returns
        // false for progress; every JSONL write path runs it via
        // `cleanMessagesForLogging` (:1414, :1456-1457). Progress is
        // "ephemeral UI state and must not be persisted to the JSONL or
        // participate in the parentUuid chain" (:134-137, CC #14373/#23537).
        let message =
            crate::types::message::Message::Progress(crate::types::message::ProgressMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                tool_use_id: "toolu_progress".to_string(),
                parent_tool_use_id: "toolu_progress".to_string(),
                data: crate::types::message::ToolUseProgressMessage::BashProgress {
                    output: "tick".to_string(),
                    full_output: "tick".to_string(),
                    elapsed_time_seconds: 1,
                    total_lines: 1,
                    total_bytes: None,
                    task_id: None,
                    timeout_ms: None,
                },
            });

        assert!(typed_message_entry(&message).is_none());
        assert!(typed_messages_as_transcript_values(std::slice::from_ref(&message)).is_empty());
    }

    #[test]
    fn typed_tool_result_persists_official_raw_tool_use_result() {
        let raw = serde_json::json!({
            "type": "update",
            "filePath": "src/a.rs",
            "content": "new",
            "originalFile": "old",
            "structuredPatch": [],
            "gitDiff": {"status": "modified"}
        });
        let message = crate::types::message::Message::User(crate::types::message::UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::ToolResult(
                crate::types::message::ToolResult {
                    tool_use_id: crate::types::ids::ToolUseId("toolu_write".to_string()),
                    content: "updated".to_string(),
                    is_error: false,
                    content_blocks: Vec::new(),
                    tool_use_result: Some(raw.clone()),
                },
            )],
            is_compact_summary: false,
            plan_content: None,
            image_paste_ids: None,
            is_visible_in_transcript_only: false,
            mcp_meta: None,
            source_tool_assistant_uuid: None,
            permission_mode: None,
            origin: None,
            summarize_metadata: None,
        });
        let (entry, _) = typed_message_entry(&message).expect("loggable message");
        assert_eq!(entry["toolUseResult"], raw);
        let restored = crate::utils::conversation::into_typed_messages(vec![entry]);
        assert!(matches!(
            restored.as_slice(),
            [crate::types::message::Message::User(user)]
                if matches!(
                    user.content.as_slice(),
                    [crate::types::message::UserContent::ToolResult(result)]
                        if result.tool_use_result.as_ref()
                            .is_some_and(|value| value["originalFile"] == "old")
                )
        ));
    }

    #[test]
    fn malformed_large_read_tool_use_result_round_trips_exactly_without_session_truncation() {
        let raw = serde_json::json!({
            "type": "text",
            "file": {
                "filePath": "src/large.rs",
                "content": "x".repeat(crate::tool::DEFAULT_MAX_RESULT_SIZE_CHARS + 1)
            },
            "malformed": true
        });
        let message = crate::types::message::Message::User(crate::types::message::UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::ToolResult(
                crate::types::message::ToolResult {
                    tool_use_id: crate::types::ids::ToolUseId("toolu_read".to_string()),
                    content: "model content".to_string(),
                    is_error: false,
                    content_blocks: Vec::new(),
                    tool_use_result: Some(raw.clone()),
                },
            )],
            is_compact_summary: false,
            plan_content: None,
            image_paste_ids: None,
            is_visible_in_transcript_only: false,
            mcp_meta: None,
            source_tool_assistant_uuid: None,
            permission_mode: None,
            origin: None,
            summarize_metadata: None,
        });

        let (entry, _) = typed_message_entry(&message).expect("loggable message");
        assert_eq!(entry["toolUseResult"], raw);
        let restored = crate::utils::conversation::into_typed_messages(vec![entry]);
        assert!(matches!(
            restored.as_slice(),
            [crate::types::message::Message::User(user)]
                if matches!(
                    user.content.as_slice(),
                    [crate::types::message::UserContent::ToolResult(result)]
                        if result.tool_use_result.as_ref() == Some(&raw)
                )
        ));
    }

    #[test]
    fn preserved_sidechain_read_media_and_raw_tool_use_result_restore_without_flattening() {
        let raw = serde_json::json!({
            "type": "image",
            "file": {"base64": "aW1n", "type": "image/png", "originalSize": 3}
        });
        let entry = serde_json::json!({
            "type": "user",
            "isMeta": false,
            "toolUseResult": raw,
            "message": {"content": [{
                "type": "tool_result",
                "tool_use_id": "toolu_read",
                "content": [
                    {"type": "text", "text": "cell output"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "aW1n"}},
                    {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "cGRm"}}
                ]
            }]}
        });
        let restored = agent_transcript_entry_to_message(entry).expect("restored user message");
        let crate::types::message::Message::User(user) = restored else {
            panic!("expected user message")
        };
        let [crate::types::message::UserContent::ToolResult(result)] = user.content.as_slice()
        else {
            panic!("expected tool result")
        };
        assert_eq!(result.content_blocks.len(), 3);
        assert!(matches!(
            &result.content_blocks[1],
            crate::types::message::ToolResultContentBlock::Image { source }
                if source.data == "aW1n"
        ));
        assert!(matches!(
            &result.content_blocks[2],
            crate::types::message::ToolResultContentBlock::Document { source }
                if source.data == "cGRm"
        ));
        assert_eq!(result.tool_use_result.as_ref(), Some(&raw));

        let supplemental = agent_transcript_entry_to_message(serde_json::json!({
            "type": "user",
            "isMeta": true,
            "message": {"content": [
                {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": "cGFnZQ=="}},
                {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "cGRm"}}
            ]}
        }))
        .expect("restored supplemental media");
        assert!(matches!(
            supplemental,
            crate::types::message::Message::User(crate::types::message::UserMessage { content, .. })
                if matches!(content.as_slice(), [
                    crate::types::message::UserContent::MetaImage { .. },
                    crate::types::message::UserContent::MetaDocument { .. }
                ])
        ));
    }

    /// The agent-transcript reader takes a hook row like any attachment row
    /// (typed, payload kept verbatim); `hook_result` is no CC entry type
    /// (`isTranscriptMessage`, sessionStorage.ts:139-145).
    #[test]
    fn agent_transcript_hook_rows_load_as_typed_attachments() {
        let payload = serde_json::json!({
            "type": "hook_system_message",
            "content": "agent hook note",
            "hookName": "SubagentStart",
            "toolUseID": "batch",
            "hookEvent": "SubagentStart"
        });
        let restored = agent_transcript_entry_to_message(serde_json::json!({
            "type": "attachment",
            "uuid": "agent-hook",
            "timestamp": "2026-07-12T00:00:00.000Z",
            "attachment": payload
        }));
        assert!(matches!(
            &restored,
            Some(crate::types::message::Message::Attachment(message))
                if message.uuid == "agent-hook"
                    && matches!(
                        &message.attachment,
                        crate::types::message::Attachment::HookSystemMessage { content, .. }
                            if content == "agent hook note"
                    )
                    && message.payload_for_transcript() == payload
        ));
        assert!(
            agent_transcript_entry_to_message(serde_json::json!({
                "type": "hook_result",
                "uuid": "agent-hook-result",
                "timestamp": "2026-07-12T00:00:00.000Z",
                "attachment": payload
            }))
            .is_none()
        );
    }

    /// CC writes the whole message object (`sessionStorage.ts:1048`), so an
    /// API error keeps its envelope fields (`types/message.ts:41-44`) across
    /// a resume.
    #[test]
    fn api_error_envelope_fields_survive_the_transcript_like_official() {
        let message = crate::types::message::Message::Assistant(
            crate::utils::messages::create_assistant_api_error_message(
                "Prompt is too long".to_string(),
                None,
                Some(serde_json::json!("invalid_request")),
                Some("prompt is too long: 2 tokens > 1 maximum".to_string()),
            ),
        );

        let (entry, _) = typed_message_entry(&message).expect("loggable message");
        assert_eq!(entry["isApiErrorMessage"], true);
        assert_eq!(entry["error"], "invalid_request");
        assert_eq!(
            entry["errorDetails"],
            "prompt is too long: 2 tokens > 1 maximum"
        );
        assert!(entry.get("apiError").is_none());

        let restored = crate::utils::conversation::into_typed_messages(vec![entry]);
        let [crate::types::message::Message::Assistant(restored)] = restored.as_slice() else {
            panic!("expected one assistant");
        };
        let identity = restored.identity().expect("restored envelope");
        assert!(identity.is_api_error_message);
        assert_eq!(identity.error, Some(serde_json::json!("invalid_request")));
        assert_eq!(
            identity.error_details.as_deref(),
            Some("prompt is too long: 2 tokens > 1 maximum")
        );

        let ordinary =
            crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
                uuid: "assistant-ordinary".to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::AssistantContent::Text(
                    "hi".to_string().into(),
                )],
                model: Some("claude-test".to_string()),
                stop_reason: None,
                usage: None,
            });
        let (entry, _) = typed_message_entry(&ordinary).expect("loggable message");
        for key in ["isApiErrorMessage", "apiError", "error", "errorDetails"] {
            assert!(entry.get(key).is_none(), "{key}");
        }
    }

    #[test]
    fn typed_assistant_identity_roundtrips_without_becoming_model_content() {
        let message =
            crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
                uuid: "assistant-stable".to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![
                    crate::types::message::AssistantContent::Text("answer".to_string().into()),
                    crate::types::message::AssistantContent::MessageIdentity(
                        crate::types::message::AssistantMessageIdentity {
                            request_id: Some("req_stable".to_string()),
                            api_message_id: Some("msg_stable".to_string()),
                            ..Default::default()
                        },
                    ),
                ],
                model: Some("claude-test".to_string()),
                stop_reason: Some(crate::types::message::StopReason::EndTurn),
                usage: None,
            });

        let (entry, uuid) = typed_message_entry(&message).expect("loggable message");
        assert_eq!(uuid, "assistant-stable");
        assert_eq!(entry["uuid"], "assistant-stable");
        assert_eq!(entry["requestId"], "req_stable");
        assert_eq!(entry["message"]["id"], "msg_stable");
        assert_eq!(entry["message"]["content"].as_array().unwrap().len(), 1);

        let restored = crate::utils::conversation::into_typed_messages(vec![entry]);
        let [crate::types::message::Message::Assistant(restored)] = restored.as_slice() else {
            panic!("expected one assistant");
        };
        assert_eq!(restored.uuid, "assistant-stable");
        assert_eq!(restored.request_id(), Some("req_stable"));
        assert_eq!(restored.api_message_id(), Some("msg_stable"));
        assert_eq!(
            restored
                .content
                .iter()
                .filter(|content| !matches!(
                    content,
                    crate::types::message::AssistantContent::MessageIdentity(_)
                ))
                .count(),
            1
        );
    }

    #[test]
    fn per_content_stop_assistant_envelopes_remain_distinct_jsonl_entries() {
        let make = |uuid: &str, content: crate::types::message::AssistantContent| {
            crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
                uuid: uuid.to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![
                    content,
                    crate::types::message::AssistantContent::MessageIdentity(
                        crate::types::message::AssistantMessageIdentity {
                            request_id: Some("req-shared".to_string()),
                            api_message_id: Some("msg-shared".to_string()),
                            ..Default::default()
                        },
                    ),
                ],
                model: Some("claude-test".to_string()),
                stop_reason: None,
                usage: None,
            })
        };
        let messages = vec![
            make(
                "assistant-thinking",
                crate::types::message::AssistantContent::Thinking(
                    crate::types::message::ThinkingBlockParam::new("reasoning", "sig"),
                ),
            ),
            make(
                "assistant-text",
                crate::types::message::AssistantContent::Text("answer".to_string().into()),
            ),
        ];
        let entries = messages
            .iter()
            .filter_map(typed_message_entry)
            .map(|(entry, _)| entry)
            .collect::<Vec<_>>();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["uuid"], "assistant-thinking");
        assert_eq!(entries[1]["uuid"], "assistant-text");
        assert_eq!(entries[0]["requestId"], "req-shared");
        assert_eq!(entries[1]["message"]["id"], "msg-shared");
        assert_eq!(
            entries[0]["message"]["content"].as_array().unwrap().len(),
            1
        );
        assert_eq!(
            entries[1]["message"]["content"].as_array().unwrap().len(),
            1
        );

        let restored = crate::utils::conversation::into_typed_messages(entries);
        assert_eq!(restored.len(), 2);
        assert!(matches!(
            restored.as_slice(),
            [
                crate::types::message::Message::Assistant(first),
                crate::types::message::Message::Assistant(second)
            ] if first.uuid == "assistant-thinking"
                && second.uuid == "assistant-text"
        ));
    }

    /// A thinking block with a signature and no text (CC yields it,
    /// `claude.ts:2171-2211`) is written as it is and read back the same by
    /// both transcript readers: an empty `thinking` does not fall through
    /// to `text`.
    #[test]
    fn a_signature_only_thinking_block_round_trips_through_the_transcript() {
        let thinking = crate::types::message::AssistantContent::Thinking(
            crate::types::message::ThinkingBlockParam::new("", "sig_only"),
        );
        let message =
            crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
                uuid: "assistant-signature-only".to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![
                    thinking.clone(),
                    crate::types::message::AssistantContent::MessageIdentity(
                        crate::types::message::AssistantMessageIdentity::new(
                            None,
                            Some("msg-signature-only".to_string()),
                        ),
                    ),
                ],
                model: Some("claude-test".to_string()),
                stop_reason: None,
                usage: None,
            });
        let (entry, _) = typed_message_entry(&message).unwrap();
        assert_eq!(
            entry["message"]["content"],
            serde_json::json!([{"type": "thinking", "thinking": "", "signature": "sig_only"}])
        );

        assert_eq!(
            transcript_assistant_content_blocks(&entry["message"]["content"]),
            vec![thinking.clone()]
        );
        let restored = crate::utils::conversation::into_typed_messages(vec![entry]);
        assert!(matches!(
            restored.as_slice(),
            [crate::types::message::Message::Assistant(assistant)]
                if assistant.content.first() == Some(&thinking)
        ));
    }

    fn temp_jsonl_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!("cometix-{label}-{}.jsonl", Uuid::new_v4()))
    }

    fn write_lines(path: &Path, lines: Vec<String>) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut content = lines.join("\n");
        content.push('\n');
        fs::write(path, content).unwrap();
    }

    fn value_line(value: Value) -> String {
        serde_json::to_string(&value).unwrap()
    }

    fn quoted(value: &str) -> String {
        serde_json::to_string(value).unwrap()
    }

    fn parent_json(parent_uuid: Option<&str>) -> String {
        parent_uuid
            .map(quoted)
            .unwrap_or_else(|| "null".to_string())
    }

    #[test]
    fn sanitize_path_matches_portable_utf16_and_djb2_behavior() {
        assert_eq!(sanitize_path("/tmp/a_b.c"), "-tmp-a-b-c");
        assert_eq!(sanitize_path("😀"), "--");
        assert_eq!(
            sanitize_path(&"a".repeat(201)),
            format!("{}-rkvsv5", "a".repeat(MAX_SANITIZED_LENGTH))
        );
    }

    #[test]
    fn canonicalize_path_normalizes_nfc_when_realpath_fails() {
        let decomposed = format!("cometix-cafe\u{301}-missing-{}", Uuid::new_v4());
        let canonical = canonicalize_path(&decomposed);
        assert!(canonical.contains("café-missing-"));
        assert!(!canonical.contains("e\u{301}"));
    }

    #[test]
    fn find_project_dir_uses_prefix_fallback_only_for_long_paths() {
        let root = std::env::temp_dir().join(format!("cometix-find-project-{}", Uuid::new_v4()));
        let projects = root.join("projects");
        let _guard = set_test_projects_dir_override(projects.clone());
        fs::create_dir_all(&projects).unwrap();

        let short_path = "/tmp/short-project";
        fs::create_dir_all(projects.join(format!("{}-other", sanitize_path(short_path)))).unwrap();
        assert_eq!(find_project_dir(short_path), None);

        let long_path = format!("/tmp/{}", "x".repeat(220));
        let sanitized = sanitize_path(&long_path);
        let fallback = projects.join(format!(
            "{}-other-runtime-hash",
            &sanitized[..MAX_SANITIZED_LENGTH]
        ));
        fs::create_dir_all(&fallback).unwrap();
        assert_eq!(find_project_dir(&long_path), Some(fallback));
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_session_file_path_falls_back_to_sibling_worktree() {
        use std::os::unix::fs::PermissionsExt;

        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let root =
            std::env::temp_dir().join(format!("cometix-worktree-resolve-{}", Uuid::new_v4()));
        let current = root.join("current");
        let sibling = root.join("sibling");
        let bin = root.join("bin");
        fs::create_dir_all(&current).unwrap();
        fs::create_dir_all(&sibling).unwrap();
        fs::create_dir_all(&bin).unwrap();
        let current = canonicalize_path(&current.to_string_lossy());
        let sibling = canonicalize_path(&sibling.to_string_lossy());

        let projects = root.join("projects");
        let _projects_guard = set_test_projects_dir_override(projects);
        let session_id = "worktree-session";
        let sibling_project_dir = get_project_dir(&sibling);
        fs::create_dir_all(&sibling_project_dir).unwrap();
        fs::write(
            sibling_project_dir.join(format!("{session_id}.jsonl")),
            "{}\n",
        )
        .unwrap();

        let git = bin.join("git");
        fs::write(
            &git,
            format!("#!/bin/sh\nprintf '%s\\n' 'worktree {current}' '' 'worktree {sibling}' ''\n"),
        )
        .unwrap();
        let mut permissions = fs::metadata(&git).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&git, permissions).unwrap();
        let old_path = crate::utils::process_env::var("PATH").unwrap_or_default();
        let _path_guard =
            EnvVarGuard::set("PATH", format!("{}:{}", bin.to_string_lossy(), old_path));

        let resolved = resolve_session_file_path(session_id, Some(&current)).unwrap();
        assert_eq!(resolved.project_path.as_deref(), Some(sibling.as_str()));
        assert_eq!(resolved.file_size, 3);
        assert_eq!(
            resolved.file_path,
            sibling_project_dir.join(format!("{session_id}.jsonl"))
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn should_skip_persistence_honors_bootstrap_and_prompt_history_gates() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        crate::bootstrap::state::set_session_persistence_disabled(false);
        assert!(is_session_write_enabled());

        crate::utils::process_env::set("CLAUDE_CODE_SKIP_PROMPT_HISTORY", "1");
        assert!(!is_session_write_enabled());
        crate::utils::process_env::remove("CLAUDE_CODE_SKIP_PROMPT_HISTORY");

        crate::bootstrap::state::set_session_persistence_disabled(true);
        assert!(!is_session_write_enabled());
        crate::bootstrap::state::set_session_persistence_disabled(false);
    }

    #[test]
    fn record_content_replacement_is_safe_noop_while_session_writes_disabled() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_disabled = EnvVarGuard::unset("COMETIX_WRITE_ENABLED");
        assert!(!is_session_write_enabled());
        let records = vec![
            crate::utils::tool_result_storage::ContentReplacementRecord::tool_result(
                "toolu_replace".to_string(),
                "[Old tool result content cleared]".to_string(),
            ),
        ];

        record_content_replacement(&records, None).expect("disabled write seam should no-op");
        record_content_replacement(&records, Some("agent-1"))
            .expect("disabled agent write seam should no-op");
    }

    #[test]
    fn project_flush_drains_per_file_queue_in_enqueue_order() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root = std::env::temp_dir().join(format!("cometix-write-queue-{}", Uuid::new_v4()));
        let path = root.join("queued-session.jsonl");
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        crate::bootstrap::state::switch_session("queued-session", Some(root.clone()));
        clear_session_metadata();
        set_current_session_metadata_for_test(None, None, None, Some(path.clone()));

        for sequence in 1..=3 {
            append_entry(
                "/unused",
                "queued-session",
                &json!({"type":"summary","sequence":sequence}),
            )
            .unwrap();
        }
        futures::executor::block_on(flush_session_storage()).unwrap();

        let sequences = fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| {
                serde_json::from_str::<Value>(line).unwrap()["sequence"]
                    .as_u64()
                    .unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(sequences, vec![1, 2, 3]);

        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn append_entry_to_file_is_serialized_after_queued_entries() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_env = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root =
            std::env::temp_dir().join(format!("cometix-sync-append-{}", uuid::Uuid::new_v4()));
        let path = root.join("ordered.jsonl");

        let _ = get_project()
            .enqueue_write(path.clone(), &json!({"type":"summary","summary":"queued"}))
            .unwrap();
        append_entry_to_file(&path, &json!({"type":"custom-title","customTitle":"sync"})).unwrap();

        let types = fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| {
                serde_json::from_str::<Value>(line).unwrap()["type"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect::<Vec<_>>();
        assert_eq!(types, vec!["summary", "custom-title"]);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn remove_transcript_message_tracks_discarded_future_and_removes_queued_entry() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root = std::env::temp_dir().join(format!("cometix-tombstone-{}", Uuid::new_v4()));
        let path = root.join("session.jsonl");
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        crate::bootstrap::state::switch_session("tombstone-session", Some(root.clone()));
        clear_session_metadata();
        set_current_session_metadata_for_test(None, None, None, Some(path.clone()));

        append_entry(
            "/unused",
            "tombstone-session",
            &json!({"type":"assistant","uuid":"drop","parentUuid":null}),
        )
        .unwrap();
        let removal = remove_transcript_message("drop");
        drop(removal); // Mirrors CC's `void removeTranscriptMessage(...)`.
        futures::executor::block_on(flush_session_storage()).unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "");
        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn remove_message_by_uuid_fast_path_reappends_trailing_lines() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root = std::env::temp_dir().join(format!("cometix-tombstone-tail-{}", Uuid::new_v4()));
        let path = root.join("session.jsonl");
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        crate::bootstrap::state::switch_session("tombstone-tail-session", Some(root.clone()));
        clear_session_metadata();
        set_current_session_metadata_for_test(None, None, None, Some(path.clone()));
        write_lines(
            &path,
            vec![
                value_line(json!({"type":"assistant","uuid":"parent","parentUuid":null})),
                value_line(json!({"type":"assistant","uuid":"drop","parentUuid":"parent"})),
                value_line(json!({"type":"assistant","uuid":"keep","parentUuid":"parent"})),
            ],
        );

        futures::executor::block_on(remove_transcript_message("drop")).unwrap();

        let ids = fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| {
                serde_json::from_str::<Value>(line).unwrap()["uuid"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect::<Vec<_>>();
        assert_eq!(ids, vec!["parent", "keep"]);
        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn remove_message_by_uuid_slow_path_preserves_other_and_malformed_lines() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root = std::env::temp_dir().join(format!("cometix-tombstone-slow-{}", Uuid::new_v4()));
        let path = root.join("session.jsonl");
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        crate::bootstrap::state::switch_session("tombstone-slow-session", Some(root.clone()));
        clear_session_metadata();
        set_current_session_metadata_for_test(None, None, None, Some(path.clone()));

        write_lines(
            &path,
            vec![
                value_line(json!({"type":"assistant","uuid":"drop","parentUuid":null})),
                value_line(
                    json!({"type":"attachment","uuid":"filler","content":"x".repeat(LITE_READ_BUF_SIZE as usize)}),
                ),
                "{malformed".to_string(),
                value_line(json!({"type":"assistant","uuid":"keep","parentUuid":null})),
            ],
        );
        futures::executor::block_on(remove_transcript_message("drop")).unwrap();

        let persisted = fs::read_to_string(&path).unwrap();
        assert!(!persisted.contains("\"uuid\":\"drop\""));
        assert!(persisted.contains("\"uuid\":\"filler\""));
        assert!(persisted.contains("{malformed"));
        assert!(persisted.contains("\"uuid\":\"keep\""));

        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(root);
    }

    /// The join `REPL.tsx:3521-3525` performs: a message the REPL holds in
    /// memory is looked up on disk by its own uuid. `repl.rs:3883` reads that
    /// uuid off the enum (`Message::uuid()`) and `:3898` hands it to
    /// [`remove_transcript_message`].
    ///
    /// CC can only spell this one way — a message has one uuid, spread into the
    /// row by `insertMessageChain` (`utils/sessionStorage.ts:1048`) and used as
    /// the chain cursor at `:1067`. Cometix briefly had two: the writer stamped
    /// assistant rows with `AssistantMessageIdentity.uuid` while every reader
    /// held the envelope, so this join silently matched nothing and tombstoned
    /// assistants stayed on disk to be replayed on resume (task #120).
    ///
    /// Every other tombstone test above writes its own JSONL lines with literal
    /// uuids, which is why none of them could see that: they never exercise the
    /// write-side derivation. This one goes through the typed writer, so
    /// reintroducing a second uuid on the identity block fails it.
    #[test]
    fn transcript_row_is_removable_by_its_in_memory_uuid_matches_official() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root = std::env::temp_dir().join(format!("cometix-tombstone-join-{}", Uuid::new_v4()));
        let path = root.join("session.jsonl");
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        crate::bootstrap::state::switch_session("tombstone-join-session", Some(root.clone()));
        clear_session_metadata();
        set_current_session_metadata_for_test(None, None, None, Some(path.clone()));

        // Carries a MessageIdentity block, so the identity path is exercised
        // rather than sidestepped.
        let message =
            crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
                uuid: "tombstone-join-assistant".to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![
                    crate::types::message::AssistantContent::Text("answer".to_string().into()),
                    crate::types::message::AssistantContent::MessageIdentity(
                        crate::types::message::AssistantMessageIdentity {
                            request_id: Some("req_join".to_string()),
                            api_message_id: Some("msg_join".to_string()),
                            ..Default::default()
                        },
                    ),
                ],
                model: Some("claude-test".to_string()),
                stop_reason: Some(crate::types::message::StopReason::EndTurn),
                usage: None,
            });

        record_typed_messages_with_team(std::slice::from_ref(&message), None, None).unwrap();
        futures::executor::block_on(flush_session_storage()).unwrap();
        let persisted = fs::read_to_string(&path).unwrap();
        assert!(
            persisted.contains("\"type\":\"assistant\""),
            "the assistant row must reach disk first, got:\n{persisted}"
        );

        // Exactly how the REPL tombstone callback obtains the uuid.
        let tombstone_uuid = message.uuid().to_string();
        futures::executor::block_on(remove_transcript_message(&tombstone_uuid)).unwrap();

        let persisted = fs::read_to_string(&path).unwrap();
        assert!(
            !persisted.contains("\"type\":\"assistant\""),
            "the row written for this message must be findable by the uuid the \
             message itself exposes; a second, independently minted uuid on the \
             identity block breaks the join. remaining:\n{persisted}"
        );

        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn remove_message_by_uuid_skips_slow_rewrite_above_official_limit() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root = std::env::temp_dir().join(format!("cometix-tombstone-limit-{}", Uuid::new_v4()));
        let path = root.join("session.jsonl");
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        crate::bootstrap::state::switch_session("tombstone-limit-session", Some(root.clone()));
        clear_session_metadata();
        set_current_session_metadata_for_test(None, None, None, Some(path.clone()));
        write_lines(
            &path,
            vec![value_line(
                json!({"type":"assistant","uuid":"keep","parentUuid":null}),
            )],
        );
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(MAX_TOMBSTONE_REWRITE_BYTES + 1).unwrap();

        futures::executor::block_on(remove_transcript_message("keep")).unwrap();

        let mut prefix = vec![0u8; 96];
        let mut file = fs::File::open(&path).unwrap();
        let bytes_read = file.read(&mut prefix).unwrap();
        assert!(String::from_utf8_lossy(&prefix[..bytes_read]).contains("\"uuid\":\"keep\""));
        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn project_enqueue_write_resolves_after_drain() {
        let root =
            std::env::temp_dir().join(format!("cometix-enqueue-resolve-{}", uuid::Uuid::new_v4()));
        let path = root.join("resolved.jsonl");
        let written = get_project()
            .enqueue_write(
                path.clone(),
                &json!({"type":"summary","summary":"resolved"}),
            )
            .unwrap();
        futures::executor::block_on(written.recv()).unwrap();

        assert!(fs::read_to_string(&path).unwrap().contains("resolved"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn project_schedule_drain_writes_after_official_batch_interval() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root = std::env::temp_dir().join(format!("cometix-schedule-drain-{}", Uuid::new_v4()));
        let path = root.join("scheduled-session.jsonl");
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        crate::bootstrap::state::switch_session("scheduled-session", Some(root.clone()));
        clear_session_metadata();
        set_current_session_metadata_for_test(None, None, None, Some(path.clone()));

        append_entry(
            "/unused",
            "scheduled-session",
            &json!({"type":"summary","summary":"scheduled"}),
        )
        .unwrap();
        // The scheduled drain is detached and leaves only the file to wait on,
        // so it is polled for; one that never runs leaves the test to the
        // harness timeout.
        eprintln!("session storage: waiting for the scheduled drain's write");
        while !fs::read_to_string(&path).is_ok_and(|content| content.contains("scheduled")) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        futures::executor::block_on(flush_session_storage()).unwrap();

        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn project_pending_entries_wait_for_first_user_message_materialization() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root = std::env::temp_dir().join(format!("cometix-pending-entry-{}", Uuid::new_v4()));
        let session_id = "pending-entry-session";
        let path = root.join(format!("{session_id}.jsonl"));
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        crate::bootstrap::state::switch_session(session_id, Some(root.clone()));
        clear_session_metadata();
        reset_session_file_pointer();

        record_content_replacement(
            &[
                crate::utils::tool_result_storage::ContentReplacementRecord::tool_result(
                    "toolu_pending".to_string(),
                    "replacement".to_string(),
                ),
            ],
            None,
        )
        .unwrap();
        assert!(
            !path.exists(),
            "pending metadata must not create a metadata-only session"
        );

        record_typed_messages_with_team(
            &[crate::types::message::Message::User(
                crate::types::message::UserMessage {
                    uuid: uuid::Uuid::new_v4().to_string(),
                    timestamp: chrono::Utc::now(),
                    content: vec![crate::types::message::UserContent::Text(
                        "materialize".to_string().into(),
                    )],
                    is_compact_summary: false,
                    plan_content: None,
                    image_paste_ids: None,
                    is_visible_in_transcript_only: false,
                    mcp_meta: None,
                    source_tool_assistant_uuid: None,
                    permission_mode: None,
                    origin: None,
                    summarize_metadata: None,
                },
            )],
            None,
            None,
        )
        .unwrap();
        futures::executor::block_on(flush_session_storage()).unwrap();

        let types = fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| {
                serde_json::from_str::<Value>(line).unwrap()["type"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect::<Vec<_>>();
        assert_eq!(types, vec!["content-replacement", "user"]);

        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(root);
    }

    /// CC `saveAiGeneratedTitle` (sessionStorage.ts:2640-2673): the ai-title
    /// entry surfaces through the reader's `customTitle ?? aiTitle`
    /// preference, and a later user rename always wins.
    #[test]
    fn ai_generated_title_surfaces_until_a_user_rename_wins() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root = std::env::temp_dir().join(format!("cometix-ai-title-{}", Uuid::new_v4()));
        let _guard = set_test_projects_dir_override(root.join("projects"));
        let project_path = "/tmp/ai-title-project";
        let _project = PinnedProjectDir::at(project_path);
        // Listed sessions are `<uuid>.jsonl` (`sessionStorage.ts:4547`).
        let session_id = "00000000-0000-4000-8000-0000000a1001";
        let session_dir = get_project_dir(project_path);
        fs::create_dir_all(&session_dir).unwrap();
        write_lines(
            &session_dir.join(format!("{session_id}.jsonl")),
            vec![value_line(json!({
                "type":"user",
                "uuid":"ai-title-message",
                "parentUuid":null,
                "timestamp":"2026-01-01T00:00:00Z",
                "sessionId":session_id,
                "cwd":project_path,
                "message":{"role":"user","content":"prompt"}
            }))],
        );

        save_ai_generated_title(session_id, "Fix login button on mobile").unwrap();
        let sessions = list_sessions(project_path);
        assert_eq!(
            sessions[0].custom_title.as_deref(),
            Some("Fix login button on mobile")
        );

        save_custom_title(session_id, "my rename", None).unwrap();
        let sessions = list_sessions(project_path);
        assert_eq!(
            sessions[0].custom_title.as_deref(),
            Some("my rename"),
            "a user rename must win over the AI title"
        );

        let _ = fs::remove_dir_all(root);
    }

    /// CC `enrichLog` (sessionStorage.ts:5061-5069) drops team sessions from
    /// the /resume picker: `if (enriched.teamName) return null`.
    #[test]
    fn enrichment_filters_team_sessions_like_official() {
        let root = std::env::temp_dir().join(format!("cometix-team-filter-{}", Uuid::new_v4()));
        let _guard = set_test_projects_dir_override(root.join("projects"));
        let project_path = "/tmp/team-filter-project";
        let session_dir = get_project_dir(project_path);
        fs::create_dir_all(&session_dir).unwrap();
        // Listed sessions are `<uuid>.jsonl` (`sessionStorage.ts:4547`).
        const PLAIN: &str = "00000000-0000-4000-8000-00000000a1a1";
        const TEAM: &str = "00000000-0000-4000-8000-00000000a1a2";
        for (session_id, team_name) in [(PLAIN, None), (TEAM, Some("crew"))] {
            let mut record = json!({
                "type":"user",
                "uuid":format!("{session_id}-message"),
                "parentUuid":null,
                "timestamp":"2026-01-01T00:00:00Z",
                "sessionId":session_id,
                "cwd":project_path,
                "message":{"role":"user","content":format!("{session_id} prompt")}
            });
            if let Some(team_name) = team_name {
                record["teamName"] = json!(team_name);
            }
            write_lines(
                &session_dir.join(format!("{session_id}.jsonl")),
                vec![value_line(record)],
            );
        }

        let sessions = list_sessions(project_path);
        assert_eq!(
            sessions
                .iter()
                .map(|session| session.session_id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            vec![PLAIN],
            "team sessions must not enter the resume list"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn progressive_loading_enriches_fifty_then_continues_without_duplicates() {
        let root =
            std::env::temp_dir().join(format!("cometix-progressive-sessions-{}", Uuid::new_v4()));
        let _guard = set_test_projects_dir_override(root.join("projects"));
        let project_path = "/tmp/progressive-project";
        // CC anchors the single-worktree list on getOriginalCwd(), not on
        // worktreePaths[0]: a cwd nested inside a repo (worktree root differs)
        // must still list ITS project directory. Pin cwd to the project and
        // hand the loader only the unrelated root.
        let _project = PinnedProjectDir::at(project_path);
        let session_dir = get_project_dir(project_path);
        fs::create_dir_all(&session_dir).unwrap();
        for index in 0..65 {
            // Listed sessions are `<uuid>.jsonl` (`sessionStorage.ts:4547`).
            let session_id = format!("00000000-0000-4000-8000-{index:012}");
            write_lines(
                &session_dir.join(format!("{session_id}.jsonl")),
                vec![value_line(json!({
                    "type":"user",
                    "uuid":format!("message-{index:03}"),
                    "parentUuid":null,
                    "timestamp":"2026-01-01T00:00:00Z",
                    "sessionId":session_id,
                    "cwd":project_path,
                    "message":{"role":"user","content":format!("prompt {index}")}
                }))],
            );
        }

        let initial =
            load_same_repo_message_logs_progressive(&["/tmp/progressive-root".to_string()]);
        assert_eq!(initial.logs.len(), 50);
        assert_eq!(initial.all_stat_logs.len(), 65);
        assert_eq!(initial.next_index, 50);

        let more = enrich_logs(&initial.all_stat_logs, initial.next_index, 50);
        assert_eq!(more.logs.len(), 15);
        assert_eq!(more.next_index, 65);
        let initial_ids = initial
            .logs
            .iter()
            .map(|log| log.session_id.as_deref().unwrap())
            .collect::<HashSet<_>>();
        assert!(
            more.logs
                .iter()
                .all(|log| !initial_ids.contains(log.session_id.as_deref().unwrap()))
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rename_metadata_appends_to_the_selected_cross_project_file() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root = std::env::temp_dir().join(format!("cometix-rename-{}", Uuid::new_v4()));
        let path = root.join("other-project/session-rename.jsonl");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_lines(
            &path,
            vec![value_line(json!({
                "type":"user","uuid":"rename-root","parentUuid":null,
                "message":{"role":"user","content":"before rename"}
            }))],
        );

        save_custom_title("session-rename", "Persistent title", Some(&path)).unwrap();
        save_agent_name("session-rename", "Persistent title", Some(&path)).unwrap();
        let entries = fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        let renamed = &entries[entries.len() - 2];
        assert_eq!(renamed["type"], "custom-title");
        assert_eq!(renamed["customTitle"], "Persistent title");
        assert_eq!(renamed["sessionId"], "session-rename");
        let agent_name = entries.last().unwrap();
        assert_eq!(agent_name["type"], "agent-name");
        assert_eq!(agent_name["agentName"], "Persistent title");
        assert_eq!(agent_name["sessionId"], "session-rename");
        let _ = fs::remove_dir_all(root);
    }

    /// An SDK history message may carry `"uuid": ""`; CC writes it under
    /// `""` once (`messageSet.has(m.uuid)`, `sessionStorage.ts:1416-1428`),
    /// then treats it as recorded, so handing the whole history over again
    /// neither rewrites it nor forks the next message off its predecessor.
    #[test]
    fn an_empty_uuid_is_recorded_once_like_official() {
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        crate::bootstrap::state::set_session_persistence_disabled(false);
        let root = std::env::temp_dir().join(format!("cometix-empty-uuid-{}", Uuid::new_v4()));
        let project_dir = root.join("project");
        fs::create_dir_all(&project_dir).unwrap();
        let session_id = Uuid::new_v4().to_string();
        let path = project_dir.join(format!("{session_id}.jsonl"));
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        crate::bootstrap::state::switch_session(session_id.clone(), Some(project_dir));
        clear_session_metadata();
        reset_session_file_pointer();

        let mut history = vec![
            sidechain_user_message("first", "hello"),
            streamed_sidechain_assistant("", "from the host"),
        ];
        record_typed_messages_with_team(&history, None, None).unwrap();
        history.push(sidechain_user_message("next", "again"));
        record_typed_messages_with_team(&history, None, None).unwrap();
        futures::executor::block_on(flush_session_storage()).unwrap();
        let rows = read_jsonl(&path)
            .into_iter()
            .filter(|row| row.get("uuid").is_some())
            .collect::<Vec<_>>();
        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(&root);

        assert_eq!(
            rows.iter()
                .map(|row| (row["uuid"].clone(), row["parentUuid"].clone()))
                .collect::<Vec<_>>(),
            vec![
                (json!("first"), Value::Null),
                (json!(""), json!("first")),
                (json!("next"), json!("")),
            ]
        );
    }

    /// CC `getProject()` registers the exit cleanup on first use
    /// (`sessionStorage.ts:443-467`): exit drains the queued writes, then
    /// re-appends the session metadata after them, with nothing flushed by
    /// the writer itself.
    #[test]
    fn the_exit_cleanup_flushes_then_re_appends_metadata_like_official() {
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        crate::bootstrap::state::set_session_persistence_disabled(false);
        let root = std::env::temp_dir().join(format!("cometix-exit-cleanup-{}", Uuid::new_v4()));
        let project_dir = root.join("project");
        fs::create_dir_all(&project_dir).unwrap();
        let session_id = Uuid::new_v4().to_string();
        let path = project_dir.join(format!("{session_id}.jsonl"));
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        crate::bootstrap::state::switch_session(session_id.clone(), Some(project_dir));
        clear_session_metadata();
        reset_session_file_pointer();
        restore_session_metadata(&SessionMetadataCache {
            session_id: session_id.clone(),
            custom_title: Some("Kept title".to_string()),
            ..SessionMetadataCache::default()
        });

        record_typed_messages_with_team(&[sidechain_user_message("queued", "hello")], None, None)
            .unwrap();
        futures::executor::block_on(crate::utils::cleanup_registry::run_cleanup_functions());
        let entries = read_jsonl(&path);
        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(&root);

        let user = entries
            .iter()
            .position(|entry| entry["uuid"] == "queued")
            .expect("the queued message is drained");
        let last_title = entries
            .iter()
            .rposition(|entry| entry["type"] == "custom-title")
            .expect("the title is re-appended");
        assert!(last_title > user, "{entries:?}");
        assert_eq!(entries[last_title]["customTitle"], "Kept title");
    }

    /// CC `adoptResumedSessionFile` (`sessionStorage.ts:1530-1534`) points
    /// the writer at the resumed file and re-appends the session metadata; it
    /// sets no parent. The new message's parent comes
    /// from the recorded prefix its caller hands over with it (the REPL's
    /// `useLogMessages` passes the whole conversation, resumed part included).
    #[test]
    fn adopted_resume_records_new_messages_on_the_existing_parent_chain() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root = std::env::temp_dir().join(format!("cometix-adopt-{}", Uuid::new_v4()));
        let project_dir = root.join("cross-project");
        let session_id = "adopted-session";
        let path = project_dir.join(format!("{session_id}.jsonl"));
        fs::create_dir_all(&project_dir).unwrap();
        write_lines(
            &path,
            vec![value_line(json!({
                "type":"user",
                "uuid":"existing-root",
                "parentUuid":null,
                "timestamp":"2026-01-01T00:00:00Z",
                "sessionId":session_id,
                "cwd":"/old/project",
                "message":{"role":"user","content":"existing"}
            }))],
        );

        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        crate::bootstrap::state::switch_session(session_id.to_string(), Some(project_dir));
        clear_session_metadata();
        restore_session_metadata(&SessionMetadataCache {
            session_id: session_id.to_string(),
            custom_title: Some("Adopted title".to_string()),
            ..SessionMetadataCache::default()
        });
        adopt_resumed_session_file().unwrap();
        record_typed_messages_with_team(
            &[
                sidechain_user_message("existing-root", "existing"),
                crate::types::message::Message::Assistant(
                    crate::types::message::AssistantMessage {
                        uuid: uuid::Uuid::new_v4().to_string(),
                        timestamp: chrono::Utc::now(),
                        content: vec![crate::types::message::AssistantContent::Text(
                            "continued".to_string().into(),
                        )],
                        model: Some("claude-test".to_string()),
                        stop_reason: Some(crate::types::message::StopReason::EndTurn),
                        usage: None,
                    },
                ),
            ],
            None,
            None,
        )
        .unwrap();
        futures::executor::block_on(flush_session_storage()).unwrap();

        assert_eq!(
            current_session_file_for_test().as_deref(),
            Some(path.as_path())
        );
        let persisted = fs::read_to_string(&path).unwrap();
        let entries = persisted
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert!(entries.iter().any(|entry| {
            entry.get("type").and_then(Value::as_str) == Some("custom-title")
                && entry.get("customTitle").and_then(Value::as_str) == Some("Adopted title")
        }));
        let assistant = entries
            .iter()
            .find(|entry| entry.get("type").and_then(Value::as_str) == Some("assistant"))
            .expect("continued assistant message");
        assert_eq!(assistant["parentUuid"], "existing-root");
        assert!(
            persisted
                .lines()
                .find(|line| line.contains("\"type\":\"assistant\""))
                .is_some_and(|line| line.starts_with("{\"parentUuid\":"))
        );

        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn subagent_transcript_paths_and_metadata_match_official_sidecar_shape() {
        let root =
            std::env::temp_dir().join(format!("cometix-subagent-session-{}", Uuid::new_v4()));
        let _guard = set_test_projects_dir_override(root.join("projects"));
        let project_path = "/tmp/project with spaces";
        let session_id = "session-1";
        let agent_id = "a123";

        clear_agent_transcript_subdir(agent_id);
        let transcript_path =
            get_agent_transcript_path_for_session(project_path, session_id, agent_id);
        assert!(transcript_path.ends_with("session-1/subagents/agent-a123.jsonl"));
        assert_eq!(
            get_agent_metadata_path_for_session(project_path, session_id, agent_id)
                .file_name()
                .and_then(|name| name.to_str()),
            Some("agent-a123.meta.json")
        );

        set_agent_transcript_subdir(agent_id, "workflows/run-7");
        let grouped_path =
            get_agent_transcript_path_for_session(project_path, session_id, agent_id);
        assert!(grouped_path.ends_with("session-1/subagents/workflows/run-7/agent-a123.jsonl"));

        let metadata_path = get_agent_metadata_path_for_session(project_path, session_id, agent_id);
        fs::create_dir_all(metadata_path.parent().unwrap()).unwrap();
        fs::write(
            &metadata_path,
            r#"{"agentType":"general-purpose","worktreePath":"/tmp/wt","description":"Inspect"}"#,
        )
        .unwrap();
        let metadata = read_agent_metadata_for_session(project_path, session_id, agent_id)
            .unwrap()
            .expect("metadata");
        assert_eq!(metadata.agent_type, "general-purpose");
        assert_eq!(metadata.worktree_path.as_deref(), Some("/tmp/wt"));
        assert_eq!(metadata.description.as_deref(), Some("Inspect"));

        clear_agent_transcript_subdir(agent_id);
        let _ = fs::remove_dir_all(root);
    }

    /// The two typed sidechain messages `run_agent` records for an agent —
    /// enough for `get_agent_transcript` to rebuild a chain (user is the root,
    /// assistant is the leaf).
    fn agent_sidechain_messages() -> Vec<crate::types::message::Message> {
        vec![
            crate::types::message::Message::User(crate::types::message::UserMessage {
                uuid: "agent-prompt-uuid".to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::UserContent::Text(
                    "inspect the worktree".to_string().into(),
                )],
                is_compact_summary: false,
                plan_content: None,
                image_paste_ids: None,
                is_visible_in_transcript_only: false,
                mcp_meta: None,
                source_tool_assistant_uuid: None,
                permission_mode: None,
                origin: None,
                summarize_metadata: None,
            }),
            crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
                uuid: "agent-reply-uuid".to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::AssistantContent::Text(
                    "done".to_string().into(),
                )],
                model: Some("claude-test".to_string()),
                stop_reason: Some(crate::types::message::StopReason::EndTurn),
                usage: None,
            }),
        ]
    }

    /// CC has ONE root for a subagent's artifacts: `getAgentTranscriptPath`
    /// (`sessionStorage.ts:247-257`) takes only an agentId and resolves
    /// `getSessionProjectDir() ?? getProjectDir(getOriginalCwd())`. A run cwd
    /// reaches only the entry stamp, via `getCwd()` inside `insertMessageChain`
    /// (`:1059`) — CC installs that as an AsyncLocalStorage override for the
    /// whole AgentTool run (`AgentTool.tsx:917`) and it never touches
    /// `getOriginalCwd`/`getSessionProjectDir`.
    ///
    /// The port had collapsed root and stamp into one `cwd` parameter, so an
    /// `isolation: "worktree"` agent (ungated schema; `mod.rs` enters its
    /// cwd override) wrote its transcript under
    /// `projects/<sanitized worktree>` while `write_agent_metadata` (zero-arg)
    /// and the `resume_agent.rs` reader stayed on the original project dir —
    /// `SendMessageTool` resume then failed with "No transcript found for
    /// agent ID". This exercises both halves: the writer runs with the
    /// override, the reader is the resume one.
    #[test]
    fn agent_transcript_written_under_a_cwd_override_is_found_by_the_resume_reader() {
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        crate::bootstrap::state::set_session_persistence_disabled(false);
        assert!(is_session_write_enabled());

        let root =
            std::env::temp_dir().join(format!("cometix-agent-cwd-override-{}", Uuid::new_v4()));
        let _projects = set_test_projects_dir_override(root.join("projects"));
        let parent_cwd = root.join("parent-repo");
        let worktree_cwd = root.join("worktrees").join("agent-abc12345");
        fs::create_dir_all(&parent_cwd).unwrap();
        fs::create_dir_all(&worktree_cwd).unwrap();

        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let _project = PinnedProjectDir::at(&parent_cwd);
        crate::bootstrap::state::switch_session("session-worktree-agent", None);
        clear_session_metadata();
        reset_session_file_pointer();

        let agent_id = "agent-worktree-1";
        clear_agent_transcript_subdir(agent_id);

        // Writer: what `SidechainTranscriptRecorder` calls, with the run cwd
        // of a worktree-isolated agent (CC runAgent.ts:735 / :794).
        record_typed_sidechain_transcript(
            &agent_sidechain_messages(),
            agent_id,
            None,
            &worktree_cwd,
        )
        .expect("sidechain write");
        // Sibling writer that never saw the run cwd (CC `writeAgentMetadata`,
        // called zero-arg from runAgent.ts) — the pair that used to disagree.
        write_agent_metadata(
            agent_id,
            &AgentMetadata {
                agent_type: "general-purpose".to_string(),
                worktree_path: Some(worktree_cwd.to_string_lossy().to_string()),
                description: Some("Inspect".to_string()),
            },
        )
        .expect("metadata write");
        futures::executor::block_on(flush_session_storage()).unwrap();

        // Reader: `resume_agent.rs:39` → `get_agent_transcript` →
        // `get_agent_transcript_path`.
        let transcript =
            get_agent_transcript(agent_id).expect("resume must find the transcript the run wrote");
        assert_eq!(transcript.messages.len(), 2);

        let transcript_path = get_agent_transcript_path(agent_id);
        assert!(transcript_path.is_file());
        assert!(transcript_path.starts_with(get_project_dir(&parent_cwd.to_string_lossy())));
        assert!(
            read_agent_metadata(agent_id)
                .expect("metadata read")
                .is_some()
        );
        // Nothing was routed into a worktree-derived project dir.
        assert!(
            !get_projects_dir()
                .join(sanitize_path(&worktree_cwd.to_string_lossy()))
                .exists()
        );
        // CC `insertMessageChain` materializes through zero-arg
        // `ensureCurrentSessionFile` → `getTranscriptPath()`
        // (`sessionStorage.ts:1271-1277`, `:202-205`), so the sidechain write
        // must not repoint the MAIN session file at the run cwd's project dir
        // — every later main-thread write follows that pointer.
        assert_eq!(
            current_session_file_for_test(),
            Some(
                get_project_dir(&parent_cwd.to_string_lossy()).join("session-worktree-agent.jsonl")
            )
        );

        // The stamp still carries the run cwd: CC `insertMessageChain` writes
        // `cwd: getCwd()` (:1059), which is the override `AgentTool.tsx:917`
        // installed.
        let first: Value = serde_json::from_str(
            fs::read_to_string(&transcript_path)
                .unwrap()
                .lines()
                .next()
                .expect("at least one entry"),
        )
        .unwrap();
        assert_eq!(
            first["cwd"].as_str(),
            Some(worktree_cwd.to_string_lossy().as_ref())
        );

        clear_agent_transcript_subdir(agent_id);
        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(&root);
    }

    /// CC `getAgentTranscriptPath` reads `getSessionProjectDir() ??
    /// getProjectDir(getOriginalCwd())` with its own comment on the invariant
    /// (`sessionStorage.ts:248-251`): "subagent transcripts live under the
    /// session dir, so if the session transcript is at sessionProjectDir,
    /// subagent transcripts are too." `session_restore.rs:352` sets that dir on
    /// every resume (CC `bootstrap/state.ts:468-479`), so ignoring it put every
    /// resumed session's subagent artifacts in the wrong project directory.
    #[test]
    fn resumed_session_agent_transcript_lives_under_the_session_project_dir() {
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        crate::bootstrap::state::set_session_persistence_disabled(false);
        assert!(is_session_write_enabled());

        let root =
            std::env::temp_dir().join(format!("cometix-resumed-subagent-{}", Uuid::new_v4()));
        let _projects = set_test_projects_dir_override(root.join("projects"));
        let original_cwd = root.join("current-project");
        // What `session_restore.rs:352` passes: the directory holding the
        // resumed session's JSONL, which is not the current project's.
        let session_project_dir = root.join("projects").join("-resumed-elsewhere");
        fs::create_dir_all(&original_cwd).unwrap();
        fs::create_dir_all(&session_project_dir).unwrap();

        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let _project = PinnedProjectDir::at(&original_cwd);
        crate::bootstrap::state::switch_session(
            "session-resumed-elsewhere",
            Some(session_project_dir.clone()),
        );
        clear_session_metadata();
        reset_session_file_pointer();

        let agent_id = "agent-resumed-1";
        clear_agent_transcript_subdir(agent_id);

        record_typed_sidechain_transcript(
            &agent_sidechain_messages(),
            agent_id,
            None,
            &original_cwd,
        )
        .expect("sidechain write");
        futures::executor::block_on(flush_session_storage()).unwrap();

        let transcript_path = get_agent_transcript_path(agent_id);
        assert!(transcript_path.starts_with(&session_project_dir));
        assert!(transcript_path.is_file());
        assert!(get_agent_transcript(agent_id).is_some());
        assert!(
            !get_project_dir(&original_cwd.to_string_lossy())
                .join("session-resumed-elsewhere")
                .join("subagents")
                .exists()
        );

        clear_agent_transcript_subdir(agent_id);
        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(&root);
    }

    /// What `message_start` puts on a per-block assistant: the real input and
    /// cache legs, and a placeholder `output_tokens` (`claude.ts:1981`
    /// `partialMessage = part.message`, `:2192-2196` `{ ...partialMessage,
    /// content }`).
    fn message_start_usage() -> crate::types::message::TokenUsage {
        crate::types::message::TokenUsage {
            input_tokens: 120,
            output_tokens: 0,
            cache_creation_input_tokens: 300,
            cache_read_input_tokens: 4_000,
            cache_deleted_input_tokens: 0,
        }
    }

    fn sidechain_user_message(uuid: &str, text: &str) -> crate::types::message::Message {
        crate::types::message::Message::User(crate::types::message::UserMessage {
            uuid: uuid.to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                text.to_string().into(),
            )],
            is_compact_summary: false,
            plan_content: None,
            image_paste_ids: None,
            is_visible_in_transcript_only: false,
            mcp_meta: None,
            source_tool_assistant_uuid: None,
            permission_mode: None,
            origin: None,
            summarize_metadata: None,
        })
    }

    /// A per-block assistant exactly as the stream hands it over: the
    /// `message_start` usage and no stop reason yet.
    fn streamed_sidechain_assistant(uuid: &str, text: &str) -> crate::types::message::Message {
        crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
            uuid: uuid.to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::AssistantContent::Text(
                text.to_string().into(),
            )],
            model: Some("claude-test".to_string()),
            stop_reason: None,
            usage: Some(message_start_usage()),
        })
    }

    fn read_jsonl(path: &Path) -> Vec<Value> {
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect()
    }

    /// CC's transcript write queue holds a REFERENCE to the message object and
    /// stringifies it `FLUSH_INTERVAL_MS = 100` later (`:567`, `enqueueWrite`
    /// `:606`, `drainWriteQueue` `:658`); `cleanMessagesForLogging` `.filter`s
    /// the array (`:4454`) and `insertMessageChain`'s `{ ...msg }` (`:1046`)
    /// copies `.message` as a pointer. That is why `claude.ts:2244-2248`
    /// finalises `usage`/`stop_reason` by direct property mutation — one site
    /// for both, `ast-grep --lang ts -p '$A.message.usage = $B'` and
    /// `-p '$A.message.stop_reason = $B'` over `rebuild/src` return `:2246`
    /// and `:2247` and nothing else — and the source says so itself at
    /// `:2235-2243`: "Object replacement … would disconnect the queued
    /// reference; direct mutation ensures the transcript captures the final
    /// values."
    ///
    /// Subagents are on that exact path rather than inheriting it from the main
    /// loop: `runAgent.ts:750` and `forkedAgent.ts:546` both drive `query()`,
    /// and `query`'s only model call is `deps.callModel` — `ast-grep --lang ts
    /// -p 'deps.callModel($$$)'` returns `query.ts:659` alone — bound to
    /// `queryModelWithStreaming` (`query/deps.ts:23`, `:35`), the generator at
    /// `claude.ts:752` that owns the `message_delta` arm.
    ///
    /// Cometix serializes at enqueue, so before the parked record every
    /// assistant row in every `agent-<id>.jsonl` kept the `message_start`
    /// placeholder — `output_tokens: 0` and `stop_reason: null`, always.
    ///
    /// Driven through the production sequence the `run_agent` loop performs, in
    /// order, starting from `message_start` values only: nothing here pre-loads
    /// a finalised usage. Two turns, and turn one has two per-block assistants
    /// so the displaced-record rule is pinned too — CC mutates
    /// `newMessages.at(-1)` and nothing else, so a per-block assistant that is
    /// no longer last keeps its `message_start` usage in CC as well.
    #[test]
    fn sidechain_assistant_rows_capture_the_message_delta_finalisation() {
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        crate::bootstrap::state::set_session_persistence_disabled(false);
        assert!(is_session_write_enabled());

        let root = std::env::temp_dir().join(format!("cometix-sidechain-delta-{}", Uuid::new_v4()));
        let _projects = set_test_projects_dir_override(root.join("projects"));
        let cwd = root.join("project");
        fs::create_dir_all(&cwd).unwrap();

        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let _project = PinnedProjectDir::at(&cwd);
        crate::bootstrap::state::switch_session("session-sidechain-delta", None);
        clear_session_metadata();
        reset_session_file_pointer();

        let agent_id = "asidechain-delta";
        clear_agent_transcript_subdir(agent_id);

        // CC `runAgent.ts:735` + `:745`.
        let prompt = sidechain_user_message("prompt-uuid", "inspect");
        let mut recorder =
            SidechainTranscriptRecorder::start(agent_id, std::slice::from_ref(&prompt));
        assert_eq!(recorder.last_recorded_uuid(), Some("prompt-uuid"));

        // Turn one: two per-block assistants, then one `message_delta`.
        recorder.record(&streamed_sidechain_assistant("assistant-1a", "thinking"));
        recorder.record(&streamed_sidechain_assistant("assistant-1b", "calling"));
        let turn_one_final = crate::types::message::TokenUsage {
            output_tokens: 350,
            ..message_start_usage()
        };
        recorder.apply_assistant_delta(
            "assistant-1b",
            Some(crate::types::message::StopReason::ToolUse),
            Some(turn_one_final.clone()),
        );

        // The tool result comes back and turn two runs.
        recorder.record(&sidechain_user_message("result-uuid", "tool output"));
        recorder.record(&streamed_sidechain_assistant("assistant-2", "done"));
        let turn_two_final = crate::types::message::TokenUsage {
            output_tokens: 77,
            ..message_start_usage()
        };
        recorder.apply_assistant_delta(
            "assistant-2",
            Some(crate::types::message::StopReason::EndTurn),
            Some(turn_two_final.clone()),
        );
        // The loop exited; nothing is parked, so this writes nothing.
        recorder.flush();
        futures::executor::block_on(flush_session_storage()).unwrap();

        let transcript_path = get_agent_transcript_path(agent_id);
        let rows = read_jsonl(&transcript_path);
        assert_eq!(
            rows.iter()
                .map(|row| row["uuid"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec![
                "prompt-uuid",
                "assistant-1a",
                "assistant-1b",
                "result-uuid",
                "assistant-2"
            ],
            "deferring the assistant record must not reorder the JSONL"
        );
        assert_eq!(
            rows.iter()
                .map(|row| row["parentUuid"].as_str())
                .collect::<Vec<_>>(),
            vec![
                None,
                Some("prompt-uuid"),
                Some("assistant-1a"),
                Some("assistant-1b"),
                Some("result-uuid")
            ],
            "the parent chain must survive the deferral"
        );

        // The defect: these were `0` / `null` for every agent, always.
        assert_eq!(rows[2]["message"]["usage"]["output_tokens"], 350);
        assert_eq!(rows[2]["message"]["stop_reason"], "tool_use");
        assert_eq!(rows[4]["message"]["usage"]["output_tokens"], 77);
        assert_eq!(rows[4]["message"]["stop_reason"], "end_turn");
        // The cache/input legs `message_start` already carried are untouched.
        assert_eq!(rows[2]["message"]["usage"]["input_tokens"], 120);
        assert_eq!(
            rows[2]["message"]["usage"]["cache_read_input_tokens"],
            4_000
        );
        // CC `claude.ts:2244` mutates `newMessages.at(-1)` only, so the
        // displaced per-block assistant keeps `message_start`'s placeholder
        // there too.
        assert_eq!(rows[1]["message"]["usage"]["output_tokens"], 0);
        assert!(rows[1]["message"]["stop_reason"].is_null());

        // Resume reads this same file (`resume_agent.rs:39` →
        // `get_agent_transcript`); the corrected fields must not disturb what
        // it reconstructs.
        let transcript = get_agent_transcript(agent_id).expect("resume must find the transcript");
        assert_eq!(
            transcript
                .messages
                .iter()
                .map(crate::types::message::Message::uuid)
                .collect::<Vec<_>>(),
            vec![
                "prompt-uuid",
                "assistant-1a",
                "assistant-1b",
                "result-uuid",
                "assistant-2"
            ]
        );

        clear_agent_transcript_subdir(agent_id);
        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(&root);
    }

    /// CC `insertMessageChain` stamps `cwd: getCwd()` on every call
    /// (`sessionStorage.ts:1059`), i.e. as each `recordSidechainTranscript`
    /// is made (`runAgent.ts:735`, `:794-800`). A parked assistant row keeps
    /// the cwd of its own record call, not of the later write that
    /// materializes it.
    #[test]
    fn sidechain_rows_stamp_the_cwd_of_each_record_like_official() {
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        let _entrypoint = EnvVarGuard::set("CLAUDE_CODE_ENTRYPOINT", "sdk-cli");
        crate::bootstrap::state::set_session_persistence_disabled(false);
        assert!(is_session_write_enabled());

        let root = std::env::temp_dir().join(format!("cometix-sidechain-cwd-{}", Uuid::new_v4()));
        let _projects = set_test_projects_dir_override(root.join("projects"));
        let cwd = root.join("project");
        fs::create_dir_all(&cwd).unwrap();

        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let _project = PinnedProjectDir::at(&cwd);
        crate::bootstrap::state::switch_session("session-sidechain-cwd", None);
        clear_session_metadata();
        reset_session_file_pointer();

        let agent_id = "asidechain-cwd";
        clear_agent_transcript_subdir(agent_id);
        crate::utils::plans::set_plan_slug("session-sidechain-cwd", "sidechain-plan");
        let first = PathBuf::from("/worktrees/sidechain-first");
        let second = PathBuf::from("/worktrees/sidechain-second");

        let prompt = sidechain_user_message("prompt-uuid", "inspect");
        let mut recorder = crate::utils::cwd::CWD_OVERRIDE.sync_scope(first.clone(), || {
            let mut recorder =
                SidechainTranscriptRecorder::start(agent_id, std::slice::from_ref(&prompt));
            recorder.record(&streamed_sidechain_assistant("assistant-1", "calling"));
            recorder
        });
        crate::utils::cwd::CWD_OVERRIDE.sync_scope(second.clone(), || {
            recorder.record(&sidechain_user_message("result-uuid", "tool output"));
            recorder.record(&streamed_sidechain_assistant("assistant-2", "done"));
            recorder.flush();
        });
        futures::executor::block_on(flush_session_storage()).unwrap();

        let rows = read_jsonl(&get_agent_transcript_path(agent_id));
        clear_agent_transcript_subdir(agent_id);
        clear_session_metadata();
        crate::utils::plans::clear_plan_slug(Some("session-sidechain-cwd"));
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(&root);

        // The rest of `insertMessageChain`'s stamp (`sessionStorage.ts:1012-1023`,
        // `:1056-1064`): the cached plan slug, `getBranch()` (`'HEAD'` outside
        // a repository) and the entrypoint as the environment has it.
        for row in &rows {
            assert_eq!(row["slug"], "sidechain-plan");
            assert_eq!(row["gitBranch"], "HEAD");
            assert_eq!(row["entrypoint"], "sdk-cli");
        }
        let (first, second) = (first.display().to_string(), second.display().to_string());
        assert_eq!(
            rows.iter()
                .map(|row| (
                    row["uuid"].as_str().unwrap().to_string(),
                    row["cwd"].as_str().unwrap().to_string()
                ))
                .collect::<Vec<_>>(),
            vec![
                ("prompt-uuid".to_string(), first.clone()),
                ("assistant-1".to_string(), first),
                ("result-uuid".to_string(), second.clone()),
                ("assistant-2".to_string(), second),
            ]
        );
    }

    /// CC `insertMessageChain` (`sessionStorage.ts:1012-1021`, `:1056-1064`)
    /// stamps every main-transcript entry with `cwd: getCwd()` and the
    /// session's cached plan `slug`, while `getTranscriptPath()` (`:203`)
    /// still routes the file by the original cwd.
    #[test]
    fn main_transcript_rows_stamp_get_cwd_and_the_plan_slug_like_official() {
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _plan_lock = crate::utils::plans::test_plan_state_lock();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        let _entrypoint = EnvVarGuard::unset("CLAUDE_CODE_ENTRYPOINT");
        crate::bootstrap::state::set_session_persistence_disabled(false);

        let root = std::env::temp_dir().join(format!("cometix-main-stamp-{}", Uuid::new_v4()));
        let _projects = set_test_projects_dir_override(root.join("projects"));
        let original = root.join("project");
        fs::create_dir_all(&original).unwrap();
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let _project = PinnedProjectDir::at(&original);
        let session_id = Uuid::new_v4().to_string();
        crate::bootstrap::state::switch_session(&session_id, None);
        clear_session_metadata();
        reset_session_file_pointer();
        crate::utils::plans::set_plan_slug(&session_id, "stamped-plan");

        let moved = PathBuf::from("/worktrees/after-cd");
        crate::bootstrap::state::set_cwd_state(&moved);
        record_typed_messages_with_team(&[sidechain_user_message("main-user", "hi")], None, None)
            .unwrap();
        futures::executor::block_on(flush_session_storage()).unwrap();

        let rows = read_jsonl(&get_session_file_path(
            &original.display().to_string(),
            &session_id,
        ));
        crate::utils::plans::clear_plan_slug(Some(&session_id));
        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(&root);

        let row = rows
            .iter()
            .find(|row| row["uuid"] == "main-user")
            .expect("the entry lands under the original cwd's project dir");
        assert_eq!(row["cwd"], moved.display().to_string());
        assert_eq!(row["slug"], "stamped-plan");
        // `getEntrypoint()` is `undefined` with the variable unset, and
        // `JSON.stringify` drops the key.
        assert!(row.get("entrypoint").is_none(), "{row}");
    }

    /// Runs `body` against a fresh main-session transcript with writes on, and
    /// returns the file's rows after a flush.
    fn with_main_transcript(body: impl FnOnce(&str)) -> Vec<Value> {
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        crate::bootstrap::state::set_session_persistence_disabled(false);
        let root = std::env::temp_dir().join(format!("cometix-main-chain-{}", Uuid::new_v4()));
        let _projects = set_test_projects_dir_override(root.join("projects"));
        let original = root.join("project");
        fs::create_dir_all(&original).unwrap();
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let _project = PinnedProjectDir::at(&original);
        let session_id = Uuid::new_v4().to_string();
        crate::bootstrap::state::switch_session(&session_id, None);
        clear_session_metadata();
        reset_session_file_pointer();

        body(&session_id);
        futures::executor::block_on(flush_session_storage()).unwrap();

        let rows = read_jsonl(&get_session_file_path(
            &original.display().to_string(),
            &session_id,
        ));
        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(&root);
        rows
    }

    fn parent_of<'a>(rows: &'a [Value], uuid: &str) -> Option<&'a str> {
        rows.iter()
            .find(|row| row["uuid"] == uuid)
            .unwrap_or_else(|| panic!("{uuid} was written"))["parentUuid"]
            .as_str()
    }

    /// CC `recordTranscript` (`sessionStorage.ts:1408-1448`): handed the whole
    /// history again, the recorded messages are a prefix that moves the
    /// starting parent and only the new tail is written.
    #[test]
    fn the_whole_history_again_writes_only_the_new_tail_like_official() {
        let first = [
            sidechain_user_message("u1", "first"),
            streamed_sidechain_assistant("a1", "answer"),
        ];
        let rows = with_main_transcript(|_| {
            record_typed_messages_with_team(&first, None, None).unwrap();
            let mut again = first.to_vec();
            again.push(sidechain_user_message("u2", "second"));
            record_typed_messages_with_team(&again, None, None).unwrap();
        });
        let uuids = rows
            .iter()
            .filter_map(|row| row["uuid"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(uuids, ["u1", "a1", "u2"]);
        assert_eq!(parent_of(&rows, "u2"), Some("a1"));
    }

    /// CC `insertMessageChain` (`sessionStorage.ts:1029-1037`): a tool result
    /// hangs off the assistant that called the tool; what follows chains on
    /// from the tool result itself.
    #[test]
    fn a_tool_result_hangs_off_its_calling_assistant_like_official() {
        let crate::types::message::Message::User(mut result) =
            sidechain_user_message("result", "tool output")
        else {
            unreachable!()
        };
        result.source_tool_assistant_uuid = Some("caller".to_string());
        let rows = with_main_transcript(|_| {
            record_typed_messages_with_team(
                &[
                    sidechain_user_message("prompt", "go"),
                    streamed_sidechain_assistant("caller", "calling"),
                    streamed_sidechain_assistant("sibling", "another block"),
                    crate::types::message::Message::User(result),
                    sidechain_user_message("next", "then"),
                ],
                None,
                None,
            )
            .unwrap();
        });
        assert_eq!(parent_of(&rows, "sibling"), Some("caller"));
        assert_eq!(parent_of(&rows, "result"), Some("caller"));
        assert_eq!(parent_of(&rows, "next"), Some("result"));
    }

    /// What the writer now produces for parallel tool calls — each result
    /// under its own caller, one branch per result — reads back whole: the
    /// chain from the last result recovers the sibling result
    /// (`recoverOrphanedParallelToolResults`, sessionStorage.ts:2118-2196).
    #[test]
    fn parallel_tool_results_written_on_their_callers_read_back_whole_like_official() {
        let calling = |uuid: &str, tool_use_id: &str| {
            crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
                uuid: uuid.to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![
                    crate::types::message::AssistantContent::ToolUse(
                        crate::types::message::ToolUseBlock {
                            id: crate::types::ids::ToolUseId(tool_use_id.to_string()),
                            name: "Bash".to_string(),
                            input: serde_json::json!({"command": "true"}),
                        },
                    ),
                    crate::types::message::AssistantContent::MessageIdentity(
                        crate::types::message::AssistantMessageIdentity::new(
                            None,
                            Some("msg_parallel".to_string()),
                        ),
                    ),
                ],
                model: Some("claude-test".to_string()),
                stop_reason: None,
                usage: None,
            })
        };
        let result = |uuid: &str, tool_use_id: &str, caller: &str| {
            let crate::types::message::Message::User(mut user) =
                sidechain_user_message(uuid, "unused")
            else {
                unreachable!()
            };
            user.content = vec![crate::types::message::UserContent::ToolResult(
                crate::types::message::ToolResult {
                    tool_use_id: crate::types::ids::ToolUseId(tool_use_id.to_string()),
                    content: "ok".to_string(),
                    is_error: false,
                    content_blocks: Vec::new(),
                    tool_use_result: None,
                },
            )];
            user.source_tool_assistant_uuid = Some(caller.to_string());
            crate::types::message::Message::User(user)
        };
        let rows = with_main_transcript(|_| {
            record_typed_messages_with_team(
                &[
                    sidechain_user_message("prompt", "run both"),
                    calling("a1", "toolu_1"),
                    calling("a2", "toolu_2"),
                    result("r1", "toolu_1", "a1"),
                    result("r2", "toolu_2", "a2"),
                ],
                None,
                None,
            )
            .unwrap();
        });
        assert_eq!(parent_of(&rows, "r1"), Some("a1"));
        assert_eq!(parent_of(&rows, "r2"), Some("a2"));

        let session = build_session(
            rows.into_iter()
                .filter(|row| is_transcript_message(row))
                .collect(),
        );
        let chain = build_conversation_chain(&session, "r2");
        assert_eq!(uuids(&chain), vec!["prompt", "a1", "a2", "r1", "r2"]);
    }

    /// CC `removeTranscriptMessage` (`sessionStorage.ts:1472-1474`, `:871`)
    /// rewrites the file only: the uuid stays in the session set, so the same
    /// message handed in again is treated as recorded.
    #[test]
    fn a_removed_message_stays_recorded_in_the_session_set_like_official() {
        let rows = with_main_transcript(|session_id| {
            record_typed_messages_with_team(&[sidechain_user_message("gone", "draft")], None, None)
                .unwrap();
            futures::executor::block_on(flush_session_storage()).unwrap();
            futures::executor::block_on(remove_transcript_message("gone")).unwrap();
            assert!(does_message_exist_in_session(session_id, "gone"));
            record_typed_messages_with_team(&[sidechain_user_message("gone", "draft")], None, None)
                .unwrap();
        });
        assert!(rows.iter().all(|row| row["uuid"] != "gone"), "{rows:?}");
    }

    /// CC `insertMessageChain` (`sessionStorage.ts:1071-1081`): each batch's
    /// first meaningful user text, `replace(/\n/g, ' ').trim()`, and past 200
    /// UTF-16 units `slice(0, 200).trim() + '…'`, becomes the session's last
    /// prompt — not for a sidechain batch — and `reAppendSessionMetadata`
    /// writes it only when non-empty (`:767-772`).
    #[test]
    fn the_last_user_prompt_is_cached_for_the_resume_picker_like_official() {
        let mut cached = Vec::new();
        let record = |uuid: &str, text: &str| {
            record_typed_messages_with_team(&[sidechain_user_message(uuid, text)], None, None)
                .unwrap();
            get_current_session_metadata().last_prompt
        };
        let rows = with_main_transcript(|session_id| {
            cached.push(record("p1", "  fix the\nbuild  "));
            // A batch with no user text leaves it as it was.
            record_typed_messages_with_team(
                &[streamed_sidechain_assistant("a1", "done")],
                None,
                None,
            )
            .unwrap();
            cached.push(get_current_session_metadata().last_prompt);
            // A sidechain batch does not touch it.
            let (entry, _) = typed_message_entry(&sidechain_user_message("side", "agent work"))
                .expect("a user message converts");
            let project_path = crate::bootstrap::state::get_original_cwd()
                .display()
                .to_string();
            let stamp = SessionStamp::new(session_id, &crate::utils::cwd::get_cwd(), None);
            insert_message_chain(
                &project_path,
                session_id,
                &[&entry],
                None,
                Some("agent-1"),
                true,
                &stamp,
            )
            .unwrap();
            cached.push(get_current_session_metadata().last_prompt);
            // Sliced, then trimmed, then the ellipsis.
            cached.push(record(
                "p2",
                &format!("{} {}", "x".repeat(199), "y".repeat(10)),
            ));
            // UTF-16 units: each emoji is two.
            cached.push(record("p3", &"😀".repeat(150)));
            re_append_session_metadata().unwrap();
            // Whitespace only caches "", which the re-append skips.
            cached.push(record("p4", " \n "));
            re_append_session_metadata().unwrap();
        });
        assert_eq!(
            cached,
            [
                Some("fix the build".to_string()),
                Some("fix the build".to_string()),
                Some("fix the build".to_string()),
                Some(format!("{}…", "x".repeat(199))),
                Some(format!("{}…", "😀".repeat(100))),
                Some(String::new()),
            ]
        );
        let written = rows
            .iter()
            .filter(|row| row["type"] == "last-prompt")
            .map(|row| row["lastPrompt"].as_str().unwrap().to_string())
            .collect::<Vec<_>>();
        assert_eq!(written, [format!("{}…", "😀".repeat(100))]);
    }

    /// CC `recordTranscript` filters (`cleanMessagesForLogging`, :1414) before
    /// it walks the set (:1416-1430): a progress message between recorded
    /// ones is gone before the walk, so it cannot end the recorded prefix.
    #[test]
    fn the_prefix_walk_runs_on_loggable_messages_only_like_official() {
        let progress =
            crate::types::message::Message::Progress(crate::types::message::ProgressMessage {
                uuid: "tick".to_string(),
                timestamp: chrono::Utc::now(),
                tool_use_id: "toolu_progress".to_string(),
                parent_tool_use_id: "toolu_progress".to_string(),
                data: crate::types::message::ToolUseProgressMessage::BashProgress {
                    output: "tick".to_string(),
                    full_output: "tick".to_string(),
                    elapsed_time_seconds: 1,
                    total_lines: 1,
                    total_bytes: None,
                    task_id: None,
                    timeout_ms: None,
                },
            });
        let first = [
            sidechain_user_message("u1", "first"),
            progress,
            streamed_sidechain_assistant("a1", "answer"),
        ];
        let rows = with_main_transcript(|_| {
            record_typed_messages_with_team(&first, None, None).unwrap();
            let mut again = first.to_vec();
            again.push(sidechain_user_message("u2", "second"));
            record_typed_messages_with_team(&again, None, None).unwrap();
        });
        assert!(rows.iter().all(|row| row["uuid"] != "tick"));
        assert_eq!(parent_of(&rows, "u2"), Some("a1"));
    }

    /// After a print resume (`switchSession` + `resetSessionFilePointer`, no
    /// file adoption), CC's `recordTranscript(messages)` (`QueryEngine.ts:451`)
    /// parents the first new row on the last loaded row already in the file
    /// (`sessionStorage.ts:1416-1428`): the whole history is handed over and
    /// the recorded prefix moves the starting parent. Handed only the new
    /// message, the same write starts a fresh chain.
    #[test]
    fn resumed_history_records_on_the_existing_chain_like_official_record_transcript() {
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        crate::bootstrap::state::set_session_persistence_disabled(false);
        let root = std::env::temp_dir().join(format!("cometix-resume-chain-{}", Uuid::new_v4()));
        let _projects = set_test_projects_dir_override(root.join("projects"));
        let original = root.join("project");
        fs::create_dir_all(&original).unwrap();
        let _project = PinnedProjectDir::at(&original);
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let project_path = original.display().to_string();

        let id = Uuid::new_v4().to_string();
        let path = get_session_file_path(&project_path, &id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_lines(
            &path,
            vec![
                value_line(json!({"type":"user","uuid":"old-user","parentUuid":null,
                    "sessionId":id,"timestamp":"2026-10-29T01:00:00Z",
                    "message":{"role":"user","content":"before"}})),
                value_line(
                    json!({"type":"assistant","uuid":"old-assistant","parentUuid":"old-user",
                    "sessionId":id,"timestamp":"2026-10-29T01:00:01Z",
                    "message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}),
                ),
            ],
        );
        let loaded = [
            sidechain_user_message("old-user", "before"),
            streamed_sidechain_assistant("old-assistant", "ok"),
        ];
        let record = |whole_history: bool| {
            crate::bootstrap::state::switch_session(&id, path.parent().map(Path::to_path_buf));
            clear_session_metadata();
            clear_session_messages_cache();
            reset_session_file_pointer();
            let new = sidechain_user_message(
                if whole_history {
                    "new-after-history"
                } else {
                    "new-alone"
                },
                "after",
            );
            let history = if whole_history {
                &loaded[..]
            } else {
                &loaded[..0]
            };
            record_typed_messages_with_team(history.iter().chain([&new]), None, None).unwrap();
            futures::executor::block_on(flush_session_storage()).unwrap();
        };
        record(true);
        record(false);
        let rows = read_jsonl(&path);
        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(&root);

        let parent_of = |uuid: &str| {
            rows.iter()
                .find(|row| row["uuid"] == uuid)
                .map(|row| row["parentUuid"].clone())
        };
        assert_eq!(
            rows.iter().filter(|row| row["uuid"] == "old-user").count(),
            1
        );
        assert_eq!(parent_of("new-after-history"), Some(json!("old-assistant")));
        assert_eq!(parent_of("new-alone"), Some(Value::Null));
    }

    /// CC `sessionIdExists` (`sessionStorage.ts:401-411`) stats the file under
    /// `getProjectDir(getOriginalCwd())`; the process cwd plays no part.
    #[test]
    fn session_id_exists_checks_the_original_cwd_project_dir_like_official() {
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!("cometix-session-exists-{}", Uuid::new_v4()));
        let _projects = set_test_projects_dir_override(root.join("projects"));
        let original = root.join("project");
        fs::create_dir_all(&original).unwrap();
        let _project = PinnedProjectDir::at(&original);
        let taken = Uuid::new_v4().to_string();
        let path = get_session_file_path(&original.display().to_string(), &taken);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "").unwrap();

        let taken_exists = session_id_exists(&taken);
        let free_exists = session_id_exists(&Uuid::new_v4().to_string());
        let _ = fs::remove_dir_all(&root);

        assert!(taken_exists);
        assert!(!free_exists);
    }

    audience_tests!(#[test] fn sidechain_cursor_seeds_from_the_last_initial_message_like_official);

    /// CC's sidechain cursor is a caller-side local, assigned from the messages
    /// handed IN — never from what the write did with them:
    ///
    /// - the seed is `initialMessages.at(-1)?.uuid ?? null` (`runAgent.ts:745`;
    ///   `forkedAgent.ts:536-539` is the same expression), and
    /// - the advance is `if (message.type !== 'progress') lastRecordedUuid =
    ///   message.uuid` (`:801-803`), outside the `.catch` that swallows a
    ///   failed write.
    ///
    /// `recordSidechainTranscript` returns `void` (`sessionStorage.ts:1451-1462`)
    /// and so does `insertMessageChain` (`:999-1082`), so there is nothing for
    /// a caller to adopt. The port had wired the cursor to a Rust-only return
    /// value carrying "the last row actually written", which drifts on three
    /// paths: a failed write, a batch the privacy filter emptied, and — the one
    /// this exercises — an `initialMessages` tail the filter withholds.
    ///
    /// Both audiences run this: `hook_additional_context` IS written on `ant`
    /// and withheld elsewhere (`:4357-4366`), and the cursor must be the
    /// attachment's uuid either way. On a non-`ant` build that means the first
    /// loop row names a parent no row carries — CC's own outcome, and one the
    /// leaf-to-root reader (`getAgentTranscript` `:4210-4224`) is sensitive to,
    /// so "repairing" it would make the port reconstruct a different prefix
    /// than CC from the same run.
    fn sidechain_cursor_seeds_from_the_last_initial_message_like_official(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        let _hook_context = EnvVarGuard::unset("CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT");
        crate::bootstrap::state::set_session_persistence_disabled(false);
        assert!(is_session_write_enabled());

        let root = std::env::temp_dir().join(format!("cometix-sidechain-seed-{}", Uuid::new_v4()));
        let _projects = set_test_projects_dir_override(root.join("projects"));
        let cwd = root.join("project");
        fs::create_dir_all(&cwd).unwrap();

        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let _project = PinnedProjectDir::at(&cwd);
        crate::bootstrap::state::switch_session("session-sidechain-seed", None);
        clear_session_metadata();
        reset_session_file_pointer();

        let agent_id = "aseed-cursor";
        clear_agent_transcript_subdir(agent_id);

        // `initialMessages` as `runAgent` builds it when a SubagentStart hook
        // returned context: the prompt, then the attachment (`:546-554`).
        let initial = vec![
            sidechain_user_message("prompt-uuid", "investigate"),
            crate::types::message::Message::Attachment(
                crate::types::message::AttachmentMessage::new(json!({
                    "type": "hook_additional_context",
                    "content": ["from the hook"],
                    "hookName": "SubagentStart",
                    "hookEvent": "SubagentStart",
                })),
            ),
        ];
        let attachment_uuid = initial[1].uuid().to_string();

        let mut recorder = SidechainTranscriptRecorder::start(agent_id, &initial);
        assert_eq!(
            recorder.last_recorded_uuid(),
            Some(attachment_uuid.as_str()),
            "the seed is the last INPUT message, whatever the filter did with it"
        );

        recorder.record(&streamed_sidechain_assistant("assistant-uuid", "on it"));
        recorder.flush();
        futures::executor::block_on(flush_session_storage()).unwrap();

        let rows = read_jsonl(&get_agent_transcript_path(agent_id));
        let internal = crate::utils::build_profile::build_audience().is_internal();
        let expected_uuids: Vec<&str> = if internal {
            vec!["prompt-uuid", attachment_uuid.as_str(), "assistant-uuid"]
        } else {
            vec!["prompt-uuid", "assistant-uuid"]
        };
        assert_eq!(
            rows.iter()
                .map(|row| row["uuid"].as_str().unwrap())
                .collect::<Vec<_>>(),
            expected_uuids,
            "the privacy filter is the only thing that decides what is written"
        );
        // Identical on both audiences — the cursor never consults the write.
        assert_eq!(
            rows.last().unwrap()["parentUuid"].as_str(),
            Some(attachment_uuid.as_str())
        );

        clear_agent_transcript_subdir(agent_id);
        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(&root);
    }

    /// The trap that comes with owning the cursor at record time: CC advances
    /// it the instant the message is handed to `recordSidechainTranscript`
    /// (`runAgent.ts:794-803`), but this port PARKS assistant records so
    /// `message_delta` can still reach them. By the time a parked record is
    /// materialized the live cursor is already that record's OWN uuid, so a
    /// writer that re-reads the cursor writes `parentUuid === uuid` — a
    /// self-parenting row. The chain walk both readers perform
    /// (`build_conversation_chain` ← CC `buildConversationChain`) would then
    /// either stop at that row or loop on it, losing every earlier message of a
    /// resumed agent.
    ///
    /// So the park carries the parent it was made with. Also pinned here: the
    /// progress exception (`:801-803`) — progress is handed to the recorder,
    /// writes nothing (`isLoggableMessage` `:4351`), and must leave the cursor
    /// where it was so the NEXT row parents to the assistant, not to a uuid
    /// that reached no file.
    #[test]
    fn parked_assistant_keeps_its_park_time_parent_and_progress_never_advances_the_cursor() {
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        crate::bootstrap::state::set_session_persistence_disabled(false);
        assert!(is_session_write_enabled());

        let root = std::env::temp_dir().join(format!("cometix-sidechain-park-{}", Uuid::new_v4()));
        let _projects = set_test_projects_dir_override(root.join("projects"));
        let cwd = root.join("project");
        fs::create_dir_all(&cwd).unwrap();

        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let _project = PinnedProjectDir::at(&cwd);
        crate::bootstrap::state::switch_session("session-sidechain-park", None);
        clear_session_metadata();
        reset_session_file_pointer();

        let agent_id = "apark-parent";
        clear_agent_transcript_subdir(agent_id);

        let prompt = sidechain_user_message("prompt-uuid", "investigate");
        let mut recorder =
            SidechainTranscriptRecorder::start(agent_id, std::slice::from_ref(&prompt));

        // Parked, and the cursor moves past it immediately — CC's assignment
        // does not wait for the write.
        recorder.record(&streamed_sidechain_assistant("assistant-uuid", "calling"));
        assert_eq!(recorder.last_recorded_uuid(), Some("assistant-uuid"));

        // A bash tick between the assistant and its tool result.
        recorder.record(&crate::types::message::Message::Progress(
            crate::types::message::ProgressMessage {
                uuid: "progress-uuid".to_string(),
                timestamp: chrono::Utc::now(),
                tool_use_id: "toolu_1".to_string(),
                parent_tool_use_id: "toolu_1".to_string(),
                data: crate::types::message::ToolUseProgressMessage::BashProgress {
                    output: "tick".to_string(),
                    full_output: "tick".to_string(),
                    elapsed_time_seconds: 1,
                    total_lines: 1,
                    total_bytes: None,
                    task_id: None,
                    timeout_ms: None,
                },
            },
        ));
        assert_eq!(
            recorder.last_recorded_uuid(),
            Some("assistant-uuid"),
            "progress is not a chain participant, in CC or here"
        );

        // This is the flush that displaces the parked assistant, while the
        // cursor already reads `assistant-uuid`.
        recorder.record(&sidechain_user_message("result-uuid", "tool output"));
        recorder.flush();
        futures::executor::block_on(flush_session_storage()).unwrap();

        let rows = read_jsonl(&get_agent_transcript_path(agent_id));
        assert_eq!(
            rows.iter()
                .map(|row| row["uuid"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["prompt-uuid", "assistant-uuid", "result-uuid"]
        );
        // Not a tautology: the assertion above pinned the live cursor at
        // `assistant-uuid` BEFORE the flush that wrote row 1, so a writer that
        // consulted `last_recorded_uuid` at write time could only have produced
        // `parentUuid == uuid == assistant-uuid` here.
        assert_eq!(
            rows.iter()
                .map(|row| row["parentUuid"].as_str())
                .collect::<Vec<_>>(),
            vec![None, Some("prompt-uuid"), Some("assistant-uuid")]
        );
        for row in &rows {
            assert_ne!(
                row["parentUuid"].as_str(),
                row["uuid"].as_str(),
                "a row may never be its own parent: {row}"
            );
        }

        // The reader has to walk the whole chain back from the leaf.
        let transcript = get_agent_transcript(agent_id).expect("resume must find the transcript");
        assert_eq!(
            transcript
                .messages
                .iter()
                .map(crate::types::message::Message::uuid)
                .collect::<Vec<_>>(),
            vec!["prompt-uuid", "assistant-uuid", "result-uuid"]
        );

        clear_agent_transcript_subdir(agent_id);
        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(&root);
    }

    /// Several agents are in flight at once — `AgentTool` spawns background
    /// runs (`mod.rs:625`, `:967`), `resume_agent.rs:183` restarts them, and
    /// `run_forked_agent` is driven from side questions and compaction. A
    /// single global park slot (the main session's
    /// the historical main-session deferred slot, which assumed exactly
    /// one conversation) would let agent B's record flush agent A's early, with
    /// the pre-delta usage this fix exists to remove, and through the main
    /// session's writer — i.e. into the MAIN session file rather than A's. One recorder per run makes that unrepresentable; this drives two
    /// interleaved runs to prove it.
    #[test]
    fn interleaved_agent_recorders_do_not_disturb_each_other() {
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        crate::bootstrap::state::set_session_persistence_disabled(false);
        assert!(is_session_write_enabled());

        let root =
            std::env::temp_dir().join(format!("cometix-sidechain-interleave-{}", Uuid::new_v4()));
        let _projects = set_test_projects_dir_override(root.join("projects"));
        let cwd = root.join("project");
        fs::create_dir_all(&cwd).unwrap();

        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let _project = PinnedProjectDir::at(&cwd);
        crate::bootstrap::state::switch_session("session-sidechain-interleave", None);
        clear_session_metadata();
        reset_session_file_pointer();

        let (first_id, second_id) = ("ainterleave-1", "ainterleave-2");
        clear_agent_transcript_subdir(first_id);
        clear_agent_transcript_subdir(second_id);

        let first_prompt = sidechain_user_message("first-prompt", "first");
        let second_prompt = sidechain_user_message("second-prompt", "second");
        let mut first =
            SidechainTranscriptRecorder::start(first_id, std::slice::from_ref(&first_prompt));
        let mut second =
            SidechainTranscriptRecorder::start(second_id, std::slice::from_ref(&second_prompt));

        // Both park, then both finalise — in the worst order, second-in
        // first-out.
        first.record(&streamed_sidechain_assistant("first-assistant", "A"));
        second.record(&streamed_sidechain_assistant("second-assistant", "B"));
        second.apply_assistant_delta(
            "second-assistant",
            Some(crate::types::message::StopReason::EndTurn),
            Some(crate::types::message::TokenUsage {
                output_tokens: 22,
                ..message_start_usage()
            }),
        );
        first.apply_assistant_delta(
            "first-assistant",
            Some(crate::types::message::StopReason::MaxTokens),
            Some(crate::types::message::TokenUsage {
                output_tokens: 11,
                ..message_start_usage()
            }),
        );
        futures::executor::block_on(flush_session_storage()).unwrap();

        let first_rows = read_jsonl(&get_agent_transcript_path(first_id));
        let second_rows = read_jsonl(&get_agent_transcript_path(second_id));
        assert_eq!(
            first_rows
                .iter()
                .map(|row| row["uuid"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["first-prompt", "first-assistant"]
        );
        assert_eq!(
            second_rows
                .iter()
                .map(|row| row["uuid"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["second-prompt", "second-assistant"]
        );
        assert_eq!(first_rows[1]["message"]["usage"]["output_tokens"], 11);
        assert_eq!(first_rows[1]["message"]["stop_reason"], "max_tokens");
        assert_eq!(second_rows[1]["message"]["usage"]["output_tokens"], 22);
        assert_eq!(second_rows[1]["message"]["stop_reason"], "end_turn");

        clear_agent_transcript_subdir(first_id);
        clear_agent_transcript_subdir(second_id);
        clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn get_agent_transcript_reconstructs_latest_sidechain_chain() {
        let session_id = "session-agent";
        let agent_id = "a0123456789abcdef";
        let path = temp_jsonl_path("agent-transcript");
        write_lines(
            &path,
            vec![
                value_line(json!({
                    "type": "user",
                    "uuid": "u1",
                    "parentUuid": null,
                    "timestamp": "2026-01-01T00:00:00Z",
                    "sessionId": session_id,
                    "isSidechain": true,
                    "agentId": agent_id,
                    "message": {"role":"user","content":[{"type":"text","text":"start"}]}
                })),
                value_line(json!({
                    "type": "assistant",
                    "uuid": "a1",
                    "parentUuid": "u1",
                    "timestamp": "2026-01-01T00:00:01Z",
                    "sessionId": session_id,
                    "isSidechain": true,
                    "agentId": agent_id,
                    "message": {
                        "role":"assistant",
                        "content":[{"type":"text","text":"working"}],
                        "model":"claude-sonnet",
                        "stop_reason":"end_turn",
                        "usage":{"input_tokens":1,"output_tokens":2,"cache_creation_input_tokens":3,"cache_read_input_tokens":4}
                    }
                })),
                value_line(json!({
                    "type": "user",
                    "uuid": "u2",
                    "parentUuid": "a1",
                    "timestamp": "2026-01-01T00:00:02Z",
                    "sessionId": session_id,
                    "isSidechain": true,
                    "agentId": agent_id,
                    "message": {"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"ok"}]}
                })),
                value_line(json!({
                    "type": "content-replacement",
                    "sessionId": session_id,
                    "agentId": agent_id,
                    "replacements": [{"toolUseId":"toolu_1"}]
                })),
            ],
        );

        let transcript =
            get_agent_transcript_from_path(&path, agent_id).expect("agent transcript should load");
        assert_eq!(transcript.messages.len(), 3);
        assert_eq!(transcript.content_replacements.len(), 1);
        match &transcript.messages[0] {
            crate::types::message::Message::User(user) => assert!(matches!(
                &user.content[0],
                crate::types::message::UserContent::Text(text) if text == "start"
            )),
            other => panic!("unexpected first transcript message: {other:?}"),
        }
        match &transcript.messages[1] {
            crate::types::message::Message::Assistant(assistant) => {
                assert_eq!(assistant.model.as_deref(), Some("claude-sonnet"));
                assert_eq!(assistant.usage.as_ref().unwrap().output_tokens, 2);
            }
            other => panic!("unexpected assistant transcript message: {other:?}"),
        }
        let _ = fs::remove_file(path);
    }

    #[test]
    fn sidechain_record_and_metadata_write_are_safe_noops_while_writes_disabled() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _write_disabled = EnvVarGuard::unset("COMETIX_WRITE_ENABLED");
        assert!(!is_session_write_enabled());
        let stamp = SessionStamp {
            session_id: "session-sidechain".to_string(),
            cwd: "/tmp/project".to_string(),
            version: "test".to_string(),
            git_branch: None,
            user_type: "external".to_string(),
            entrypoint: Some("test".to_string()),
            slug: None,
            team_name: None,
            agent_name: None,
        };
        let messages = vec![json!({"type":"assistant","uuid":"a1"})];
        record_sidechain_transcript(
            "/tmp/project",
            "session-sidechain",
            &messages,
            "agent-1",
            Some("u0"),
            &stamp,
        )
        .expect("disabled sidechain seam");

        // The read-only gate is Cometix's; CC has no such branch, so it must
        // not become visible in the chain either. The cursor is the caller's
        // `lastRecordedUuid` (`runAgent.ts:745`, `:801-803`) — assigned from
        // the message, never from the write — so it advances exactly as it
        // would with writes on. It used to be read back out of the write, and
        // this seam pinned it at the seed for the whole run.
        let mut recorder = SidechainTranscriptRecorder::start(
            "agent-1",
            std::slice::from_ref(&sidechain_user_message("prompt-uuid", "go")),
        );
        assert_eq!(recorder.last_recorded_uuid(), Some("prompt-uuid"));
        recorder.record(&streamed_sidechain_assistant("assistant-uuid", "hi"));
        assert_eq!(recorder.last_recorded_uuid(), Some("assistant-uuid"));

        write_agent_metadata_for_session(
            "/tmp/project",
            "session-sidechain",
            "agent-1",
            &AgentMetadata {
                agent_type: "general-purpose".to_string(),
                worktree_path: None,
                description: Some("Inspect".to_string()),
            },
        )
        .expect("disabled metadata seam");
    }

    fn transcript_line(
        parent_uuid: Option<&str>,
        message_type: &str,
        uuid: &str,
        timestamp: &str,
        session_id: &str,
        content: &str,
    ) -> String {
        let role = if message_type == "assistant" {
            "assistant"
        } else {
            "user"
        };
        format!(
            "{{\"parentUuid\":{},\"type\":\"{}\",\"uuid\":\"{}\",\"timestamp\":\"{}\",\"sessionId\":\"{}\",\"message\":{{\"role\":\"{}\",\"content\":{}}}}}",
            parent_json(parent_uuid),
            message_type,
            uuid,
            timestamp,
            session_id,
            role,
            quoted(content)
        )
    }

    #[test]
    fn lite_metadata_matches_official_tail_title_and_pr_fields() {
        let path = temp_jsonl_path("lite-metadata");
        let session_id = "lite-session";
        write_lines(
            &path,
            vec![
                value_line(json!({
                    "type": "user",
                    "uuid": "u1",
                    "parentUuid": null,
                    "sessionId": session_id,
                    "timestamp": "2026-06-13T13:39:30.000Z",
                    "cwd": "/repo",
                    "gitBranch": "main",
                    "agentSetting": "reviewer",
                    "message": {"role": "user", "content": [
                        {"type": "text", "text": "<ide_selection>noise</ide_selection>"},
                        {"type": "text", "text": "initial prompt"}
                    ]}
                })),
                value_line(json!({
                    "type": "custom-title",
                    "sessionId": session_id,
                    "customTitle": "User title"
                })),
                value_line(json!({
                    "type": "ai-title",
                    "sessionId": session_id,
                    "aiTitle": "AI title"
                })),
                value_line(json!({
                    "type": "summary",
                    "leafUuid": "u1",
                    "summary": "Tail summary"
                })),
                value_line(json!({
                    "type": "last-prompt",
                    "sessionId": session_id,
                    "lastPrompt": "recent work"
                })),
                value_line(json!({
                    "type": "tag",
                    "sessionId": session_id,
                    "tag": "bug"
                })),
                value_line(json!({
                    "type": "pr-link",
                    "sessionId": session_id,
                    "prNumber": 42,
                    "prUrl": "https://example.test/pr/42",
                    "prRepository": "owner/repo"
                })),
            ],
        );

        let meta = read_lite_metadata(&path, fs::metadata(&path).unwrap().len());
        fs::remove_file(&path).ok();

        assert_eq!(meta.first_prompt, "recent work");
        assert_eq!(meta.custom_title.as_deref(), Some("User title"));
        assert_eq!(meta.summary.as_deref(), Some("Tail summary"));
        assert_eq!(meta.tag.as_deref(), Some("bug"));
        assert_eq!(meta.git_branch.as_deref(), Some("main"));
        assert_eq!(meta.project_path.as_deref(), Some("/repo"));
        assert_eq!(meta.agent_setting.as_deref(), Some("reviewer"));
        assert_eq!(meta.pr_number, Some(42));
        assert_eq!(meta.pr_url.as_deref(), Some("https://example.test/pr/42"));
        assert_eq!(meta.pr_repository.as_deref(), Some("owner/repo"));
    }

    /// CC `sessionStorage.ts:4785-4797`: a string `prNumber` is
    /// `parseInt(…, 10) || undefined`, and only a falsy result falls back to
    /// the text after the last `"prNumber":`.
    #[test]
    fn lite_metadata_pr_number_follows_official_parse_int_branches() {
        let pr_number = |lines: &[&str]| {
            let path = temp_jsonl_path("lite-pr-number");
            write_lines(&path, lines.iter().map(|line| line.to_string()).collect());
            let meta = read_lite_metadata(&path, fs::metadata(&path).unwrap().len());
            fs::remove_file(&path).ok();
            meta.pr_number
        };
        assert_eq!(pr_number(&[r#"{"prNumber":" 77abc"}"#]), Some(77));
        // The string's 0 is falsy: the fallback reads `"0"`, which is NaN.
        assert_eq!(pr_number(&[r#"{"prNumber":"0"}"#]), None);
        assert_eq!(
            pr_number(&[r#"{"prNumber":"x"}"#, r#"{"prNumber":  42}"#]),
            Some(42)
        );
        // -5 is truthy in CC, so the later 42 is never read.
        assert_eq!(
            pr_number(&[r#"{"prNumber":"-5"}"#, r#"{"prNumber":42}"#]),
            None
        );
    }

    /// CC `sessionStoragePortable.ts:53-111` scans `"key":"` before
    /// `"key": "`, so the spaced form decides when both occur, wherever they
    /// sit. Expected values from Node and Bun.
    #[test]
    fn json_string_field_extractors_scan_pattern_by_pattern() {
        let text = r#"{"tag": "5"} {"tag":"7"} {"tag":"8"}"#;
        assert_eq!(
            extract_last_json_string_field(text, "tag").as_deref(),
            Some("5")
        );
        assert_eq!(extract_json_string_field(text, "tag").as_deref(), Some("7"));
        let text = r#"{"tag": "5"} {"tag": "6"} {"tag":"7"}"#;
        assert_eq!(
            extract_last_json_string_field(text, "tag").as_deref(),
            Some("6")
        );
        // An unterminated value ends that pattern's scan.
        let text = r#"{"tag":"a"} {"tag":"b"#;
        assert_eq!(
            extract_last_json_string_field(text, "tag").as_deref(),
            Some("a")
        );
        assert_eq!(
            extract_last_json_string_field(r#"{"tag":"a\"b"}"#, "tag").as_deref(),
            Some("a\"b")
        );
    }

    /// CC `sessionStoragePortable.ts:39-46` `unescapeJsonString`: JSON.parse
    /// keeps a lone surrogate (`"t\ud83d"` has length 2, Node and Bun, oracle
    /// `generators/lone_surrogate_oracle.mjs`); a Rust String holds U+FFFD.
    /// An escape JSON.parse rejects returns the raw text.
    #[test]
    fn unescape_json_string_matches_official_lone_surrogate_and_bad_escape() {
        assert_eq!(
            extract_last_json_string_field(r#"{"customTitle":"t\ud83d"}"#, "customTitle")
                .as_deref(),
            Some("t\u{fffd}")
        );
        assert_eq!(unescape_json_string(r"a\x"), r"a\x");
    }

    #[test]
    fn leaf_uuid_walks_terminal_attachment_to_user_assistant_ancestor() {
        let session = build_session(vec![
            json!({
                "type": "user",
                "uuid": "u1",
                "parentUuid": null,
                "timestamp": "2026-06-13T13:39:30.000Z",
                "message": {"role": "user", "content": "hello"}
            }),
            json!({
                "type": "assistant",
                "uuid": "a1",
                "parentUuid": "u1",
                "timestamp": "2026-06-13T13:39:31.000Z",
                "message": {"role": "assistant", "content": [{"type": "text", "text": "hi"}]}
            }),
            json!({
                "type": "attachment",
                "uuid": "att1",
                "parentUuid": "a1",
                "timestamp": "2026-06-13T13:39:32.000Z",
                "attachment": {"type": "file", "content": "note"}
            }),
        ]);

        assert!(session.leaf_uuids.contains("a1"));
        assert!(!session.leaf_uuids.contains("att1"));
        assert_eq!(get_latest_leaf_uuid(&session).as_deref(), Some("a1"));
        assert_eq!(
            uuids(&build_conversation_chain(&session, "a1")),
            vec!["u1", "a1"]
        );
    }

    #[test]
    fn load_session_structured_keeps_only_last_large_attribution_snapshot_like_official() {
        let path = temp_jsonl_path("attr-snapshot-large");
        let session_id = "attr-large-session";
        let root = Uuid::new_v4().to_string();
        let after = Uuid::new_v4().to_string();
        let large_content = "x".repeat((SKIP_PRECOMPACT_THRESHOLD as usize) + 1024);
        write_lines(
            &path,
            vec![
                transcript_line(
                    None,
                    "user",
                    &root,
                    "2026-06-13T13:39:30.000Z",
                    session_id,
                    &large_content,
                ),
                value_line(json!({
                    "type": "attribution-snapshot",
                    "messageId": "first-message",
                    "attribution": {"value": "first"}
                })),
                transcript_line(
                    Some(&root),
                    "assistant",
                    &after,
                    "2026-06-13T13:39:31.000Z",
                    session_id,
                    "after",
                ),
                value_line(json!({
                    "type": "attribution-snapshot",
                    "messageId": "last-message",
                    "attribution": {"value": "last"}
                })),
            ],
        );

        let session = load_session_structured_from_path(&path);
        fs::remove_file(&path).ok();

        assert_eq!(session.attribution_snapshots.len(), 1);
        assert_eq!(
            session.attribution_snapshots[0]
                .get("messageId")
                .and_then(|value| value.as_str()),
            Some("last-message")
        );
    }

    #[test]
    fn load_session_structured_truncates_large_compact_boundary_and_restores_metadata() {
        let path = temp_jsonl_path("compact-large");
        let session_id = "compact-large-session";
        let before = Uuid::new_v4().to_string();
        let after = Uuid::new_v4().to_string();
        let large_content = "x".repeat((SKIP_PRECOMPACT_THRESHOLD as usize) + 1024);
        write_lines(
            &path,
            vec![
                value_line(json!({
                    "type": "custom-title",
                    "sessionId": session_id,
                    "customTitle": "Pre-boundary title"
                })),
                value_line(json!({
                    "type": "tag",
                    "sessionId": session_id,
                    "tag": "resume-large"
                })),
                transcript_line(
                    None,
                    "user",
                    &before,
                    "2026-06-13T13:39:30.000Z",
                    session_id,
                    &large_content,
                ),
                value_line(json!({
                    "type": "system",
                    "uuid": Uuid::new_v4().to_string(),
                    "parentUuid": before,
                    "sessionId": session_id,
                    "timestamp": "2026-06-13T13:39:31.000Z",
                    "subtype": SUBTYPE_COMPACT_BOUNDARY,
                    "message": {"role": "system", "content": "compact"}
                })),
                transcript_line(
                    None,
                    "user",
                    &after,
                    "2026-06-13T13:39:32.000Z",
                    session_id,
                    "after boundary",
                ),
            ],
        );

        let session = load_session_structured_from_path(&path);
        fs::remove_file(&path).ok();

        assert!(!session.messages.contains_key(&before));
        assert!(session.messages.contains_key(&after));
        assert_eq!(
            session.custom_titles.get(session_id).map(String::as_str),
            Some("Pre-boundary title")
        );
        assert_eq!(
            session.tags.get(session_id).map(String::as_str),
            Some("resume-large")
        );
    }

    #[test]
    fn transcript_read_keeps_preserved_segment_large_buffer_before_chain_drop() {
        let path = temp_jsonl_path("preserved-large");
        let session_id = "preserved-large-session";
        let root = Uuid::new_v4().to_string();
        let dead = Uuid::new_v4().to_string();
        let live = Uuid::new_v4().to_string();
        let large_dead_content = "x".repeat((SKIP_PRECOMPACT_THRESHOLD as usize) + 1024);
        write_lines(
            &path,
            vec![
                transcript_line(
                    None,
                    "user",
                    &root,
                    "2026-06-13T13:39:30.000Z",
                    session_id,
                    "root",
                ),
                transcript_line(
                    Some(&root),
                    "assistant",
                    &dead,
                    "2026-06-13T13:39:31.000Z",
                    session_id,
                    &large_dead_content,
                ),
                value_line(json!({
                    "type": "system",
                    "uuid": Uuid::new_v4().to_string(),
                    "parentUuid": dead,
                    "sessionId": session_id,
                    "timestamp": "2026-06-13T13:39:32.000Z",
                    "subtype": SUBTYPE_COMPACT_BOUNDARY,
                    "compactMetadata": {
                        "preservedSegment": {
                            "headUuid": root,
                            "tailUuid": dead,
                            "anchorUuid": root
                        }
                    },
                    "message": {"role": "system", "content": "compact"}
                })),
                transcript_line(
                    Some(&root),
                    "assistant",
                    &live,
                    "2026-06-13T13:39:33.000Z",
                    session_id,
                    "live",
                ),
            ],
        );

        let entries =
            crate::utils::json::parse_jsonl(&read_transcript_for_parse(&path).unwrap().buf);
        fs::remove_file(&path).ok();
        let parsed_uuids = uuids(&entries);

        assert!(parsed_uuids.contains(&root.as_str()));
        assert!(parsed_uuids.contains(&dead.as_str()));
        assert!(parsed_uuids.contains(&live.as_str()));
    }

    #[test]
    fn load_session_structured_drops_large_dead_fork_before_parse_like_official() {
        let path = temp_jsonl_path("dead-fork-large");
        let session_id = "dead-fork-large-session";
        let root = Uuid::new_v4().to_string();
        let dead = Uuid::new_v4().to_string();
        let live = Uuid::new_v4().to_string();
        let large_dead_content = "x".repeat((SKIP_PRECOMPACT_THRESHOLD as usize) + 1024);
        write_lines(
            &path,
            vec![
                transcript_line(
                    None,
                    "user",
                    &root,
                    "2026-06-13T13:39:30.000Z",
                    session_id,
                    "root",
                ),
                transcript_line(
                    Some(&root),
                    "assistant",
                    &dead,
                    "2026-06-13T13:39:31.000Z",
                    session_id,
                    &large_dead_content,
                ),
                transcript_line(
                    Some(&root),
                    "assistant",
                    &live,
                    "2026-06-13T13:39:32.000Z",
                    session_id,
                    "live",
                ),
            ],
        );

        let raw_entries =
            crate::utils::json::parse_jsonl(&read_transcript_for_parse(&path).unwrap().buf);
        let session = load_session_structured_from_path(&path);
        fs::remove_file(&path).ok();
        let chain = build_conversation_chain(&session, &live);

        assert_eq!(uuids(&raw_entries), vec![root.as_str(), live.as_str()]);
        assert!(!session.messages.contains_key(&dead));
        assert_eq!(uuids(&chain), vec![root.as_str(), live.as_str()]);
    }

    /// CC `:3536-3571`: a truthy `CLAUDE_CODE_DISABLE_PRECOMPACT_SKIP` means
    /// "load everything, skip nothing", so a large file is read whole too.
    #[test]
    fn disabled_precompact_skip_reads_a_large_file_whole() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let large = "x".repeat(SKIP_PRECOMPACT_THRESHOLD as usize + 1024);
        let lines = || {
            vec![
                line_at(None, "user", "u0", 1, &large),
                boundary_at("b1", Some("u0"), 2, None),
                line_at(Some("b1"), "user", "s1", 3, "summary"),
            ]
        };
        let truncated = load_lines("loader-skip-on", lines());
        let _skip = EnvVarGuard::set("CLAUDE_CODE_DISABLE_PRECOMPACT_SKIP", "1");
        let whole = load_lines("loader-skip-off", lines());

        assert_eq!(order(&truncated), vec!["b1", "s1"]);
        assert_eq!(order(&whole), vec!["u0", "b1", "s1"]);
    }

    /// CC `sessionStoragePortable.ts:635-638`: the quoted marker must START
    /// within the first 256 bytes of its line (it may end past them). The bulk
    /// sits on the live chain so `walkChainBeforeParse` keeps the small dead
    /// prefix (it drops dead bytes only when they are at least half).
    #[test]
    fn large_file_boundary_marker_counts_by_where_it_starts() {
        let large = "x".repeat(SKIP_PRECOMPACT_THRESHOLD as usize + 1024);
        let padded_boundary = |marker_start: usize| {
            // `{"type":"system","pad":"` is 24 bytes and `","subtype":` 12.
            let pad = "p".repeat(marker_start - 36);
            let line = format!(
                r#"{{"type":"system","pad":"{pad}","subtype":"compact_boundary","parentUuid":null,"uuid":"b1","timestamp":"2026-10-31T00:00:02.000Z","sessionId":"loader-session"}}"#
            );
            assert_eq!(
                find_bytes(line.as_bytes(), COMPACT_BOUNDARY_MARKER, 0),
                Some(marker_start)
            );
            line
        };
        let load = |marker_start: usize| {
            load_lines(
                "loader-marker-window",
                vec![
                    line_at(None, "user", "u0", 1, "small"),
                    padded_boundary(marker_start),
                    line_at(Some("b1"), "user", "s1", 3, &large),
                ],
            )
        };

        assert_eq!(order(&load(255)), vec!["b1", "s1"]);
        assert_eq!(order(&load(256)), vec!["u0", "b1", "s1"]);
    }

    /// CC `sessionStoragePortable.ts:571-611` and `:699-715`: a boundary line
    /// across the 1 MB chunk seam whose carry is at least an
    /// attribution-snapshot prefix (30 bytes) long is checked only when it
    /// starts with `{"type":"system"` (CC's boundaries start with
    /// `{"parentUuid":`), and the final line without a newline is not checked;
    /// neither truncates, and without a preserved segment nothing is pruned
    /// after parsing either. A shorter carry is scanned joined with the chunk,
    /// where the boundary truncates. The bulk sits on the live chain, so
    /// `walkChainBeforeParse` drops nothing.
    #[test]
    fn large_file_boundary_across_the_seam_or_on_the_last_line_does_not_truncate() {
        let probe = line_at(None, "user", "u0", 1, "");
        let boundary = boundary_at("b1", Some("u0"), 2, None);
        assert!(
            boundary.len() > 100,
            "the boundary line must cross the seam"
        );
        let across_seam = |carry_len: usize| {
            let content_len = TRANSCRIPT_READ_CHUNK_SIZE - carry_len - (probe.len() + 1);
            load_lines(
                "loader-seam",
                vec![
                    line_at(None, "user", "u0", 1, &"x".repeat(content_len)),
                    boundary.clone(),
                    line_at(Some("b1"), "user", "s1", 3, "summary"),
                    line_at(
                        Some("s1"),
                        "assistant",
                        "a1",
                        4,
                        &"y".repeat(SKIP_PRECOMPACT_THRESHOLD as usize),
                    ),
                ],
            )
        };
        for carry_len in [20, 29] {
            assert_eq!(order(&across_seam(carry_len)), vec!["b1", "s1", "a1"]);
        }
        for carry_len in [30, 100] {
            assert_eq!(order(&across_seam(carry_len)), vec!["u0", "b1", "s1", "a1"]);
        }

        let path = temp_jsonl_path("loader-last-line");
        let small = line_at(None, "user", "u0", 1, "small");
        let large_boundary = value_line(json!({
            "parentUuid": null,
            "logicalParentUuid": "u0",
            "type": "system",
            "subtype": SUBTYPE_COMPACT_BOUNDARY,
            "content": "x".repeat(SKIP_PRECOMPACT_THRESHOLD as usize + 1024),
            "uuid": "b1",
            "timestamp": "2026-10-31T00:00:02.000Z",
            "sessionId": "loader-session",
        }));
        fs::write(&path, format!("{small}\n{large_boundary}")).unwrap();
        let last_line = load_session_structured_from_path(&path);
        fs::remove_file(&path).ok();
        assert_eq!(order(&last_line), vec!["u0", "b1"]);
    }

    /// CC `:3113-3224` and `:3581-3612`: the pre-boundary scan keeps any line
    /// holding a metadata marker, but those lines only fill the session-scoped
    /// maps; a message that merely contains `"type":"tag"` stays out.
    #[test]
    fn pre_boundary_metadata_lines_fill_only_session_metadata() {
        let session = load_lines(
            "loader-prepass",
            vec![
                value_line(json!({
                    "parentUuid": null, "type": "user", "uuid": "u0",
                    "timestamp": "2026-10-31T00:00:01.000Z", "sessionId": "loader-session",
                    "message": {"role": "user", "content": [{"type": "tag", "tag": "inside a message"}]}
                })),
                value_line(
                    json!({"type": "custom-title", "sessionId": "loader-session", "customTitle": "Kept"}),
                ),
                line_at(
                    Some("u0"),
                    "assistant",
                    "a0",
                    2,
                    &"x".repeat(SKIP_PRECOMPACT_THRESHOLD as usize + 1024),
                ),
                boundary_at("b1", Some("a0"), 3, None),
                line_at(Some("b1"), "user", "s1", 4, "summary"),
            ],
        );

        assert_eq!(order(&session), vec!["b1", "s1"]);
        assert_eq!(
            session
                .custom_titles
                .get("loader-session")
                .map(String::as_str),
            Some("Kept")
        );
    }

    /// A compact boundary the way CC writes it (`sessionStorage.ts:1039-1041`):
    /// a root whose `logicalParentUuid` keeps the message before it.
    fn boundary_line(
        uuid: &str,
        logical_parent: Option<&str>,
        timestamp: &str,
        session_id: &str,
        preserved_segment: Option<Value>,
    ) -> String {
        let mut metadata = json!({"trigger": "auto", "preTokens": 1000});
        if let Some(segment) = preserved_segment {
            metadata["preservedSegment"] = segment;
        }
        value_line(json!({
            "parentUuid": null,
            "logicalParentUuid": logical_parent,
            "type": "system",
            "subtype": SUBTYPE_COMPACT_BOUNDARY,
            "content": "Conversation compacted",
            "uuid": uuid,
            "timestamp": timestamp,
            "sessionId": session_id,
            "compactMetadata": metadata,
        }))
    }

    fn line_at(parent: Option<&str>, kind: &str, uuid: &str, second: u32, content: &str) -> String {
        transcript_line(
            parent,
            kind,
            uuid,
            &format!("2026-10-31T00:00:{second:02}.000Z"),
            "loader-session",
            content,
        )
    }

    fn boundary_at(
        uuid: &str,
        logical_parent: Option<&str>,
        second: u32,
        segment: Option<Value>,
    ) -> String {
        boundary_line(
            uuid,
            logical_parent,
            &format!("2026-10-31T00:00:{second:02}.000Z"),
            "loader-session",
            segment,
        )
    }

    fn load_lines(label: &str, lines: Vec<String>) -> LoadedSession {
        let path = temp_jsonl_path(label);
        write_lines(&path, lines);
        let session = load_session_structured_from_path(&path);
        fs::remove_file(&path).ok();
        session
    }

    fn order(session: &LoadedSession) -> Vec<&str> {
        session.message_order.iter().map(String::as_str).collect()
    }

    /// CC writes `"ab\ud83d"` when it cuts a tool output inside an emoji, and
    /// `JSON.parse` reads it back: the message stays on the parent chain.
    /// Before, serde rejected the line and the chain broke at it.
    #[test]
    fn session_load_matches_official_lone_surrogate_message_on_the_chain() {
        let cut =
            line_at(Some("u1"), "assistant", "a1", 2, "CUT_HERE").replace("CUT_HERE", r"ab\ud83d");
        let session = load_lines(
            "loader-lone-surrogate",
            vec![
                line_at(None, "user", "u1", 1, "first"),
                cut,
                line_at(Some("a1"), "user", "u2", 3, "next"),
            ],
        );
        assert_eq!(order(&session), vec!["u1", "a1", "u2"]);
    }

    /// CC `loadTranscriptFile` reads a small file whole, puts the boundary in
    /// the map, and `applyPreservedSegmentRelinks` returns at once without a
    /// preserved segment (`:1865-1866`): the pre-boundary history and its
    /// metadata stay; the chain from the new leaf starts at the boundary.
    #[test]
    fn small_file_without_preserved_segment_keeps_history_and_roots_the_chain_at_the_boundary() {
        let session = load_lines(
            "loader-no-seg",
            vec![
                value_line(json!({
                    "type": "custom-title",
                    "sessionId": "loader-session",
                    "customTitle": "Before compaction"
                })),
                line_at(None, "user", "u1", 1, "first"),
                line_at(Some("u1"), "assistant", "a1", 2, "reply"),
                boundary_at("b1", Some("a1"), 3, None),
                line_at(Some("b1"), "user", "s1", 4, "summary"),
                line_at(Some("s1"), "assistant", "a2", 5, "after"),
            ],
        );

        assert_eq!(order(&session), vec!["u1", "a1", "b1", "s1", "a2"]);
        assert_eq!(
            session
                .custom_titles
                .get("loader-session")
                .map(String::as_str),
            Some("Before compaction")
        );
        assert!(session.leaf_uuids.contains("a1") && session.leaf_uuids.contains("a2"));
        assert_eq!(get_latest_leaf_uuid(&session).as_deref(), Some("a2"));
        assert_eq!(
            uuids(&build_conversation_chain(&session, "a2")),
            vec!["b1", "s1", "a2"]
        );
    }

    /// CC `:1905-1955`: a live segment relinks its head to the anchor and the
    /// anchor's other children to the tail, zeroes the preserved assistants'
    /// four stale usage counts (the rest of usage stays), and deletes what is
    /// physically before the last boundary and not preserved, an earlier
    /// boundary included.
    #[test]
    fn live_preserved_segment_relinks_zeroes_usage_in_place_and_prunes_the_rest() {
        let mut tail =
            serde_json::from_str::<Value>(&line_at(Some("k1"), "assistant", "k2", 6, "kept"))
                .unwrap();
        tail["message"]["usage"] = json!({
            "input_tokens": 500,
            "cache_creation": {"ephemeral_5m_input_tokens": 3},
            "output_tokens": 20,
            "cache_creation_input_tokens": 5,
            "cache_read_input_tokens": 7,
            "service_tier": "standard"
        });
        let session = load_lines(
            "loader-live-seg",
            vec![
                line_at(None, "user", "u0", 1, "old"),
                line_at(Some("u0"), "assistant", "a0", 2, "old reply"),
                boundary_at("b0", Some("a0"), 3, None),
                line_at(Some("b0"), "user", "s0", 4, "first summary"),
                line_at(Some("s0"), "user", "k1", 5, "kept question"),
                value_line(tail),
                boundary_at(
                    "b1",
                    Some("k2"),
                    7,
                    Some(json!({"headUuid": "k1", "tailUuid": "k2", "anchorUuid": "s1"})),
                ),
                line_at(Some("b1"), "user", "s1", 8, "second summary"),
                line_at(Some("s1"), "user", "n1", 9, "raced onto the anchor"),
            ],
        );

        assert_eq!(order(&session), vec!["k1", "k2", "b1", "s1", "n1"]);
        assert_eq!(session.messages["k1"]["parentUuid"], "s1");
        assert_eq!(session.messages["n1"]["parentUuid"], "k2");
        // Compared as text: `Value`'s `==` ignores key order, and the spread
        // keeps each key where it was.
        assert_eq!(
            serde_json::to_string(&session.messages["k2"]["message"]["usage"]).unwrap(),
            r#"{"input_tokens":0,"cache_creation":{"ephemeral_5m_input_tokens":3},"output_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"service_tier":"standard"}"#
        );
        assert_eq!(
            uuids(&build_conversation_chain(&session, "n1")),
            vec!["b1", "s1", "k1", "k2", "n1"]
        );
    }

    /// CC `:1868-1870`: a boundary without a segment after the one with it
    /// makes the segment stale; nothing is relinked and everything before the
    /// absolute last boundary goes.
    #[test]
    fn stale_preserved_segment_prunes_everything_before_the_last_boundary() {
        let session = load_lines(
            "loader-stale-seg",
            vec![
                line_at(None, "user", "u0", 1, "old"),
                boundary_at(
                    "b1",
                    Some("u0"),
                    2,
                    Some(json!({"headUuid": "u0", "tailUuid": "u0", "anchorUuid": "s1"})),
                ),
                line_at(Some("b1"), "user", "s1", 3, "first summary"),
                boundary_at("b2", Some("s1"), 4, None),
                line_at(Some("b2"), "user", "s2", 5, "second summary"),
            ],
        );

        assert_eq!(order(&session), vec!["b2", "s2"]);
    }

    /// CC `:1874-1902`: every step of the tail→head walk, the head included,
    /// must be a message in the map; when it is not, nothing is relinked or
    /// pruned and `tengu_relink_walk_broken` is logged. A head equal to a
    /// missing tail is such a break.
    #[test]
    fn broken_preserved_segment_walk_changes_nothing() {
        let session = load_lines(
            "loader-broken-seg",
            vec![
                line_at(None, "user", "u0", 1, "old"),
                boundary_at(
                    "b1",
                    Some("u0"),
                    2,
                    Some(json!({"headUuid": "ghost", "tailUuid": "ghost", "anchorUuid": "s1"})),
                ),
                line_at(Some("b1"), "user", "s1", 3, "summary"),
            ],
        );

        assert_eq!(order(&session), vec!["u0", "b1", "s1"]);
        let events = crate::services::analytics::queued_events_for_test();
        let broken = events
            .iter()
            .rev()
            .find(|(name, _)| name == "tengu_relink_walk_broken")
            .expect("broken walk is logged");
        assert_eq!(
            broken.1,
            json!({
                "tailInTranscript": false,
                "headInTranscript": false,
                "anchorInTranscript": true,
                "walkSteps": 0,
                "transcriptSize": 3
            })
        );
    }

    /// CC `:1928-1937`: a preserved assistant without usage gets the four
    /// counts appended at the end of its message, in the spread's order.
    #[test]
    fn preserved_assistant_without_usage_gets_the_four_counts_appended() {
        let session = load_lines(
            "loader-seg-no-usage",
            vec![
                line_at(None, "assistant", "k1", 1, "kept"),
                boundary_at(
                    "b1",
                    Some("k1"),
                    2,
                    Some(json!({"headUuid": "k1", "tailUuid": "k1", "anchorUuid": "s1"})),
                ),
                line_at(Some("b1"), "user", "s1", 3, "summary"),
            ],
        );

        let message = session.messages["k1"]["message"].as_object().unwrap();
        assert_eq!(message.keys().last().map(String::as_str), Some("usage"));
        assert_eq!(
            serde_json::to_string(&message["usage"]).unwrap(),
            r#"{"input_tokens":0,"output_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}"#
        );
    }

    /// CC `:1857-1902` reads the segment as a JS value: any truthy
    /// `preservedSegment` is a segment, whatever fields it lacks. One with no
    /// tail (or a string, with no fields at all) is a broken walk: nothing is
    /// relinked or pruned, and the break is logged.
    #[test]
    fn truthy_preserved_segment_without_its_fields_is_a_broken_walk() {
        let lines = |segment: Value| {
            vec![
                line_at(None, "user", "u0", 1, "old"),
                boundary_at("b1", Some("u0"), 2, Some(segment)),
                line_at(Some("b1"), "user", "s1", 3, "summary"),
            ]
        };
        let last_broken_walk = || {
            crate::services::analytics::queued_events_for_test()
                .into_iter()
                .rev()
                .find(|(name, _)| name == "tengu_relink_walk_broken")
                .map(|(_, metadata)| metadata)
        };

        let head_only = load_lines("loader-seg-head-only", lines(json!({"headUuid": "u0"})));
        assert_eq!(order(&head_only), vec!["u0", "b1", "s1"]);
        assert_eq!(
            last_broken_walk(),
            Some(json!({
                "tailInTranscript": false,
                "headInTranscript": true,
                "anchorInTranscript": false,
                "walkSteps": 0,
                "transcriptSize": 3
            }))
        );

        let string = load_lines("loader-seg-string", lines(json!("x")));
        assert_eq!(order(&string), vec!["u0", "b1", "s1"]);
        assert_eq!(
            last_broken_walk(),
            Some(json!({
                "tailInTranscript": false,
                "headInTranscript": false,
                "anchorInTranscript": false,
                "walkSteps": 0,
                "transcriptSize": 3
            }))
        );
    }

    /// The JS Map's `set`: a repeated uuid keeps its first position and takes
    /// the last value.
    #[test]
    fn repeated_uuid_keeps_its_first_position_and_its_last_value() {
        let session = load_lines(
            "loader-duplicate",
            vec![
                line_at(None, "user", "u1", 1, "first"),
                line_at(Some("u1"), "assistant", "a1", 2, "reply"),
                line_at(None, "user", "u1", 3, "second"),
            ],
        );

        assert_eq!(order(&session), vec!["u1", "a1"]);
        assert_eq!(session.messages["u1"]["message"]["content"], "second");
    }

    /// CC `:3658-3693`: session-scoped entries need a truthy `sessionId`,
    /// write their value as given (a later entry without it clears the key;
    /// `pr-link` sets all three together; a `null` worktree state stays), and
    /// a falsy `agentId` keys a content replacement by session.
    #[test]
    fn session_metadata_entries_follow_official_truthiness_and_overwrites() {
        let session = load_lines(
            "loader-metadata",
            vec![
                value_line(
                    json!({"type": "custom-title", "sessionId": "loader-session", "customTitle": "A"}),
                ),
                value_line(json!({"type": "custom-title", "sessionId": "loader-session"})),
                value_line(json!({"type": "tag", "sessionId": "", "tag": "ignored"})),
                value_line(json!({
                    "type": "pr-link", "sessionId": "loader-session",
                    "prNumber": 7, "prUrl": "https://example.test/pr/7", "prRepository": "o/r"
                })),
                value_line(
                    json!({"type": "pr-link", "sessionId": "loader-session", "prNumber": 8}),
                ),
                value_line(
                    json!({"type": "worktree-state", "sessionId": "loader-session", "worktreeSession": null}),
                ),
                value_line(json!({
                    "type": "content-replacement", "sessionId": "loader-session", "agentId": "",
                    "replacements": [{"kind": "tool-result", "toolUseId": "t1"}]
                })),
            ],
        );

        assert!(!session.custom_titles.contains_key("loader-session"));
        assert!(session.tags.is_empty());
        assert_eq!(session.pr_numbers.get("loader-session"), Some(&8));
        assert!(!session.pr_urls.contains_key("loader-session"));
        assert!(!session.pr_repositories.contains_key("loader-session"));
        assert_eq!(
            session.worktree_states.get("loader-session"),
            Some(&Value::Null)
        );
        assert_eq!(session.content_replacements["loader-session"].len(), 1);
        assert!(session.agent_content_replacements.is_empty());
    }

    /// CC `parseJSONL` on a Buffer: the BOM is stripped and invalid UTF-8
    /// decodes lossily, so neither loses a line (the whole-file string read
    /// this replaced loaded nothing on one bad byte).
    #[test]
    fn small_file_with_bom_and_invalid_utf8_loses_no_line() {
        let path = temp_jsonl_path("loader-lossy");
        let mut bytes = b"\xef\xbb\xbf".to_vec();
        bytes.extend_from_slice(line_at(None, "user", "u1", 1, "first").as_bytes());
        bytes.push(b'\n');
        let second = line_at(Some("u1"), "assistant", "a1", 2, "bad BYTE here").into_bytes();
        let marker = find_bytes(&second, b"BYTE", 0).unwrap();
        bytes.extend_from_slice(&second[..marker]);
        bytes.push(0xff);
        bytes.extend_from_slice(&second[marker + 4..]);
        bytes.push(b'\n');
        fs::write(&path, &bytes).unwrap();
        let session = load_session_structured_from_path(&path);
        fs::remove_file(&path).ok();

        assert_eq!(order(&session), vec!["u1", "a1"]);
        assert_eq!(
            session.messages["a1"]["message"]["content"],
            "bad \u{fffd} here"
        );
    }

    /// CC `getSessionMessages` (`:3842-3846`) is every key of the loaded map:
    /// the compact boundary and the history before it count as recorded, so
    /// replaying a history that still holds the old boundary (a later
    /// "Summarize from here" keeps it) does not write it again.
    #[test]
    fn session_message_set_holds_the_boundary_and_the_history_before_it() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!("cometix-loader-set-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let session_id = Uuid::new_v4().to_string();
        let previous_id = crate::bootstrap::state::get_session_id();
        let previous_dir = crate::bootstrap::state::get_session_project_dir();
        crate::bootstrap::state::switch_session(&session_id, Some(root.clone()));
        write_lines(
            &root.join(format!("{session_id}.jsonl")),
            vec![
                line_at(None, "user", "u1", 1, "before"),
                boundary_at("b1", Some("u1"), 2, None),
                line_at(Some("b1"), "user", "s1", 3, "summary"),
            ],
        );
        clear_session_messages_cache();
        let recorded =
            ["u1", "b1", "s1"].map(|uuid| does_message_exist_in_session(&session_id, uuid));
        clear_session_messages_cache();
        crate::bootstrap::state::switch_session(previous_id, previous_dir);
        fs::remove_dir_all(&root).ok();

        assert_eq!(recorded, [true, true, true]);
    }

    /// An in-session compaction, then "Summarize from here" on a message after
    /// it, written through `recordTranscript` and resumed from the file. The
    /// 'from' history is `[B2, ...kept, ...summary]` (`REPL.tsx:6963-6973`)
    /// with B2's preserved segment anchored on B2 itself (`compact.ts:1077-1081`);
    /// `postCompactCleanup` drops the message-set cache before it is recorded.
    /// The reloaded set holds the old boundary B1, so it is not written again
    /// (`sessionStorage.ts:1416-1430`), and the loader relinks the kept
    /// segment under B2 and prunes the rest (`:1839-1956`).
    #[test]
    fn summarize_from_here_after_compaction_records_once_and_resumes_cc_chain() {
        use crate::types::message::{CompactMetadata, Message, SystemMessage};
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root = std::env::temp_dir().join(format!("cometix-loader-c4-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let session_id = Uuid::new_v4().to_string();
        let previous_id = crate::bootstrap::state::get_session_id();
        let previous_dir = crate::bootstrap::state::get_session_project_dir();
        crate::bootstrap::state::switch_session(&session_id, Some(root.clone()));
        clear_session_metadata();
        clear_session_messages_cache();
        let user = |text: &str| {
            Message::User(crate::utils::messages::create_user_message(
                text.to_string(),
            ))
        };
        let (u0, a0) = (user("u0"), user("a0"));
        let b1 = Message::System(SystemMessage::compact_boundary(None));
        let s1 = user("summary 1");
        let (m1, m2) = (user("m1"), user("m2"));
        let mut b2 = SystemMessage::compact_boundary(None);
        let b2_uuid = Message::System(b2.clone()).uuid().to_string();
        if let SystemMessage::CompactBoundary {
            compact_metadata, ..
        } = &mut b2
        {
            *compact_metadata = Some(CompactMetadata {
                direction: Some("from".to_string()),
                preserved_segment: Some(json!({
                    "headUuid": b1.uuid(), "anchorUuid": b2_uuid, "tailUuid": s1.uuid(),
                })),
                ..CompactMetadata::default()
            });
        }
        let b2 = Message::System(b2);
        let summary_b = user("summary B");
        let record = |messages: &[Message]| {
            record_typed_messages_with_team(messages, None, None).unwrap();
            futures::executor::block_on(flush_session_storage()).unwrap();
        };
        record(&[u0.clone(), a0.clone()]);
        record(&[b1.clone(), s1.clone()]);
        record(&[b1.clone(), s1.clone(), m1.clone(), m2.clone()]);
        clear_session_messages_cache();
        record(&[b2.clone(), b1.clone(), s1.clone(), summary_b.clone()]);

        let path = root.join(format!("{session_id}.jsonl"));
        let rows = crate::utils::json::parse_jsonl(&fs::read(&path).unwrap());
        clear_session_messages_cache();
        clear_session_metadata();
        let loaded = load_session_structured_from_path(&path);
        let chain = get_latest_leaf_uuid(&loaded)
            .map(|leaf| build_conversation_chain(&loaded, &leaf))
            .unwrap_or_default();
        crate::bootstrap::state::switch_session(previous_id, previous_dir);
        fs::remove_dir_all(&root).ok();

        let written = |uuid: &str| rows.iter().filter(|row| row["uuid"] == uuid).count();
        assert_eq!(written(b1.uuid()), 1, "the old boundary is written once");
        assert_eq!(written(s1.uuid()), 1);
        let summary_row = rows.iter().find(|row| row["uuid"] == summary_b.uuid());
        assert_eq!(summary_row.unwrap()["parentUuid"], b2_uuid.as_str());
        assert_eq!(loaded.messages[b1.uuid()]["parentUuid"], b2_uuid.as_str());
        assert_eq!(loaded.messages[summary_b.uuid()]["parentUuid"], s1.uuid());
        assert_eq!(
            chain
                .iter()
                .map(|m| m["uuid"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec![b2_uuid.as_str(), b1.uuid(), s1.uuid(), summary_b.uuid()]
        );
        for pruned in [&u0, &a0, &m1, &m2] {
            assert!(!loaded.messages.contains_key(pruned.uuid()));
        }
    }

    #[test]
    fn load_session_structured_bridges_legacy_progress_entries_like_official() {
        let session_id = "progress-bridge-session";
        let path = std::env::temp_dir().join(format!(
            "cometix-session-progress-bridge-{}.jsonl",
            Uuid::new_v4()
        ));
        let entries = vec![
            json!({
                "type": "user",
                "uuid": "u1",
                "parentUuid": null,
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:39:30.000Z",
                "message": {"role": "user", "content": "start"}
            }),
            json!({
                "type": "progress",
                "uuid": "p1",
                "parentUuid": "u1",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:39:31.000Z",
                "data": {"type": "bash_progress"}
            }),
            json!({
                "type": "progress",
                "uuid": "p2",
                "parentUuid": "p1",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:39:32.000Z",
                "data": {"type": "bash_progress"}
            }),
            json!({
                "type": "assistant",
                "uuid": "a1",
                "parentUuid": "p2",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:39:33.000Z",
                "message": {"role": "assistant", "content": [{"type": "text", "text": "done"}]}
            }),
            json!({
                "type": "user",
                "uuid": "u2",
                "parentUuid": "a1",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:39:34.000Z",
                "message": {"role": "user", "content": "next"}
            }),
        ];
        let contents = entries
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&path, format!("{contents}\n")).unwrap();

        let session = load_session_structured_from_path(&path);
        let _ = fs::remove_file(&path);

        assert!(!session.messages.contains_key("p1"));
        assert!(!session.messages.contains_key("p2"));
        assert_eq!(
            session
                .messages
                .get("a1")
                .and_then(|message| message.get("parentUuid"))
                .and_then(Value::as_str),
            Some("u1")
        );
        assert_eq!(
            uuids(&build_conversation_chain(&session, "u2")),
            vec!["u1", "a1", "u2"]
        );
    }

    #[test]
    fn load_session_structured_applies_snip_removals_and_relinks_survivors() {
        let session_id = "snip-removal-session";
        let path = std::env::temp_dir().join(format!(
            "cometix-session-snip-removal-{}.jsonl",
            Uuid::new_v4()
        ));
        let entries = vec![
            json!({
                "type": "user",
                "uuid": "u1",
                "parentUuid": null,
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:38:30.000Z",
                "message": {"role": "user", "content": "start"}
            }),
            json!({
                "type": "assistant",
                "uuid": "a1",
                "parentUuid": "u1",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:38:31.000Z",
                "message": {"role": "assistant", "content": [{"type": "text", "text": "keep"}]}
            }),
            json!({
                "type": "user",
                "uuid": "u-removed",
                "parentUuid": "a1",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:38:32.000Z",
                "message": {"role": "user", "content": "remove user"}
            }),
            json!({
                "type": "assistant",
                "uuid": "a-removed",
                "parentUuid": "u-removed",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:38:33.000Z",
                "message": {"role": "assistant", "content": [{"type": "text", "text": "remove assistant"}]}
            }),
            json!({
                "type": "user",
                "uuid": "u2",
                "parentUuid": "a-removed",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:38:34.000Z",
                "message": {"role": "user", "content": "survivor"}
            }),
            json!({
                "type": "system",
                "uuid": "snip-boundary",
                "parentUuid": "u2",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:38:35.000Z",
                "subtype": "snip_boundary",
                "snipMetadata": {"removedUuids": ["u-removed", "a-removed"]},
                "message": {"role": "system", "content": "snipped"}
            }),
            json!({
                "type": "user",
                "uuid": "u3",
                "parentUuid": "snip-boundary",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:38:36.000Z",
                "message": {"role": "user", "content": "next"}
            }),
        ];
        let contents = entries
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&path, format!("{contents}\n")).unwrap();

        let session = load_session_structured_from_path(&path);
        let _ = fs::remove_file(&path);

        assert!(!session.messages.contains_key("u-removed"));
        assert!(!session.messages.contains_key("a-removed"));
        assert_eq!(
            session
                .messages
                .get("u2")
                .and_then(|message| message.get("parentUuid"))
                .and_then(Value::as_str),
            Some("a1")
        );
        assert_eq!(
            uuids(&build_conversation_chain(&session, "u3")),
            vec!["u1", "a1", "u2", "snip-boundary", "u3"]
        );
    }

    #[test]
    fn build_conversation_chain_recovers_parallel_tool_result_sibling() {
        let session = build_session(vec![
            json!({
                "type": "assistant",
                "uuid": "a1",
                "parentUuid": null,
                "timestamp": "2026-06-13T13:40:30.000Z",
                "message": {
                    "id": "msg_parallel",
                    "content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "first"}}]
                }
            }),
            json!({
                "type": "assistant",
                "uuid": "a2",
                "parentUuid": "a1",
                "timestamp": "2026-06-13T13:40:31.000Z",
                "message": {
                    "id": "msg_parallel",
                    "content": [{"type": "tool_use", "id": "toolu_2", "name": "Bash", "input": {"command": "second"}}]
                }
            }),
            json!({
                "type": "user",
                "uuid": "r1",
                "parentUuid": "a1",
                "timestamp": "2026-06-13T13:40:32.000Z",
                "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "first output"}]},
                "toolUseResult": {"stdout": "first output", "stderr": ""}
            }),
            json!({
                "type": "user",
                "uuid": "r2",
                "parentUuid": "a2",
                "timestamp": "2026-06-13T13:40:33.000Z",
                "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": "second output"}]},
                "toolUseResult": {"stdout": "second output", "stderr": ""}
            }),
        ]);

        let chain = build_conversation_chain(&session, "r2");

        assert_eq!(uuids(&chain), vec!["a1", "a2", "r1", "r2"]);
    }

    #[test]
    fn build_conversation_chain_recovers_orphaned_tool_result_when_walk_follows_other_child() {
        let session = build_session(vec![
            json!({
                "type": "assistant",
                "uuid": "a1",
                "parentUuid": null,
                "timestamp": "2026-06-13T13:41:30.000Z",
                "message": {
                    "id": "msg_tool",
                    "content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "echo hi"}}]
                }
            }),
            json!({
                "type": "attachment",
                "uuid": "p1",
                "parentUuid": "a1",
                "timestamp": "2026-06-13T13:41:31.000Z",
                "attachment": {"type": "hook_success", "toolUseID": "toolu_1"}
            }),
            json!({
                "type": "user",
                "uuid": "u2",
                "parentUuid": "p1",
                "timestamp": "2026-06-13T13:41:33.000Z",
                "message": {"role": "user", "content": "next prompt"}
            }),
            json!({
                "type": "user",
                "uuid": "r1",
                "parentUuid": "a1",
                "timestamp": "2026-06-13T13:41:32.000Z",
                "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "hi"}]},
                "toolUseResult": {"stdout": "hi", "stderr": ""}
            }),
        ]);

        let chain = build_conversation_chain(&session, "u2");

        assert_eq!(uuids(&chain), vec!["a1", "r1", "p1", "u2"]);
    }

    #[test]
    fn build_conversation_chain_keeps_stable_timestamp_order_for_recovered_messages() {
        let session = build_session(vec![
            json!({
                "type": "assistant",
                "uuid": "a1",
                "parentUuid": null,
                "timestamp": "2026-06-13T13:42:30.000Z",
                "message": {
                    "id": "msg_parallel",
                    "content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "one"}}]
                }
            }),
            json!({
                "type": "user",
                "uuid": "next",
                "parentUuid": "a1",
                "timestamp": "2026-06-13T13:42:35.000Z",
                "message": {"role": "user", "content": "next prompt"}
            }),
            json!({
                "type": "assistant",
                "uuid": "a2",
                "parentUuid": "a1",
                "timestamp": "2026-06-13T13:42:31.000Z",
                "message": {
                    "id": "msg_parallel",
                    "content": [{"type": "tool_use", "id": "toolu_2", "name": "Bash", "input": {"command": "two"}}]
                }
            }),
            json!({
                "type": "assistant",
                "uuid": "a3",
                "parentUuid": "a1",
                "timestamp": "2026-06-13T13:42:31.000Z",
                "message": {
                    "id": "msg_parallel",
                    "content": [{"type": "tool_use", "id": "toolu_3", "name": "Bash", "input": {"command": "three"}}]
                }
            }),
            json!({
                "type": "user",
                "uuid": "r2",
                "parentUuid": "a2",
                "timestamp": "2026-06-13T13:42:32.000Z",
                "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": "two"}]}
            }),
            json!({
                "type": "user",
                "uuid": "r3",
                "parentUuid": "a3",
                "timestamp": "2026-06-13T13:42:32.000Z",
                "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_3", "content": "three"}]}
            }),
        ]);

        let chain = build_conversation_chain(&session, "next");

        assert_eq!(uuids(&chain), vec!["a1", "a2", "a3", "r2", "r3", "next"]);
    }

    audience_tests!(#[test] fn attachments_are_withheld_from_external_transcripts_like_official);

    /// Maps to: CC `isLoggableMessage` (sessionStorage.ts:4357-4366).
    ///
    /// Attachments are withheld from non-ant transcripts — the source's comment
    /// gives the reason: "they have sensitive info for training that we don't
    /// want exposed to the public". Hook output is the single exception, and
    /// only behind `CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT`, because it is
    /// user-configured content worth having on resume.
    ///
    /// `getUserType() !== 'ant'` is the build audience here; `audience_tests!`
    /// runs this once per audience.
    fn attachments_are_withheld_from_external_transcripts_like_official(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::utils::process_env::remove("CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT");

        let plain = crate::types::message::Message::Attachment(
            crate::types::message::AttachmentMessage::new(
                serde_json::json!({"type": "file_read", "path": "/tmp/notes.txt"}),
            ),
        );
        let hook = crate::types::message::Message::Attachment(
            crate::types::message::AttachmentMessage::new(
                serde_json::json!({"type": "hook_additional_context", "content": "hook output"}),
            ),
        );
        let internal = crate::utils::build_profile::build_audience().is_internal();

        // Flag off: an external build logs neither.
        assert_eq!(typed_message_entry(&plain).is_some(), internal);
        assert_eq!(typed_message_entry(&hook).is_some(), internal);

        // Flag on: it opens the hook exception ONLY — not attachments at large.
        crate::utils::process_env::set("CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT", "1");
        assert_eq!(
            typed_message_entry(&plain).is_some(),
            internal,
            "the env flag is not a blanket opt-in for attachments"
        );
        assert!(
            typed_message_entry(&hook).is_some(),
            "hook_additional_context is loggable on every audience once the flag is set"
        );
        crate::utils::process_env::remove("CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT");
    }

    audience_tests!(#[test] fn hook_results_take_the_attachment_withholding_like_official);

    /// Maps to: CC `isLoggableMessage` (sessionStorage.ts:4351-4367).
    ///
    /// A hook result at CC runtime is an attachment message
    /// (`createAttachmentMessage`, utils/attachments.ts:3201-3210), and the
    /// filter keys on that wire type: an external build writes none of
    /// them, except `hook_additional_context` behind
    /// `CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT`; an internal build writes
    /// everything. `audience_tests!` runs this once per audience.
    fn hook_results_take_the_attachment_withholding_like_official(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::utils::process_env::remove("CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT");

        // The SessionStart results' two payload shapes
        // (session_start.rs#hook_result_messages ↔ sessionStart.ts:164-171).
        let context = crate::types::message::Message::Attachment(
            crate::types::message::AttachmentMessage::new(serde_json::json!({
                "type": "hook_additional_context",
                "content": ["hook output"],
                "hookName": "SessionStart",
                "toolUseID": "SessionStart",
                "hookEvent": "SessionStart"
            })),
        );
        let system = crate::types::message::Message::Attachment(
            crate::types::message::AttachmentMessage::new(serde_json::json!({
                "type": "hook_system_message",
                "content": "a system note",
                "hookName": "SessionStart",
                "toolUseID": "SessionStart",
                "hookEvent": "SessionStart"
            })),
        );
        let internal = crate::utils::build_profile::build_audience().is_internal();

        // Flag off: an external build withholds both hook rows.
        assert_eq!(typed_message_entry(&context).is_some(), internal);
        assert_eq!(typed_message_entry(&system).is_some(), internal);

        // Flag on: only hook_additional_context comes through — the same
        // single exception the Attachment arm grants.
        crate::utils::process_env::set("CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT", "1");
        assert!(
            typed_message_entry(&context).is_some(),
            "hook_additional_context is loggable on every audience once the flag is set"
        );
        assert_eq!(
            typed_message_entry(&system).is_some(),
            internal,
            "the env flag opens the hook-context exception only"
        );
        crate::utils::process_env::remove("CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT");

        // The row that IS written keeps CC's wire shape: hook results have no
        // wire type of their own — they are attachment rows.
        if internal {
            let (entry, _) = typed_message_entry(&system).expect("internal build writes hook rows");
            assert_eq!(
                entry.get("type").and_then(serde_json::Value::as_str),
                Some("attachment")
            );
        }
    }

    audience_tests!(#[test] fn typed_attachment_transcript_round_trip_preserves_open_payload);

    fn typed_attachment_transcript_round_trip_preserves_open_payload(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let payload = serde_json::json!({
            "type": "task_status",
            "taskId": "agent-1",
            "status": "running",
            "deltaSummary": {"nested": [1, 2, 3]},
            "futureField": {"kept": true}
        });
        let messages = vec![crate::types::message::Message::Attachment(
            crate::types::message::AttachmentMessage::new(payload.clone()),
        )];

        let entries = typed_messages_as_transcript_values(&messages);
        if !crate::utils::build_profile::build_audience().is_internal() {
            // CC `isLoggableMessage` (sessionStorage.ts:4357-4366) keeps
            // attachments out of non-ant transcripts entirely, so there is
            // nothing to round-trip on this audience. The payload fidelity
            // this test covers is exercised by the internal-audience run.
            assert!(entries.is_empty());
            return;
        }
        assert_eq!(entries[0].get("attachment"), Some(&payload));
        let restored = crate::utils::conversation::into_typed_messages(entries);
        // The malformed-for-`task_status` payload rides `Attachment::Unknown`
        // (batch D2), whose wire projection is the untouched open payload.
        assert!(matches!(
            restored.as_slice(),
            [crate::types::message::Message::Attachment(attachment)]
                if attachment.attachment.to_wire() == payload
        ));
    }

    #[test]
    fn build_conversation_chain_stops_on_parent_cycle() {
        let session = build_session(vec![
            json!({
                "type": "user",
                "uuid": "a",
                "parentUuid": "b",
                "timestamp": "2026-06-13T13:43:30.000Z",
                "message": {"role": "user", "content": "a"}
            }),
            json!({
                "type": "user",
                "uuid": "b",
                "parentUuid": "a",
                "timestamp": "2026-06-13T13:43:31.000Z",
                "message": {"role": "user", "content": "b"}
            }),
        ]);

        let chain = build_conversation_chain(&session, "a");

        assert_eq!(uuids(&chain), vec!["b", "a"]);
    }
    /// CC services/api/claude.ts:2235-2248 mutates the queued message before
    /// sessionStorage.ts:658 stringify. Delta must not create/reparent a row.
    #[test]
    fn queued_assistant_delta_matches_official_lazy_write_and_drain_race() {
        let root = crate::utils::node_os::tmpdir()
            .join(format!("cometix-queued-delta-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("main.jsonl");
        let other = root.join("other.jsonl");
        let (sender, receiver) = std::sync::mpsc::channel();
        let entry = json!({"type":"assistant", "uuid":"answer", "parentUuid":"retained", "message":{"content":[],"stop_reason":null,"usage":null}});
        for target in [&path, &other] {
            let (resolve, _written) = async_channel::bounded(1);
            sender
                .send(ProjectWriteCommand::EnqueueWrite {
                    path: target.clone(),
                    entry: entry.clone(),
                    resolve,
                })
                .unwrap();
        }
        sender
            .send(ProjectWriteCommand::PatchAssistantDelta {
                path: path.clone(),
                uuid: "answer".into(),
                stop_reason: json!("end_turn"),
                usage: json!({"input_tokens":12,"output_tokens":3}),
            })
            .unwrap();
        let (reply, _flushed) = async_channel::bounded(1);
        sender.send(ProjectWriteCommand::Flush { reply }).unwrap();
        // A delta after drain is ignored, exactly like mutating CC's object
        // after it has already been stringified; it must not append a correction.
        sender
            .send(ProjectWriteCommand::PatchAssistantDelta {
                path: path.clone(),
                uuid: "answer".into(),
                stop_reason: json!("max_tokens"),
                usage: json!({}),
            })
            .unwrap();
        drop(sender);
        Project::schedule_drain(receiver);
        let rows = read_jsonl(&path);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["parentUuid"], "retained");
        assert_eq!(rows[0]["message"]["stop_reason"], "end_turn");
        assert_eq!(rows[0]["message"]["usage"]["output_tokens"], 3);
        assert!(read_jsonl(&other)[0]["message"]["stop_reason"].is_null());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn transcript_helpers_match_official_type_and_session_path_rules() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        struct Restore {
            id: String,
            dir: Option<PathBuf>,
            meta: CurrentSessionMeta,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::bootstrap::state::switch_session(&self.id, self.dir.clone());
                *get_project().current_session_meta.write().unwrap() = self.meta.clone();
            }
        }
        let _restore = Restore {
            id: crate::bootstrap::state::get_session_id(),
            dir: crate::bootstrap::state::get_session_project_dir(),
            meta: get_project().current_session_meta.read().unwrap().clone(),
        };
        for kind in ["user", "assistant", "attachment", "system"] {
            assert!(is_transcript_message(&json!({"type":kind})));
        }
        for entry in [
            json!({}),
            json!({"type":"progress"}),
            json!({"type":"content-replacement"}),
            json!({"type":"custom-title"}),
        ] {
            assert!(!is_transcript_message(&entry));
        }
        let detached = PathBuf::from("/tmp/cc-detached-project");
        crate::bootstrap::state::switch_session("current", Some(detached.clone()));
        get_project()
            .current_session_meta
            .write()
            .unwrap()
            .session_file = Some(PathBuf::from("/tmp/stale-materialized.jsonl"));
        assert_eq!(
            get_transcript_path_for_session("current"),
            detached.join("current.jsonl")
        );
        let cwd = crate::bootstrap::state::get_original_cwd();
        assert_eq!(
            get_transcript_path_for_session("other"),
            get_session_file_path(&cwd.to_string_lossy(), "other")
        );
        crate::bootstrap::state::switch_session("current", None);
        assert_eq!(
            get_transcript_path_for_session("current"),
            get_session_file_path(&cwd.to_string_lossy(), "current")
        );
    }

    #[cfg(unix)]
    #[test]
    fn search_custom_titles_matches_official_all_pages_worktrees_and_limits() {
        use std::os::unix::fs::PermissionsExt;
        // getWorktreePaths runs gitExe(), whose Bun.which lookup reads the startup
        // PATH (utils/git.ts:212-216), so the fake git must be on PATH when the
        // process starts: the parent writes it and re-runs this test as a child.
        const PROBE: &str = "COMETIX_TITLE_SEARCH_ROOT";
        let cwd = crate::bootstrap::state::get_original_cwd()
            .to_string_lossy()
            .into_owned();
        let Some(root) = crate::utils::process_env::var(PROBE) else {
            let root =
                std::env::temp_dir().join(format!("cometix-title-search-{}", Uuid::new_v4()));
            struct Cleanup(PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
            let _cleanup = Cleanup(root.clone());
            let sibling = root.join("sibling").to_string_lossy().into_owned();
            let bin = root.join("bin");
            fs::create_dir_all(&bin).unwrap();
            let git = bin.join("git");
            fs::write(
                &git,
                format!("#!/bin/sh\nprintf '%s\\n' 'worktree {cwd}' '' 'worktree {sibling}' ''\n"),
            )
            .unwrap();
            fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "utils::session_storage::tests::search_custom_titles_matches_official_all_pages_worktrees_and_limits",
                    "--nocapture",
                ])
                .env(PROBE, &root)
                .env(
                    "PATH",
                    format!(
                        "{}:{}",
                        bin.display(),
                        crate::utils::process_env::var("PATH").unwrap_or_default()
                    ),
                )
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout} {}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = PathBuf::from(root);
        let _projects = set_test_projects_dir_override(root.join("projects"));
        let sibling = root.join("sibling").to_string_lossy().into_owned();
        let current_dir = get_project_dir(&cwd);
        let sibling_dir = get_project_dir(&sibling);
        for dir in [&current_dir, &sibling_dir] {
            fs::create_dir_all(dir).unwrap();
        }
        // Listed sessions are `<uuid>.jsonl` (`sessionStorage.ts:4547`).
        let uuid = |name: &str| match name {
            "shared" => "00000000-0000-4000-8000-00000000c001".to_string(),
            "sidechain" => "00000000-0000-4000-8000-00000000c002".to_string(),
            "team" => "00000000-0000-4000-8000-00000000c003".to_string(),
            "blank" => "00000000-0000-4000-8000-00000000c004".to_string(),
            other => format!(
                "00000000-0000-4000-8000-{:012}",
                other.trim_start_matches('s').parse::<u64>().unwrap()
            ),
        };
        let write = |dir: &Path, name: &str, title: &str, time: u64, extra: Value| {
            let id = uuid(name);
            let path = dir.join(format!("{id}.jsonl"));
            let mut entry = json!({"type":"user", "sessionId":id, "message":{"content":"hello"}});
            entry
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            fs::write(
                &path,
                format!(
                    "{}\n{}\n",
                    entry,
                    json!({"type":"custom-title","sessionId":id,"customTitle":title})
                ),
            )
            .unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(
                    std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(time),
                ))
                .unwrap();
        };
        for index in 0..60 {
            write(
                &current_dir,
                &format!("s{index}"),
                &format!("Topic {index}"),
                100 + index,
                json!({}),
            );
        }
        write(&current_dir, "shared", "Old title", 50, json!({}));
        write(
            &sibling_dir,
            "shared",
            "\u{feff}TOPIC (Branch)\u{00a0}",
            500,
            json!({}),
        );
        write(
            &sibling_dir,
            "sidechain",
            "Topic hidden",
            900,
            json!({"isSidechain":true}),
        );
        write(
            &sibling_dir,
            "team",
            "Topic team",
            950,
            json!({"teamName":"members"}),
        );
        write(&sibling_dir, "blank", "\u{feff} ", 999, json!({}));
        let all = search_sessions_by_custom_title(" TOPIC ", None);
        assert_eq!(all.len(), 61);
        assert_eq!(all[0].session_id, Some(uuid("shared")));
        assert_eq!(all.last().unwrap().session_id, Some(uuid("s0")));
        let exact = search_sessions_by_custom_title(
            " topic (branch) ",
            Some(SearchSessionsByCustomTitleOptions {
                exact: true,
                limit: None,
            }),
        );
        assert_eq!(exact.len(), 1);
        assert_eq!(
            exact[0].full_path,
            Some(sibling_dir.join(format!("{}.jsonl", uuid("shared"))))
        );
        assert!(search_sessions_by_custom_title("Old title", None).is_empty());
        for (limit, expected) in [(0, 61), (2, 2), (-1, 60), (-100, 0)] {
            assert_eq!(
                search_sessions_by_custom_title(
                    "topic",
                    Some(SearchSessionsByCustomTitleOptions {
                        limit: Some(limit),
                        exact: false,
                    })
                )
                .len(),
                expected
            );
        }
        assert_eq!(search_sessions_by_custom_title("", None).len(), 61);
    }

    fn write_listed_session(dir: &Path, id: &str, line: Value, modified: std::time::SystemTime) {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(format!("{id}.jsonl"));
        fs::write(&path, format!("{line}\n")).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
    }

    fn listed_id(index: u64) -> String {
        format!("00000000-0000-4000-8000-{index:012}")
    }

    /// CC `getSessionFilesLite` + `getSessionFilesWithMtime`
    /// (`sessionStorage.ts:4526-5016`): Node's `Stats.mtime` rounds the
    /// millisecond value (`Math.round`), the newest files come first, a
    /// truthy limit keeps that many, the lite logs are numbered, and only a
    /// regular `<uuid>.jsonl` file is a session.
    #[test]
    fn session_files_lite_rounds_to_node_milliseconds_limits_and_numbers() {
        let root = std::env::temp_dir().join(format!("cometix-files-lite-{}", Uuid::new_v4()));
        let dir = root.join("project");
        let line = json!({"type": "user", "message": {"content": "hi"}});
        let at = |secs: u64, nanos: u32| {
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::new(secs, nanos)
        };
        write_listed_session(&dir, &listed_id(1), line.clone(), at(1000, 999_599_000));
        write_listed_session(&dir, &listed_id(2), line.clone(), at(2000, 0));
        write_listed_session(&dir, &listed_id(3), line.clone(), at(3000, 0));
        write_listed_session(&dir, "not-a-uuid", line.clone(), at(4000, 0));
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            dir.join(format!("{}.jsonl", listed_id(1))),
            dir.join(format!("{}.jsonl", listed_id(9))),
        )
        .unwrap();

        let all = get_session_files_lite(&dir, None, Some("/project"));
        let limited = get_session_files_lite(&dir, Some(2), None);
        let zero_limit = get_session_files_lite(&dir, Some(0), None);
        fs::remove_dir_all(&root).ok();

        let ids = |logs: &[LogOption]| {
            logs.iter()
                .map(|log| log.session_id.clone().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&all), vec![listed_id(3), listed_id(2), listed_id(1)]);
        assert_eq!(
            all.iter().map(|log| log.value).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        let oldest = &all[2];
        assert_eq!(
            oldest.modified,
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(1_001_000)
        );
        assert_eq!(oldest.date, "1970-01-01T00:16:41.000Z");
        assert_eq!(oldest.is_lite, Some(true));
        assert_eq!(oldest.file_size, Some(line.to_string().len() as u64 + 1));
        assert_eq!(oldest.project_path.as_deref(), Some("/project"));
        assert!(oldest.messages.is_empty());
        assert_eq!(ids(&limited), vec![listed_id(3), listed_id(2)]);
        assert_eq!(zero_limit.len(), 3);
    }

    /// CC `deduplicateLogsBySessionId` (`sessionStorage.ts:4955-4968`): a
    /// falsy session ID is dropped, a newer log replaces the older one, the
    /// result is by `sortLogs` (ties in `Map` insertion order) and numbered.
    #[test]
    fn deduplicate_logs_by_session_id_keeps_the_newest_in_map_order() {
        let log = |id: Option<&str>, modified: u64, label: &str| LogOption {
            session_id: id.map(str::to_string),
            first_prompt: label.to_string(),
            modified: std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(modified),
            ..LogOption::default()
        };
        let deduped = deduplicate_logs_by_session_id(vec![
            log(Some("a"), 10, "a-old"),
            log(Some("tie-1"), 5, "tie-1"),
            log(Some("b"), 20, "b"),
            log(Some("a"), 30, "a-new"),
            log(Some("tie-2"), 5, "tie-2"),
            log(Some("a"), 30, "a-equal"),
            log(Some(""), 40, "blank"),
            log(None, 50, "none"),
        ]);

        assert_eq!(
            deduped
                .iter()
                .map(|log| log.first_prompt.as_str())
                .collect::<Vec<_>>(),
            vec!["a-new", "b", "tie-1", "tie-2"]
        );
        assert_eq!(
            deduped.iter().map(|log| log.value).collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
    }

    /// CC `enrichLog` (`sessionStorage.ts:5023-5025`) hands back a log that
    /// is not lite, or has no file, as it is.
    #[test]
    fn enrich_log_returns_full_and_pathless_logs_as_they_are() {
        let full = LogOption {
            session_id: Some("full".to_string()),
            is_lite: Some(false),
            full_path: Some(PathBuf::from("/missing.jsonl")),
            ..LogOption::default()
        };
        let pathless = LogOption {
            session_id: Some("pathless".to_string()),
            is_lite: Some(true),
            ..LogOption::default()
        };

        assert_eq!(enrich_log(full.clone()), Some(full));
        assert_eq!(enrich_log(pathless.clone()), Some(pathless));
    }

    /// CC `getSessionIdFromLog` (`sessionStorage.ts:2927-2934`).
    #[test]
    fn get_session_id_from_log_falls_back_to_the_first_message() {
        let with_messages = |session_id: Option<&str>| LogOption {
            session_id: session_id.map(str::to_string),
            messages: vec![
                json!({"sessionId": "first"}),
                json!({"sessionId": "second"}),
            ],
            ..LogOption::default()
        };

        assert_eq!(
            get_session_id_from_log(&with_messages(Some("own"))).as_deref(),
            Some("own")
        );
        assert_eq!(
            get_session_id_from_log(&with_messages(Some(""))).as_deref(),
            Some("first")
        );
        assert_eq!(
            get_session_id_from_log(&with_messages(None)).as_deref(),
            Some("first")
        );
        assert_eq!(get_session_id_from_log(&LogOption::default()), None);
    }

    /// CC `extractFirstPrompt` + `getFirstMeaningfulUserMessageTextContent`
    /// (`sessionStorage.ts:1725-1812`) and `SKIP_FIRST_PROMPT_PATTERN`
    /// (`:125-126`): meta and compact-summary messages, built-in and
    /// argument-less commands and skipped tags are passed over; the
    /// interrupted marker only counts at the very start and with its `]`; the
    /// 200-unit cut counts UTF-16 units.
    #[test]
    fn extract_first_prompt_follows_cc_skips_and_utf16_truncation() {
        let user = |content: Value| json!({"type": "user", "message": {"content": content}});
        let first = |messages: Vec<Value>| extract_first_prompt(&messages);

        assert_eq!(first(vec![]), "No prompt");
        assert_eq!(
            first(vec![
                json!({"type": "user", "isMeta": true, "message": {"content": "meta"}}),
                json!({"type": "user", "isCompactSummary": true, "message": {"content": "summary"}}),
                user(json!("<command-name>/clear</command-name>")),
                user(json!("<command-name>/reticulate</command-name>")),
                user(json!("<local-command-stdout>out</local-command-stdout>")),
                user(json!([{"type": "image"}, {"type": "text", "text": "real\nprompt"}])),
            ]),
            "real prompt"
        );
        assert_eq!(
            first(vec![user(json!(
                "<command-name>/reticulate</command-name><command-args> splines </command-args>"
            ))]),
            "/reticulate splines"
        );
        assert_eq!(
            first(vec![user(json!("<bash-input>ls -la</bash-input>"))]),
            "! ls -la"
        );
        assert_eq!(
            first(vec![
                user(json!("[Request interrupted by user]")),
                user(json!(" [Request interrupted by user]")),
            ]),
            "[Request interrupted by user]"
        );
        assert_eq!(
            first(vec![user(json!("[Request interrupted by user"))]),
            "[Request interrupted by user"
        );
        // 199 ASCII units then an astral character: the cut lands inside the
        // surrogate pair.
        let long = format!("{}\u{1F600}tail", "a".repeat(199));
        assert_eq!(
            first(vec![user(json!(long))]),
            format!("{}\u{FFFD}…", "a".repeat(199))
        );
    }

    /// CC `getFirstMeaningfulUserMessageTextContent`
    /// (`sessionStorage.ts:1746-1812`): one leading `/` comes off a command
    /// name, bash input stays as typed until `extractFirstPrompt` trims the
    /// line, and the skip pattern's `\s` and the trim are JS's (U+FEFF is
    /// white space, U+0085 is not).
    #[test]
    fn first_prompt_strips_one_slash_and_uses_js_white_space() {
        let user = |content: &str| json!({"type": "user", "message": {"content": content}});
        let bash = [user("<bash-input>  ls  </bash-input>")];

        assert_eq!(
            get_first_meaningful_user_message_text_content(&[user(
                "<command-name>//clear</command-name><command-args>x</command-args>"
            )])
            .as_deref(),
            Some("//clear x")
        );
        assert_eq!(
            get_first_meaningful_user_message_text_content(&bash).as_deref(),
            Some("!   ls  ")
        );
        assert_eq!(extract_first_prompt(&bash), "!   ls");
        assert_eq!(
            extract_first_prompt(&[
                user("\u{FEFF}<ide_selection>x</ide_selection>"),
                user("\u{85}real\u{85}"),
            ]),
            "\u{85}real\u{85}"
        );
    }

    /// CC `countVisibleMessages` (`sessionStorage.ts:2399-2477`).
    #[test]
    fn count_visible_messages_counts_user_and_assistant_text_only() {
        let messages = vec![
            json!({"type": "user", "message": {"content": "hi"}}),
            json!({"type": "user", "message": {"content": "   "}}),
            json!({"type": "user", "isMeta": true, "message": {"content": "meta"}}),
            json!({"type": "user", "message": {"content": [{"type": "tool_result"}]}}),
            json!({"type": "user", "message": {"content": [{"type": "document"}]}}),
            json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "ok"}]}}),
            json!({"type": "assistant", "message": {"content": [{"type": "text", "text": " "}]}}),
            json!({"type": "assistant", "message": {"content": [{"type": "tool_use"}]}}),
            json!({"type": "system", "content": "note"}),
        ];

        assert_eq!(count_visible_messages(&messages), 3);
    }

    /// CC `loadFullLog` (`sessionStorage.ts:2951-2953`) and `isLiteLog`
    /// (`:2940-2942`): a log with messages is full and comes back as it is,
    /// whatever its `isLite` flag says.
    #[test]
    fn load_full_log_returns_a_full_log_as_it_is() {
        let full = LogOption {
            session_id: Some("full".to_string()),
            is_lite: Some(true),
            messages: vec![json!({"type": "user", "uuid": "u"})],
            full_path: Some(PathBuf::from("/does/not/exist.jsonl")),
            ..LogOption::default()
        };
        let no_session = LogOption {
            session_id: None,
            ..LogOption::default()
        };

        assert!(!is_lite_log(&full));
        assert!(!is_lite_log(&no_session));
        assert_eq!(load_full_log(&full), full);
    }

    /// CC `loadFullLog` (`sessionStorage.ts:2997-3051`): the chain's first
    /// prompt and visible count, the leaf's summary and uuid, `gitBranch ??`
    /// (an empty branch stays), `isSidechain`/`teamName` of `transcript[0]`,
    /// a worktree `null` ("exited") over the log's own, the messages without
    /// `isSidechain`/`parentUuid`; the rest is the listed log's (`...log`).
    #[test]
    fn load_full_log_reads_the_leaf_chain_over_the_listed_fields() {
        let path = temp_jsonl_path("load-full-log-fields");
        let entries = [
            json!({"type":"user","uuid":"u1","parentUuid":null,"sessionId":"sess",
                "isSidechain":false,"teamName":"chain-team","timestamp":"2026-09-12T01:00:00.000Z",
                "message":{"role":"user","content":"question"}}),
            json!({"type":"assistant","uuid":"a1","parentUuid":"u1","sessionId":"sess",
                "gitBranch":"","timestamp":"2026-09-12T01:00:01.000Z",
                "message":{"role":"assistant","content":[{"type":"text","text":"answer"}]}}),
            json!({"type":"summary","leafUuid":"a1","summary":"Summed"}),
            json!({"type":"worktree-state","sessionId":"sess","worktreeSession":null}),
        ];
        fs::write(
            &path,
            entries.map(|entry| entry.to_string()).join("\n") + "\n",
        )
        .unwrap();
        let created = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1);
        let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(2);
        let listed = LogOption {
            date: "listed-date".to_string(),
            full_path: Some(path.clone()),
            value: 7,
            created,
            modified,
            first_prompt: "listed prompt".to_string(),
            message_count: 99,
            file_size: Some(123),
            is_sidechain: true,
            is_lite: Some(true),
            session_id: Some("sess".to_string()),
            team_name: Some("listed-team".to_string()),
            leaf_uuid: Some("listed-leaf".to_string()),
            summary: Some("listed summary".to_string()),
            git_branch: Some("main".to_string()),
            project_path: Some("/listed".to_string()),
            worktree_session: Some(json!({"worktreePath": "/listed-worktree"})),
            ..LogOption::default()
        };

        let full = load_full_log(&listed);
        fs::remove_file(&path).ok();

        assert_eq!(full.first_prompt, "question");
        assert_eq!(full.message_count, 2);
        assert_eq!(full.summary.as_deref(), Some("Summed"));
        assert_eq!(full.leaf_uuid.as_deref(), Some("a1"));
        assert_eq!(full.git_branch.as_deref(), Some(""));
        assert!(!full.is_sidechain);
        assert_eq!(full.team_name.as_deref(), Some("chain-team"));
        assert_eq!(full.worktree_session, Some(Value::Null));
        assert_eq!(
            full.messages
                .iter()
                .map(|message| message["uuid"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["u1", "a1"]
        );
        assert!(full.messages.iter().all(|message| {
            message.get("isSidechain").is_none() && message.get("parentUuid").is_none()
        }));
        assert_eq!(full.date, "listed-date");
        assert_eq!(full.value, 7);
        assert_eq!((full.created, full.modified), (created, modified));
        assert_eq!(full.file_size, Some(123));
        assert_eq!(full.is_lite, Some(true));
        assert_eq!(full.session_id.as_deref(), Some("sess"));
        assert_eq!(full.full_path, Some(path));
        assert_eq!(full.project_path.as_deref(), Some("/listed"));
    }

    /// CC `convertToLogOption` (`sessionStorage.ts:2479-2524`): `created` and
    /// `modified` are the first and last messages' dates (one that does not
    /// parse is the epoch here, an invalid `Date` in CC), `isSidechain` and
    /// `teamName` the first message's, `summary` as passed, no session ID.
    #[test]
    fn convert_to_log_option_dates_the_chain_by_its_ends() {
        let transcript = vec![
            json!({"type":"user","uuid":"u","isSidechain":true,"teamName":"team",
                "timestamp":"1970-01-01T00:00:01.500Z","message":{"content":"q"}}),
            json!({"type":"assistant","uuid":"a","timestamp":"2001-09-09T01:46:40.000Z",
                "message":{"content":[{"type":"text","text":"r"}]}}),
        ];

        let log = convert_to_log_option(
            transcript,
            3,
            Some("sum".to_string()),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        let undated = convert_to_log_option(
            vec![json!({"type":"user","uuid":"u","timestamp":"not a date"})],
            0,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        );

        assert_eq!(
            log.created,
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(1500)
        );
        assert_eq!(
            log.modified,
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000)
        );
        assert_eq!(log.value, 3);
        assert_eq!(log.summary.as_deref(), Some("sum"));
        assert!(log.is_sidechain);
        assert_eq!(log.team_name.as_deref(), Some("team"));
        assert_eq!(log.session_id, None);
        assert_eq!(undated.created, std::time::UNIX_EPOCH);
        assert_eq!(undated.date, "not a date");
    }

    /// CC `buildFileHistorySnapshotChain` (`sessionStorage.ts:2248-2272`): a
    /// truthy `isSnapshotUpdate` replaces the snapshot of the same `messageId`
    /// `Map` key, which may be a number (distinct from its string) or missing.
    #[test]
    fn file_history_snapshot_chain_keys_by_any_message_id() {
        let map: HashMap<String, Value> = [
            ("u1", json!({"snapshot": {"messageId": 5, "v": 1}})),
            (
                "u2",
                json!({"snapshot": {"messageId": 5, "v": 2}, "isSnapshotUpdate": 1}),
            ),
            ("u3", json!({"snapshot": {"v": 3}})),
            (
                "u4",
                json!({"snapshot": {"v": 4}, "isSnapshotUpdate": true}),
            ),
            (
                "u5",
                json!({"snapshot": {"messageId": "5", "v": 5}, "isSnapshotUpdate": true}),
            ),
            ("u6", json!({"snapshot": null})),
        ]
        .into_iter()
        .map(|(uuid, entry)| (uuid.to_string(), entry))
        .collect();
        let conversation = ["u1", "u2", "u3", "u4", "u5", "u6"].map(|uuid| json!({"uuid": uuid}));

        let chain = build_file_history_snapshot_chain(&map, &conversation);

        assert_eq!(
            chain
                .iter()
                .map(|snapshot| snapshot["v"].clone())
                .collect::<Vec<_>>(),
            vec![json!(2), json!(4), json!(5)]
        );
    }

    /// CC `extractFirstPromptFromChunk` (`sessionStorage.ts:4818-4913`) and
    /// `readLiteMetadata`'s `||` chain (`:4760-4765`): the first non-empty
    /// text ends the scan even when it trims to nothing (the later prompt is
    /// never reached), and the empty result moves on to the raw `content`
    /// prefix, which trims to nothing too (`:4921-4949`).
    #[test]
    fn lite_first_prompt_ends_on_a_blank_text_and_falls_through_on_empty() {
        let head = [
            json!({"type": "user", "message": {"content": "   "}}),
            json!({"type": "user", "message": {"content": "later prompt"}}),
        ]
        .map(|line| line.to_string())
        .join("\n");

        assert_eq!(extract_first_prompt_from_chunk(&head), "");
        let path = temp_jsonl_path("lite-first-prompt");
        fs::write(&path, format!("{head}\n")).unwrap();
        let lite = read_lite_metadata(&path, fs::metadata(&path).unwrap().len());
        fs::remove_file(&path).ok();
        assert_eq!(lite.first_prompt, "");
        assert_eq!(
            extract_json_string_field_prefix(r#"{"content":"a\"b\nc  "}"#, "content", 200),
            r#"a\"b c"#
        );
    }

    /// CC `readLiteMetadata`'s `||` chain (`sessionStorage.ts:4760-4765`):
    /// when the chunk scan ends on a blank prompt, the first prompt is the
    /// raw `content` prefix of the head (a system line, a tool result), else
    /// its `text` prefix.
    #[test]
    fn lite_first_prompt_falls_through_to_the_content_and_text_prefixes() {
        let first_prompt = |lines: [Value; 2]| {
            let path = temp_jsonl_path("lite-prefix-fallback");
            fs::write(&path, lines.map(|line| line.to_string()).join("\n") + "\n").unwrap();
            let lite = read_lite_metadata(&path, fs::metadata(&path).unwrap().len());
            fs::remove_file(&path).ok();
            lite.first_prompt
        };
        let blank = json!({"type": "user", "message": {"content": "   "}});

        assert_eq!(
            first_prompt([
                json!({"type": "system", "content": "sys text"}),
                blank.clone()
            ]),
            "sys text"
        );
        assert_eq!(
            first_prompt([
                json!({"type": "user", "message": {"content": [
                    {"type": "tool_result", "content": "tool out"}
                ]}}),
                blank.clone(),
            ]),
            "tool out"
        );
        assert_eq!(
            first_prompt([
                json!({"type": "assistant", "message": {"content": [
                    {"type": "text", "text": "asst text"}
                ]}}),
                blank,
            ]),
            "asst text"
        );
    }

    /// CC `extractFirstPromptFromChunk` (`sessionStorage.ts:4818-4914`) and
    /// `extractJsonStringFieldPrefix` (`:4921-4949`): an argument-less
    /// `//clear` is the command fallback as written and lite bash input is
    /// not trimmed; the prefix keeps the first pattern's value even when it
    /// is empty, counts UTF-16 units (a cut surrogate pair leaves U+FFFD) and
    /// turns `\t` into a space.
    #[test]
    fn lite_first_prompt_and_prefix_follow_cc_slash_bash_and_units() {
        let chunk =
            |content: &str| json!({"type": "user", "message": {"content": content}}).to_string();
        let emoji = "\u{1F600}".repeat(150);

        assert_eq!(
            extract_first_prompt_from_chunk(&chunk("<command-name>//clear</command-name>")),
            "//clear"
        );
        assert_eq!(
            extract_first_prompt_from_chunk(&chunk("<bash-input>  ls  </bash-input>")),
            "!   ls  "
        );
        assert_eq!(
            extract_json_string_field_prefix(
                r#"{"content":""} {"content": "spaced"}"#,
                "content",
                200
            ),
            ""
        );
        assert_eq!(
            extract_json_string_field_prefix(
                &format!(r#"{{"content":"{emoji}"}}"#),
                "content",
                200
            ),
            "\u{1F600}".repeat(100)
        );
        assert_eq!(
            extract_json_string_field_prefix(
                &format!(r#"{{"content":"a{emoji}"}}"#),
                "content",
                200
            ),
            format!("a{}\u{FFFD}", "\u{1F600}".repeat(99))
        );
        assert_eq!(
            extract_json_string_field_prefix(r#"{"text":"a\tb"}"#, "text", 200),
            "a b"
        );
    }

    /// CC `loadSameRepoMessageLogs` (`sessionStorage.ts:4073-4110`): the
    /// picker list is the first `INITIAL_ENRICH_COUNT` enriched logs; the rest
    /// stay in `allStatLogs` for progressive loading.
    #[test]
    fn same_repo_message_logs_enrich_only_the_first_fifty() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!("cometix-same-repo-50-{}", Uuid::new_v4()));
        let cwd = root.join("repo");
        fs::create_dir_all(&cwd).unwrap();
        let _projects = set_test_projects_dir_override(root.join("projects"));
        let _project = crate::utils::test_env::PinnedProjectDir::at(&cwd);
        let dir = get_project_dir(&cwd.to_string_lossy());
        for index in 0..52 {
            write_listed_session(
                &dir,
                &listed_id(index),
                json!({"type": "user", "message": {"content": format!("prompt {index}")}}),
                std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000 + index),
            );
        }
        let worktrees = [cwd.to_string_lossy().into_owned()];

        let logs = load_same_repo_message_logs(&worktrees);
        let progressive = load_same_repo_message_logs_progressive(&worktrees);
        fs::remove_dir_all(&root).ok();

        assert_eq!(logs.len(), INITIAL_ENRICH_COUNT);
        assert_eq!(logs[0].session_id, Some(listed_id(51)));
        assert_eq!(progressive.all_stat_logs.len(), 52);
        assert_eq!(progressive.next_index, INITIAL_ENRICH_COUNT);
    }

    #[test]
    fn find_latest_message_matches_official_time_offsets_ties_and_invalid_dates() {
        let entries = vec![
            json!({"uuid":"missing"}),
            json!({"uuid":"invalid","timestamp":"not-a-date"}),
            json!({"uuid":"first","timestamp":"2026-09-12T01:00:00.000Z"}),
            json!({"uuid":"offset-older","timestamp":"2026-09-12T02:30:00+02:00"}),
            json!({"uuid":"tie","timestamp":"2026-09-12T03:00:00.000+02:00"}),
            json!({"uuid":"same-js-ms","timestamp":"2026-09-12T01:00:00.0009Z"}),
        ];
        assert_eq!(
            find_latest_message(&entries, |_| true).unwrap()["uuid"],
            "first"
        );
        assert_eq!(
            find_latest_message(&entries, |entry| entry["uuid"] != "first").unwrap()["uuid"],
            "tie"
        );
        assert!(find_latest_message(&entries[..2], |_| true).is_none());
    }

    #[test]
    fn get_last_session_log_matches_official_terminal_system_and_vacant_cache_prime() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        struct Restore {
            id: String,
            dir: Option<PathBuf>,
            meta: CurrentSessionMeta,
            path: PathBuf,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::bootstrap::state::switch_session(&self.id, self.dir.clone());
                *get_project().current_session_meta.write().unwrap() = self.meta.clone();
                let _ = fs::remove_file(&self.path);
            }
        }
        let restore = Restore {
            id: crate::bootstrap::state::get_session_id(),
            dir: crate::bootstrap::state::get_session_project_dir(),
            meta: get_project().current_session_meta.read().unwrap().clone(),
            path: {
                let dir = temp_jsonl_path("last-session-local-command-dir");
                fs::create_dir_all(&dir).unwrap();
                dir.join("last-session.jsonl")
            },
        };
        let id = "last-session";
        crate::bootstrap::state::switch_session(id, restore.path.parent().map(Path::to_path_buf));
        clear_session_messages_cache();
        reset_session_file_pointer();
        let entries = [
            json!({"type":"user","uuid":"u","parentUuid":null,"sessionId":id,
                "timestamp":"2026-09-12T01:00:00.000Z","message":{"role":"user","content":"seed"}}),
            json!({"type":"assistant","uuid":"a","parentUuid":"u","sessionId":id,
                "timestamp":"2026-09-12T01:00:01.000Z","message":{"role":"assistant","content":[{"type":"text","text":"ready"}]}}),
            json!({"type":"system","subtype":"local_command","uuid":"cmd","parentUuid":"a","sessionId":id,
                "timestamp":"2026-09-12T01:00:02.000Z","content":"/branch copied"}),
            json!({"type":"system","subtype":"local_command","uuid":"out","parentUuid":"cmd","sessionId":id,
                "timestamp":"2026-09-12T01:00:03.000Z","content":"Branched conversation."}),
            json!({"type":"assistant","uuid":"side","parentUuid":"a","sessionId":id,"isSidechain":true,
                "timestamp":"2026-09-12T02:00:00.000Z","message":{"role":"assistant","content":[]}}),
        ];
        fs::write(
            &restore.path,
            entries
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();
        let log = get_last_session_log(id).unwrap();
        let transcript = &log.messages;
        assert_eq!(
            transcript
                .iter()
                .map(|entry| entry["uuid"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["u", "a", "cmd", "out"]
        );
        assert!(
            transcript.iter().all(
                |entry| entry.get("parentUuid").is_none() && entry.get("isSidechain").is_none()
            )
        );
        // `convertToLogOption`: dated by the chain's ends, the leaf is the
        // last message, a visible count of user/assistant text.
        assert_eq!(log.date, "2026-09-12T01:00:03.000Z");
        assert_eq!(log.leaf_uuid.as_deref(), Some("out"));
        assert_eq!(log.first_prompt, "seed");
        assert_eq!(log.message_count, 2);
        // The active session's path honors `sessionProjectDir` (`:220-222`).
        assert_eq!(log.full_path.as_deref(), Some(restore.path.as_path()));
        let loaded = load_session_file(id);
        // Source leaf policy remains separate: terminal local commands do not
        // turn into user/assistant leaves for picker/loadFullLog.
        assert!(!loaded.leaf_uuids.contains("out"));
        assert!(!loaded.leaf_uuids.contains("cmd"));
        // loadFullLog's leaf predicate does not exclude sidechains. This
        // fixture's later sidechain assistant wins, while getLastSessionLog
        // above excludes it and retains the terminal local-command chain.
        let picker_leaf = get_latest_leaf_uuid(&loaded).unwrap();
        assert_eq!(picker_leaf, "side");
        assert_eq!(
            build_conversation_chain(&loaded, &picker_leaf)
                .iter()
                .map(|entry| entry["uuid"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["u", "a", "side"]
        );
        let message_set = get_session_messages(id);
        assert_eq!(message_set.read().unwrap().len(), 5);
        message_set
            .write()
            .unwrap()
            .insert("queued-not-on-disk".into());
        get_last_session_log(id).unwrap();
        assert!(message_set.read().unwrap().contains("queued-not-on-disk"));
        clear_session_messages_cache();
    }

    /// CC `getLastSessionLog` (`sessionStorage.ts:3869-3932`): title and tag
    /// are looked up by the last message's `sessionId` (a last message
    /// without one finds neither, since the maps only hold truthy IDs), agent
    /// setting by the requested ID; another session's `fullPath` is guessed
    /// from `originalCwd` (`getTranscriptPathForSession:223-224`) although the
    /// file was read from `sessionProjectDir` (`loadSessionFile:3818-3836`).
    #[test]
    fn get_last_session_log_keys_title_by_the_last_message_and_guesses_other_paths() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        struct Restore {
            id: String,
            dir: Option<PathBuf>,
            root: PathBuf,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::bootstrap::state::switch_session(&self.id, self.dir.clone());
                clear_session_messages_cache();
                let _ = fs::remove_dir_all(&self.root);
            }
        }
        let restore = Restore {
            id: crate::bootstrap::state::get_session_id(),
            dir: crate::bootstrap::state::get_session_project_dir(),
            root: std::env::temp_dir().join(format!("cometix-last-log-keys-{}", Uuid::new_v4())),
        };
        fs::create_dir_all(&restore.root).unwrap();
        crate::bootstrap::state::switch_session("unrelated-active", Some(restore.root.clone()));
        clear_session_messages_cache();
        let write = |id: &str, last_session_id: Option<&str>| {
            let mut last = json!({"type":"assistant","uuid":format!("{id}-a"),
                "parentUuid":format!("{id}-u"),"timestamp":"2026-09-12T01:00:01.000Z",
                "message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}});
            if let Some(last_session_id) = last_session_id {
                last["sessionId"] = json!(last_session_id);
            }
            let entries = [
                json!({"type":"user","uuid":format!("{id}-u"),"parentUuid":null,"sessionId":id,
                    "timestamp":"2026-09-12T01:00:00.000Z","message":{"role":"user","content":"seed"}}),
                last,
                json!({"type":"custom-title","sessionId":id,"customTitle":"Mine"}),
                json!({"type":"tag","sessionId":id,"tag":"mine"}),
                json!({"type":"custom-title","sessionId":"forked","customTitle":"Theirs"}),
                json!({"type":"agent-setting","sessionId":id,"agentSetting":"reviewer"}),
            ];
            fs::write(
                restore.root.join(format!("{id}.jsonl")),
                entries.map(|entry| entry.to_string()).join("\n") + "\n",
            )
            .unwrap();
        };
        write("forked-last", Some("forked"));
        write("unowned-last", None);

        let forked = get_last_session_log("forked-last").unwrap();
        let unowned = get_last_session_log("unowned-last").unwrap();

        assert_eq!(forked.custom_title.as_deref(), Some("Theirs"));
        assert_eq!(forked.tag, None);
        assert_eq!(forked.agent_setting.as_deref(), Some("reviewer"));
        assert_eq!(unowned.custom_title, None);
        assert_eq!(unowned.tag, None);
        assert_eq!(unowned.agent_setting.as_deref(), Some("reviewer"));
        let guessed =
            get_project_dir(&crate::bootstrap::state::get_original_cwd().to_string_lossy())
                .join("forked-last.jsonl");
        assert_ne!(guessed, restore.root.join("forked-last.jsonl"));
        assert_eq!(forked.full_path, Some(guessed));
    }

    #[test]
    fn session_message_cache_matches_official_per_id_priming_and_clear() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let previous_id = crate::bootstrap::state::get_session_id();
        let previous_dir = crate::bootstrap::state::get_session_project_dir();
        let dir = temp_jsonl_path("session-id-memo-dir");
        fs::create_dir_all(&dir).unwrap();
        crate::bootstrap::state::switch_session("unrelated-active", Some(dir.clone()));
        clear_session_messages_cache();
        let row = |uuid: &str, id: &str| {
            json!({"type":"user","uuid":uuid,"sessionId":id,"parentUuid":null,
            "timestamp":"2026-09-12T01:00:00.000Z","message":{"role":"user","content":"seed"}})
        };
        fs::write(
            dir.join("first.jsonl"),
            format!("{}\n", row("u-first", "first")),
        )
        .unwrap();
        fs::write(
            dir.join("second.jsonl"),
            format!("{}\n", row("u-second", "second")),
        )
        .unwrap();
        assert_eq!(load_session_file_path("first"), dir.join("first.jsonl"));
        assert!(get_last_session_log("first").is_some());
        assert!(get_last_session_log("second").is_some());
        assert!(does_message_exist_in_session("first", "u-first"));
        assert!(!does_message_exist_in_session("second", "u-first"));
        get_session_messages("first")
            .write()
            .unwrap()
            .insert("queued".into());
        get_last_session_log("first").unwrap();
        assert!(does_message_exist_in_session("first", "queued"));
        // Both non-active slots retain their loaded sets even if disk changes.
        fs::write(
            dir.join("first.jsonl"),
            format!("{}\n", row("disk-new", "first")),
        )
        .unwrap();
        assert!(!does_message_exist_in_session("first", "disk-new"));
        clear_session_messages_cache();
        assert!(does_message_exist_in_session("first", "disk-new"));
        assert!(!does_message_exist_in_session("first", "queued"));
        assert!(does_message_exist_in_session("second", "u-second"));
        clear_session_messages_cache();
        crate::bootstrap::state::switch_session(&previous_id, previous_dir);
        fs::remove_dir_all(&dir).unwrap();
    }
    /// Maps to CC conversationRecovery.ts:209-214, messages.ts:460-524,
    /// sessionStorage.ts:1039-1068 and services/api/claude.ts:588-631.
    #[test]
    fn cold_continuation_matches_official_meta_identity_and_api_projection() {
        let raw = crate::utils::messages::create_user_message_value(
            "Continue from where you left off.",
            true,
        );
        let typed = crate::utils::conversation::into_typed_messages(vec![raw.clone()]);
        let (entry, id) = typed_message_entry(&typed[0]).unwrap();
        assert_eq!(id, raw["uuid"].as_str().unwrap());
        assert_eq!(entry["isMeta"], true);
        assert_eq!(
            entry["message"]["content"],
            json!([
                {"type":"text", "text":"Continue from where you left off."}
            ])
        );
        let restored = crate::utils::conversation::into_typed_messages(vec![entry]);
        assert_eq!(restored, typed);
        let crate::types::message::Message::User(user) = &restored[0] else {
            panic!("continuation must remain a meta user message");
        };
        let api =
            crate::services::api::claude::user_message_to_message_param(user, false, false, None);
        assert_eq!(
            serde_json::to_value(api).unwrap(),
            json!({
                "role":"user", "content":[{
                    "type":"text", "text":"Continue from where you left off."
                }]
            })
        );
    }

    /// Maps to CC conversationRecovery.ts:240-244, messages.ts:355-408,
    /// sessionStorage.ts:1039-1068 insertMessageChain and services/api/claude.ts:670-673.
    /// Check the actual cold reader -> typed writer -> cold reader and API consumer;
    /// the broader optional API-envelope carrier remains a separately recorded gap.
    #[test]
    fn cold_sentinel_matches_official_identity_usage_and_api_roundtrip() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        struct Restore {
            session_id: String,
            project_dir: Option<PathBuf>,
            meta: CurrentSessionMeta,
            root: PathBuf,
            drained: bool,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                *get_project().current_session_meta.write().unwrap() = self.meta.clone();
                crate::bootstrap::state::switch_session(&self.session_id, self.project_dir.clone());
                clear_session_messages_cache();
                // A writer that has not drained (the test failed before its
                // flush returned) may still own queued paths. Leave its unique
                // directory in place instead of racing deletion.
                if self.drained {
                    let _ = fs::remove_dir_all(&self.root);
                }
            }
        }
        let mut restore = Restore {
            session_id: crate::bootstrap::state::get_session_id(),
            project_dir: crate::bootstrap::state::get_session_project_dir(),
            meta: get_project().current_session_meta.read().unwrap().clone(),
            root: std::env::temp_dir().join(format!("cometix-cold-sentinel-{}", Uuid::new_v4())),
            drained: false,
        };
        let id = Uuid::new_v4().to_string();
        clear_session_metadata();
        clear_session_messages_cache();
        crate::bootstrap::state::switch_session(&id, Some(restore.root.clone()));
        let recovered = crate::utils::conversation::deserialize_messages(vec![json!({
            "type":"user", "uuid":"interrupted-user", "message":{"role":"user","content":"hello"},
            "timestamp":"2026-09-12T00:00:00.000Z"
        })]);
        let raw = recovered.last().unwrap();
        let typed = crate::utils::conversation::into_typed_messages(recovered.clone());
        let sentinel = typed.last().unwrap();
        let (entry, uuid) = typed_message_entry(sentinel).unwrap();
        assert_eq!(uuid, raw["uuid"].as_str().unwrap());
        assert_eq!(entry["message"]["id"], raw["message"]["id"]);
        assert_eq!(entry["message"]["model"], "<synthetic>");
        assert_eq!(entry["message"]["stop_reason"], "stop_sequence");
        for field in [
            "input_tokens",
            "output_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ] {
            assert_eq!(entry["message"]["usage"][field], 0, "{field}");
        }
        record_typed_messages_with_team(&typed, None, None).unwrap();
        // A writer that never flushes leaves the test to the harness timeout,
        // and the session directory is retained for inspection.
        eprintln!(
            "session storage: waiting for the writer to flush into {}",
            restore.root.display()
        );
        let result = futures::executor::block_on(flush_session_storage());
        restore.drained = true;
        result.unwrap();
        let path = restore.root.join(format!("{id}.jsonl"));
        let reloaded = load_session_structured_from_path(&path);
        let saved = reloaded.messages.get(&uuid).expect("persisted sentinel");
        assert_eq!(saved["parentUuid"], "interrupted-user");
        assert_eq!(saved["sessionId"], id);
        assert_eq!(saved["message"], entry["message"]);
        let again = crate::utils::conversation::deserialize_messages(vec![
            reloaded.messages.get("interrupted-user").unwrap().clone(),
            saved.clone(),
        ]);
        assert_eq!(
            again.len(),
            2,
            "a recovered sentinel completes the turn; do not add another"
        );
        let typed = crate::utils::conversation::into_typed_messages(again);
        let crate::types::message::Message::Assistant(assistant) = &typed[1] else {
            panic!("assistant sentinel")
        };
        assert_eq!(assistant.model.as_deref(), Some("<synthetic>"));
        assert_eq!(
            assistant.stop_reason,
            Some(crate::types::message::StopReason::StopSequence)
        );
        assert_eq!(assistant.uuid, uuid);
        assert_eq!(assistant.api_message_id(), raw["message"]["id"].as_str());
        let usage = assistant.usage.as_ref().unwrap();
        assert_eq!(
            (
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_creation_input_tokens,
                usage.cache_read_input_tokens
            ),
            (0, 0, 0, 0)
        );
        let param = crate::services::api::claude::assistant_message_to_message_param(
            assistant, false, false, None,
        );
        let json = serde_json::to_value(param).unwrap();
        assert_eq!(
            json["content"],
            json!([{"type":"text","text":"No response requested."}])
        );
        assert!(json.get("usage").is_none());
        assert!(json.get("model").is_none());
    }
}

#[cfg(test)]
mod raw_image_tests {
    use super::*;
    use crate::types::message::{Message, ToolResultContentBlock, UserContent};

    #[test]
    fn raw_images_roundtrip_matches_official_url_metadata_and_meta_envelope() {
        let blocks = [
            serde_json::json!({"type":"image","source":{"type":"url","url":"https://example.test/image.png"},"cache_control":{"type":"ephemeral"},"extra":{"keep":1}}),
            serde_json::json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAAA","extra":"source"},"cache_control":{"type":"ephemeral"}}),
        ];
        for is_meta in [false, true] {
            for block in &blocks {
                let wire = serde_json::json!({"type":"user","uuid":"image-uuid","timestamp":"2026-09-10T00:00:00Z","isMeta":is_meta,"message":{"role":"user","content":[block]}});
                let message = crate::utils::conversation::into_typed_messages(vec![wire])
                    .pop()
                    .unwrap();
                let Message::User(user) = &message else {
                    panic!("user expected");
                };
                assert!(
                    matches!(&user.content[0], UserContent::RawImage { block: retained, is_meta: retained_meta } if retained == block && *retained_meta == is_meta)
                );
                let (stored, _) = typed_message_entry(&message).unwrap();
                assert_eq!(stored["message"]["content"][0], *block);
                assert_eq!(
                    stored
                        .get("isMeta")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                    is_meta
                );
                let restored = crate::utils::conversation::into_typed_messages(vec![stored])
                    .pop()
                    .unwrap();
                assert_eq!(restored, message);
                let agent_blocks =
                    transcript_user_content_blocks(&serde_json::json!([block]), is_meta);
                assert_eq!(agent_blocks, user.content);
                let sdk = crate::utils::query_helpers::normalize_message(&message).remove(0);
                assert_eq!(sdk["message"]["content"][0], *block);
                // `isMeta || isVisibleInTranscriptOnly`: undefined drops out.
                assert_eq!(
                    sdk.get("isSynthetic").cloned(),
                    is_meta.then_some(serde_json::Value::Bool(true))
                );
            }
        }
    }

    /// A user message's other blocks — a URL or titled document, a
    /// `search_result` — are recorded and resumed as written, through both
    /// transcript readers, meta as the envelope says; CC resumes the message
    /// it recorded.
    #[test]
    fn raw_blocks_roundtrip_as_recorded() {
        let blocks = [
            serde_json::json!({"type":"document","source":{"type":"url","url":"https://example.test/spec.pdf"}}),
            serde_json::json!({"type":"document","title":"Spec","source":{"type":"base64","media_type":"application/pdf","data":"cGRm"}}),
            serde_json::json!({"type":"search_result","source":"https://example.test","title":"t","content":[{"type":"text","text":"x"}]}),
        ];
        for is_meta in [false, true] {
            for block in &blocks {
                let wire = serde_json::json!({"type":"user","uuid":"raw-uuid","timestamp":"2026-11-24T00:00:00Z","isMeta":is_meta,"message":{"role":"user","content":[block]}});
                let message = crate::utils::conversation::into_typed_messages(vec![wire])
                    .pop()
                    .unwrap();
                let Message::User(user) = &message else {
                    panic!("user expected");
                };
                assert_eq!(
                    user.content,
                    [UserContent::RawBlock {
                        block: block.clone(),
                        is_meta
                    }]
                );
                let (stored, _) = typed_message_entry(&message).unwrap();
                assert_eq!(stored["message"]["content"][0], *block);
                assert_eq!(
                    stored
                        .get("isMeta")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                    is_meta
                );
                let restored = crate::utils::conversation::into_typed_messages(vec![stored])
                    .pop()
                    .unwrap();
                assert_eq!(restored, message);
                assert_eq!(
                    transcript_user_content_blocks(&serde_json::json!([block]), is_meta),
                    user.content
                );
            }
        }
    }

    #[test]
    fn nested_raw_images_roundtrip_matches_official_without_accepting_unknown_blocks() {
        for image in [
            serde_json::json!({"type":"image","source":{"type":"url","url":"https://example.test/image.png"},"cache_control":{"type":"ephemeral"}}),
            serde_json::json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAAA"},"extra":{"keep":true}}),
        ] {
            let block: ToolResultContentBlock = serde_json::from_value(image.clone()).unwrap();
            assert!(matches!(&block, ToolResultContentBlock::RawImage(value) if value == &image));
            assert_eq!(serde_json::to_value(&block).unwrap(), image);
            let wire = serde_json::json!({"type":"user","uuid":"result-uuid","timestamp":"2026-09-10T00:00:00Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tool","content":[image],"is_error":false}]}});
            let message = crate::utils::conversation::into_typed_messages(vec![wire])
                .pop()
                .unwrap();
            let (stored, _) = typed_message_entry(&message).unwrap();
            assert_eq!(stored["message"]["content"][0]["content"][0], image);
        }
        assert!(
            serde_json::from_value::<ToolResultContentBlock>(
                serde_json::json!({"type":"future_non_image"})
            )
            .is_err()
        );
        assert!(matches!(
            ToolResultContentBlock::from_structured_value(
                &serde_json::json!({"type":"future_non_image"})
            ),
            ToolResultContentBlock::Text { .. }
        ));
        let plain = serde_json::json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAAA"}});
        assert!(matches!(
            serde_json::from_value::<ToolResultContentBlock>(plain.clone()).unwrap(),
            ToolResultContentBlock::Image { .. }
        ));
        assert!(matches!(
            UserContent::from_image_block(plain, true),
            UserContent::MetaImage { .. }
        ));
    }
}
