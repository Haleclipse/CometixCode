//! Tool-result storage and replacement helpers.
//! Maps to CC `utils/toolResultStorage.ts`.
//!
//! The official implementation can persist large tool results and replace
//! them with previews (`buildLargeToolResultMessage`:189,
//! `generatePreview`:339, driven by `Tool.maxResultSizeChars` Tool.ts:466).
//! Session persistence is live; mapped results, text or an array of text
//! blocks, use the per-tool threshold before model delivery, and the
//! aggregate per-message budget remains a separate replay-stable pass.

use crate::types::message::ToolResultContentBlock;

pub const TOOL_RESULT_CLEARED_MESSAGE: &str = "[Old tool result content cleared]";
/// Maps to CC `utils/toolResultStorage.ts` `PERSISTED_OUTPUT_TAG`.
pub const PERSISTED_OUTPUT_TAG: &str = "<persisted-output>";
/// Maps to CC `utils/toolResultStorage.ts` `PERSISTED_OUTPUT_CLOSING_TAG`.
pub const PERSISTED_OUTPUT_CLOSING_TAG: &str = "</persisted-output>";
pub use crate::constants::tool_limits::MAX_TOOL_RESULTS_PER_MESSAGE_CHARS;
pub const TOOL_RESULTS_SUBDIR: &str = "tool-results";
/// Maps to CC `utils/toolResultStorage.ts` `PREVIEW_SIZE_BYTES`.
pub const PREVIEW_SIZE_BYTES: usize = 2000;
/// Maps to CC `utils/toolResultStorage.ts` `PERSIST_THRESHOLD_OVERRIDE_FLAG`'s
/// sibling gate used by `provisionContentReplacementState(...)`.
pub const CONTENT_REPLACEMENT_FEATURE: &str = "tengu_hawthorn_steeple";
/// Maps to CC `PERSIST_THRESHOLD_OVERRIDE_FLAG`.
pub const PERSIST_THRESHOLD_OVERRIDE_FEATURE: &str = "tengu_satin_quoll";
/// Maps to CC `utils/toolResultStorage.ts` `getPerMessageBudgetLimit()`
/// GrowthBook override name.
pub const PER_MESSAGE_BUDGET_LIMIT_FEATURE: &str = "tengu_hawthorn_window";

/// Maps to CC `utils/toolResultStorage.ts` `ContentReplacementState`.
///
/// Cometix keeps session writes disabled, so replacements are in-memory clear
/// markers rather than persisted-output preview strings. The important cache
/// contract still applies: once a tool_use_id has been seen, its replacement
/// decision is frozen and re-applied byte-identically on later passes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContentReplacementState {
    pub seen_ids: std::collections::HashSet<String>,
    pub replacements: std::collections::HashMap<String, String>,
}

