//! Maps to: CC `history.ts` (prompt history + pasted-ref helpers).
//! This module reads `${CLAUDE_CONFIG_DIR}/history.jsonl` newest-first for
//! Up/Down navigation and Ctrl-R reverse search. Writes preserve the official
//! file shape but stay behind Cometix's explicit write opt-in so the default
//! main-screen path remains UI-only/read-only.
//!
//! Also owns `parseReferences` / `formatImageRef` from the same official file.

use crate::components::prompt_input::input_paste::PastedContent;
use crate::utils::paste_store;
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

const MAX_HISTORY_ITEMS: usize = 100;
/// Maps to: CC `history.ts:20`, in UTF-16 code units (`content.length`).
const MAX_PASTED_CONTENT_LENGTH: usize = 1024;

/// Maps to: CC `history.ts` parseReferences match object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextReference {
    pub id: usize,
    pub match_text: String,
    /// Byte offset into the Rust `str` (official JS `index` is UTF-16; Cometix
    /// cursor/editing uses UTF-8 byte offsets).
    pub index: usize,
}

/// Maps to: CC `history.ts:44-49#getPastedTextRefNumLines`: the count of
/// `\r\n|\r|\n` line breaks, so three lines count as +2.
pub fn get_pasted_text_ref_num_lines(text: &str) -> usize {
    let mut count = 0;
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                count += 1;
            }
            '\n' => count += 1,
            _ => {}
        }
    }
    count
}

/// Maps to: CC `history.ts:51-56#formatPastedTextRef`.
pub fn format_pasted_text_ref(id: usize, num_lines: usize) -> String {
    if num_lines == 0 {
        return format!("[Pasted text #{id}]");
    }
    format!("[Pasted text #{id} +{num_lines} lines]")
}

/// Maps to: CC `history.ts#formatImageRef`.
pub fn format_image_ref(id: usize) -> String {
    format!("[Image #{id}]")
}

/// Maps to: CC `history.ts:62-75#parseReferences`. JS `\d` is ASCII digits;
/// the id is `parseInt(match[2] || '0')`, so a value past `usize` saturates
/// (and names no pasted content) instead of dropping the reference.
pub fn parse_references(input: &str) -> Vec<TextReference> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"\[(Pasted text|Image|\.\.\.Truncated text) #([0-9]+)(?: \+[0-9]+ lines)?(\.)*\]",
        )
        .expect("valid history reference pattern")
    });
    re.captures_iter(input)
        .filter_map(|caps| {
            let full = caps.get(0)?;
            let id = crate::utils::string_utils::js_parse_int(
                caps.get(2).map_or("0", |id| id.as_str()),
                None,
            );
            (id > 0.0).then(|| TextReference {
                id: id as usize,
                match_text: full.as_str().to_string(),
                index: full.start(),
            })
        })
        .collect()
}

/// Maps to: CC `history.ts:81-100#expandPastedTextRefs`. Each text reference
/// is spliced in at its original offset, last first, so placeholder-like text
/// inside pasted content is never taken for a reference, and the content goes
/// in as it is (no `$` expansion). Image references stay.
pub fn expand_pasted_text_refs(
    input: &str,
    pasted_contents: &BTreeMap<usize, PastedContent>,
) -> String {
    let mut expanded = input.to_string();
    for reference in parse_references(input).iter().rev() {
        let Some(PastedContent::Text { content, .. }) = pasted_contents.get(&reference.id) else {
            continue;
        };
        expanded.replace_range(
            reference.index..reference.index + reference.match_text.len(),
            content,
        );
    }
    expanded
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub display: String,
    pub timestamp_ms: i64,
    pub pasted_contents: BTreeMap<usize, PastedContent>,
}

/// Maps to: CC `history.ts:219-225` `LogEntry`. Every field may be missing on
/// read, because CC's `deserializeLogEntry` only parses the line (`:102-104`):
/// `getHistory` skips an entry without a string `project` (`:198`), and
/// `makeHistoryReader` reads `display` and `pastedContents` alone.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LogEntry {
    #[serde(default)]
    display: String,
    #[serde(default)]
    pasted_contents: serde_json::Value,
    #[serde(default)]
    timestamp: i64,
    #[serde(default)]
    project: Option<String>,
    session_id: Option<String>,
}