impl ContentReplacementState {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Maps to: CC `ToolUseContext.contentReplacementState` (`Tool.ts:292`), the
/// `ContentReplacementState` object its holders share: the REPL's ref
/// (`REPL.tsx:2039-2044`), a teammate's `teammateReplacementState`
/// (`inProcessRunner.ts:1043`), and every context handed it.
///
/// Shared and mutable because CC's is a plain object reference that
/// `applyToolResultBudget` updates in place (`query.ts:379-381`;
/// `toolResultStorage.ts:759-762`: "The caller holds a stable reference across
/// turns"). A plain `Option<ContentReplacementState>` on a context cloned by
/// value could not express that: every holder would need the new state carried
/// back after each query. `Clone` shares; [`Self::cloned_contents`] is CC
/// `cloneContentReplacementState` (`toolResultStorage.ts:405-413`).
///
/// Same carrier shape as `tool::SharedDenialTracking`.
#[derive(Clone)]
pub struct SharedContentReplacementState(std::sync::Arc<std::sync::Mutex<ContentReplacementState>>);

impl SharedContentReplacementState {
    pub fn new(state: ContentReplacementState) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(state)))
    }

    /// CC `cloneContentReplacementState`: a new object with copies of the
    /// Set and the Map.
    pub fn cloned_contents(&self) -> Self {
        Self::new(self.snapshot())
    }

    pub fn snapshot(&self) -> ContentReplacementState {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Runs `operation` on the shared object in place.
    pub fn with_state<R>(&self, operation: impl FnOnce(&mut ContentReplacementState) -> R) -> R {
        operation(
            &mut self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    pub fn same_identity(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for SharedContentReplacementState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.snapshot().fmt(f)
    }
}

impl PartialEq for SharedContentReplacementState {
    fn eq(&self, other: &Self) -> bool {
        self.same_identity(other) || self.snapshot() == other.snapshot()
    }
}

impl Eq for SharedContentReplacementState {}

/// Maps to CC `utils/toolResultStorage.ts` `ContentReplacementRecord`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentReplacementRecord {
    /// Official discriminator. Currently always `tool-result`.
    #[serde(default = "tool_result_content_replacement_kind")]
    pub kind: String,
    pub tool_use_id: String,
    pub replacement: String,
}

fn tool_result_content_replacement_kind() -> String {
    "tool-result".to_string()
}

impl ContentReplacementRecord {
    pub fn tool_result(tool_use_id: String, replacement: String) -> Self {
        Self {
            kind: tool_result_content_replacement_kind(),
            tool_use_id,
            replacement,
        }
    }
}

/// Maps to CC `utils/toolResultStorage.ts` transcript-loaded
/// `ContentReplacementRecord[]` handling before
/// `reconstructContentReplacementState(...)`.
pub fn content_replacement_records_from_values(
    values: &[serde_json::Value],
) -> Vec<ContentReplacementRecord> {
    values
        .iter()
        .filter_map(|value| {
            let kind = value.get("kind")?.as_str()?;
            if kind != "tool-result" {
                return None;
            }
            let tool_use_id = value.get("toolUseId")?.as_str()?;
            let replacement = value.get("replacement")?.as_str()?;
            Some(ContentReplacementRecord::tool_result(
                tool_use_id.to_string(),
                replacement.to_string(),
            ))
        })
        .collect()
}

/// Maps to CC `utils/toolResultStorage.ts`
/// `reconstructContentReplacementState(...)`.
pub fn reconstruct_content_replacement_state(
    messages: &[crate::types::message::Message],
    records: &[ContentReplacementRecord],
    inherited_replacements: Option<&std::collections::HashMap<String, String>>,
) -> ContentReplacementState {
    let mut state = ContentReplacementState::new();
    let candidate_ids = collect_tool_result_groups(messages)
        .into_iter()
        .flatten()
        .map(|candidate| candidate.tool_use_id)
        .collect::<std::collections::HashSet<_>>();

    for id in &candidate_ids {
        state.seen_ids.insert(id.clone());
    }
    for record in records {
        if candidate_ids.contains(&record.tool_use_id) {
            state
                .replacements
                .insert(record.tool_use_id.clone(), record.replacement.clone());
        }
    }
    if let Some(inherited) = inherited_replacements {
        for (id, replacement) in inherited {
            if candidate_ids.contains(id) && !state.replacements.contains_key(id) {
                state.replacements.insert(id.clone(), replacement.clone());
            }
        }
    }
    state
}

/// Maps to CC `utils/toolResultStorage.ts:1001-1012`
/// `reconstructForSubagentResume(...)`.
///
/// The AgentTool-resume variant of the reconstruction: it encapsulates the
/// feature-flag gate (an absent parent state means the feature is off, so the
/// resumed agent gets no state either) plus the parent gap-fill that covers a
/// fork's inherited `mustReapply` replacements, which the sidechain has applied
/// but never recorded.
pub fn reconstruct_for_subagent_resume(
    parent_state: Option<&ContentReplacementState>,
    resumed_messages: &[crate::types::message::Message],
    sidechain_records: &[ContentReplacementRecord],
) -> Option<ContentReplacementState> {
    let parent_state = parent_state?;
    Some(reconstruct_content_replacement_state(
        resumed_messages,
        sidechain_records,
        Some(&parent_state.replacements),
    ))
}

/// Maps to CC `utils/toolResultStorage.ts`
/// `provisionContentReplacementState(...)`.
///
/// The official feature gate returns `undefined` when disabled. Rust mirrors
/// that with `None`; callers skip `applyToolResultBudget(...)` when the state is
/// absent but keep this helper at the official query/REPL provisioning seam.
pub fn provision_content_replacement_state(
    initial_messages: Option<&[crate::types::message::Message]>,
    initial_content_replacements: &[ContentReplacementRecord],
) -> Option<ContentReplacementState> {
    provision_content_replacement_state_with_enabled(
        is_content_replacement_enabled(),
        initial_messages,
        initial_content_replacements,
    )
}

fn provision_content_replacement_state_with_enabled(
    enabled: bool,
    initial_messages: Option<&[crate::types::message::Message]>,
    initial_content_replacements: &[ContentReplacementRecord],
) -> Option<ContentReplacementState> {
    if !enabled {
        return None;
    }
    Some(if let Some(messages) = initial_messages {
        reconstruct_content_replacement_state(messages, initial_content_replacements, None)
    } else {
        ContentReplacementState::new()
    })
}

/// Maps to CC `getFeatureValue_CACHED_MAY_BE_STALE('tengu_hawthorn_steeple', false)`
/// as consumed by `provisionContentReplacementState(...)`.
///
/// Cometix resolves the gate from the source-controlled switch table instead of
/// GrowthBook.
pub fn is_content_replacement_enabled() -> bool {
    crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::ToolResultContentReplacement,
    )
}