/// CC's `AsyncGenerator<HistoryEntry>` from `makeHistoryReader()`. Dropping it
/// closes the history file, as `.return()` does (`useHistorySearch.ts:51-58`).
/// It holds the stored entries; [`find_history_match`] resolves the pasted
/// contents of the entry it returns.
pub struct HistoryReader(
    std::pin::Pin<Box<dyn futures::Stream<Item = std::io::Result<LogEntry>> + Send>>,
);

pub fn history_file_path() -> PathBuf {
    crate::utils::env_utils::get_claude_config_home_dir().join("history.jsonl")
}

/// Maps to: `addToHistory(command)`.
pub fn add_to_history(command: impl AsRef<str>) {
    add_to_history_with_pasted(command, &BTreeMap::new());
}

pub fn add_to_history_with_pasted(
    command: impl AsRef<str>,
    pasted_contents: &BTreeMap<usize, PastedContent>,
) {
    if !history_write_enabled()
        || crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("CLAUDE_CODE_SKIP_PROMPT_HISTORY").as_deref(),
        )
    {
        return;
    }

    let display = command.as_ref();
    if display.trim().is_empty() {
        return;
    }

    // CC `history.ts:397-403`: `project: getProjectRoot()`, the stable root
    // that entering a worktree does not move, as is (no separator rewrite).
    let entry = LogEntry {
        display: display.to_string(),
        pasted_contents: pasted_contents_to_json(pasted_contents),
        timestamp: Utc::now().timestamp_millis(),
        project: Some(
            crate::bootstrap::state::get_project_root()
                .to_string_lossy()
                .into_owned(),
        ),
        // CC `history.ts:402`: `sessionId: getSessionId()`, which `/clear`
        // regenerates and a resume switches.
        session_id: Some(crate::bootstrap::state::get_session_id()),
    };
    *LAST_ADDED_ENTRY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(entry.timestamp);

    // CC `history.ts:321-322`: a failed write is only logged.
    if let Err(error) = append_log_entry(&entry) {
        crate::utils::debug::log_for_debugging(&format!("Failed to write prompt history: {error}"));
    }
}

/// CC `lastAddedEntry` (`history.ts:285`), by its timestamp.
static LAST_ADDED_ENTRY: std::sync::Mutex<Option<i64>> = std::sync::Mutex::new(None);

/// CC `skippedTimestamps` (`history.ts:286-289`): the timestamps of entries
/// already on disk that this session's reads skip.
static SKIPPED_TIMESTAMPS: std::sync::Mutex<std::collections::BTreeSet<i64>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Maps to: CC `history.ts:442-464` `removeLastFromHistory`: undoes the most
/// recent `add_to_history`, for the REPL's auto-restore on interrupt. When
/// Esc rewinds the conversation before any response arrives, the submit is
/// undone, and its history entry should be too, otherwise Up shows the
/// restored text twice. One-shot: a second call does nothing. The port writes
/// an entry at once, so only CC's slow path applies: the entry stays on disk
/// and is skipped by this session's reads.
pub fn remove_last_from_history() {
    let entry = LAST_ADDED_ENTRY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(timestamp) = entry {
        SKIPPED_TIMESTAMPS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(timestamp);
    }
}

/// The filter of CC's `makeLogEntryReader` (`history.ts:117-129`), so both
/// Up/Down history and Ctrl+R skip a removed entry.
fn is_removed_entry(entry: &LogEntry, current_session: &str) -> bool {
    entry.session_id.as_deref() == Some(current_session)
        && SKIPPED_TIMESTAMPS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&entry.timestamp)
}

/// Maps to: `getHistory()`; returns current-project entries, newest first, with
/// the current session's entries (`getSessionId()`, which `/clear` and a
/// resume change) before other sessions within the scanned window.
///
/// Read by Up/Down history (CC `useArrowKeyHistory.tsx:50`) and shell history
/// completion (`shellHistoryCompletion.ts:36`), as in CC. The history picker
/// reads it as well, where CC has `getTimestampedHistory`
/// (`history.ts:162-180`, the same `getProjectRoot()` filter). Ctrl-R reverse
/// search does not: it reads [`make_history_reader`], every project.
///
/// As CC's generator yields `await logEntryToHistoryEntry(entry)`
/// (`:202`, `:214`), an entry's pasted contents are resolved only when the
/// iterator yields it, so a consumer that stops early resolves no more. The
/// window is scanned up front, from the whole log read at once (CC reads it in
/// reverse chunks).
pub fn get_history() -> impl Iterator<Item = HistoryEntry> {
    // CC `history.ts:191`: the project root is read first, before the log is.
    let project = crate::bootstrap::state::get_project_root()
        .to_string_lossy()
        .into_owned();
    // CC `:192`: `getSessionId()`, also before the log is read.
    let session = crate::bootstrap::state::get_session_id();
    let content = fs::read_to_string(history_file_path()).unwrap_or_default();

    let mut current_session = Vec::new();
    let mut other_sessions = Vec::new();

    for line in content.lines().rev() {
        let Ok(entry) = deserialize_log_entry(line) else {
            continue;
        };
        if is_removed_entry(&entry, &session) {
            continue;
        }
        if entry.project.as_deref() != Some(project.as_str()) {
            continue;
        }

        if entry.session_id.as_deref() == Some(session.as_str()) {
            current_session.push(entry);
        } else {
            other_sessions.push(entry);
        }

        if current_session.len() + other_sessions.len() >= MAX_HISTORY_ITEMS {
            break;
        }
    }

    current_session
        .into_iter()
        .chain(other_sessions)
        .take(MAX_HISTORY_ITEMS)
        .map(log_entry_to_history_entry)
}

/// Maps to: CC `history.ts:102-104` `deserializeLogEntry`: `jsonParse` of the
/// line and nothing more, so a line with fields missing is still an entry. A
/// line that parses but is not an object, or holds a field of another type,
/// is one CC yields and then throws on (`logEntryToHistoryEntry` reads
/// `entry.pastedContents`; `useHistorySearch.ts:115` calls
/// `display.lastIndexOf`); this port skips it like an unparsable line. A line
/// serde rejects only for a lone surrogate escape, which `jsonParse` accepts,
/// is read by [`crate::utils::json::parse_json_as`].
fn deserialize_log_entry(line: &str) -> serde_json::Result<LogEntry> {
    crate::utils::json::parse_json_as(line)
}

/// Maps to: CC `history.ts:265-279` `logEntryToHistoryEntry`: pasted contents
/// inline or from the paste store, as [`pasted_contents_from_json`] resolves
/// them.
fn log_entry_to_history_entry(entry: LogEntry) -> HistoryEntry {
    HistoryEntry {
        display: entry.display,
        timestamp_ms: entry.timestamp,
        pasted_contents: pasted_contents_from_json(&entry.pasted_contents),
    }
}

/// Maps to: CC `history.ts:106-143` `makeLogEntryReader`: the global history
/// file, newest line first, read backwards in 4 KB chunks by
/// `readLinesReverse` (`fsOperations.ts:721-779`) only as far as the consumer
/// pulls. The file is opened, and its size fixed, on the first pull, so
/// entries appended after that are not seen by this reader. Lines are decoded
/// one by one, an invalid UTF-8 sequence affecting only its own line.
/// Unparsable lines are skipped; a missing file is an empty history, and any
/// other error is passed on (`:136-141`).
///
/// CC first yields the not-yet-flushed `pendingEntries`. This port has no
/// pending buffer: `add_to_history` appends at once, unless
/// `COMETIX_WRITE_ENABLED` is set falsy, in which case the prompts of this
/// session are in no history at all. An entry [`remove_last_from_history`]
/// removed is skipped (`:117-129`).
fn make_log_entry_reader() -> impl futures::Stream<Item = std::io::Result<LogEntry>> + Send + 'static
{
    use futures::StreamExt;
    futures::stream::once(async {
        (
            crate::bootstrap::state::get_session_id(),
            history_file_path(),
        )
    })
    .flat_map(|(current_session, history_path)| {
        crate::utils::fs_operations::read_lines_reverse(&history_path)
            .map(move |line| (current_session.clone(), line))
    })
    .filter_map(|(current_session, line)| async move {
        match line {
            Ok(line) => match deserialize_log_entry(&line) {
                Ok(entry) if is_removed_entry(&entry, &current_session) => None,
                Ok(entry) => Some(Ok(entry)),
                Err(error) => {
                    crate::utils::debug::log_for_debugging(&format!(
                        "Failed to parse history line: {error}"
                    ));
                    None
                }
            },
            Err(error) if crate::utils::errors::io_errno_code(&error) == Some("ENOENT") => None,
            Err(error) => Some(Err(error)),
        }
    })
}