/// Maps to CC `utils/toolResultStorage.ts` `getPerMessageBudgetLimit()`.
///
/// Cometix resolves the `tengu_hawthorn_window` override from the
/// source-controlled switch table instead of GrowthBook.
pub fn get_per_message_budget_limit() -> usize {
    let override_value = crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::PerMessageBudgetLimitOverride,
    )
    .then(serde_json::Value::default);
    per_message_budget_limit_from_feature_value(override_value.as_ref())
}

/// Maps to CC `getPersistenceThreshold(toolName, declaredMaxResultSizeChars)`.
///
/// Cometix resolves the `tengu_satin_quoll` override map from the
/// source-controlled switch table instead of GrowthBook.
pub fn get_persistence_threshold(tool_name: &str, declared_max: usize) -> usize {
    if declared_max == usize::MAX {
        return usize::MAX;
    }
    let overrides = crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::PersistThresholdOverrides,
    )
    .then(serde_json::Map::new);
    if let Some(override_value) = overrides
        .as_ref()
        .and_then(|values| values.get(tool_name))
        .and_then(serde_json::Value::as_f64)
        .filter(|value| value.is_finite() && *value > 0.0)
    {
        return override_value as usize;
    }
    declared_max.min(crate::constants::tool_limits::DEFAULT_MAX_RESULT_SIZE_CHARS)
}

fn per_message_budget_limit_from_feature_value(value: Option<&serde_json::Value>) -> usize {
    let Some(number) = value.and_then(|value| value.as_f64()) else {
        return MAX_TOOL_RESULTS_PER_MESSAGE_CHARS;
    };
    if number.is_finite() && number > 0.0 {
        number as usize
    } else {
        MAX_TOOL_RESULTS_PER_MESSAGE_CHARS
    }
}

/// Maps to CC `utils/toolResultStorage.ts` `isToolResultContentEmpty(...)`
/// (`:250-265`): a string is empty when its ECMAScript `trim()` is, an array
/// when each of its blocks is a text block whose `text` is, or is no string.
/// The content is the array `content_blocks` when there is one.
pub fn is_tool_result_content_empty(
    content: &str,
    content_blocks: &[ToolResultContentBlock],
) -> bool {
    use crate::utils::string_utils::JsTrim;
    if content_blocks.is_empty() {
        return content.js_trim().is_empty();
    }
    content_blocks.iter().all(|block| match block {
        ToolResultContentBlock::Text { text } => text.js_trim().is_empty(),
        // What reads as no `Text` is a text block whose `text` is no string.
        ToolResultContentBlock::RawBlock(block) => {
            block.get("type").and_then(serde_json::Value::as_str) == Some("text")
                && block.get("text").is_some_and(|text| !text.is_string())
        }
        _ => false,
    })
}

/// The TypeError CC's `maybePersistLargeToolResult` (`:272-306`) throws on a
/// block's raw `content` (`None` is `undefined`), up to where it reads the
/// size: `isToolResultContentEmpty` (`:250-265`), then `hasImageBlock`
/// (`:507-516`), then `contentSize` (`:518-529`), each as JS evaluates it.
/// `None` when it gets past `contentSize`. A tool's own content never throws
/// there; an MCP tool's PostToolUse replacement can (`toolExecution.ts:1493-1496`).
///
/// The text is Node's wording over the source's names. CC's minified bundle
/// renames `content`, and Bun words each one differently. A text block whose
/// `text` is neither a string, `null`, nor missing adds its `text.length`
/// (`NaN` for most), and CC may persist on that size; that is not a throw,
/// and [`content_size`] counts such a block as nothing.
pub fn tool_result_content_type_error(content: Option<&serde_json::Value>) -> Option<String> {
    use crate::utils::string_utils::JsTrim;
    use serde_json::Value;
    const IN_NULL: &str = "Cannot use 'in' operator to search for 'type' in null";
    let content = match content {
        // `!content`, and a string, which `contentSize` reads `.length` of.
        None | Some(Value::Null | Value::Bool(false) | Value::String(_)) => return None,
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => return None,
        Some(content) => content,
    };
    let Value::Array(blocks) = content else {
        // Both checks pass a non-array by; `contentSize` calls its `reduce`.
        return Some("content.reduce is not a function".to_string());
    };
    // `isToolResultContentEmpty`'s `every`: `typeof block === 'object'` holds
    // for `null`, whose `'type' in block` throws.
    let mut all_empty_text = true;
    for block in blocks {
        let empty_text = match block {
            Value::Null => return Some(IN_NULL.to_string()),
            Value::Object(block) => {
                block.get("type").and_then(Value::as_str) == Some("text")
                    && block.get("text").is_some_and(|text| {
                        text.as_str().is_none_or(|text| text.js_trim().is_empty())
                    })
            }
            _ => false,
        };
        if !empty_text {
            all_empty_text = false;
            break;
        }
    }
    // An empty array is `every`'s true too.
    if all_empty_text {
        return None;
    }
    // `hasImageBlock`'s `some`, which stops at the first image.
    for block in blocks {
        match block {
            Value::Null => return Some(IN_NULL.to_string()),
            Value::Object(block) if block.get("type").and_then(Value::as_str) == Some("image") => {
                return None;
            }
            _ => {}
        }
    }
    // `contentSize`'s `reduce`: every entry is non-null by now, and only a
    // text block's `text.length` can throw.
    blocks.iter().find_map(|block| match block {
        Value::Object(block) if block.get("type").and_then(Value::as_str) == Some("text") => {
            match block.get("text") {
                None => Some("Cannot read properties of undefined (reading 'length')".to_string()),
                Some(Value::Null) => {
                    Some("Cannot read properties of null (reading 'length')".to_string())
                }
                Some(_) => None,
            }
        }
        _ => None,
    })
}