/// Maps to: CC `history.ts:145-149` `makeHistoryReader()`: every entry of the
/// global history file, newest first — no project filter and no item limit —
/// read lazily as [`make_log_entry_reader`] describes. Its
/// `logEntryToHistoryEntry` step runs in [`find_history_match`], for the
/// match only.
pub fn make_history_reader() -> HistoryReader {
    HistoryReader(Box::pin(make_log_entry_reader()))
}

/// Maps to: CC `useHistorySearch.ts:101-133`, the loop of `searchHistory`:
/// pull from `reader` until an entry whose display contains `query`
/// (case-sensitive `lastIndexOf`) and has not been shown yet. `None` is the
/// reader running out (`item.done`); an error is what CC's
/// `historyReader.current.next()` rejects with. The reader is left where the
/// match was found, so the next call resumes from the entry after it, as
/// `searchHistory(true)` does.
///
/// CC's loop is async and is aborted when the query changes; this hook is
/// synchronous, so the loop runs to its result inside one
/// [`crate::utils::process_runtime::block_on_from_sync`].
pub fn find_history_match(
    reader: &mut HistoryReader,
    query: &str,
    seen: &[String],
) -> Option<std::io::Result<HistoryEntry>> {
    use futures::StreamExt;
    let mut stream = std::mem::replace(&mut reader.0, Box::pin(futures::stream::empty()));
    let query = query.to_owned();
    let seen = seen.to_vec();
    let Some((stream, outcome)) = crate::utils::process_runtime::block_on_from_sync(async move {
        let outcome = loop {
            match stream.next().await {
                None => break None,
                Some(Err(error)) => break Some(Err(error)),
                Some(Ok(entry)) => {
                    if entry.display.rfind(&query).is_some() && !seen.contains(&entry.display) {
                        break Some(Ok(entry));
                    }
                }
            }
        };
        (stream, outcome)
    }) else {
        return Some(Err(std::io::Error::other(
            "no runtime to read the prompt history on",
        )));
    };
    reader.0 = stream;
    // CC's generator resolves every entry it yields (`history.ts:145-149`),
    // asynchronously, so the scan never blocks its event loop. This loop runs
    // on the render thread, where a paste store read per scanned entry would
    // stall each keystroke, so only the match is resolved — at the same point
    // as CC's, which is resolved just before its display is compared.
    outcome.map(|entry| entry.map(log_entry_to_history_entry))
}

/// Maps to: CC `history.ts:363-395`, the `storedPastedContents` loop of
/// `addToPromptHistory`. Images are not written (`:366-368`): CC keeps them
/// in the session's image-cache (`utils/imageStore.ts`), which history never
/// reads back. Text up to `MAX_PASTED_CONTENT_LENGTH` is written inline
/// (`:371-380`); longer text goes to the paste store under its hash and only
/// the hash is written (`:380-392`).
fn pasted_contents_to_json(contents: &BTreeMap<usize, PastedContent>) -> serde_json::Value {
    serde_json::Value::Object(
        contents
            .iter()
            .filter_map(|(id, content)| match content {
                PastedContent::Text { content, .. }
                    if content.encode_utf16().count() <= MAX_PASTED_CONTENT_LENGTH =>
                {
                    Some((
                        id.to_string(),
                        json!({
                            "id": id,
                            "type": "text",
                            "content": content,
                        }),
                    ))
                }
                PastedContent::Text { content, .. } => {
                    let hash = paste_store::hash_pasted_text(content);
                    // `void storePastedText(hash, content.content)` (`:392`).
                    paste_store::store_pasted_text(&hash, content);
                    Some((
                        id.to_string(),
                        json!({
                            "id": id,
                            "type": "text",
                            "contentHash": hash,
                        }),
                    ))
                }
                PastedContent::Image { .. } => None,
            })
            .collect(),
    )
}