/// Maps to CC `utils/toolResultStorage.ts` `isContentAlreadyCompacted(...)`.
pub fn is_content_already_compacted(content: &str) -> bool {
    // Official budget-produced previews always start with this tag; use
    // `starts_with` to avoid false positives when a tool result merely includes
    // the tag later in ordinary output.
    content.starts_with(PERSISTED_OUTPUT_TAG)
}

/// Maps to CC `utils/toolResultStorage.ts` empty-content marker in
/// `maybePersistLargeToolResult(...)`.
pub fn empty_tool_result_content_marker(tool_name: &str) -> String {
    format!("({tool_name} completed with no output)")
}

/// Maps to CC `utils/toolResultStorage.ts` `getToolResultsDir()`.
pub fn get_tool_results_dir() -> std::path::PathBuf {
    crate::utils::session_storage::get_project_dir(
        &crate::bootstrap::state::get_original_cwd()
            .display()
            .to_string(),
    )
    .join(crate::bootstrap::state::get_session_id())
    .join(TOOL_RESULTS_SUBDIR)
}

/// Maps to CC `utils/toolResultStorage.ts` `getToolResultPath(...)`.
pub fn get_tool_result_path(id: &str, is_json: bool) -> std::path::PathBuf {
    let ext = if is_json { "json" } else { "txt" };
    get_tool_results_dir().join(format!("{id}.{ext}"))
}

/// Maps to CC `utils/toolResultStorage.ts` `ensureToolResultsDir()`.
pub fn ensure_tool_results_dir() {
    // Official code intentionally ignores mkdir errors because the directory may
    // already exist; callers handle any later write error with file-specific
    // context.
    let _ = std::fs::create_dir_all(get_tool_results_dir());
}

/// Maps to CC `utils/toolResultStorage.ts` `PersistedToolResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedToolResult {
    pub filepath: std::path::PathBuf,
    pub original_size: usize,
    pub is_json: bool,
    pub preview: String,
    pub has_more: bool,
}

/// Maps to CC `utils/toolResultStorage.ts` `PersistToolResultError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistToolResultError {
    pub error: String,
}

/// Maps to CC `utils/toolResultStorage.ts` `persistToolResult(...)` string arm.
pub fn persist_tool_result_text(
    content: &str,
    tool_use_id: &str,
) -> Result<PersistedToolResult, PersistToolResultError> {
    persist_tool_result(content, tool_use_id, false)
}

/// Maps to CC `utils/toolResultStorage.ts` `persistToolResult(...)` array arm
/// (`:141-155`): the blocks as JSON, text blocks only.
fn persist_tool_result_blocks(
    content_blocks: &[ToolResultContentBlock],
    tool_use_id: &str,
) -> Result<PersistedToolResult, PersistToolResultError> {
    if content_blocks
        .iter()
        .any(|block| !matches!(block, ToolResultContentBlock::Text { .. }))
    {
        return Err(PersistToolResultError {
            error: "Cannot persist tool results containing non-text content".to_string(),
        });
    }
    let content =
        serde_json::to_string_pretty(content_blocks).map_err(|error| PersistToolResultError {
            error: error.to_string(),
        })?;
    persist_tool_result(&content, tool_use_id, true)
}

/// Maps to CC `utils/toolResultStorage.ts` `persistToolResult(...)`
/// (`:153-183`), from the text to write on.
fn persist_tool_result(
    content: &str,
    tool_use_id: &str,
    is_json: bool,
) -> Result<PersistedToolResult, PersistToolResultError> {
    ensure_tool_results_dir();
    let filepath = get_tool_result_path(tool_use_id, is_json);
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&filepath)
    {
        Ok(mut file) => {
            if let Err(error) = std::io::Write::write_all(&mut file, content.as_bytes()) {
                tracing::error!(?error, ?filepath, "failed to persist tool result");
                return Err(PersistToolResultError {
                    error: error.to_string(),
                });
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => {
            tracing::error!(?error, ?filepath, "failed to persist tool result");
            return Err(PersistToolResultError {
                error: error.to_string(),
            });
        }
    }

    let (preview, has_more) = generate_preview(content, PREVIEW_SIZE_BYTES);
    Ok(PersistedToolResult {
        filepath,
        original_size: content.encode_utf16().count(),
        is_json,
        preview,
        has_more,
    })
}

/// Maps to CC `utils/toolResultStorage.ts` `buildLargeToolResultMessage(...)`.
pub fn build_large_tool_result_message(result: &PersistedToolResult) -> String {
    use crate::utils::format::format_file_size;
    let mut message = String::new();
    message.push_str(PERSISTED_OUTPUT_TAG);
    message.push('\n');
    message.push_str(&format!(
        "Output too large ({}). Full output saved to: {}\n\n",
        format_file_size(result.original_size as u64),
        result.filepath.display()
    ));
    message.push_str(&format!(
        "Preview (first {}):\n",
        format_file_size(PREVIEW_SIZE_BYTES as u64)
    ));
    message.push_str(&result.preview);
    if result.has_more {
        message.push_str("\n...\n");
    } else {
        message.push('\n');
    }
    message.push_str(PERSISTED_OUTPUT_CLOSING_TAG);
    message
}

fn byte_index_after_utf16_units(content: &str, max_units: usize) -> usize {
    let mut units = 0usize;
    let mut end = 0usize;
    for (index, character) in content.char_indices() {
        let character_units = character.len_utf16();
        if units.saturating_add(character_units) > max_units {
            break;
        }
        units += character_units;
        end = index + character.len_utf8();
    }
    end
}

/// Maps to CC `utils/toolResultStorage.ts` `generatePreview(...)`.
pub fn generate_preview(content: &str, preview_size_units: usize) -> (String, bool) {
    let total_units = content.encode_utf16().count();
    if total_units <= preview_size_units {
        return (content.to_string(), false);
    }
    let end = byte_index_after_utf16_units(content, preview_size_units);
    // Prefer a newline cut in the latter half of the UTF-16 window.
    let truncated = &content[..end];
    let cut = truncated
        .rfind('\n')
        .filter(|&index| truncated[..index].encode_utf16().count() > preview_size_units / 2)
        .unwrap_or(end);
    // SAFETY DEVIATION: JS can split a surrogate pair at the exact code-unit
    // boundary. Rust strings cannot represent a lone surrogate, so keep the
    // preceding complete scalar instead.
    (content[..cut].to_string(), true)
}

/// Maps to: CC `maybePersistLargeToolResult` (`:301-333`) past its emptiness
/// guard, for a block whose content is `content`, or the array
/// `content_blocks` when there is one: an array with an image goes as it is,
/// one whose text is past the tool's threshold is persisted and becomes its
/// `<persisted-output>` message.
pub fn maybe_persist_large_tool_result(
    content: String,
    content_blocks: Vec<ToolResultContentBlock>,
    tool_name: &str,
    tool_use_id: &str,
    declared_max: usize,
) -> (String, Vec<ToolResultContentBlock>) {
    if content_blocks.is_empty() {
        let content =
            maybe_persist_large_tool_result_text(&content, tool_name, tool_use_id, declared_max);
        return (content, content_blocks);
    }
    if content_blocks.iter().any(ToolResultContentBlock::is_image)
        || content_size(&content_blocks) <= get_persistence_threshold(tool_name, declared_max)
    {
        return (content, content_blocks);
    }
    match persist_tool_result_blocks(&content_blocks, tool_use_id) {
        Ok(result) => (build_large_tool_result_message(&result), Vec::new()),
        Err(_) => (content, content_blocks),
    }
}

/// Maps to: CC `contentSize` (`:518-529`) of an array: its text blocks'
/// lengths, in UTF-16 units.
fn content_size(content_blocks: &[ToolResultContentBlock]) -> usize {
    content_blocks
        .iter()
        .map(|block| match block {
            ToolResultContentBlock::Text { text } => text.encode_utf16().count(),
            _ => 0,
        })
        .sum()
}

/// Source-shaped per-tool result persistence for already-mapped text output.
pub fn maybe_persist_large_tool_result_text(
    content: &str,
    tool_name: &str,
    tool_use_id: &str,
    declared_max: usize,
) -> String {
    let threshold = get_persistence_threshold(tool_name, declared_max);
    if content.encode_utf16().count() <= threshold {
        return content.to_string();
    }
    persist_tool_result_text(content, tool_use_id)
        .map(|result| build_large_tool_result_message(&result))
        .unwrap_or_else(|_| content.to_string())
}

/// The `content` of the block [`process_tool_result_block`] returns, as its
/// callers read it (`typeof block.content === 'string'`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcessedToolResultContent {
    Text(String),
    /// A content array: an image the tool's mapping sent as a block, which
    /// `maybePersistLargeToolResult` keeps as it is (`hasImageBlock`).
    Blocks,
}