fn pasted_contents_from_json(value: &serde_json::Value) -> BTreeMap<usize, PastedContent> {
    value
        .as_object()
        .into_iter()
        .flat_map(|object| object.iter())
        .filter_map(|(key, value)| {
            let id = value
                .get("id")
                .and_then(serde_json::Value::as_u64)
                .map(|id| id as usize)
                .or_else(|| key.parse::<usize>().ok())?;
            // CC `history.ts:230-260` `resolveStoredPastedContent`: inline
            // content when it is non-empty, otherwise the paste store's text
            // for a `contentHash`; with neither, `logEntryToHistoryEntry`
            // drops the entry (`:265-279`), leaving its reference in the
            // prompt as it is.
            let stored_content = match value
                .get("content")
                .and_then(serde_json::Value::as_str)
                .filter(|content| !content.is_empty())
            {
                Some(inline) => inline.to_string(),
                None => value
                    .get("contentHash")
                    .and_then(serde_json::Value::as_str)
                    .filter(|hash| !hash.is_empty())
                    .and_then(paste_store::retrieve_pasted_text)
                    .filter(|content| !content.is_empty())?,
            };
            // CC rebuilds the entry from `id`, `type`, `content`, `mediaType`
            // and `filename` alone (`:234-241`): the kind is the stored
            // `type`, and an image's dimensions and source path are not read
            // back.
            let kind = value.get("type").and_then(serde_json::Value::as_str);
            let content = if kind == Some("image") {
                PastedContent::Image {
                    id,
                    media_type: value
                        .get("mediaType")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    data: Some(stored_content),
                    filename: value
                        .get("filename")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    dimensions: None,
                    source_path: None,
                }
            } else {
                PastedContent::Text {
                    id,
                    content: stored_content,
                }
            };
            Some((id, content))
        })
        .collect()
}

/// The repository-wide mutation gate: production writes unless
/// `COMETIX_WRITE_ENABLED` is set falsy, tests opt in. An opt-in
/// `is_env_truthy` check here meant a normal run never recorded a prompt, so
/// ↑ recalled nothing CC had not written.
fn history_write_enabled() -> bool {
    crate::utils::env_utils::is_cometix_write_enabled()
}