/// Maps to: CC `utils/toolResultStorage.ts:205-226` `processToolResultBlock`:
/// the tool's `mapToolResultToToolResultBlockParam`, then
/// `maybePersistLargeToolResult` (`:272-336`) with the tool's threshold —
/// empty content becomes the no-output marker, content past the threshold is
/// persisted and replaced by its `<persisted-output>` message.
///
/// Scope: the shell tools' results. Their array content is an image block
/// (or a Bash `structuredContent`, which their `call` never sets), found by
/// `model_content_blocks_from_tool_output`; a text-only array, which would
/// still meet the emptiness and size checks, does not arise.
pub fn process_tool_result_block(
    tool: &dyn crate::tool::ToolCall,
    data: &crate::tool::ToolOutput,
    tool_use_id: &str,
) -> ProcessedToolResultContent {
    if !crate::services::tools::tool_execution::model_content_blocks_from_tool_output(data)
        .is_empty()
    {
        return ProcessedToolResultContent::Blocks;
    }
    let (content, _status) = tool.map_tool_result_to_tool_result_block_param(data, tool_use_id);
    if is_tool_result_content_empty(&content, &[]) {
        return ProcessedToolResultContent::Text(empty_tool_result_content_marker(tool.name()));
    }
    ProcessedToolResultContent::Text(maybe_persist_large_tool_result_text(
        &content,
        tool.name(),
        tool_use_id,
        tool.max_result_size_chars(),
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyToolResultBudgetResult {
    pub messages: Vec<crate::types::message::Message>,
    /// Maps to CC `utils/toolResultStorage.ts` `newlyReplaced` records passed
    /// to `query.ts`'s optional `recordContentReplacement(...)` callback.
    pub newly_replaced: Vec<ContentReplacementRecord>,
}

/// Maps to: CC `utils/toolResultStorage.ts` `applyToolResultBudget(...)`.
pub fn apply_tool_result_budget(
    messages: Vec<crate::types::message::Message>,
) -> Vec<crate::types::message::Message> {
    let mut state = ContentReplacementState::new();
    apply_tool_result_budget_with_state(messages, &mut state)
}

/// Maps to CC `utils/toolResultStorage.ts` `enforceToolResultBudget(...)` plus
/// `applyToolResultBudget(...)` with a provisioned `ContentReplacementState`.
pub fn apply_tool_result_budget_with_state(
    messages: Vec<crate::types::message::Message>,
    state: &mut ContentReplacementState,
) -> Vec<crate::types::message::Message> {
    apply_tool_result_budget_with_state_and_skip_tool_names(
        messages,
        state,
        &std::collections::HashSet::new(),
    )
}

/// Maps to CC `utils/toolResultStorage.ts` `applyToolResultBudget(...)`
/// `skipToolNames` / `enforceToolResultBudget(...)` skip handling.
pub fn apply_tool_result_budget_with_state_and_skip_tool_names(
    messages: Vec<crate::types::message::Message>,
    state: &mut ContentReplacementState,
    skip_tool_names: &std::collections::HashSet<String>,
) -> Vec<crate::types::message::Message> {
    apply_tool_result_budget_with_state_and_skip_tool_names_result(messages, state, skip_tool_names)
        .messages
}

/// Maps to CC `utils/toolResultStorage.ts` `enforceToolResultBudget(...)`
/// return value `{ messages, newlyReplaced }` consumed by
/// `applyToolResultBudget(...)`.
pub fn apply_tool_result_budget_with_state_and_skip_tool_names_result(
    mut messages: Vec<crate::types::message::Message>,
    state: &mut ContentReplacementState,
    skip_tool_names: &std::collections::HashSet<String>,
) -> ApplyToolResultBudgetResult {
    let groups = collect_tool_result_groups(&messages);
    let limit = get_per_message_budget_limit();
    let tool_name_by_use_id = if skip_tool_names.is_empty() {
        std::collections::HashMap::new()
    } else {
        build_tool_name_map(&messages)
    };
    let mut replacement_map = std::collections::HashMap::<String, String>::new();
    let mut newly_replaced = Vec::<ContentReplacementRecord>::new();

    for group in groups {
        let mut must_reapply = Vec::<ToolResultCandidate>::new();
        let mut frozen = Vec::<ToolResultCandidate>::new();
        let mut fresh = Vec::<ToolResultCandidate>::new();

        for candidate in group {
            if state.replacements.contains_key(&candidate.tool_use_id) {
                must_reapply.push(candidate);
            } else if state.seen_ids.contains(&candidate.tool_use_id) {
                frozen.push(candidate);
            } else {
                fresh.push(candidate);
            }
        }

        for candidate in must_reapply {
            if let Some(replacement) = state.replacements.get(&candidate.tool_use_id) {
                replacement_map.insert(candidate.tool_use_id, replacement.clone());
            }
        }

        if fresh.is_empty() {
            for candidate in frozen {
                state.seen_ids.insert(candidate.tool_use_id);
            }
            continue;
        }

        let mut skipped_fresh = Vec::<ToolResultCandidate>::new();
        let mut eligible_fresh = Vec::<ToolResultCandidate>::new();
        for candidate in fresh {
            let should_skip = tool_name_by_use_id
                .get(&candidate.tool_use_id)
                .is_some_and(|tool_name| skip_tool_names.contains(tool_name));
            if should_skip {
                skipped_fresh.push(candidate);
            } else {
                eligible_fresh.push(candidate);
            }
        }

        let frozen_size = frozen.iter().map(|candidate| candidate.len).sum::<usize>();
        let fresh_size = eligible_fresh
            .iter()
            .map(|candidate| candidate.len)
            .sum::<usize>();
        let mut selected = Vec::<ToolResultCandidate>::new();
        if frozen_size + fresh_size > limit {
            let mut remaining = frozen_size + fresh_size;
            let mut clearable = eligible_fresh
                .iter()
                .cloned()
                .filter(|candidate| candidate.clearable)
                .collect::<Vec<_>>();
            clearable.sort_by(|left, right| right.len.cmp(&left.len));
            for candidate in clearable {
                if remaining <= limit {
                    break;
                }
                remaining = remaining.saturating_sub(candidate.len);
                selected.push(candidate);
            }
        }

        let selected_ids = selected
            .iter()
            .map(|candidate| candidate.tool_use_id.clone())
            .collect::<std::collections::HashSet<_>>();
        for candidate in frozen
            .into_iter()
            .chain(skipped_fresh.into_iter())
            .chain(eligible_fresh.into_iter())
            .filter(|candidate| !selected_ids.contains(&candidate.tool_use_id))
        {
            state.seen_ids.insert(candidate.tool_use_id);
        }

        for candidate in selected {
            state.seen_ids.insert(candidate.tool_use_id.clone());
            state.replacements.insert(
                candidate.tool_use_id.clone(),
                TOOL_RESULT_CLEARED_MESSAGE.to_string(),
            );
            replacement_map.insert(
                candidate.tool_use_id.clone(),
                TOOL_RESULT_CLEARED_MESSAGE.to_string(),
            );
            newly_replaced.push(ContentReplacementRecord::tool_result(
                candidate.tool_use_id,
                TOOL_RESULT_CLEARED_MESSAGE.to_string(),
            ));
        }
    }

    replace_tool_result_contents(&mut messages, &replacement_map);
    ApplyToolResultBudgetResult {
        messages,
        newly_replaced,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ToolResultCandidate {
    message_index: usize,
    content_index: usize,
    tool_use_id: String,
    len: usize,
    clearable: bool,
}

/// Maps to CC `utils/toolResultStorage.ts` `buildToolNameMap(...)`.
fn build_tool_name_map(
    messages: &[crate::types::message::Message],
) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    for message in messages {
        let crate::types::message::Message::Assistant(assistant) = message else {
            continue;
        };
        for content in &assistant.content {
            let crate::types::message::AssistantContent::ToolUse(tool_use) = content else {
                continue;
            };
            map.insert(tool_use.id.0.clone(), tool_use.name.clone());
        }
    }
    map
}

/// Maps to CC `utils/toolResultStorage.ts` `collectCandidatesByMessage(...)`.
///
/// `normalizeMessagesForAPI(...)` merges adjacent user-like messages until an
/// assistant boundary, so aggregate tool-result budgeting must evaluate the
/// same API-level group rather than each stored `UserMessage` independently.
/// Rust messages do not yet carry assistant fragment ids, so same-id assistant
/// rejoin handling is intentionally left to the future transcript-id port.
fn collect_tool_result_groups(
    messages: &[crate::types::message::Message],
) -> Vec<Vec<ToolResultCandidate>> {
    let mut groups = Vec::<Vec<ToolResultCandidate>>::new();
    let mut current = Vec::<ToolResultCandidate>::new();

    let flush = |groups: &mut Vec<Vec<ToolResultCandidate>>,
                 current: &mut Vec<ToolResultCandidate>| {
        if !current.is_empty() {
            groups.push(std::mem::take(current));
        }
    };

    for (message_index, message) in messages.iter().enumerate() {
        match message {
            crate::types::message::Message::User(user) => {
                for (content_index, content) in user.content.iter().enumerate() {
                    let crate::types::message::UserContent::ToolResult(result) = content else {
                        continue;
                    };
                    // CC `collectCandidatesFromMessage` (`:561-572`), over
                    // the array when the content is one.
                    let blocks = &result.content_blocks;
                    let len = if blocks.is_empty() {
                        if result.content.is_empty()
                            || is_content_already_compacted(&result.content)
                        {
                            continue;
                        }
                        result.content.encode_utf16().count()
                    } else {
                        if blocks.iter().any(ToolResultContentBlock::is_image) {
                            continue;
                        }
                        content_size(blocks)
                    };
                    current.push(ToolResultCandidate {
                        message_index,
                        content_index,
                        tool_use_id: result.tool_use_id.0.clone(),
                        len,
                        // An array with a block that is no text cannot be
                        // persisted (`:144-151`), so CC leaves it be.
                        clearable: blocks
                            .iter()
                            .all(|block| matches!(block, ToolResultContentBlock::Text { .. }))
                            && result.content != TOOL_RESULT_CLEARED_MESSAGE,
                    });
                }
            }
            crate::types::message::Message::Assistant(_) => flush(&mut groups, &mut current),
            crate::types::message::Message::System(_)
            | crate::types::message::Message::Attachment(_)
            | crate::types::message::Message::Progress(_) => {}
        }
    }
    flush(&mut groups, &mut current);

    groups
}

/// Maps to CC `utils/toolResultStorage.ts` `replaceToolResultContents(...)`.
fn replace_tool_result_contents(
    messages: &mut [crate::types::message::Message],
    replacement_map: &std::collections::HashMap<String, String>,
) {
    if replacement_map.is_empty() {
        return;
    }

    for message in messages {
        let crate::types::message::Message::User(user) = message else {
            continue;
        };
        for content in &mut user.content {
            let crate::types::message::UserContent::ToolResult(result) = content else {
                continue;
            };
            if let Some(replacement) = replacement_map.get(&result.tool_use_id.0) {
                result.content = replacement.clone();
                result.content_blocks.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_counts_javascript_utf16_units_without_splitting_rust_scalars() {
        assert_eq!(generate_preview("a😀b", 3), ("a😀".to_string(), true));
        assert_eq!(generate_preview("a😀b", 4), ("a😀b".to_string(), false));
    }

    /// CC `isToolResultContentEmpty` (`:250-265`) tests `content.trim()`:
    /// ECMAScript whitespace takes U+FEFF and not U+0085, where Rust's
    /// Unicode `White_Space` does the reverse.
    #[test]
    fn content_is_empty_by_ecmascript_trim() {
        assert!(is_tool_result_content_empty(" \n\t\u{feff}\u{a0}", &[]));
        assert!(!is_tool_result_content_empty("\u{85}", &[]));
        assert!(!is_tool_result_content_empty(" x ", &[]));
    }
}

#[cfg(test)]
mod phase_tp_a_tests {
    use super::*;
    use serde_json::json;

    /// CC `toolResultStorage.ts:250-265`, `:507-529` as Node evaluates them
    /// on an MCP replacement (`toolExecution.ts:1493-1496`): which shapes
    /// throw a TypeError on the way to the size, and with which text.
    #[test]
    fn replacement_shapes_throw_what_node_throws_like_official() {
        const REDUCE: &str = "content.reduce is not a function";
        const IN_NULL: &str = "Cannot use 'in' operator to search for 'type' in null";
        let cases: Vec<(Option<serde_json::Value>, Option<&str>)> = vec![
            (Some(json!(42)), Some(REDUCE)),
            (Some(json!(true)), Some(REDUCE)),
            (Some(json!({"a": 1})), Some(REDUCE)),
            (Some(json!([null])), Some(IN_NULL)),
            (Some(json!(["a", null])), Some(IN_NULL)),
            (Some(json!([null, {"type": "image"}])), Some(IN_NULL)),
            (
                Some(json!([{"type": "text"}])),
                Some("Cannot read properties of undefined (reading 'length')"),
            ),
            (
                Some(json!([{"type": "text", "text": "a"}, {"type": "text", "text": null}])),
                Some("Cannot read properties of null (reading 'length')"),
            ),
            (Some(json!([{"type": "image"}, null])), None),
            (Some(json!([{"type": "text", "text": null}])), None),
            (Some(json!([])), None),
            (Some(json!([5])), None),
            (Some(json!("txt")), None),
            (None, None),
        ];
        for (content, expected) in cases {
            assert_eq!(
                tool_result_content_type_error(content.as_ref()).as_deref(),
                expected,
                "{content:?}"
            );
        }
    }
}