/// Maps to: CC `history.ts:291-326` `immediateFlushHistory`: the file is
/// made to exist (`flag: 'a'`, 0600) so it can be locked (`stale: 10000`,
/// three retries from 50 ms), and the line goes out in one append, so a
/// concurrent CC flush cannot land inside it. CC's flush is detached async
/// work; this port appends at once on the caller's thread, which the retries
/// therefore sleep, only while another process holds the lock. A write that
/// still fails is dropped with its log line, where CC keeps the entry in
/// `pendingEntries` for its 500 ms retries and the exit flush
/// (`history.ts:328-350`); the log line has no JS `Error: ` prefix.
fn append_log_entry(entry: &LogEntry) -> anyhow::Result<()> {
    use crate::utils::lockfile::{LockOptions, RetryOptions, lock_sync, retry_timeouts};

    let path = history_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    let mut file = options.open(&path)?;
    let mut timeouts = retry_timeouts(&RetryOptions {
        retries: Some(3),
        min_timeout: Some(50.0),
        max_timeout: None,
    })?
    .into_iter();
    let _release = loop {
        match lock_sync(
            &path,
            LockOptions {
                stale: Some(10_000.0),
                ..Default::default()
            },
        ) {
            Ok(release) => break release,
            Err(error) => match timeouts.next() {
                Some(timeout) => {
                    std::thread::sleep(std::time::Duration::from_secs_f64(timeout / 1000.0))
                }
                None => return Err(error.into()),
            },
        }
    };
    file.write_all(format!("{}\n", serde_json::to_string(entry)?).as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK, TestEnvLock};

    fn env_lock() -> &'static TestEnvLock {
        &TEST_ENV_LOCK
    }

    fn temp_history_home() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("cometix-history-test-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn add_to_history_is_readonly_without_explicit_write_opt_in() {
        let _lock = env_lock().lock().unwrap();
        let config_home = temp_history_home();
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);
        let _write_guard = EnvVarGuard::unset("COMETIX_WRITE_ENABLED");
        let _skip_guard = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");

        add_to_history("/resume");

        assert!(!history_file_path().exists());
        let _ = fs::remove_dir_all(config_home);
    }

    #[test]
    fn add_to_history_writes_only_with_explicit_write_opt_in() {
        let _lock = env_lock().lock().unwrap();
        let config_home = temp_history_home();
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);
        let _write_guard = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_guard = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");

        add_to_history("/resume");

        let content = fs::read_to_string(history_file_path()).unwrap();
        assert!(content.contains("/resume"));
        let _ = fs::remove_dir_all(config_home);
    }

    struct RemoveOnDrop(std::path::PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn deserialize_log_entry_matches_official_lone_surrogate_entry() {
        // CC `jsonParse` accepts `"\ud83d"` (a prompt cut inside an emoji),
        // so the entry is in the history; the port's String holds U+FFFD.
        let entry = deserialize_log_entry(
            r#"{"display":"hi \ud83d","pastedContents":{"1":{"id":1,"type":"text","content":"\ude00"}},"timestamp":1,"project":"/p","sessionId":"s"}"#,
        )
        .expect("the entry parses");
        assert_eq!(
            serde_json::to_value(entry).unwrap(),
            serde_json::json!({
                "display": "hi \u{fffd}",
                "pastedContents": {"1": {"id": 1, "type": "text", "content": "\u{fffd}"}},
                "timestamp": 1,
                "project": "/p",
                "sessionId": "s"
            })
        );
        assert!(deserialize_log_entry("{bad").is_err());
    }

    fn log_entry(display: &str, project: &str) -> LogEntry {
        LogEntry {
            display: display.to_string(),
            pasted_contents: serde_json::json!({}),
            timestamp: 1,
            project: Some(project.to_string()),
            session_id: Some(crate::bootstrap::state::get_session_id()),
        }
    }

    /// Maps to: CC `history.ts:401` (`project: getProjectRoot()`) and
    /// `:191-199` (`getHistory` keeps `entry.project === getProjectRoot()`).
    /// The session entered a worktree (the original cwd) and `cd`'d inside it
    /// (the cwd); the project root stays: a prompt typed there is recorded
    /// under the project, the project's history stays visible, and entries
    /// keyed by the worktree or the cwd are other projects'.
    #[test]
    fn history_is_written_and_filtered_under_the_project_root() {
        let _lock = env_lock().lock().unwrap();
        let config_home = RemoveOnDrop(temp_history_home());
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home.0);
        let _write_guard = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_guard = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        let project = "/workspace/project";
        let worktree = "/workspace/project/.claude/worktrees/feature";
        let worktree_src = "/workspace/project/.claude/worktrees/feature/src";
        let _project = PinnedProjectDir::at(project);
        crate::bootstrap::state::set_original_cwd(worktree);
        crate::bootstrap::state::set_cwd_state(worktree_src);

        append_log_entry(&log_entry("keyed by the worktree", worktree)).unwrap();
        append_log_entry(&log_entry("keyed by the cwd", worktree_src)).unwrap();
        add_to_history("typed in the worktree");

        let projects = fs::read_to_string(history_file_path())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<LogEntry>(line).unwrap().project)
            .collect::<Vec<_>>();
        assert_eq!(
            projects,
            [Some(worktree), Some(worktree_src), Some(project)].map(|p| p.map(str::to_string))
        );
        assert_eq!(
            get_history().map(|entry| entry.display).collect::<Vec<_>>(),
            ["typed in the worktree"]
        );
    }

    /// The display of the next match, panicking on a reader error.
    fn next_match(reader: &mut HistoryReader, query: &str, seen: &[&str]) -> Option<String> {
        let seen = seen.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        find_history_match(reader, query, &seen).map(|entry| entry.unwrap().display)
    }

    fn log_line(display: &str) -> String {
        serde_json::to_string(&log_entry(display, "/workspace/project")).unwrap()
    }

    /// Maps to: CC `history.ts:106-143` over `readLinesReverse`
    /// (`fsOperations.ts:721-779`) — the history is read backwards in 4 KB
    /// chunks only as far as the search pulls. The oldest line sits more
    /// than two chunks before the newest; once the newest matches, that line
    /// has not been read yet, so a rewrite of it in place is what the resumed
    /// search finds.
    #[test]
    fn history_reader_stops_reading_at_the_match() {
        let _lock = env_lock().lock().unwrap();
        let config_home = RemoveOnDrop(temp_history_home());
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home.0);
        fs::create_dir_all(&config_home.0).unwrap();
        let oldest = log_line("deploy first");
        let filler = (0..200)
            .map(|index| log_line(&format!("unrelated prompt {index:04}")))
            .collect::<Vec<_>>();
        let newest = log_line("deploy last");
        let path = history_file_path();
        fs::write(
            &path,
            format!("{oldest}\n{}\n{newest}\n", filler.join("\n")),
        )
        .unwrap();
        assert!(fs::metadata(&path).unwrap().len() > 3 * 4096);

        let mut reader = make_history_reader();
        assert_eq!(
            next_match(&mut reader, "deploy", &[]).as_deref(),
            Some("deploy last")
        );
        let rewritten = log_line("deploy FIRST");
        assert_eq!(rewritten.len(), oldest.len());
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .write_all(rewritten.as_bytes())
            .unwrap();
        assert_eq!(
            next_match(&mut reader, "deploy", &["deploy last"]).as_deref(),
            Some("deploy FIRST")
        );
        assert_eq!(next_match(&mut reader, "deploy", &["deploy last"]), None);
    }

    /// Maps to: CC `fsOperations.ts:727-729` and `useHistorySearch.ts:91-99,
    /// 168-170` — the reader fixes the file size when it opens the file, and
    /// "next match" resumes it: an entry appended during the search is not
    /// found by it, only by a reader opened afterwards.
    #[test]
    fn resumed_history_reader_does_not_see_entries_appended_after_it_opened() {
        let _lock = env_lock().lock().unwrap();
        let config_home = RemoveOnDrop(temp_history_home());
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home.0);
        let project = "/workspace/project";
        append_log_entry(&log_entry("deploy one", project)).unwrap();
        append_log_entry(&log_entry("deploy two", project)).unwrap();

        let mut reader = make_history_reader();
        assert_eq!(
            next_match(&mut reader, "deploy", &[]).as_deref(),
            Some("deploy two")
        );
        append_log_entry(&log_entry("deploy three", project)).unwrap();
        assert_eq!(
            next_match(&mut reader, "deploy", &["deploy two"]).as_deref(),
            Some("deploy one")
        );
        assert_eq!(
            next_match(&mut reader, "deploy", &["deploy two", "deploy one"]),
            None
        );

        assert_eq!(
            next_match(&mut make_history_reader(), "deploy", &[]).as_deref(),
            Some("deploy three")
        );
    }

    /// Maps to: CC `history.ts:102-104,118-134` — each line is decoded and
    /// parsed on its own: an invalid UTF-8 byte only turns into U+FFFD in its
    /// line, a line with fields missing is still an entry, and only a line
    /// that does not parse is skipped.
    #[test]
    fn history_reader_reads_each_line_on_its_own() {
        let _lock = env_lock().lock().unwrap();
        let config_home = RemoveOnDrop(temp_history_home());
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home.0);
        fs::create_dir_all(&config_home.0).unwrap();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(log_line("keep the older").as_bytes());
        bytes.extend_from_slice(b"\n{\"display\":\"bad \xff byte\",\"timestamp\":1}\n");
        bytes.extend_from_slice(b"not json\n");
        bytes.extend_from_slice(b"{\"display\":\"only a display\"}\n");
        bytes.extend_from_slice(log_line("keep the newer").as_bytes());
        bytes.push(b'\n');
        fs::write(history_file_path(), bytes).unwrap();

        let mut reader = make_history_reader();
        assert_eq!(
            next_match(&mut reader, "keep", &[]).as_deref(),
            Some("keep the newer")
        );
        assert_eq!(
            next_match(&mut reader, "keep", &["keep the newer"]).as_deref(),
            Some("keep the older")
        );
        assert_eq!(
            next_match(&mut make_history_reader(), "bad", &[]).as_deref(),
            Some("bad \u{fffd} byte")
        );
        assert_eq!(
            next_match(&mut make_history_reader(), "only", &[]).as_deref(),
            Some("only a display")
        );
    }

    #[test]
    fn pasted_contents_write_text_only_and_read_images_like_official() {
        let contents = BTreeMap::from([
            (
                3,
                PastedContent::Text {
                    id: 3,
                    content: "pasted text".to_string(),
                },
            ),
            (
                4,
                PastedContent::Image {
                    id: 4,
                    media_type: Some("image/png".to_string()),
                    data: Some("AAAA".to_string()),
                    filename: Some("Pasted image".to_string()),
                    dimensions: Some(crate::utils::image_resizer::ImageDimensions {
                        original_width: Some(10),
                        original_height: Some(20),
                        display_width: Some(10),
                        display_height: Some(20),
                    }),
                    source_path: Some("/tmp/pasted.png".to_string()),
                },
            ),
        ]);
        // CC `history.ts:363-395`: text inline with its keys in CC's order,
        // and the image not written at all.
        assert_eq!(
            pasted_contents_to_json(&contents),
            json!({ "3": { "id": 3, "type": "text", "content": "pasted text" } })
        );
        // An entry an older writer left with an image reads back as CC's
        // `resolveStoredPastedContent` rebuilds it (`:234-241`): without its
        // dimensions and source path.
        let PastedContent::Image { dimensions, .. } = &contents[&4] else {
            unreachable!()
        };
        let older = json!({
            "4": {
                "id": 4,
                "type": "image",
                "mediaType": "image/png",
                "content": "AAAA",
                "filename": "Pasted image",
                "dimensions": dimensions,
                "sourcePath": "/tmp/pasted.png",
            }
        });
        assert_eq!(
            pasted_contents_from_json(&older),
            BTreeMap::from([(
                4,
                PastedContent::Image {
                    id: 4,
                    media_type: Some("image/png".to_string()),
                    data: Some("AAAA".to_string()),
                    filename: Some("Pasted image".to_string()),
                    dimensions: None,
                    source_path: None,
                },
            )])
        );
    }

    #[test]
    fn parse_references_matches_image_pasted_and_truncated_chips() {
        let input = "a [Image #1] b [Pasted text #2 +3 lines] c [...Truncated text #4 +9 lines...]";
        let refs = parse_references(input);
        assert_eq!(
            refs.iter()
                .map(|r| (r.id, r.match_text.as_str(), r.index))
                .collect::<Vec<_>>(),
            vec![
                (1, "[Image #1]", input.find("[Image #1]").unwrap()),
                (
                    2,
                    "[Pasted text #2 +3 lines]",
                    input.find("[Pasted text #2 +3 lines]").unwrap()
                ),
                (
                    4,
                    "[...Truncated text #4 +9 lines...]",
                    input.find("[...Truncated text #4 +9 lines...]").unwrap()
                ),
            ]
        );
        assert_eq!(format_image_ref(12), "[Image #12]");
    }

    /// Expected values from CC `expandPastedTextRefs` under Node and Bun:
    /// content goes in as it is (its `$` patterns and reference-like text
    /// stay), references are found in the original input only, `\d` is ASCII
    /// and id 0 is no reference.
    #[test]
    fn expand_pasted_text_refs_splices_like_official() {
        let pasted = BTreeMap::from([
            (
                1,
                PastedContent::Text {
                    id: 1,
                    content: "$5 $HOME $& [Pasted text #2]".to_string(),
                },
            ),
            (
                2,
                PastedContent::Text {
                    id: 2,
                    content: "TWO".to_string(),
                },
            ),
            (
                3,
                PastedContent::Image {
                    id: 3,
                    media_type: None,
                    data: None,
                    filename: None,
                    dimensions: None,
                    source_path: None,
                },
            ),
        ]);
        assert_eq!(
            expand_pasted_text_refs("[Pasted text #1 +2 lines] and [Pasted text #2]", &pasted),
            "$5 $HOME $& [Pasted text #2] and TWO"
        );
        assert_eq!(
            expand_pasted_text_refs(
                "x [Image #3] [Pasted text #\u{661}] [Pasted text #0] [...Truncated text #2 +9 lines...]",
                &pasted
            ),
            "x [Image #3] [Pasted text #\u{661}] [Pasted text #0] TWO"
        );
    }
}
