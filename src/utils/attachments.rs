//! Attachment collection seam.
//! Maps to official `utils/attachments.ts` `getAttachmentMessages(...)` and
//! related post-tool attachment injection helpers used by `query.ts`.
//!
//! Claude Code injects attachment messages after a tool batch and before the
//! next model continuation. This owner now handles queued commands, critical
//! reminders, LSP diagnostics, deferred-tool/agent/MCP deltas, and the shared
//! `generateFileAttachment` policy used by post-compact restoration. Remaining
//! producers stay explicit here rather than growing ad-hoc query logic.

use crate::constants::query_source::QuerySource;
use crate::services::lsp::diagnostic_registry::{
    check_for_lsp_diagnostics, clear_all_lsp_diagnostics,
};
use crate::tool::ToolUseContext;
use crate::tools::bash_tool::tool_name::BASH_TOOL_NAME;
use crate::types::message::{AttachmentMessage, Message};
use crate::types::message::{RenderableMessage, RenderableMessageKind};
use crate::types::tools::tool_matches_name;
use serde::{Deserialize, Serialize};

// ─── The Attachment union ────────────────────────────────────────────────
//
// Maps to: CC `utils/attachments.ts:440-718` `export type Attachment` plus the
// named members declared beside it (`FileAttachment` :293, `CompactFileReferenceAttachment`
// :305, `PDFReferenceAttachment` :312, `AlreadyReadFileAttachment` :321,
// `AgentMentionAttachment` :399, `AsyncHookResponseAttachment` :404,
// `HookAttachment` :352-397 + :404-437, `TeammateMailboxAttachment` :719,
// `TeamContextAttachment` :730).
//
// `AttachmentMessage.attachment` is declared loosely in CC
// (`{type: string; [key: string]: unknown}`, types/message.ts:112) but every
// value CC ever stores is a member of this union. Rust keeps the loose
// declaration honest through [`Attachment::Unknown`]: any wire payload whose
// `type` is unrecognized — or whose shape does not parse (missing required
// fields, wrong field types) — is carried as the raw `serde_json::Value` and
// round-trips losslessly. One deliberate deviation from JS spread semantics:
// extra unknown fields on a payload that DOES parse into a typed member are
// dropped on re-serialization (serde ignores unknown fields); CC's runtime
// object spread would keep them. Recorded as a batch-D seam.
//
// Nested payload types CC imports from elsewhere are typed by reusing the
// Rust type that already models each one:
//   - `FileReadToolOutput` (FileReadTool.ts:333-335, `import { type Output
//     as FileReadToolOutput }` at attachments.ts:15) →
//     `crate::tools::file_read_tool::Output`
//   - `TodoList` (utils/todo/types.ts:17-18) → `Vec<TodoItem>`
//     (state/app_state_store.rs)
//   - `Task[]` (utils/tasks.ts:76-89) → `Vec<TaskRecord>` (utils/tasks.rs)
//   - `MemoryFileInfo` (utils/claudemd.ts:229-243) → `MemoryFileInfo`
//     (utils/claudemd.rs)
//   - `HookBlockingError` (utils/hooks.ts:330-333) → `HookBlockingError`
//     (services/hooks/mod.rs)
//   - `MessageOrigin` (types/message.ts:6) → `MessageOrigin` alias
//     (types/message.rs)
// Four payloads deliberately stay `serde_json::Value` — see the field docs
// on `queued_command.prompt` (`ContentBlockParam`), `skill_discovery.signal`
// (`DiscoverySignal`), `mcp_resource.content` (`ReadResourceResult`), and
// `async_hook_response.response` (`SyncHookJSONOutput`) for the per-field
// justification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Attachment {
    /// CC `FileAttachment` (utils/attachments.ts:293-303).
    #[serde(rename = "file", rename_all = "camelCase")]
    File {
        filename: String,
        /// CC `content: FileReadToolOutput` (FileReadTool.ts:333-335).
        content: crate::tools::file_read_tool::Output,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        truncated: Option<bool>,
        #[serde(default)]
        display_path: String,
    },
    /// CC `CompactFileReferenceAttachment` (utils/attachments.ts:305-310).
    #[serde(rename = "compact_file_reference", rename_all = "camelCase")]
    CompactFileReference {
        filename: String,
        #[serde(default)]
        display_path: String,
    },
    /// CC `PDFReferenceAttachment` (utils/attachments.ts:312-319).
    #[serde(rename = "pdf_reference", rename_all = "camelCase")]
    PdfReference {
        filename: String,
        page_count: u64,
        file_size: u64,
        #[serde(default)]
        display_path: String,
    },
    /// CC `AlreadyReadFileAttachment` (utils/attachments.ts:321-331).
    #[serde(rename = "already_read_file", rename_all = "camelCase")]
    AlreadyReadFile {
        filename: String,
        /// CC `content: FileReadToolOutput` (FileReadTool.ts:333-335).
        content: crate::tools::file_read_tool::Output,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        truncated: Option<bool>,
        #[serde(default)]
        display_path: String,
    },
    /// CC inline member (utils/attachments.ts:445-453).
    #[serde(rename = "edited_text_file", rename_all = "camelCase")]
    EditedTextFile { filename: String, snippet: String },
    /// CC inline member (utils/attachments.ts:454-458).
    #[serde(rename = "edited_image_file", rename_all = "camelCase")]
    EditedImageFile {
        filename: String,
        /// CC `content: FileReadToolOutput` (FileReadTool.ts:333-335).
        content: crate::tools::file_read_tool::Output,
    },
    /// CC inline member (utils/attachments.ts:459-465).
    #[serde(rename = "directory", rename_all = "camelCase")]
    Directory {
        path: String,
        content: String,
        #[serde(default)]
        display_path: String,
    },
    /// CC inline member (utils/attachments.ts:466-475).
    #[serde(rename = "selected_lines_in_ide", rename_all = "camelCase")]
    SelectedLinesInIde {
        ide_name: String,
        line_start: u64,
        line_end: u64,
        filename: String,
        content: String,
        #[serde(default)]
        display_path: String,
    },
    /// CC inline member (utils/attachments.ts:476-479).
    #[serde(rename = "opened_file_in_ide", rename_all = "camelCase")]
    OpenedFileInIde { filename: String },
    /// CC inline member (utils/attachments.ts:480-484); `content: TodoList`
    /// = `TodoItem[]` (utils/todo/types.ts:8-18).
    #[serde(rename = "todo_reminder", rename_all = "camelCase")]
    TodoReminder {
        content: Vec<crate::utils::todo::types::TodoItem>,
        item_count: usize,
    },
    /// CC inline member (utils/attachments.ts:485-489); `content: Task[]`
    /// (utils/tasks.ts:76-89 `TaskSchema`).
    #[serde(rename = "task_reminder", rename_all = "camelCase")]
    TaskReminder {
        content: Vec<crate::utils::tasks::TaskRecord>,
        item_count: usize,
    },
    /// CC inline member (utils/attachments.ts:490-495); `content:
    /// MemoryFileInfo` (utils/claudemd.ts:229-243).
    #[serde(rename = "nested_memory", rename_all = "camelCase")]
    NestedMemory {
        path: String,
        content: crate::utils::claudemd::MemoryFileInfo,
        #[serde(default)]
        display_path: String,
    },
    /// CC inline member (utils/attachments.ts:496-524).
    #[serde(rename = "relevant_memories", rename_all = "camelCase")]
    RelevantMemories { memories: Vec<RelevantMemory> },
    /// CC inline member (utils/attachments.ts:525-530).
    #[serde(rename = "dynamic_skill", rename_all = "camelCase")]
    DynamicSkill {
        skill_dir: String,
        skill_names: Vec<String>,
        #[serde(default)]
        display_path: String,
    },
    /// CC inline member (utils/attachments.ts:531-536).
    #[serde(rename = "skill_listing", rename_all = "camelCase")]
    SkillListing {
        content: String,
        skill_count: usize,
        is_initial: bool,
    },
    /// CC inline member (utils/attachments.ts:537-542).
    #[serde(rename = "skill_discovery", rename_all = "camelCase")]
    SkillDiscovery {
        skills: Vec<DiscoveredSkill>,
        /// CC `signal: DiscoverySignal` — kept as the wire value. The CC
        /// declaration is a generated stub inferred from usage
        /// (services/skillSearch/signals.ts:1-4), no Rust producer emits this
        /// attachment yet, and no consumer reads `signal` (render uses
        /// `skills` only, AttachmentMessage.tsx / attachment_message.rs).
        /// Typing an inferred stub shape would only risk degrading real
        /// payloads to `Unknown`.
        signal: serde_json::Value,
        source: String,
    },
    /// CC inline member (utils/attachments.ts:543-557).
    #[serde(rename = "queued_command", rename_all = "camelCase")]
    QueuedCommand {
        /// CC `prompt: string | Array<ContentBlockParam>` — kept as the wire
        /// value. The typed union exists
        /// (`anthropic_sdk::resources::messages::{ContentBlockParam,
        /// MessageContent}`) but derives no `PartialEq`/`Eq`, so it cannot
        /// enter this `Eq`-deriving union without an SDK-crate change
        /// (separate batch). Every consumer treats it generically anyway:
        /// `as_str()` + `value_to_text` (attachment_message.rs `prompt_text`,
        /// messages.rs::normalize_attachment_for_api, conversation_recovery.rs).
        prompt: serde_json::Value,
        #[serde(
            rename = "source_uuid",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        source_uuid: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image_paste_ids: Option<Vec<u64>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command_mode: Option<String>,
        /// CC `origin?: MessageOrigin` (types/message.ts:6 — an open string
        /// union; see the alias doc).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<crate::types::message::MessageOrigin>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        is_meta: Option<bool>,
    },
    /// CC inline member (utils/attachments.ts:558-561).
    #[serde(rename = "output_style", rename_all = "camelCase")]
    OutputStyle { style: String },
    /// CC inline member (utils/attachments.ts:562-566).
    #[serde(rename = "diagnostics", rename_all = "camelCase")]
    Diagnostics {
        files: Vec<crate::services::lsp::types::DiagnosticFile>,
        is_new: bool,
    },
    /// CC inline member (utils/attachments.ts:567-573).
    #[serde(rename = "plan_mode", rename_all = "camelCase")]
    PlanMode {
        /// CC `'full' | 'sparse'`.
        reminder_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        is_sub_agent: Option<bool>,
        plan_file_path: String,
        plan_exists: bool,
    },
    /// CC inline member (utils/attachments.ts:574-577).
    #[serde(rename = "plan_mode_reentry", rename_all = "camelCase")]
    PlanModeReentry { plan_file_path: String },
    /// CC inline member (utils/attachments.ts:578-582).
    #[serde(rename = "plan_mode_exit", rename_all = "camelCase")]
    PlanModeExit {
        plan_file_path: String,
        plan_exists: bool,
    },
    /// CC inline member (utils/attachments.ts:583-586).
    #[serde(rename = "auto_mode", rename_all = "camelCase")]
    AutoMode { reminder_type: String },
    /// CC inline member (utils/attachments.ts:587-589).
    #[serde(rename = "auto_mode_exit")]
    AutoModeExit,
    /// CC inline member (utils/attachments.ts:590-593).
    #[serde(rename = "critical_system_reminder", rename_all = "camelCase")]
    CriticalSystemReminder { content: String },
    /// CC inline member (utils/attachments.ts:594-598).
    #[serde(rename = "plan_file_reference", rename_all = "camelCase")]
    PlanFileReference {
        plan_file_path: String,
        plan_content: String,
    },
    /// CC inline member (utils/attachments.ts:599-606).
    #[serde(rename = "mcp_resource", rename_all = "camelCase")]
    McpResource {
        server: String,
        uri: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// CC `content: ReadResourceResult` (imported from
        /// `@modelcontextprotocol/sdk/types.js`, utils/attachments.ts:81) —
        /// kept as the wire value. The MCP SDK schemas are `.passthrough()`
        /// (arbitrary extra keys are normal, not edge-case), the Rust client
        /// seam already yields a raw value
        /// (`services/mcp/client.rs#read_mcp_resource -> Value`), and the one
        /// consumer pokes `contents[].text/blob/mimeType` generically
        /// (messages.rs::normalize_attachment_for_api). A closed struct would
        /// systematically drop passthrough keys CC preserves.
        content: serde_json::Value,
    },
    /// CC inline member (utils/attachments.ts:607-611).
    #[serde(rename = "command_permissions", rename_all = "camelCase")]
    CommandPermissions {
        allowed_tools: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    /// CC `AgentMentionAttachment` (utils/attachments.ts:399-402).
    #[serde(rename = "agent_mention", rename_all = "camelCase")]
    AgentMention { agent_type: String },
    /// CC inline member (utils/attachments.ts:613-621).
    /// `delta_summary` is CC `string | null` (always present on the wire).
    #[serde(rename = "task_status", rename_all = "camelCase")]
    TaskStatus {
        task_id: String,
        task_type: String,
        status: String,
        description: String,
        #[serde(default)]
        delta_summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_file_path: Option<String>,
    },
    /// CC `AsyncHookResponseAttachment` (utils/attachments.ts:404-414).
    #[serde(rename = "async_hook_response", rename_all = "camelCase")]
    AsyncHookResponse {
        process_id: String,
        hook_name: String,
        hook_event: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
        /// CC `response: SyncHookJSONOutput` — kept as the wire value. CC
        /// narrows via the `isSyncHookJSONOutput` type guard
        /// (types/hooks.ts:182-187), not a schema parse, so the ORIGINAL
        /// hook-stdout object (any extra keys included) is what CC stores and
        /// round-trips; the Rust producer mirrors that
        /// (`utils/hooks/async_hook_registry.rs` `AsyncHookResponse.
        /// response: Value`) and no consumer reads `response` structurally
        /// (render uses `hookEvent` only). A closed struct would drop keys
        /// CC keeps.
        response: serde_json::Value,
        #[serde(default)]
        stdout: String,
        #[serde(default)]
        stderr: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i64>,
    },
    /// CC inline member (utils/attachments.ts:623-628).
    #[serde(rename = "token_usage", rename_all = "camelCase")]
    TokenUsage {
        used: i64,
        total: i64,
        /// Below zero once the context is past the window.
        remaining: i64,
    },
    /// CC inline member (utils/attachments.ts:629-634). Dollar amounts are
    /// floats; `serde_json::Number` keeps `Eq` derivable.
    #[serde(rename = "budget_usd", rename_all = "camelCase")]
    BudgetUsd {
        used: serde_json::Number,
        total: serde_json::Number,
        remaining: serde_json::Number,
    },
    /// CC inline member (utils/attachments.ts:635-640).
    /// `budget` is CC `number | null` (always present on the wire).
    #[serde(rename = "output_token_usage", rename_all = "camelCase")]
    OutputTokenUsage {
        turn: u64,
        session: u64,
        #[serde(default)]
        budget: Option<u64>,
    },
    /// CC inline member (utils/attachments.ts:641-644).
    #[serde(rename = "structured_output", rename_all = "camelCase")]
    StructuredOutput { data: serde_json::Value },
    /// CC `TeammateMailboxAttachment` (utils/attachments.ts:719-728).
    #[serde(rename = "teammate_mailbox", rename_all = "camelCase")]
    TeammateMailbox {
        messages: Vec<TeammateMailboxMessage>,
    },
    /// CC `TeamContextAttachment` (utils/attachments.ts:730-737).
    #[serde(rename = "team_context", rename_all = "camelCase")]
    TeamContext {
        agent_id: String,
        agent_name: String,
        team_name: String,
        team_config_path: String,
        task_list_path: String,
    },
    /// CC `HookCancelledAttachment` (utils/attachments.ts:432-437 + :393-397).
    #[serde(rename = "hook_cancelled", rename_all = "camelCase")]
    HookCancelled {
        hook_name: String,
        #[serde(rename = "toolUseID", default)]
        tool_use_id: String,
        hook_event: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    /// CC `HookAttachment` inline member (utils/attachments.ts:354-360);
    /// `blockingError: HookBlockingError` (utils/hooks.ts:330-333 — the
    /// `{blockingError, command}` object, not a bare string; see
    /// services/tools/toolHooks.ts:105-115).
    #[serde(rename = "hook_blocking_error", rename_all = "camelCase")]
    HookBlockingError {
        blocking_error: crate::services::hooks::HookBlockingError,
        hook_name: String,
        #[serde(rename = "toolUseID", default)]
        tool_use_id: String,
        hook_event: String,
    },
    /// CC `HookNonBlockingErrorAttachment` (utils/attachments.ts:428-438).
    #[serde(rename = "hook_non_blocking_error", rename_all = "camelCase")]
    HookNonBlockingError {
        hook_name: String,
        stderr: String,
        stdout: String,
        exit_code: i64,
        #[serde(rename = "toolUseID", default)]
        tool_use_id: String,
        hook_event: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    /// CC `HookErrorDuringExecutionAttachment` (utils/attachments.ts:406-415).
    #[serde(rename = "hook_error_during_execution", rename_all = "camelCase")]
    HookErrorDuringExecution {
        content: String,
        hook_name: String,
        #[serde(rename = "toolUseID", default)]
        tool_use_id: String,
        hook_event: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    /// CC `HookAttachment` inline member (utils/attachments.ts:363-369).
    #[serde(rename = "hook_stopped_continuation", rename_all = "camelCase")]
    HookStoppedContinuation {
        message: String,
        hook_name: String,
        #[serde(rename = "toolUseID", default)]
        tool_use_id: String,
        hook_event: String,
    },
    /// CC `HookSuccessAttachment` (utils/attachments.ts:416-427).
    #[serde(rename = "hook_success", rename_all = "camelCase")]
    HookSuccess {
        content: String,
        hook_name: String,
        #[serde(rename = "toolUseID", default)]
        tool_use_id: String,
        hook_event: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stdout: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stderr: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    /// CC `HookAttachment` inline member (utils/attachments.ts:371-377).
    #[serde(rename = "hook_additional_context", rename_all = "camelCase")]
    HookAdditionalContext {
        content: Vec<String>,
        hook_name: String,
        #[serde(rename = "toolUseID", default)]
        tool_use_id: String,
        hook_event: String,
    },
    /// CC `HookSystemMessageAttachment` (utils/attachments.ts:385-391).
    #[serde(rename = "hook_system_message", rename_all = "camelCase")]
    HookSystemMessage {
        content: String,
        hook_name: String,
        #[serde(rename = "toolUseID", default)]
        tool_use_id: String,
        hook_event: String,
    },
    /// CC `HookPermissionDecisionAttachment` (utils/attachments.ts:378-383).
    #[serde(rename = "hook_permission_decision", rename_all = "camelCase")]
    HookPermissionDecision {
        /// CC `'allow' | 'deny'`.
        decision: String,
        #[serde(rename = "toolUseID", default)]
        tool_use_id: String,
        hook_event: String,
    },
    /// CC inline member (utils/attachments.ts:645-652).
    #[serde(rename = "invoked_skills", rename_all = "camelCase")]
    InvokedSkills { skills: Vec<InvokedSkill> },
    /// CC inline member (utils/attachments.ts:653-655).
    #[serde(rename = "verify_plan_reminder")]
    VerifyPlanReminder,
    /// CC inline member (utils/attachments.ts:656-660).
    #[serde(rename = "max_turns_reached", rename_all = "camelCase")]
    MaxTurnsReached { max_turns: u32, turn_count: u32 },
    /// CC inline member (utils/attachments.ts:661-666).
    #[serde(rename = "current_session_memory", rename_all = "camelCase")]
    CurrentSessionMemory {
        content: String,
        path: String,
        token_count: u64,
    },
    /// CC inline member (utils/attachments.ts:667-670).
    #[serde(rename = "teammate_shutdown_batch", rename_all = "camelCase")]
    TeammateShutdownBatch { count: usize },
    /// CC inline member (utils/attachments.ts:671-673).
    #[serde(rename = "compaction_reminder")]
    CompactionReminder,
    /// CC inline member (utils/attachments.ts:674-676).
    #[serde(rename = "context_efficiency")]
    ContextEfficiency,
    /// CC inline member (utils/attachments.ts:677-680).
    #[serde(rename = "date_change", rename_all = "camelCase")]
    DateChange { new_date: String },
    /// CC inline member (utils/attachments.ts:681-684).
    #[serde(rename = "ultrathink_effort", rename_all = "camelCase")]
    UltrathinkEffort { level: String },
    /// CC inline member (utils/attachments.ts:685-690).
    #[serde(rename = "deferred_tools_delta", rename_all = "camelCase")]
    DeferredToolsDelta {
        added_names: Vec<String>,
        added_lines: Vec<String>,
        removed_names: Vec<String>,
    },
    /// CC inline member (utils/attachments.ts:691-701).
    #[serde(rename = "agent_listing_delta", rename_all = "camelCase")]
    AgentListingDelta {
        added_types: Vec<String>,
        added_lines: Vec<String>,
        removed_types: Vec<String>,
        is_initial: bool,
        show_concurrency_note: bool,
    },
    /// CC inline member (utils/attachments.ts:702-707).
    #[serde(rename = "mcp_instructions_delta", rename_all = "camelCase")]
    McpInstructionsDelta {
        added_names: Vec<String>,
        added_blocks: Vec<String>,
        removed_names: Vec<String>,
    },
    /// CC inline member (utils/attachments.ts:708-712).
    #[serde(rename = "companion_intro", rename_all = "camelCase")]
    CompanionIntro { name: String, species: String },
    /// CC inline member (utils/attachments.ts:713-718).
    #[serde(rename = "bagel_console", rename_all = "camelCase")]
    BagelConsole {
        error_count: u64,
        warning_count: u64,
        sample: String,
    },
    /// Rust-only lossless carrier for CC's loose declaration
    /// (`{type: string; [key: string]: unknown}`, types/message.ts:112).
    /// Holds any wire payload whose tag or shape is not (yet) typed above so
    /// nothing is dropped on round-trip. Must stay last: serde tries the
    /// tagged members first and falls back here.
    #[serde(untagged)]
    Unknown(serde_json::Value),
}

/// CC `relevant_memories.memories[number]` (utils/attachments.ts:498-524).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelevantMemory {
    pub path: String,
    #[serde(default)]
    pub content: String,
    /// CC `mtimeMs: number` — `Option` tolerates resumed pre-field sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime_ms: Option<u64>,
    /// CC `header?: string` (pre-computed age header, cache-stability note).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// CC `limit?: number` (truncation line count).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
}

/// CC `skill_discovery.skills[number]` (utils/attachments.ts:538-539).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredSkill {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_id: Option<String>,
}

/// CC `invoked_skills.skills[number]` (utils/attachments.ts:646-651).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvokedSkill {
    pub name: String,
    pub path: String,
    pub content: String,
}

/// CC `teammate_mailbox.messages[number]` (utils/attachments.ts:720-727).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeammateMailboxMessage {
    pub from: String,
    pub text: String,
    pub timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

impl Attachment {
    /// Parse a wire value into the typed union. Total: anything that does not
    /// match a typed member lands in [`Attachment::Unknown`] unchanged, which
    /// is CC's loose-declaration semantics (types/message.ts:112).
    pub fn from_wire(value: serde_json::Value) -> Self {
        match serde_json::from_value(value.clone()) {
            Ok(attachment) => attachment,
            Err(_) => Attachment::Unknown(value),
        }
    }

    /// The CC wire discriminant (`attachment.type`).
    pub fn wire_type(&self) -> &str {
        match self {
            Attachment::File { .. } => "file",
            Attachment::CompactFileReference { .. } => "compact_file_reference",
            Attachment::PdfReference { .. } => "pdf_reference",
            Attachment::AlreadyReadFile { .. } => "already_read_file",
            Attachment::EditedTextFile { .. } => "edited_text_file",
            Attachment::EditedImageFile { .. } => "edited_image_file",
            Attachment::Directory { .. } => "directory",
            Attachment::SelectedLinesInIde { .. } => "selected_lines_in_ide",
            Attachment::OpenedFileInIde { .. } => "opened_file_in_ide",
            Attachment::TodoReminder { .. } => "todo_reminder",
            Attachment::TaskReminder { .. } => "task_reminder",
            Attachment::NestedMemory { .. } => "nested_memory",
            Attachment::RelevantMemories { .. } => "relevant_memories",
            Attachment::DynamicSkill { .. } => "dynamic_skill",
            Attachment::SkillListing { .. } => "skill_listing",
            Attachment::SkillDiscovery { .. } => "skill_discovery",
            Attachment::QueuedCommand { .. } => "queued_command",
            Attachment::OutputStyle { .. } => "output_style",
            Attachment::Diagnostics { .. } => "diagnostics",
            Attachment::PlanMode { .. } => "plan_mode",
            Attachment::PlanModeReentry { .. } => "plan_mode_reentry",
            Attachment::PlanModeExit { .. } => "plan_mode_exit",
            Attachment::AutoMode { .. } => "auto_mode",
            Attachment::AutoModeExit => "auto_mode_exit",
            Attachment::CriticalSystemReminder { .. } => "critical_system_reminder",
            Attachment::PlanFileReference { .. } => "plan_file_reference",
            Attachment::McpResource { .. } => "mcp_resource",
            Attachment::CommandPermissions { .. } => "command_permissions",
            Attachment::AgentMention { .. } => "agent_mention",
            Attachment::TaskStatus { .. } => "task_status",
            Attachment::AsyncHookResponse { .. } => "async_hook_response",
            Attachment::TokenUsage { .. } => "token_usage",
            Attachment::BudgetUsd { .. } => "budget_usd",
            Attachment::OutputTokenUsage { .. } => "output_token_usage",
            Attachment::StructuredOutput { .. } => "structured_output",
            Attachment::TeammateMailbox { .. } => "teammate_mailbox",
            Attachment::TeamContext { .. } => "team_context",
            Attachment::HookCancelled { .. } => "hook_cancelled",
            Attachment::HookBlockingError { .. } => "hook_blocking_error",
            Attachment::HookNonBlockingError { .. } => "hook_non_blocking_error",
            Attachment::HookErrorDuringExecution { .. } => "hook_error_during_execution",
            Attachment::HookStoppedContinuation { .. } => "hook_stopped_continuation",
            Attachment::HookSuccess { .. } => "hook_success",
            Attachment::HookAdditionalContext { .. } => "hook_additional_context",
            Attachment::HookSystemMessage { .. } => "hook_system_message",
            Attachment::HookPermissionDecision { .. } => "hook_permission_decision",
            Attachment::InvokedSkills { .. } => "invoked_skills",
            Attachment::VerifyPlanReminder => "verify_plan_reminder",
            Attachment::MaxTurnsReached { .. } => "max_turns_reached",
            Attachment::CurrentSessionMemory { .. } => "current_session_memory",
            Attachment::TeammateShutdownBatch { .. } => "teammate_shutdown_batch",
            Attachment::CompactionReminder => "compaction_reminder",
            Attachment::ContextEfficiency => "context_efficiency",
            Attachment::DateChange { .. } => "date_change",
            Attachment::UltrathinkEffort { .. } => "ultrathink_effort",
            Attachment::DeferredToolsDelta { .. } => "deferred_tools_delta",
            Attachment::AgentListingDelta { .. } => "agent_listing_delta",
            Attachment::McpInstructionsDelta { .. } => "mcp_instructions_delta",
            Attachment::CompanionIntro { .. } => "companion_intro",
            Attachment::BagelConsole { .. } => "bagel_console",
            Attachment::Unknown(value) => value
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown"),
        }
    }

    /// The CC wire form (what `JSON.stringify(attachment)` would produce).
    pub fn to_wire(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

impl From<serde_json::Value> for Attachment {
    fn from(value: serde_json::Value) -> Self {
        Attachment::from_wire(value)
    }
}

/// A post-tool attachment yielded to the UI and appended to the model history.
/// Maps to CC `query.ts` `yield attachment; toolResults.push(attachment)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentContinuation {
    pub renderable_message: RenderableMessage,
    pub model_message: Message,
}

/// Parameters for the post-tool attachment pass.
/// Maps to CC `getAttachmentMessages(null, updatedToolUseContext, null,
/// queuedCommandsSnapshot, [...messagesForQuery, ...assistantMessages,
/// ...toolResults], querySource)`.
pub struct GetAttachmentMessagesParams<'a> {
    pub tool_use_context: &'a mut ToolUseContext,
    pub messages: &'a [Message],
    pub query_source: &'a QuerySource,
    /// Maps to: CC `getAttachments` 4th param `queuedCommands`
    /// (utils/attachments.ts:747). The drain lives with the caller: query.rs
    /// mid-turn passes its snapshot (CC query.ts:1566-1578); turn-0 callers
    /// pass an empty vec — "queuedCommands - handled by query.ts for mid-turn
    /// attachments" (processUserInput.ts:508, processSlashCommand.tsx:1230).
    pub queued_commands: Vec<crate::utils::message_queue_manager::QueuedCommand>,
    /// Maps to: CC `getAttachments` 1st param `input`: the submitted prompt
    /// on the turn-zero pass, `null` on the post-tool pass (query.ts).
    pub input: Option<&'a str>,
    /// Maps to: CC `getAttachments` 3rd param `ideSelection`: what is
    /// selected in the IDE as the prompt is submitted, `null` on the
    /// post-tool pass.
    pub ide_selection: Option<&'a crate::hooks::use_ide_selection::IdeSelection>,
}

/// Maps to CC `utils/attachments.ts#generateFileAttachment` `mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileAttachmentMode {
    Compact,
    AtMention,
}

/// Maps to CC `utils/attachments.ts#generateFileAttachment` `options`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GenerateFileAttachmentOptions {
    pub(crate) offset: Option<usize>,
    pub(crate) limit: Option<usize>,
}

/// Maps to: CC `utils/attachments.ts#generateFileAttachment`.
///
/// `limits` is projected into the invocation-local `ToolUseContext` before
/// calling the same inherent `FileReadTool::call` used by generic execution.
/// Telemetry event names are omitted; they do not affect attachment policy or
/// payloads.
pub(crate) async fn generate_file_attachment(
    filename: &str,
    tool_use_context: &mut ToolUseContext,
    mode: FileAttachmentMode,
    options: GenerateFileAttachmentOptions,
    limits: crate::tools::file_read_tool::limits::FileReadingLimits,
) -> Option<AttachmentMessage> {
    const MAX_LINES_TO_READ: usize = 2_000;

    // CC `getCwd()` for the deny check (`filesystem.ts:993`) and the
    // `relative(getCwd(), filename)` display paths (`attachments.ts:3011` et al).
    let cwd = crate::utils::cwd::get_cwd();
    if is_file_read_denied(
        filename,
        &tool_use_context.get_app_state().tool_permission_context,
        &cwd,
    ) {
        return None;
    }
    let path = std::path::Path::new(filename);
    let display_path = crate::utils::path::node_path_relative(&cwd, path);

    if mode == FileAttachmentMode::AtMention {
        // CC keeps the synchronous size gate separate from the subsequent
        // async stat calls: injected implementations may differ by endpoint.
        let within_limit = crate::utils::fs_operations::get_fs_implementation()
            .stat_sync(path)
            .is_ok_and(|metadata| metadata.len() as f64 <= limits.max_size_bytes);
        let extension = path
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let is_pdf = crate::utils::pdf_utils::is_pdf_extension(&extension);
        if !within_limit
            && !is_pdf
            && crate::utils::fs_operations::get_fs_implementation()
                .stat(path)
                .await
                .is_ok()
        {
            return None;
        }
        if is_pdf {
            let pending_stats = crate::utils::fs_operations::get_fs_implementation().stat(path);
            let page_count_path = path.to_path_buf();
            let pending_pages = tokio::task::spawn_blocking(move || {
                crate::utils::pdf::get_pdf_page_count(&page_count_path)
            });
            // Promise.all rejects as soon as stat fails; the independently
            // started pdfinfo task continues without delaying normal reading.
            let settled = futures::try_join!(pending_stats, async {
                Ok::<_, std::io::Error>(pending_pages.await.ok().flatten())
            });
            if let Ok((metadata, page_count)) = settled {
                let page_count = page_count.unwrap_or_else(|| metadata.len().div_ceil(100 * 1024));
                if page_count > crate::constants::api_limits::PDF_AT_MENTION_INLINE_THRESHOLD {
                    return Some(AttachmentMessage::new(serde_json::json!({
                        "type": "pdf_reference",
                        "filename": filename,
                        "pageCount": page_count,
                        "fileSize": metadata.len(),
                        "displayPath": display_path,
                    })));
                }
            }
        }
        if let Some(existing) = tool_use_context.read_file_state.get(path) {
            if let Ok(metadata) = crate::utils::fs_operations::get_fs_implementation()
                .stat(path)
                .await
            {
                let current_mtime = metadata.mtime_ms.floor() as i64;
                if existing.timestamp_ms == Some(current_mtime) {
                    let existing_content = existing.content.as_deref().unwrap_or_default();
                    let total_lines = existing_content.matches('\n').count().saturating_add(1);
                    return Some(AttachmentMessage::new(serde_json::json!({
                        "type": "already_read_file",
                        "filename": filename,
                        "displayPath": display_path,
                        "content": {
                            "type": "text",
                            "file": {
                                "filePath": filename,
                                "content": existing_content,
                                "numLines": total_lines,
                                "startLine": options.offset.unwrap_or(1),
                                "totalLines": total_lines,
                            }
                        }
                    })));
                }
            }
        }
    }

    let mut args = serde_json::json!({"file_path": filename});
    if let Some(offset) = options.offset {
        args["offset"] = serde_json::json!(offset);
    }
    if let Some(limit) = options.limit {
        args["limit"] = serde_json::json!(limit);
    }
    let mut read_context = tool_use_context.clone();
    read_context.file_reading_limits = Some(crate::tool::FileReadingLimitsOverride {
        max_tokens: Some(limits.max_tokens),
        max_size_bytes: Some(limits.max_size_bytes),
    });
    let validate = |args: &serde_json::Value| {
        <crate::tools::file_read_tool::FileReadTool as crate::tool::ToolCall>::validate_input(
            &crate::tools::file_read_tool::FileReadTool,
            args,
            &read_context,
        )
    };
    if !matches!(validate(&args), crate::tool::ValidationResult::Ok) {
        return None;
    }

    let mut truncated = false;
    let output = match crate::tools::file_read_tool::FileReadTool
        .call(&args, &read_context, None)
        .await
    {
        Ok(output) => output,
        Err(error) if error.is_max_token_exceeded() || error.is_file_too_large() => {
            if mode == FileAttachmentMode::Compact {
                return Some(AttachmentMessage::new(serde_json::json!({
                    "type": "compact_file_reference",
                    "filename": filename,
                    "displayPath": display_path,
                })));
            }
            truncated = true;
            let truncated_args = serde_json::json!({
                "file_path": filename,
                "offset": options.offset.unwrap_or(1),
                "limit": MAX_LINES_TO_READ,
            });
            if !matches!(validate(&truncated_args), crate::tool::ValidationResult::Ok) {
                return None;
            }
            crate::tools::file_read_tool::FileReadTool
                .call(&truncated_args, &read_context, None)
                .await
                .ok()?
        }
        Err(_) => return None,
    };

    Some(AttachmentMessage::new(file_attachment_payload(
        filename,
        &display_path,
        output.data.to_output_schema_value(),
        truncated,
    )))
}

// ─── @file / @dir attachments ────────────────────────────────────────────
// Maps to CC `attachments.ts:1897-1963,2757-2860,2996-3199`.

static QUOTED_AT_MENTION: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(?m)(^|\s)@\"([^\"]+)\""#).unwrap());
static REGULAR_AT_MENTION: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(?m)(^|\s)@([^\s]+)\b").unwrap());
static AT_MENTION_LINES: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"^([^#]+)(?:#L(\d+)(?:-(\d+))?)?(?:#[^#]*)?$").unwrap()
});

/// Maps to: CC `utils/attachments.ts:2757-2791` `extractAtMentionedFiles`.
pub(crate) fn extract_at_mentioned_files(content: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for captures in QUOTED_AT_MENTION.captures_iter(content) {
        let Some(value) = captures.get(2).map(|capture| capture.as_str()) else {
            continue;
        };
        if !value.ends_with(" (agent)") && seen.insert(value.to_string()) {
            result.push(value.to_string());
        }
    }
    for captures in REGULAR_AT_MENTION.captures_iter(content) {
        let Some(value) = captures.get(2).map(|capture| capture.as_str()) else {
            continue;
        };
        if !value.starts_with('"') && seen.insert(value.to_string()) {
            result.push(value.to_string());
        }
    }
    result
}

/// Maps to: CC `utils/attachments.ts:2792-2801`
/// `extractMcpResourceMentions`.
pub(crate) fn extract_mcp_resource_mentions(content: &str) -> Vec<String> {
    static MCP_RESOURCE_MENTION: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?m)(?:^|\s)@([^\s]+:[^\s]+)\b").unwrap());
    let mut seen = std::collections::HashSet::new();
    MCP_RESOURCE_MENTION
        .captures_iter(content)
        .filter_map(|captures| captures.get(1).map(|capture| capture.as_str().to_string()))
        .filter(|mention| seen.insert(mention.clone()))
        .collect()
}

/// Maps to: CC `utils/attachments.ts:2802-2835` `extractAgentMentions`.
pub(crate) fn extract_agent_mentions(content: &str) -> Vec<String> {
    static QUOTED_AGENT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?m)(?:^|\s)@\"([\w:.@-]+) \(agent\)\""#).unwrap()
    });
    static UNQUOTED_AGENT: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?m)(?:^|\s)@(agent-[\w:.@-]+)").unwrap());
    let mut seen = std::collections::HashSet::new();
    let mut results = Vec::new();
    for captures in QUOTED_AGENT.captures_iter(content) {
        if let Some(agent) = captures.get(1).map(|capture| capture.as_str().to_string()) {
            if seen.insert(agent.clone()) {
                results.push(agent);
            }
        }
    }
    for captures in UNQUOTED_AGENT.captures_iter(content) {
        if let Some(agent) = captures.get(1).map(|capture| capture.as_str().to_string()) {
            if seen.insert(agent.clone()) {
                results.push(agent);
            }
        }
    }
    results
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AtMentionedFileLines {
    pub filename: String,
    pub line_start: Option<usize>,
    pub line_end: Option<usize>,
}

/// Maps to: CC `utils/attachments.ts:2836-2853`
/// `parseAtMentionedFileLines`.
pub(crate) fn parse_at_mentioned_file_lines(mention: &str) -> AtMentionedFileLines {
    let Some(captures) = AT_MENTION_LINES.captures(mention) else {
        return AtMentionedFileLines {
            filename: mention.to_string(),
            line_start: None,
            line_end: None,
        };
    };
    let filename = captures
        .get(1)
        .map(|capture| capture.as_str())
        .unwrap_or(mention)
        .to_string();
    let parse_line =
        |capture: regex::Match<'_>| capture.as_str().parse::<usize>().unwrap_or(usize::MAX);
    let line_start = captures.get(2).map(parse_line);
    let line_end = captures.get(3).map(parse_line).or(line_start);
    AtMentionedFileLines {
        filename,
        line_start,
        line_end,
    }
}

fn file_attachment_payload(
    filename: &str,
    display_path: &str,
    content: serde_json::Value,
    truncated: bool,
) -> serde_json::Value {
    let mut payload = serde_json::json!({
        "type": "file",
        "filename": filename,
        "displayPath": display_path,
        "content": content,
    });
    if truncated {
        payload["truncated"] = serde_json::Value::Bool(true);
    }
    payload
}

/// Maps to: CC `utils/attachments.ts#isFileReadDenied`.
fn is_file_read_denied(
    file_path: &str,
    context: &crate::tool::ToolPermissionContext,
    cwd: &std::path::Path,
) -> bool {
    crate::utils::permissions::filesystem::matching_rule_for_input(
        file_path,
        context,
        crate::utils::permissions::filesystem::FilePermissionType::Read,
        crate::types::permissions::PermissionBehavior::Deny,
        cwd,
    )
    .is_some()
}

/// Maps to: CC `utils/attachments.ts#processAtMentionedFiles`.
async fn process_at_mentioned_files(
    input: &str,
    context: &mut ToolUseContext,
) -> Vec<AttachmentContinuation> {
    const MAX_DIR_ENTRIES: usize = 1_000;

    // CC `attachments.ts:1906` `expandPath(filename)` and `:1937`
    // `relative(getCwd(), ...)`.
    let cwd = crate::utils::cwd::get_cwd();
    // CC `:1901` `const appState = toolUseContext.getAppState()` — one read
    // for every mentioned file.
    let app_state = context.get_app_state();
    let mut attachments = Vec::new();
    for mention in extract_at_mentioned_files(input) {
        let parsed = parse_at_mentioned_file_lines(&mention);
        let path = crate::utils::path::expand_path(&parsed.filename, Some(&cwd))
            .unwrap_or_else(|_| cwd.join(&parsed.filename));
        let path_text = path.display().to_string();
        if is_file_read_denied(&path_text, &app_state.tool_permission_context, &cwd) {
            continue;
        }
        let display_path = crate::utils::path::node_path_relative(&cwd, &path);
        if std::fs::metadata(&path).is_ok_and(|metadata| metadata.is_dir()) {
            let Ok(entries) = std::fs::read_dir(&path) else {
                continue;
            };
            let mut names = Vec::new();
            let mut entry_count = 0usize;
            for entry in entries.filter_map(Result::ok) {
                if context.abort_controller.is_aborted() {
                    break;
                }
                entry_count = entry_count.saturating_add(1);
                if names.len() < MAX_DIR_ENTRIES {
                    if let Ok(name) = entry.file_name().into_string() {
                        names.push(name);
                    }
                }
            }
            let truncated = entry_count.saturating_sub(MAX_DIR_ENTRIES);
            if truncated > 0 {
                names.push(format!("… and {truncated} more entries"));
            }
            let attachment = AttachmentMessage::new(serde_json::json!({
                "type": "directory",
                "path": path_text,
                "content": names.join("\n"),
                "displayPath": display_path,
            }));
            attachments.push(attachment_continuation(attachment));
            continue;
        }

        let offset = parsed.line_start;
        let limit = match (parsed.line_start, parsed.line_end) {
            (Some(start), Some(end)) if start != 0 && end != 0 && end >= start => {
                Some(end - start + 1)
            }
            (Some(start), Some(end)) if start != 0 && end != 0 && end < start => continue,
            _ => None,
        };
        let Some(attachment) = generate_file_attachment(
            &path_text,
            context,
            FileAttachmentMode::AtMention,
            GenerateFileAttachmentOptions { offset, limit },
            crate::tools::file_read_tool::limits::get_default_file_reading_limits(),
        )
        .await
        else {
            continue;
        };
        // The row is the typed model value; the renderer derives the
        // read-mode summary from the variant + `truncated` (batch D2).
        attachments.push(attachment_continuation(attachment));
    }
    attachments
}

#[derive(Debug)]
struct AtMentionWorkerResult {
    index: usize,
    attachments: Vec<AttachmentContinuation>,
}

/// Set when the file phase's deadline passes, for a test whose slow mention
/// must outlast it.
#[cfg(test)]
pub(crate) static AT_MENTION_DEADLINE_PASSED: crate::utils::test_env::Latch =
    crate::utils::test_env::Latch::new();

/// Notified as each mention's worker completes before the deadline, for a
/// test that lets the deadline pass only after its fast mention is in.
#[cfg(test)]
pub(crate) static AT_MENTION_WORKER_DONE: std::sync::LazyLock<tokio::sync::Notify> =
    std::sync::LazyLock::new(tokio::sync::Notify::new);

/// Rust async-borrow adapter for CC `getAttachments`' concurrent file phase.
/// Worker clones retain the same Read-visible handles; no completion replay is
/// performed.
async fn process_at_mentioned_files_concurrently(
    input: &str,
    context: &mut ToolUseContext,
    deadline: tokio::time::Instant,
    attachment_abort: &crate::tool::AbortController,
) -> Vec<AttachmentContinuation> {
    let mentions = extract_at_mentioned_files(input);

    // CC starts every mention concurrently under the one shared getAttachments
    // abort signal. Completed siblings survive the timeout; only outstanding
    // work is discarded.
    let mut workers = tokio::task::JoinSet::new();
    for (index, mention) in mentions.into_iter().enumerate() {
        let mut worker_context = context.clone();
        worker_context.abort_controller = attachment_abort.clone();
        workers.spawn(async move {
            // Re-quote the already parsed mention so paths containing spaces
            // survive the worker's canonical mention parser.
            let attachments =
                process_at_mentioned_files(&format!("@\"{mention}\""), &mut worker_context).await;
            AtMentionWorkerResult { index, attachments }
        });
    }

    let mut completed = Vec::new();
    while !workers.is_empty() {
        match tokio::time::timeout_at(deadline, workers.join_next()).await {
            Ok(Some(Ok(result))) => {
                completed.push(result);
                #[cfg(test)]
                AT_MENTION_WORKER_DONE.notify_one();
            }
            Ok(Some(Err(_))) => {}
            Ok(None) => break,
            Err(_) => {
                attachment_abort.abort();
                #[cfg(test)]
                AT_MENTION_DEADLINE_PASSED.set();
                while let Some(result) = workers.join_next().await {
                    if let Ok(result) = result {
                        completed.push(result);
                    }
                }
                break;
            }
        }
    }

    // Promise.all preserves attachment result order. Read source-position
    // mutations already landed through the independently shared handles.
    let mut ordered_attachments = Vec::new();
    for result in completed {
        ordered_attachments.push((result.index, result.attachments));
    }
    ordered_attachments.sort_by_key(|(index, _)| *index);
    let attachments = ordered_attachments
        .into_iter()
        .flat_map(|(_, attachments)| attachments)
        .collect::<Vec<_>>();
    // The caller now runs the shared all-thread attachment pass after these
    // user-input attachments, matching CC's Promise.all phase boundary. That
    // pass consumes nested-memory/dynamic-skill triggers and emits the skill
    // listing in canonical order after changed_files.
    attachments
}

/// Maps to: CC `utils/attachments.ts:1995-2061`
/// `processMcpResourceAttachments`.
async fn process_mcp_resource_attachments(
    input: &str,
    context: &ToolUseContext,
) -> Vec<AttachmentContinuation> {
    let mentions = extract_mcp_resource_mentions(input);
    let workers = mentions.into_iter().map(|mention| async move {
        let (server_name, uri) = mention.split_once(':')?;
        if server_name.is_empty() || uri.is_empty() {
            return None;
        }
        // CC `attachments.ts:2016-2017`: the first client of that name, which
        // must be connected — a later entry of the same name (an agent's own
        // server, `runAgent.ts:213-214`) is not looked at.
        let server = context
            .mcp_clients
            .iter()
            .find(|server| server.name() == server_name)
            .filter(|server| {
                server.connection_type()
                    == crate::services::mcp::types::McpServerConnectionType::Connected
            })?;
        // CC `toolUseContext.options.mcpResources?.[serverName]` only.
        let resource = context
            .mcp_resources
            .get(server_name)
            .and_then(|resources| resources.iter().find(|resource| resource.uri == uri))?;
        let name = if resource.name.is_empty() {
            uri.to_string()
        } else {
            resource.name.clone()
        };
        let description = resource.description.clone();
        // CC reads over the AppState client itself (`client.client.readResource`).
        let client = &server.as_connected()?.client;
        let content = crate::services::mcp::client::read_mcp_resource(client, uri)
            .await
            .ok()?;
        let attachment = AttachmentMessage::new(serde_json::json!({
            "type": "mcp_resource",
            "server": server_name,
            "uri": uri,
            "name": name,
            "description": description,
            "content": content,
        }));
        Some(attachment_continuation(attachment))
    });
    futures::future::join_all(workers)
        .await
        .into_iter()
        .flatten()
        .collect()
}

/// Maps to: CC `utils/attachments.ts:1966-1993` `processAgentMentions`.
fn process_agent_mentions(input: &str, context: &ToolUseContext) -> Vec<AttachmentContinuation> {
    extract_agent_mentions(input)
        .into_iter()
        .filter_map(|mention| {
            let agent_type = mention.strip_prefix("agent-").unwrap_or(&mention);
            let definition = context
                .agent_definitions
                .active_agents
                .iter()
                .find(|definition| definition.agent_type == agent_type)?;
            Some(attachment_continuation(AttachmentMessage::new(
                serde_json::json!({
                    "type": "agent_mention",
                    "agentType": definition.agent_type,
                }),
            )))
        })
        .collect()
}

#[derive(Debug)]
struct UserInputAttachmentWorkerResult {
    index: usize,
    attachments: Vec<AttachmentContinuation>,
}

/// Maps to CC `getAttachments(...)`' user-input `Promise.all` phase. File,
/// MCP-resource, and agent mentions share one one-second boundary; completed
/// producers retain input order while Read effects mutate shared identities.
pub(crate) async fn process_user_input_attachments(
    input: &str,
    context: &mut ToolUseContext,
) -> Vec<AttachmentContinuation> {
    if attachments_disabled() {
        return Vec::new();
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(1);
    let attachment_abort = crate::tool::AbortController::default();
    let mut workers = tokio::task::JoinSet::new();
    let mut file_context = context.clone();
    file_context.abort_controller = attachment_abort.clone();
    let file_input = input.to_string();
    let file_abort = attachment_abort.clone();
    workers.spawn(async move {
        let attachments = process_at_mentioned_files_concurrently(
            &file_input,
            &mut file_context,
            deadline,
            &file_abort,
        )
        .await;
        UserInputAttachmentWorkerResult {
            index: 0,
            attachments,
        }
    });

    let mcp_input = input.to_string();
    let mut mcp_context = context.clone();
    mcp_context.abort_controller = attachment_abort.clone();
    workers.spawn(async move {
        UserInputAttachmentWorkerResult {
            index: 1,
            attachments: process_mcp_resource_attachments(&mcp_input, &mcp_context).await,
        }
    });

    let agent_input = input.to_string();
    let agent_context = context.clone();
    workers.spawn(async move {
        UserInputAttachmentWorkerResult {
            index: 2,
            attachments: process_agent_mentions(&agent_input, &agent_context),
        }
    });

    let mut completed = Vec::new();
    while !workers.is_empty() {
        match tokio::time::timeout_at(deadline, workers.join_next()).await {
            Ok(Some(Ok(result))) => completed.push(result),
            Ok(Some(Err(_))) => {}
            Ok(None) => break,
            Err(_) => {
                attachment_abort.abort();
                while let Some(result) = workers.join_next().await {
                    if let Ok(result) = result {
                        completed.push(result);
                    }
                }
                break;
            }
        }
    }

    let mut ordered = Vec::new();
    for result in completed {
        ordered.push((result.index, result.attachments));
    }
    ordered.sort_by_key(|(index, _)| *index);
    ordered
        .into_iter()
        .flat_map(|(_, attachments)| attachments)
        .collect()
}

/// Where a prompt command's `command_permissions` is among the `messages` of
/// the input. The command's own message and its expanded body come before it,
/// and so do its attachments (`processSlashCommand.tsx:1236-1252`). Any other
/// input has none: its attachments follow its first message
/// (`processTextPrompt.ts:83-99`).
pub(crate) fn command_permissions_position(messages: &[Message]) -> Option<usize> {
    messages.iter().position(|message| {
        matches!(
            message,
            Message::Attachment(attachment)
                if matches!(attachment.attachment, Attachment::CommandPermissions { .. })
        )
    })
}

/// What CC reads the attachments of a submitted `input` from, `None` if it
/// has none: the input itself (`processUserInput.ts:495-513`), but the
/// expanded body of a prompt command (`processSlashCommand.tsx:1222-1235`).
/// `messages`, ending in the input's own, carry that as meta blocks, after
/// the pasted images and the `preceding_blocks` a block input had before its
/// command text, neither of which is read (`:1212-1226`). Any other input
/// starting with `/`, such as a path that fell back to a prompt
/// (`:479-489`), has none (`processUserInput.ts:496-499`).
pub(crate) fn submitted_input_text(
    input: &str,
    messages: &[Message],
    preceding_blocks: usize,
) -> Option<String> {
    use crate::types::message::UserContent;
    if !input.starts_with('/') {
        return Some(input.to_owned());
    }
    let content = messages.iter().rev().find_map(|message| match message {
        Message::User(message) => Some(&message.content),
        _ => None,
    })?;
    let is_expanded = content.iter().any(|block| {
        matches!(
            block,
            UserContent::MetaText(_)
                | UserContent::MetaImage { .. }
                | UserContent::MetaDocument { .. }
                | UserContent::RawImage { is_meta: true, .. }
                | UserContent::RawBlock { is_meta: true, .. }
        )
    });
    let text = content.iter().skip(preceding_blocks);
    let text = text.filter_map(|block| match block {
        UserContent::MetaText(text) => Some(text.as_str()),
        _ => None,
    });
    is_expanded.then(|| text.collect::<Vec<_>>().join(" "))
}

/// Maps to: CC `getAttachmentMessages(input, …, ideSelection, [], messages,
/// querySource)` for a submitted prompt: what `input` mentions, then the changed files,
/// nested memory, skill listing and the rest of the shared phase. `messages`
/// is the history before the prompt, as CC passes it: the reminders that come
/// back every few turns count the turns in it. No queued commands: they are
/// "handled by query.ts for mid-turn attachments"
/// (`processUserInput.ts:508`, `processSlashCommand.tsx:1230`).
pub(crate) async fn get_submitted_input_attachments(
    input: &str,
    tool_use_context: &mut ToolUseContext,
    ide_selection: Option<&crate::hooks::use_ide_selection::IdeSelection>,
    messages: &[Message],
    query_source: &QuerySource,
) -> Vec<Message> {
    let mut attachments = process_user_input_attachments(input, tool_use_context).await;
    attachments.extend(
        get_attachments(GetAttachmentMessagesParams {
            tool_use_context,
            messages,
            query_source,
            queued_commands: Vec::new(),
            input: Some(input),
            ide_selection,
        })
        .await,
    );
    attachments
        .into_iter()
        .map(|attachment| attachment.model_message)
        .collect()
}

/// The condition of CC `getAttachments`' early return
/// (`utils/attachments.ts:752-755`).
fn attachments_disabled() -> bool {
    ["CLAUDE_CODE_DISABLE_ATTACHMENTS", "CLAUDE_CODE_SIMPLE"]
        .into_iter()
        .any(|name| {
            crate::utils::env_utils::is_env_truthy(crate::utils::process_env::var(name).as_deref())
        })
}

fn announced_agent_types(messages: &[Message]) -> std::collections::HashSet<String> {
    let mut announced = std::collections::HashSet::new();
    for message in messages {
        let Message::Attachment(AttachmentMessage {
            attachment:
                Attachment::AgentListingDelta {
                    added_types,
                    removed_types,
                    ..
                },
            ..
        }) = message
        else {
            continue;
        };
        for name in added_types {
            announced.insert(name.clone());
        }
        for name in removed_types {
            announced.remove(name);
        }
    }
    announced
}

/// Maps to: CC `utils/attachments.ts:1415-1444` `getDateChangeAttachments` —
/// the new local date, once it has changed since the last turn. The first turn
/// only records it. The user context keeps the old one, as its cache does.
///
/// `sessionTranscript`'s flush (`:1437-1441`) is under `feature('KAIROS')`,
/// off in the production build.
fn get_date_change_attachments() -> Vec<AttachmentContinuation> {
    let current_date = crate::constants::common::get_local_iso_date();
    let last_date = crate::bootstrap::state::get_last_emitted_date();
    if last_date.as_ref() == Some(&current_date) {
        return Vec::new();
    }
    crate::bootstrap::state::set_last_emitted_date(Some(current_date.clone()));
    if last_date.is_none() {
        return Vec::new();
    }
    vec![attachment_continuation(AttachmentMessage::new(
        Attachment::DateChange {
            new_date: current_date,
        },
    ))]
}

/// Maps to: CC `utils/attachments.ts:1446-1452`
/// `getUltrathinkEffortAttachment`: a prompt with the ultrathink keyword asks
/// for high effort this turn, under `isUltrathinkEnabled()`.
pub(crate) fn get_ultrathink_effort_attachment(input: Option<&str>) -> Option<AttachmentMessage> {
    let input = input.filter(|input| !input.is_empty())?;
    if !crate::utils::thinking::is_ultrathink_enabled()
        || !crate::utils::thinking::has_ultrathink_keyword(input)
    {
        return None;
    }
    crate::services::analytics::log_event("tengu_ultrathink", serde_json::json!({}));
    Some(AttachmentMessage::new(serde_json::json!({
        "type": "ultrathink_effort",
        "level": "high",
    })))
}

/// Maps to CC `utils/attachments.ts:1455-1481`
/// `getDeferredToolsDeltaAttachment(...)`.
/// Maps to: CC `utils/attachments.ts:1455-1489`
/// `getDeferredToolsDeltaAttachment`.
pub(crate) fn get_deferred_tools_delta_attachment(
    tools: &[crate::types::tools::Tool],
    model: &str,
    messages: &[Message],
) -> Option<AttachmentMessage> {
    if !crate::utils::tool_search::is_deferred_tools_delta_enabled()
        || !crate::utils::tool_search::is_tool_search_enabled_optimistic()
        || !crate::utils::tool_search::model_supports_tool_reference(model)
        || !crate::utils::tool_search::is_tool_search_tool_available(tools)
    {
        return None;
    }

    let delta = crate::utils::tool_search::get_deferred_tools_delta(tools, messages)?;
    Some(AttachmentMessage::new(serde_json::json!({
        "type": "deferred_tools_delta",
        "addedNames": delta.added_names,
        "addedLines": delta.added_lines,
        "removedNames": delta.removed_names,
    })))
}

/// Maps to CC `utils/attachments.ts:1490-1556`
/// `getAgentListingDeltaAttachment(...)`.
/// Maps to: CC `utils/attachments.ts:1490-1558`
/// `getAgentListingDeltaAttachment`.
pub(crate) fn get_agent_listing_delta_attachment(
    context: &ToolUseContext,
    messages: &[Message],
) -> Option<AttachmentMessage> {
    if !crate::tools::agent_tool::prompt::should_inject_agent_list_in_messages()
        || !context
            .tools
            .iter()
            .any(|tool| tool_matches_name(tool, "Agent"))
    {
        return None;
    }

    let mcp_servers = context
        .tools
        .iter()
        .filter_map(|tool| {
            crate::services::mcp::mcp_string_utils::mcp_info_from_string(&tool.name)
                .map(|info| info.server_name)
        })
        .collect::<Vec<_>>();
    let filtered = crate::tools::agent_tool::load_agents_dir::filter_agents_by_mcp_requirements(
        &context.agent_definitions.active_agents,
        &mcp_servers,
    );
    let live_permission = (*context.get_app_state().tool_permission_context).clone();
    let mut filtered = crate::utils::permissions::permissions::filter_denied_agents(
        &filtered,
        &live_permission,
        "Agent",
        |agent| agent.agent_type.as_str(),
    );
    // Maps to CC `attachments.ts:1503-1504` `const { activeAgents,
    // allowedAgentTypes } = toolUseContext.options.agentDefinitions` and
    // `:1519-1521` `if (allowedAgentTypes) filtered = filtered.filter(...)`:
    // main-thread agent frontmatter may expose Agent(type1,type2) while keeping
    // Agent itself in the tool pool. Unlike the AgentTool selection chain this
    // filter runs AFTER `filterDeniedAgents`.
    if let Some(allowed) = context.agent_definitions.allowed_agent_types.as_ref() {
        filtered.retain(|agent| allowed.contains(&agent.agent_type));
    }
    let announced = announced_agent_types(messages);
    let current_types = filtered
        .iter()
        .map(|agent| agent.agent_type.clone())
        .collect::<std::collections::HashSet<_>>();
    filtered.retain(|agent| !announced.contains(&agent.agent_type));
    filtered.sort_by(|left, right| left.agent_type.cmp(&right.agent_type));
    let mut removed_types = announced
        .iter()
        .filter(|name| !current_types.contains(name.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    removed_types.sort();
    if filtered.is_empty() && removed_types.is_empty() {
        return None;
    }

    let added_types = filtered
        .iter()
        .map(|agent| agent.agent_type.clone())
        .collect::<Vec<_>>();
    let added_lines = filtered
        .iter()
        .map(|agent| crate::tools::agent_tool::prompt::format_agent_line(agent))
        .collect::<Vec<_>>();
    let subscription = crate::utils::auth::get_subscription_type();
    Some(AttachmentMessage::new(serde_json::json!({
        "type": "agent_listing_delta",
        "addedTypes": added_types,
        "addedLines": added_lines,
        "removedTypes": removed_types,
        "isInitial": announced.is_empty(),
        "showConcurrencyNote": subscription.as_deref() != Some("pro"),
    })))
}

/// Maps to: CC `utils/attachments.ts:1559-1586`
/// `getMcpInstructionsDeltaAttachment(mcpClients, tools, model, messages)`.
pub(crate) fn get_mcp_instructions_delta_attachment(
    mcp_clients: &[crate::services::mcp::types::McpServerConnection],
    tools: &[crate::types::tools::Tool],
    model: &str,
    messages: &[Message],
) -> Option<AttachmentMessage> {
    use crate::utils::mcp_instructions_delta::ClientSideInstruction;

    if !crate::utils::mcp_instructions_delta::is_mcp_instructions_delta_enabled() {
        return None;
    }
    // CC `:1567-1580`: the chrome ToolSearch hint is client-authored and
    // ToolSearch-conditional, passed into the diff as a synthesized entry.
    let mut client_side = Vec::<ClientSideInstruction>::new();
    if crate::utils::tool_search::is_tool_search_enabled_optimistic()
        && crate::utils::tool_search::model_supports_tool_reference(model)
        && crate::utils::tool_search::is_tool_search_tool_available(tools)
    {
        client_side.push(ClientSideInstruction {
            server_name: crate::utils::claude_in_chrome::common::CLAUDE_IN_CHROME_MCP_SERVER_NAME
                .to_string(),
            block: crate::utils::claude_in_chrome::prompt::CHROME_TOOL_SEARCH_INSTRUCTIONS
                .to_string(),
        });
    }
    let delta = crate::utils::mcp_instructions_delta::get_mcp_instructions_delta(
        mcp_clients,
        messages,
        &client_side,
    )?;
    Some(AttachmentMessage::new(serde_json::json!({
        "type": "mcp_instructions_delta",
        "addedNames": delta.added_names,
        "addedBlocks": delta.added_blocks,
        "removedNames": delta.removed_names,
    })))
}

/// The typed model value IS the render row (batch D2): null-rendering types
/// are filtered by `nullRenderingAttachments`' predicate, exactly like CC.
fn attachment_continuation(attachment: AttachmentMessage) -> AttachmentContinuation {
    AttachmentContinuation {
        renderable_message: RenderableMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            kind: RenderableMessageKind::Attachment(attachment.attachment.clone()),
        },
        model_message: Message::Attachment(attachment),
    }
}

/// Maps to CC `getChangedFiles(...)` (`utils/attachments.ts:2063-2148`).
/// Maps to: CC `utils/attachments.ts:2063-2166` `getChangedFiles`.
pub(crate) async fn get_changed_files(context: &mut ToolUseContext) -> Vec<AttachmentContinuation> {
    let file_paths = context.read_file_state.keys();
    // CC `:2080` `expandPath(filePath)` in each worker; the workers start in
    // one synchronous pass, so one read stands for all of them.
    let cwd = crate::utils::cwd::get_cwd();
    let context: &ToolUseContext = context;
    let pending = file_paths.into_iter().map(|file_path| {
        let cwd = &cwd;
        async move {
            // Maps to CC `cacheKeys(readFileState)` followed by the promoting
            // `readFileState.get(filePath)` inside each changed-file worker.
            let cache_path = std::path::PathBuf::from(&file_path);
            let Some(prior) = context.read_file_state.get(&cache_path) else {
                return None;
            };
            // Canonical currently watches only complete Edit/Write cache entries;
            // ranged/default-offset Read entries are skipped by its TODO guard.
            if prior.offset.is_some() || prior.limit.is_some() {
                return None;
            }
            let path = crate::utils::path::expand_path(&file_path, Some(cwd)).ok()?;
            let normalized_path = path.to_string_lossy().into_owned();
            if is_file_read_denied(
                &normalized_path,
                &context.get_app_state().tool_permission_context,
                cwd,
            ) {
                return None;
            }
            let metadata = match crate::utils::fs_operations::get_fs_implementation()
                .stat(&path)
                .await
            {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    context.read_file_state.delete(&cache_path);
                    return None;
                }
                Err(_) => return None,
            };
            let current_mtime = metadata.mtime_ms.floor() as i64;
            if prior
                .timestamp_ms
                .is_none_or(|timestamp| current_mtime <= timestamp)
            {
                return None;
            }
            let args = serde_json::json!({"file_path": normalized_path.clone()});
            if !matches!(
            <crate::tools::file_read_tool::FileReadTool as crate::tool::ToolCall>::validate_input(
                &crate::tools::file_read_tool::FileReadTool,
                &args,
                context,
            ),
            crate::tool::ValidationResult::Ok
        ) {
                return None;
            }
            let output = match crate::tools::file_read_tool::FileReadTool
                .call(&args, context, None)
                .await
            {
                Ok(output) => output,
                Err(error) if error.is_enoent() => {
                    context.read_file_state.delete(&cache_path);
                    return None;
                }
                Err(_) => return None,
            };
            match output.data {
                crate::tools::file_read_tool::ReadOutput::Text(output) => {
                    let Some(previous_content) = prior.content.as_deref() else {
                        return None;
                    };
                    let snippet =
                        crate::tools::file_edit_tool::utils::get_snippet_for_two_file_diff(
                            previous_content,
                            &output.content,
                        );
                    if snippet.is_empty() {
                        return None;
                    }
                    return Some(attachment_continuation(AttachmentMessage::new(
                        serde_json::json!({
                            "type": "edited_text_file",
                            "filename": normalized_path,
                            "snippet": snippet,
                        }),
                    )));
                }
                crate::tools::file_read_tool::ReadOutput::Image(_) => {
                    // CC deliberately performs a second helper-only image read here.
                    // It observes a replacement that lands after FileReadTool.call,
                    // but repeats none of Read's cache/skill/nested/listener effects.
                    let limits =
                        crate::tools::file_read_tool::limits::get_default_file_reading_limits();
                    let Ok(output) = crate::tools::file_read_tool::read_image_with_token_budget(
                        &path,
                        limits.max_tokens,
                        None,
                    ) else {
                        return None;
                    };
                    return Some(attachment_continuation(AttachmentMessage::new(
                        serde_json::json!({
                            "type": "edited_image_file",
                            "filename": normalized_path,
                            "content": {
                                "type": "image",
                                "file": {
                                    "base64": output.base64,
                                    "type": output.media_type,
                                    "originalSize": output.original_size,
                                    "dimensions": output.dimensions,
                                }
                            },
                        }),
                    )));
                }
                // notebook / pdf / parts have no canonical changed-file diff.
                _ => {}
            }
            None
        }
    });
    futures::future::join_all(pending)
        .await
        .into_iter()
        .flatten()
        .collect()
}

fn attachment_payload_type(message: &Message) -> Option<&str> {
    match message {
        Message::Attachment(attachment) => Some(attachment.attachment_type()),
        _ => None,
    }
}

/// Maps to: CC `utils/attachments.ts:1186-1247` `getPlanModeAttachments`.
/// Its turn-count helpers remain inline with this source owner.
fn get_plan_mode_attachments(
    messages: &[Message],
    tool_use_context: &ToolUseContext,
) -> Vec<AttachmentContinuation> {
    if tool_use_context
        .get_app_state()
        .tool_permission_context
        .mode
        != crate::types::permissions::PermissionMode::Plan
    {
        return Vec::new();
    }

    let mut turns_since_last_attachment = 0usize;
    let mut found_plan_attachment = false;
    for message in messages.iter().rev() {
        if crate::utils::message_predicates::is_human_turn(message) {
            turns_since_last_attachment = turns_since_last_attachment.saturating_add(1);
        } else if matches!(
            attachment_payload_type(message),
            Some("plan_mode" | "plan_mode_reentry")
        ) {
            found_plan_attachment = true;
            break;
        }
    }
    if found_plan_attachment && turns_since_last_attachment < 5 {
        return Vec::new();
    }

    let agent_id = tool_use_context.agent_id.as_deref();
    let plan_file_path = crate::utils::plans::get_plan_file_path(agent_id)
        .display()
        .to_string();
    let plan_exists = crate::utils::plans::get_plan(agent_id).is_some();
    let mut attachments = Vec::new();
    if crate::bootstrap::state::has_exited_plan_mode_in_session() && plan_exists {
        attachments.push(attachment_continuation(AttachmentMessage::new(
            serde_json::json!({
                "type": "plan_mode_reentry",
                "planFilePath": plan_file_path,
            }),
        )));
        crate::bootstrap::state::set_has_exited_plan_mode(false);
    }

    let prior_count = messages
        .iter()
        .rev()
        .take_while(|message| attachment_payload_type(message) != Some("plan_mode_exit"))
        .filter(|message| attachment_payload_type(message) == Some("plan_mode"))
        .count();
    let reminder_type = if (prior_count + 1) % 5 == 1 {
        "full"
    } else {
        "sparse"
    };
    attachments.push(attachment_continuation(AttachmentMessage::new(
        serde_json::json!({
            "type": "plan_mode",
            "reminderType": reminder_type,
            "isSubAgent": tool_use_context.agent_id.is_some(),
            "planFilePath": plan_file_path,
            "planExists": plan_exists,
        }),
    )));
    attachments
}

/// Maps to: CC `utils/attachments.ts:1248-1274`
/// `getPlanModeExitAttachment`.
fn get_plan_mode_exit_attachment(tool_use_context: &ToolUseContext) -> Vec<AttachmentContinuation> {
    if !crate::bootstrap::state::needs_plan_mode_exit_attachment() {
        return Vec::new();
    }
    crate::bootstrap::state::set_needs_plan_mode_exit_attachment(false);
    if tool_use_context
        .get_app_state()
        .tool_permission_context
        .mode
        == crate::types::permissions::PermissionMode::Plan
    {
        return Vec::new();
    }
    let agent_id = tool_use_context.agent_id.as_deref();
    let plan_file_path = crate::utils::plans::get_plan_file_path(agent_id)
        .display()
        .to_string();
    let plan_exists = crate::utils::plans::get_plan(agent_id).is_some();
    vec![attachment_continuation(AttachmentMessage::new(
        serde_json::json!({
            "type": "plan_mode_exit",
            "planFilePath": plan_file_path,
            "planExists": plan_exists,
        }),
    ))]
}

/// Maps to: CC `utils/attachments.ts:1335-1374` `getAutoModeAttachments`,
/// with its two counts (`:1275-1333`): the auto mode instructions, in plan
/// mode too while auto is active there, again every fifth human turn, in full
/// every fifth time. An `auto_mode_exit` starts both counts over.
fn get_auto_mode_attachments(
    messages: &[Message],
    tool_use_context: &ToolUseContext,
) -> Vec<AttachmentContinuation> {
    use crate::types::permissions::PermissionMode;
    const TURNS_BETWEEN_ATTACHMENTS: usize = 5;
    const FULL_REMINDER_EVERY_N_ATTACHMENTS: usize = 5;

    let mode = tool_use_context
        .get_app_state()
        .tool_permission_context
        .mode;
    if mode != PermissionMode::Auto
        && !(mode == PermissionMode::Plan
            && crate::utils::permissions::auto_mode_state::is_auto_mode_active())
    {
        return Vec::new();
    }

    let since_exit = || {
        messages
            .iter()
            .rev()
            .take_while(|message| attachment_payload_type(message) != Some("auto_mode_exit"))
    };
    let is_auto_mode = |message: &&Message| attachment_payload_type(message) == Some("auto_mode");
    let prior_count = since_exit().filter(is_auto_mode).count();
    let turns_since_last = since_exit()
        .take_while(|message| !is_auto_mode(message))
        .filter(|message| crate::utils::message_predicates::is_human_turn(message))
        .count();
    if prior_count > 0 && turns_since_last < TURNS_BETWEEN_ATTACHMENTS {
        return Vec::new();
    }
    let reminder_type = if (prior_count + 1) % FULL_REMINDER_EVERY_N_ATTACHMENTS == 1 {
        "full"
    } else {
        "sparse"
    };
    vec![attachment_continuation(AttachmentMessage::new(
        Attachment::AutoMode {
            reminder_type: reminder_type.to_string(),
        },
    ))]
}

/// Maps to: CC `utils/attachments.ts:1380-1400` `getAutoModeExitAttachment` —
/// once after auto mode was left, unless it is active again by then.
fn get_auto_mode_exit_attachment(tool_use_context: &ToolUseContext) -> Vec<AttachmentContinuation> {
    if !crate::bootstrap::state::needs_auto_mode_exit_attachment() {
        return Vec::new();
    }
    crate::bootstrap::state::set_needs_auto_mode_exit_attachment(false);
    if tool_use_context
        .get_app_state()
        .tool_permission_context
        .mode
        == crate::types::permissions::PermissionMode::Auto
        || crate::utils::permissions::auto_mode_state::is_auto_mode_active()
    {
        return Vec::new();
    }
    vec![attachment_continuation(AttachmentMessage::new(
        Attachment::AutoModeExit,
    ))]
}

/// Maps to: CC `utils/attachments.ts:3212-3264` `getTodoReminderTurnCounts`
/// and `:3319-3373` `getTaskReminderTurnCounts`, which differ in the tools and
/// the attachment they look for: the assistant messages since the last call of
/// one of `tool_names`, and since the last `reminder` attachment. Thinking
/// messages do not count.
fn get_reminder_turn_counts(
    messages: &[Message],
    tool_names: &[&str],
    reminder: &str,
) -> (usize, usize) {
    use crate::types::message::AssistantContent;
    let (mut since_use, mut since_reminder) = (0, 0);
    let (mut found_use, mut found_reminder) = (false, false);
    for message in messages.iter().rev() {
        if let Message::Assistant(assistant) = message {
            if crate::utils::messages::is_thinking_message(message) {
                continue;
            }
            found_use = found_use
                || assistant.content.iter().any(|block| {
                    matches!(
                        block,
                        AssistantContent::ToolUse(call) if tool_names.contains(&call.name.as_str())
                    )
                });
            since_use += usize::from(!found_use);
            since_reminder += usize::from(!found_reminder);
        } else if attachment_payload_type(message) == Some(reminder) {
            found_reminder = true;
        }
        if found_use && found_reminder {
            break;
        }
    }
    (since_use, since_reminder)
}

/// CC `TODO_REMINDER_CONFIG` (`utils/attachments.ts:254-257`), for the todo
/// and the task reminder alike: due ten assistant messages after both the last
/// use of the tools and the last reminder.
fn is_reminder_due(messages: &[Message], tool_names: &[&str], reminder: &str) -> bool {
    const TURNS_SINCE_WRITE: usize = 10;
    const TURNS_BETWEEN_REMINDERS: usize = 10;
    let (since_use, since_reminder) = get_reminder_turn_counts(messages, tool_names, reminder);
    since_use >= TURNS_SINCE_WRITE && since_reminder >= TURNS_BETWEEN_REMINDERS
}

/// CC `utils/attachments.ts:200-205`, `:3284-3289`, `:3392-3397`: with
/// SendUserMessage among the tools the model is told to use it always, and is
/// not nagged about its todos.
fn has_brief_tool(tools: &[crate::types::tools::Tool]) -> bool {
    use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
    (feature_enabled(FeatureFlag::Kairos) || feature_enabled(FeatureFlag::KairosBrief))
        && tools
            .iter()
            .any(|tool| tool_matches_name(tool, crate::tools::brief_tool::prompt::BRIEF_TOOL_NAME))
}

/// Maps to: CC `utils/attachments.ts:3266-3317` `getTodoReminderAttachments`.
fn get_todo_reminder_attachments(
    messages: &[Message],
    tool_use_context: &ToolUseContext,
) -> Vec<AttachmentContinuation> {
    use crate::tools::todo_write_tool::constants::TODO_WRITE_TOOL_NAME;
    let tools = &tool_use_context.tools;
    if !tools
        .iter()
        .any(|tool| tool_matches_name(tool, TODO_WRITE_TOOL_NAME))
        || has_brief_tool(tools)
        || !is_reminder_due(messages, &[TODO_WRITE_TOOL_NAME], "todo_reminder")
    {
        return Vec::new();
    }
    let todo_key = tool_use_context
        .agent_id
        .clone()
        .unwrap_or_else(crate::bootstrap::state::get_session_id);
    let content = tool_use_context
        .get_app_state()
        .todos
        .get(&todo_key)
        .cloned()
        .unwrap_or_default();
    vec![attachment_continuation(AttachmentMessage::new(
        Attachment::TodoReminder {
            item_count: content.len(),
            content,
        },
    ))]
}

/// Maps to: CC `utils/attachments.ts:3375-3432` `getTaskReminderAttachments`,
/// which the internal audience does not get (`:3384`).
fn get_task_reminder_attachments(
    messages: &[Message],
    tool_use_context: &ToolUseContext,
) -> Vec<AttachmentContinuation> {
    use crate::tools::task_create_tool::prompt::TASK_CREATE_TOOL_NAME;
    use crate::tools::task_update_tool::prompt::TASK_UPDATE_TOOL_NAME;
    use crate::utils::build_profile::{InternalCapability, has_internal_capability};
    let tools = &tool_use_context.tools;
    if has_internal_capability(InternalCapability::Prompts)
        || has_brief_tool(tools)
        || !tools
            .iter()
            .any(|tool| tool_matches_name(tool, TASK_UPDATE_TOOL_NAME))
        || !is_reminder_due(
            messages,
            &[TASK_CREATE_TOOL_NAME, TASK_UPDATE_TOOL_NAME],
            "task_reminder",
        )
    {
        return Vec::new();
    }
    let content = crate::utils::tasks::list_tasks(&crate::utils::tasks::get_task_list_id());
    vec![attachment_continuation(AttachmentMessage::new(
        Attachment::TaskReminder {
            item_count: content.len(),
            content,
        },
    ))]
}

/// Maps to: CC `utils/attachments.ts:1597-1612` `getOutputStyleAttachment` —
/// the output style in the settings, when one is chosen.
fn get_output_style_attachment() -> Vec<AttachmentContinuation> {
    crate::utils::settings::get_initial_settings()
        .output_style
        .filter(|style| !style.is_empty() && style != "default")
        .map(|style| {
            attachment_continuation(AttachmentMessage::new(Attachment::OutputStyle { style }))
        })
        .into_iter()
        .collect()
}

/// Maps to: CC `utils/attachments.ts:3439-3462` `getUnifiedTaskAttachments`.
/// `generateTaskAttachments` never makes one: what is left of it is that the
/// tasks that ended and were notified leave the store.
fn get_unified_task_attachments(tool_use_context: &ToolUseContext) -> Vec<AttachmentContinuation> {
    use crate::utils::task::framework::{
        apply_task_offsets_and_evictions, generate_task_attachments,
    };
    let evicted_task_ids = generate_task_attachments(&tool_use_context.get_app_state());
    apply_task_offsets_and_evictions(&tool_use_context.app_store, &evicted_task_ids);
    Vec::new()
}

/// Maps to: CC `utils/attachments.ts:3807-3826` `getTokenUsageAttachment`.
fn get_token_usage_attachment(messages: &[Message], model: &str) -> Vec<AttachmentContinuation> {
    if !crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_ENABLE_TOKEN_USAGE_ATTACHMENT").as_deref(),
    ) {
        return Vec::new();
    }
    let total = crate::services::compact::auto_compact::get_effective_context_window_size(model);
    let used = crate::utils::tokens::token_count_from_last_api_response(messages);
    vec![attachment_continuation(AttachmentMessage::new(
        Attachment::TokenUsage {
            used,
            total,
            remaining: total - used,
        },
    ))]
}

/// Maps to: CC `utils/attachments.ts:3846-3862` `getMaxBudgetUsdAttachment`.
/// An infinite budget, which CC reports as `$Infinity`, has no JSON number and
/// is not reported.
fn get_max_budget_usd_attachment(max_budget_usd: Option<f64>) -> Vec<AttachmentContinuation> {
    let Some(total) = max_budget_usd else {
        return Vec::new();
    };
    let number = |value: f64| {
        crate::utils::zod::js_number_to_json(value)
            .as_number()
            .cloned()
    };
    let used = crate::bootstrap::state::get_total_cost_usd();
    let (Some(used), Some(total), Some(remaining)) =
        (number(used), number(total), number(total - used))
    else {
        return Vec::new();
    };
    vec![attachment_continuation(AttachmentMessage::new(
        Attachment::BudgetUsd {
            used,
            total,
            remaining,
        },
    ))]
}

/// Maps to: CC `utils/attachments.ts:743-994` `getAttachments`.
pub async fn get_attachments(
    params: GetAttachmentMessagesParams<'_>,
) -> Vec<AttachmentContinuation> {
    let GetAttachmentMessagesParams {
        tool_use_context,
        messages,
        query_source,
        queued_commands,
        input,
        ide_selection,
    } = params;

    // Maps to: CC `utils/attachments.ts:752-761` — bare/simple mode skips the
    // whole attachment pass but still projects the queued commands: the query
    // loop drained them unconditionally, so returning empty here would
    // silently drop them (Coworker runs with --bare and depends on
    // task-notification for mid-tool-call notifications).
    if attachments_disabled() {
        return get_queued_command_attachments(&queued_commands);
    }

    struct WorkerResult {
        index: usize,
        attachments: Vec<AttachmentContinuation>,
    }

    let mut workers = tokio::task::JoinSet::new();
    let changed_context = tool_use_context.clone();
    workers.spawn(async move {
        let mut context = changed_context;
        let attachments = get_changed_files(&mut context).await;
        WorkerResult {
            index: 0,
            attachments,
        }
    });

    let nested_context = tool_use_context.clone();
    workers.spawn(async move {
        let mut context = nested_context;
        // Adds the paths it loads to the context's shared Set
        // (`attachments.ts:1732`).
        let attachments = get_nested_memory_attachments(&mut context).await;
        WorkerResult {
            index: 1,
            attachments,
        }
    });

    let dynamic_context = tool_use_context.clone();
    workers.spawn(async move {
        let mut context = dynamic_context;
        let attachments = get_dynamic_skill_attachments(&mut context).await;
        WorkerResult {
            index: 2,
            attachments,
        }
    });

    let ide_context = tool_use_context.clone();
    let ide_query_source = query_source.clone();
    workers.spawn(async move {
        let attachments = get_diagnostic_attachments(&ide_context, &ide_query_source).await;
        WorkerResult {
            index: 3,
            attachments,
        }
    });

    let mut completed = Vec::new();
    while let Some(result) = workers.join_next().await {
        if let Ok(result) = result {
            completed.push((result.index, result.attachments));
        }
    }
    completed.sort_by_key(|(index, _)| *index);
    let mut completed = completed.into_iter();
    let changed_files = completed.next().map(|(_, value)| value).unwrap_or_default();
    let nested_memory = completed.next().map(|(_, value)| value).unwrap_or_default();
    let dynamic_skills = completed.next().map(|(_, value)| value).unwrap_or_default();
    let ide_diagnostics = completed.next().map(|(_, value)| value).unwrap_or_default();

    let mut attachments = Vec::new();
    attachments.extend(get_queued_command_attachments(&queued_commands));
    attachments.extend(get_date_change_attachments());
    attachments.extend(
        get_ultrathink_effort_attachment(input)
            .into_iter()
            .map(attachment_continuation),
    );
    let model = tool_use_context
        .main_loop_model
        .clone()
        .unwrap_or_else(crate::utils::model::model::get_main_loop_model);
    if let Some(attachment) =
        get_deferred_tools_delta_attachment(&tool_use_context.tools, &model, messages)
    {
        attachments.push(attachment_continuation(attachment));
    }
    if let Some(attachment) = get_agent_listing_delta_attachment(tool_use_context, messages) {
        attachments.push(attachment_continuation(attachment));
    }
    if let Some(attachment) = get_mcp_instructions_delta_attachment(
        &tool_use_context.mcp_clients,
        &tool_use_context.tools,
        &model,
        messages,
    ) {
        attachments.push(attachment_continuation(attachment));
    }
    attachments.extend(changed_files);
    attachments.extend(nested_memory);
    attachments.extend(dynamic_skills);
    attachments.extend(get_skill_listing_attachments(tool_use_context));
    attachments.extend(get_plan_mode_attachments(messages, tool_use_context));
    attachments.extend(get_plan_mode_exit_attachment(tool_use_context));
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::TranscriptClassifier,
    ) {
        attachments.extend(get_auto_mode_attachments(messages, tool_use_context));
        attachments.extend(get_auto_mode_exit_attachment(tool_use_context));
    }
    // `:893-897` `todo_reminders`.
    attachments.extend(if crate::utils::tasks::is_todo_v2_enabled() {
        get_task_reminder_attachments(messages, tool_use_context)
    } else {
        get_todo_reminder_attachments(messages, tool_use_context)
    });
    // CC `:898-914`: the swarm attachments. The session-memory fork shares
    // the lead's `teamContext`, so it would resolve as the lead and read and
    // mark the lead's messages as ephemeral attachments; it skips the
    // mailbox.
    if crate::utils::agent_swarms_enabled::is_agent_swarms_enabled() {
        if !matches!(query_source, QuerySource::SessionMemory) {
            attachments.extend(get_teammate_mailbox_attachments(tool_use_context));
        }
        attachments.extend(get_team_context_attachment(messages));
    }
    // CC runs the agent pending-message drain for every thread alongside the
    // queued-command projection (`maybe('agent_pending_messages', …)`,
    // utils/attachments.ts:916-918, just before critical_system_reminder) —
    // the two are parallel chains, not an either/or on query source.
    attachments.extend(get_agent_pending_message_attachments(tool_use_context));
    attachments.extend(get_critical_system_reminder_attachments(tool_use_context));
    // The main thread's own (`isMainThread = !agentId`, `:770`, `:944-987`).
    // `verify_plan_reminder` waits on `pendingPlanVerification`, not ported.
    let is_main_thread = tool_use_context.agent_id.is_none();
    if is_main_thread {
        if let Some(ide_selection) = ide_selection {
            attachments.extend(get_selected_lines_from_ide(ide_selection, tool_use_context));
            attachments.extend(get_opened_file_from_ide(ide_selection, tool_use_context).await);
        }
        attachments.extend(get_output_style_attachment());
    }
    attachments.extend(ide_diagnostics);
    attachments.extend(get_lsp_diagnostic_attachments(
        tool_use_context,
        query_source,
    ));
    if is_main_thread {
        attachments.extend(get_unified_task_attachments(tool_use_context));
        attachments.extend(get_async_hook_response_attachments().await);
        attachments.extend(get_token_usage_attachment(messages, &model));
        attachments.extend(get_max_budget_usd_attachment(
            tool_use_context.max_budget_usd,
        ));
    }
    attachments
}

/// Maps to: CC `utils/attachments.ts:3464-3519`
/// `getAsyncHookResponseAttachments`: the responses of the background hooks
/// that finished, each as an `async_hook_response`, then removed from the
/// registry so none is delivered twice.
async fn get_async_hook_response_attachments() -> Vec<AttachmentContinuation> {
    use crate::utils::hooks::async_hook_registry::{
        check_for_async_hook_responses, remove_delivered_async_hooks,
    };
    let responses = check_for_async_hook_responses().await;
    if responses.is_empty() {
        return Vec::new();
    }
    crate::utils::debug::log_for_debugging(&format!(
        "Hooks: getAsyncHookResponseAttachments found {} responses",
        responses.len()
    ));
    let process_ids = responses
        .iter()
        .map(|response| response.process_id.clone())
        .collect::<Vec<_>>();
    let attachments = responses
        .into_iter()
        .map(|response| {
            crate::utils::debug::log_for_debugging(&format!(
                "Hooks: Creating attachment for {} ({}): {}",
                response.process_id, response.hook_name, response.response
            ));
            attachment_continuation(AttachmentMessage::new(Attachment::AsyncHookResponse {
                process_id: response.process_id,
                hook_name: response.hook_name,
                hook_event: response.hook_event,
                tool_name: response.tool_name,
                response: response.response,
                stdout: response.stdout,
                stderr: response.stderr,
                exit_code: response.exit_code.map(i64::from),
            }))
        })
        .collect::<Vec<_>>();
    remove_delivered_async_hooks(&process_ids);
    crate::utils::debug::log_for_debugging(&format!(
        "Hooks: Removed {} delivered hooks from registry",
        process_ids.len()
    ));
    crate::utils::debug::log_for_debugging(&format!(
        "Hooks: getAsyncHookResponseAttachments found {} attachments",
        attachments.len()
    ));
    attachments
}

/// Maps to: CC `utils/attachments.ts:2854-2882`
/// `getDiagnosticAttachments`.
async fn get_diagnostic_attachments(
    tool_use_context: &ToolUseContext,
    query_source: &QuerySource,
) -> Vec<AttachmentContinuation> {
    if query_source.is_agent()
        || !tool_use_context
            .tools
            .iter()
            .any(|tool| tool_matches_name(tool, BASH_TOOL_NAME))
    {
        return Vec::new();
    }
    let files = crate::services::diagnostic_tracking::get_new_diagnostics().await;
    if files.is_empty() {
        return Vec::new();
    }
    let attachment = AttachmentMessage::new(crate::types::message::Attachment::Diagnostics {
        files,
        is_new: true,
    });
    vec![AttachmentContinuation {
        renderable_message: RenderableMessage {
            uuid: format!("ide-diagnostics-{}", uuid::Uuid::new_v4()),
            kind: RenderableMessageKind::Attachment(attachment.attachment.clone()),
        },
        model_message: Message::Attachment(attachment),
    }]
}

/// Maps to: CC `utils/attachments.ts:1044` `INLINE_NOTIFICATION_MODES` — the
/// queue modes converted to attachments mid-turn (everything else stays
/// queued for the post-turn queue processor). `pub(crate)` because query.rs's
/// merged drain predicate also consults it (CC keeps the mode filter on the
/// consume/remove side; the merged single-step dequeue needs it up front).
pub(crate) const INLINE_NOTIFICATION_MODES: [&str; 2] = ["prompt", "task-notification"];

/// Maps to: CC `utils/attachments.ts:1046-1083` `getQueuedCommandAttachments`
/// — a pure projection over the caller-drained snapshot (the drain itself is
/// CC query.ts:1566-1578 / query.rs `drain_queued_commands_snapshot`). The
/// REPL's session backgrounding projects the notifications it takes from the
/// queue the same way (`REPL.tsx:3373-3375`).
pub(crate) fn get_queued_command_attachments(
    queued_commands: &[crate::utils::message_queue_manager::QueuedCommand],
) -> Vec<AttachmentContinuation> {
    queued_commands
        .iter()
        .filter(|command| INLINE_NOTIFICATION_MODES.contains(&command.mode.as_str()))
        .map(queued_command_attachment)
        .collect()
}

/// Maps to: CC `utils/attachments.ts:1060-1081` — the per-command
/// `queued_command` attachment payload. CC appends the image blocks built
/// from the command's `pastedContents` after its text (:1062-1071); the port
/// does not build them yet, though `QueuedCommand.pasted_contents` carries
/// them, so `prompt` is the command's value as queued — its blocks when it
/// was sent as blocks, otherwise the string — and a pasted image queued
/// during a turn reaches the model as text only.
fn queued_command_attachment(
    command: &crate::utils::message_queue_manager::QueuedCommand,
) -> AttachmentContinuation {
    attachment_continuation(AttachmentMessage::new(Attachment::QueuedCommand {
        prompt: command.prompt_value(),
        // CC `source_uuid: _.uuid` (:1075).
        source_uuid: command.uuid.clone(),
        // CC `imagePasteIds: getImagePasteIds(_.pastedContents)` (:1076) —
        // not built yet, with the image blocks above.
        image_paste_ids: None,
        // CC `commandMode: _.mode` (:1077).
        command_mode: Some(command.mode.clone()),
        // CC `origin: _.origin` (:1078): a channel message's, which the
        // normalization words as untrusted channel content; the others have
        // none and take the commandMode fallback there.
        origin: command.origin.clone(),
        // CC `isMeta: _.isMeta` (:1079): enqueue sites only ever set `true`,
        // so a `false` projects back to the absent field.
        is_meta: command.is_meta.then_some(true),
    }))
}

/// Maps to: CC `utils/attachments.ts:3532-3768` `getTeammateMailboxAttachments`
/// — the unread messages of whoever is in view (a viewed teammate, this
/// teammate, or the lead) delivered mid-turn, the file mailbox merged with
/// the lead's queued inbox.
fn get_teammate_mailbox_attachments(
    tool_use_context: &ToolUseContext,
) -> Vec<AttachmentContinuation> {
    use crate::utils::teammate_mailbox::{
        is_idle_notification, is_shutdown_approved, is_structured_protocol_message,
    };
    if !crate::utils::agent_swarms_enabled::is_agent_swarms_enabled() {
        return Vec::new();
    }
    // `:3538-3540` `process.env.USER_TYPE !== 'ant'`.
    if !crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::AgentSwarms,
    ) {
        return Vec::new();
    }

    let app_state = tool_use_context.get_app_state();
    let env_agent_name = crate::utils::teammate::get_agent_name();
    let team_name = crate::utils::teammate::get_team_name(
        app_state
            .team_context
            .as_ref()
            .map(|context| context.team_name.as_str()),
    );
    let team_lead_status = crate::utils::teammate::is_team_lead(
        app_state
            .team_context
            .as_ref()
            .map(|context| context.lead_agent_id.as_str()),
    );
    let viewed_teammate = crate::state::selectors::get_viewed_teammate_task(&app_state);

    // `:3557-3565`: whoever is in view — a viewed teammate's own name (`??`
    // keeps an empty one), else this agent's, else the lead's when leading.
    let mut agent_name = match viewed_teammate {
        Some(teammate) => Some(teammate.identity.agent_name.clone()),
        None => env_agent_name,
    };
    if agent_name.as_deref().is_none_or(str::is_empty) && team_lead_status {
        if let Some(team_context) = app_state.team_context.as_ref() {
            // `teammates[leadAgentId]?.name || 'team-lead'`.
            agent_name = Some(
                team_context
                    .teammates
                    .get(&team_context.lead_agent_id)
                    .map(|teammate| teammate.name.clone())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| crate::utils::swarm::constants::TEAM_LEAD_NAME.to_string()),
            );
        }
    }
    let Some(agent_name) = agent_name.filter(|name| !name.is_empty()) else {
        return Vec::new();
    };

    // `:3584-3594`: structured protocol messages stay unread for the inbox
    // poller to route.
    let unread_messages =
        crate::utils::teammate_mailbox::read_unread_messages(&agent_name, team_name.as_deref())
            .into_iter()
            .filter(|message| !is_structured_protocol_message(&message.text))
            .collect::<Vec<_>>();

    // `:3596-3609`: the queued inbox is the lead's — not while a teammate is
    // in view, nor for an in-process teammate, which shares the lead's state.
    let pending_inbox_messages =
        if viewed_teammate.is_some() || crate::utils::teammate_context::is_in_process_teammate() {
            Vec::new()
        } else {
            app_state
                .inbox
                .messages
                .iter()
                .filter(|message| {
                    message.status == crate::hooks::use_inbox_poller::InboxMessageStatus::Pending
                })
                .cloned()
                .collect::<Vec<_>>()
        };

    // `:3611-3639`: both sources, deduplicated on sender, timestamp and the
    // first 100 UTF-16 units of the text (`m.text.slice(0, 100)`).
    let mut seen = std::collections::HashSet::new();
    let mut all_messages = Vec::new();
    let candidates = unread_messages
        .iter()
        .map(|message| {
            (
                &message.from,
                &message.text,
                &message.timestamp,
                &message.color,
                &message.summary,
            )
        })
        .chain(pending_inbox_messages.iter().map(|message| {
            (
                &message.from,
                &message.text,
                &message.timestamp,
                &message.color,
                &message.summary,
            )
        }));
    for (from, text, timestamp, color, summary) in candidates {
        // In UTF-16 units, not decoded: a cut through a surrogate pair keeps
        // the lone half, as the JS string does.
        let prefix = text.encode_utf16().take(100).collect::<Vec<_>>();
        if seen.insert((from.clone(), timestamp.clone(), prefix)) {
            all_messages.push(crate::utils::attachments::TeammateMailboxMessage {
                from: from.clone(),
                text: text.clone(),
                timestamp: timestamp.clone(),
                color: color.clone(),
                summary: summary.clone(),
            });
        }
    }

    // `:3641-3662`: one idle notification per agent, the latest. An idle
    // notification with no string `from` maps to `undefined` there, which the
    // filter always keeps, but still counts toward the size check.
    let idle_agent_by_index = all_messages
        .iter()
        .enumerate()
        .filter_map(|(index, message)| {
            is_idle_notification(&message.text).map(|idle| {
                let from = idle
                    .get("from")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                (index, from)
            })
        })
        .collect::<std::collections::HashMap<_, _>>();
    let mut latest_idle_by_agent = std::collections::HashMap::new();
    for index in 0..all_messages.len() {
        if let Some(agent) = idle_agent_by_index.get(&index) {
            latest_idle_by_agent.insert(agent.clone(), index);
        }
    }
    if idle_agent_by_index.len() > latest_idle_by_agent.len() {
        all_messages = all_messages
            .into_iter()
            .enumerate()
            .filter(|(index, _)| match idle_agent_by_index.get(index) {
                None | Some(None) => true,
                Some(agent) => latest_idle_by_agent.get(agent) == Some(index),
            })
            .map(|(_, message)| message)
            .collect();
    }

    if all_messages.is_empty() {
        return Vec::new();
    }

    // `:3674-3684`: the attachment is built before anything is marked, so a
    // failure below cannot lose a message.
    let attachment = attachment_continuation(AttachmentMessage::new(Attachment::TeammateMailbox {
        messages: all_messages.clone(),
    }));

    // `:3686-3698`.
    if !unread_messages.is_empty() {
        crate::utils::teammate_mailbox::mark_messages_as_read_by_predicate(
            &agent_name,
            team_name.as_deref(),
            |message| !is_structured_protocol_message(&message.text),
        );
    }

    // `:3700-3754`: the lead acts on shutdown approvals here as the inbox
    // poller does interactively, since `-p` runs no poller.
    // `teamLeadStatus && teamName`: an empty team name is falsy.
    if let (true, Some(team_name)) = (
        team_lead_status,
        team_name.as_deref().filter(|name| !name.is_empty()),
    ) {
        for message in &all_messages {
            let Some(approval) = is_shutdown_approved(&message.text) else {
                continue;
            };
            let Some(teammate_to_remove) = approval
                .get("from")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
            else {
                continue;
            };
            let teammate_id = app_state.team_context.as_ref().and_then(|context| {
                context
                    .teammates
                    .iter()
                    .find(|(_, teammate)| teammate.name == teammate_to_remove)
                    .map(|(teammate_id, _)| teammate_id.clone())
            });
            let Some(teammate_id) = teammate_id else {
                continue;
            };
            crate::utils::swarm::team_helpers::remove_teammate_from_team_file(
                team_name,
                Some(&teammate_id),
                Some(&teammate_to_remove),
            );
            crate::utils::tasks::unassign_teammate_tasks(
                team_name,
                &teammate_id,
                &teammate_to_remove,
                crate::utils::tasks::TeammateExitReason::Shutdown,
            );
            // `:3735-3750`, with its two `return prev` branches.
            tool_use_context.set_app_state_decided(|prev| {
                if !prev
                    .team_context
                    .as_ref()
                    .is_some_and(|context| context.teammates.contains_key(&teammate_id))
                {
                    return crate::state::store::UpdateDecision::Same(());
                }
                let mut next = (**prev).clone();
                if let Some(team_context) = next.team_context.as_mut() {
                    std::sync::Arc::make_mut(team_context)
                        .teammates
                        .remove(&teammate_id);
                }
                crate::state::store::UpdateDecision::Replace {
                    next: std::sync::Arc::new(next),
                    result: (),
                }
            });
        }
    }

    // `:3756-3766`: the inbox messages taken are marked processed last.
    if !pending_inbox_messages.is_empty() {
        let pending_ids = pending_inbox_messages
            .iter()
            .map(|message| message.id.clone())
            .collect::<std::collections::HashSet<_>>();
        tool_use_context.set_app_state(|state| {
            let inbox = std::sync::Arc::make_mut(&mut state.inbox);
            for message in &mut inbox.messages {
                if pending_ids.contains(&message.id) {
                    message.status = crate::hooks::use_inbox_poller::InboxMessageStatus::Processed;
                }
            }
        });
    }

    vec![attachment]
}

/// Maps to: CC `utils/attachments.ts:3774-3805` `getTeamContextAttachment` —
/// a teammate's team coordination context, on its first turn only. The lead
/// and sessions outside a team have no agent id here.
fn get_team_context_attachment(messages: &[Message]) -> Vec<AttachmentContinuation> {
    let team_name = crate::utils::teammate::get_team_name(None).filter(|name| !name.is_empty());
    let agent_id = crate::utils::teammate::get_agent_id().filter(|id| !id.is_empty());
    let agent_name = crate::utils::teammate::get_agent_name();
    let (Some(team_name), Some(agent_id)) = (team_name, agent_id) else {
        return Vec::new();
    };
    // `:3786-3790`: the first turn is the one with no assistant message yet.
    if messages
        .iter()
        .any(|message| matches!(message, Message::Assistant(_)))
    {
        return Vec::new();
    }
    let config_dir = crate::utils::env_utils::get_claude_config_home_dir();
    let config_dir = config_dir.display();
    vec![attachment_continuation(AttachmentMessage::new(
        Attachment::TeamContext {
            agent_name: agent_name
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| agent_id.clone()),
            team_config_path: format!("{config_dir}/teams/{team_name}/config.json"),
            task_list_path: format!("{config_dir}/tasks/{team_name}/"),
            agent_id,
            team_name,
        },
    ))]
}

/// Maps to: CC `utils/attachments.ts:1085-1100`
/// `getAgentPendingMessageAttachments` — coordinator→subagent pending
/// messages drain into `queued_command` attachments on the agent's own loop;
/// non-agent threads return empty via the `!agentId` guard.
fn get_agent_pending_message_attachments(
    tool_use_context: &ToolUseContext,
) -> Vec<AttachmentContinuation> {
    let Some(agent_id) = tool_use_context.agent_id.as_deref() else {
        return Vec::new();
    };
    // CC `:1090-1094` `setAppStateForTasks ?? setAppState`.
    crate::tasks::local_agent_task::drain_pending_messages(
        agent_id,
        tool_use_context.app_store.store_for_tasks(),
    )
    .into_iter()
    .map(|message| {
        attachment_continuation(AttachmentMessage::new(Attachment::QueuedCommand {
            prompt: serde_json::Value::String(message),
            source_uuid: None,
            image_paste_ids: None,
            command_mode: None,
            // CC attachments.ts:1098 preserves the coordinator provenance.
            origin: Some(serde_json::json!({"kind":"coordinator"})),
            is_meta: Some(true),
        }))
    })
    .collect()
}

/// Maps to: CC `utils/attachments.ts#getCriticalSystemReminderAttachment`.
fn get_critical_system_reminder_attachments(
    tool_use_context: &ToolUseContext,
) -> Vec<AttachmentContinuation> {
    let Some(reminder) = tool_use_context
        .critical_system_reminder_experimental
        .as_ref()
        .filter(|value| !value.trim().is_empty())
    else {
        return Vec::new();
    };
    let content = reminder.trim().to_string();
    let attachment = AttachmentMessage::new(Attachment::CriticalSystemReminder { content });
    vec![AttachmentContinuation {
        renderable_message: RenderableMessage {
            uuid: format!("critical-system-reminder-{}", uuid::Uuid::new_v4()),
            kind: RenderableMessageKind::Attachment(attachment.attachment.clone()),
        },
        model_message: Message::Attachment(attachment),
    }]
}

/// Maps to CC `utils/attachments.ts:getDirectoriesToProcess` (:1638-1701).
/// Maps to: CC `utils/attachments.ts:1656-1697` `getDirectoriesToProcess`.
fn get_directories_to_process(
    target_path: &std::path::Path,
    original_cwd: &std::path::Path,
) -> Vec<std::path::PathBuf> {
    let target_dir = target_path.parent().unwrap_or(target_path);
    let mut nested_dirs = Vec::new();
    let mut current = target_dir.to_path_buf();
    while current != original_cwd {
        let Some(parent) = current.parent() else {
            break;
        };
        if current.starts_with(original_cwd) {
            nested_dirs.push(current.clone());
        }
        if parent == current {
            break;
        }
        current = parent.to_path_buf();
    }
    nested_dirs.reverse();
    nested_dirs
}

fn get_cwd_level_directories(original_cwd: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut directories = original_cwd
        .ancestors()
        .take_while(|directory| directory.parent().is_some())
        .map(std::path::Path::to_path_buf)
        .collect::<Vec<_>>();
    directories.reverse();
    directories
}

fn claude_md_kind_name(kind: crate::utils::claudemd::ClaudeMdKind) -> &'static str {
    match kind {
        crate::utils::claudemd::ClaudeMdKind::Managed => "Managed",
        crate::utils::claudemd::ClaudeMdKind::User => "User",
        crate::utils::claudemd::ClaudeMdKind::Project => "Project",
        crate::utils::claudemd::ClaudeMdKind::Local => "Local",
        crate::utils::claudemd::ClaudeMdKind::AutoMem => "AutoMem",
        crate::utils::claudemd::ClaudeMdKind::TeamMem => "TeamMem",
    }
}

/// Maps to CC `memoryFilesToAttachments(...)` (:1724-1788).
/// Maps to: CC `utils/attachments.ts:1710-1791` `memoryFilesToAttachments`.
fn memory_files_to_attachments(
    memory_files: Vec<crate::utils::claudemd::ClaudeMdFile>,
    tool_use_context: &mut ToolUseContext,
    trigger_file_path: Option<&std::path::Path>,
) -> Vec<AttachmentContinuation> {
    // CC `:1730` `relative(getCwd(), memoryFile.path)`.
    let cwd = crate::utils::cwd::get_cwd();
    let mut attachments = Vec::new();
    for memory_file in memory_files {
        let cache_path = memory_file.path.clone();
        let path = cache_path.display().to_string();
        if tool_use_context.loaded_nested_memory_paths.contains(&path) {
            continue;
        }
        if tool_use_context.read_file_state.has(&memory_file.path) {
            continue;
        }
        let display_path = crate::utils::path::node_path_relative(&cwd, &memory_file.path);
        let content = memory_file.content.clone();
        let disk_projection = crate::utils::claudemd::claude_md_disk_projection(&memory_file);
        let instructions_hook = match memory_file.kind {
            crate::utils::claudemd::ClaudeMdKind::Managed => Some("Managed"),
            crate::utils::claudemd::ClaudeMdKind::User => Some("User"),
            crate::utils::claudemd::ClaudeMdKind::Project => Some("Project"),
            crate::utils::claudemd::ClaudeMdKind::Local => Some("Local"),
            crate::utils::claudemd::ClaudeMdKind::AutoMem
            | crate::utils::claudemd::ClaudeMdKind::TeamMem => None,
        }
        .map(|memory_type| {
            let load_reason = if disk_projection.globs.is_some() {
                "path_glob_match"
            } else if memory_file.parent.is_some() {
                "include"
            } else {
                "nested_traversal"
            };
            crate::services::hooks::instructions_loaded::InstructionsLoadedInput {
                file_path: path.clone(),
                memory_type,
                load_reason,
                globs: disk_projection.globs.clone(),
                trigger_file_path: trigger_file_path.map(|path| path.display().to_string()),
                parent_file_path: memory_file
                    .parent
                    .as_ref()
                    .map(|path| path.display().to_string()),
            }
        });
        // CC embeds the `MemoryFileInfo` object as `content`
        // (utils/attachments.ts:490-495,1710-1791); optional keys are present
        // only when set, matching JSON.stringify's undefined-omission.
        let memory_info = crate::utils::claudemd::MemoryFileInfo {
            path: path.clone(),
            memory_type: claude_md_kind_name(memory_file.kind).to_string(),
            content,
            parent: memory_file
                .parent
                .as_ref()
                .map(|parent| parent.display().to_string()),
            globs: disk_projection.globs.clone(),
            content_differs_from_disk: disk_projection.content_differs_from_disk.then_some(true),
            raw_content: disk_projection
                .content_differs_from_disk
                .then(|| disk_projection.raw_content.clone()),
        };
        let attachment = AttachmentMessage::new(Attachment::NestedMemory {
            path: path.clone(),
            content: memory_info,
            display_path,
        });
        tool_use_context
            .loaded_nested_memory_paths
            .add(path.clone());
        tool_use_context.read_file_state.set(
            &cache_path,
            crate::utils::query_helpers::ReadFileStateEntry {
                path,
                content: Some(if disk_projection.content_differs_from_disk {
                    disk_projection.raw_content
                } else {
                    memory_file.content
                }),
                timestamp_ms: Some(chrono::Utc::now().timestamp_millis()),
                offset: None,
                limit: None,
                is_partial_view: disk_projection.content_differs_from_disk,
                source: crate::utils::query_helpers::ReadFileStateSource::NestedMemory,
            },
        );
        attachments.push(attachment_continuation(attachment));
        if let Some(input) = instructions_hook {
            crate::services::hooks::instructions_loaded::dispatch_instructions_loaded_hooks(input);
        }
    }
    attachments
}

/// Maps to: CC `utils/attachments.ts:2167-2195`
/// `getNestedMemoryAttachments`; delegates per-file work to the adjacent
/// source-named helper.
async fn get_nested_memory_attachments(
    tool_use_context: &mut ToolUseContext,
) -> Vec<AttachmentContinuation> {
    let Some(triggers) = tool_use_context.nested_memory_attachment_triggers.clone() else {
        return Vec::new();
    };
    if triggers.is_empty() {
        return Vec::new();
    }
    // CC `:2179` reads the app state once for the pass.
    let permission_context = tool_use_context
        .get_app_state()
        .tool_permission_context
        .clone();
    let mut attachments = Vec::new();
    let mut trigger_index = 0;
    // Each iterator step is its own source turn. Filesystem/memory processing
    // deliberately runs with the scheduling gate released so a concurrent
    // Read insertion before the terminal step can join this same live pass.
    while let Some(trigger) = triggers.next_or_clear(trigger_index) {
        trigger_index += 1;
        attachments.extend(
            get_nested_memory_attachments_for_file(&trigger, tool_use_context, &permission_context)
                .await,
        );
    }
    attachments
}

/// Maps to: CC `utils/attachments.ts:1792-1862`
/// `getNestedMemoryAttachmentsForFile`: the managed and user rules for the
/// file, the memory of the directories from the original cwd down to it, and
/// the conditional rules of those above.
async fn get_nested_memory_attachments_for_file(
    file_path: &str,
    tool_use_context: &mut ToolUseContext,
    permission_context: &crate::tool::ToolPermissionContext,
) -> Vec<AttachmentContinuation> {
    let mut attachments = Vec::new();
    // CC `:1801` `pathInAllowedWorkingPath(filePath,
    // appState.toolPermissionContext)` checks the working directories as they
    // are — the original cwd and the additional ones (`filesystem.ts:667-674`
    // `allWorkingDirectories`); the current cwd is not added.
    if !crate::utils::permissions::filesystem::path_in_allowed_working_path(
        file_path,
        permission_context,
        None,
    ) {
        return attachments;
    }
    let original_cwd = crate::bootstrap::state::get_original_cwd();
    let target = crate::utils::path::expand_path(file_path, None)
        .unwrap_or_else(|_| std::path::PathBuf::from(file_path));
    let mut processed_paths = std::collections::HashSet::new();
    // Rust's memory discovery helpers are synchronous, so yield explicitly
    // at CC's first awaited discovery boundary. This lets a changed-file
    // Read insertion join the live Set before the terminal iterator step.
    tokio::task::yield_now().await;
    let managed_user_rules = crate::utils::claudemd::get_managed_and_user_conditional_rules(
        &target,
        &original_cwd,
        &mut processed_paths,
    );
    attachments.extend(memory_files_to_attachments(
        managed_user_rules,
        tool_use_context,
        Some(&target),
    ));
    for directory in get_directories_to_process(&target, &original_cwd) {
        tokio::task::yield_now().await;
        let files = crate::utils::claudemd::get_memory_files_for_nested_directory(
            &directory,
            &target,
            &original_cwd,
            &mut processed_paths,
        );
        attachments.extend(memory_files_to_attachments(
            files,
            tool_use_context,
            Some(&target),
        ));
    }
    for directory in get_cwd_level_directories(&original_cwd) {
        tokio::task::yield_now().await;
        let files = crate::utils::claudemd::get_conditional_rules_for_cwd_level_directory(
            &directory,
            &target,
            &original_cwd,
            &mut processed_paths,
        );
        attachments.extend(memory_files_to_attachments(
            files,
            tool_use_context,
            Some(&target),
        ));
    }
    attachments
}

/// Maps to: CC `utils/attachments.ts:1614-1644` `getSelectedLinesFromIDE` —
/// the text selected in the connected IDE, unless its file may not be read.
fn get_selected_lines_from_ide(
    ide_selection: &crate::hooks::use_ide_selection::IdeSelection,
    tool_use_context: &ToolUseContext,
) -> Vec<AttachmentContinuation> {
    use crate::utils::process_env::JsTruthy as _;
    let ide_name = crate::utils::ide::get_connected_ide_name(&tool_use_context.mcp_clients);
    let (Some(ide_name), Some(line_start), Some(content), Some(filename)) = (
        ide_name.truthy(),
        ide_selection.line_start,
        ide_selection.text.clone().truthy(),
        ide_selection.file_path.clone().truthy(),
    ) else {
        return Vec::new();
    };
    let cwd = crate::utils::cwd::get_cwd();
    let app_state = tool_use_context.get_app_state();
    if is_file_read_denied(&filename, &app_state.tool_permission_context, &cwd) {
        return Vec::new();
    }
    vec![attachment_continuation(AttachmentMessage::new(
        Attachment::SelectedLinesInIde {
            ide_name,
            line_start: u64::from(line_start),
            line_end: (u64::from(line_start) + u64::from(ide_selection.line_count))
                .saturating_sub(1),
            display_path: crate::utils::path::node_path_relative(
                &cwd,
                std::path::Path::new(&filename),
            ),
            filename,
            content,
        },
    ))]
}

/// Maps to: CC `utils/attachments.ts:1864-1892` `getOpenedFileFromIDE` — the
/// file open in the IDE with nothing selected in it, after the memory files
/// that apply to it.
async fn get_opened_file_from_ide(
    ide_selection: &crate::hooks::use_ide_selection::IdeSelection,
    tool_use_context: &mut ToolUseContext,
) -> Vec<AttachmentContinuation> {
    use crate::utils::process_env::JsTruthy as _;
    let Some(filename) = ide_selection.file_path.clone().truthy() else {
        return Vec::new();
    };
    if ide_selection.text.clone().truthy().is_some() {
        return Vec::new();
    }
    let permission_context = tool_use_context
        .get_app_state()
        .tool_permission_context
        .clone();
    if is_file_read_denied(
        &filename,
        &permission_context,
        &crate::utils::cwd::get_cwd(),
    ) {
        return Vec::new();
    }
    let mut attachments =
        get_nested_memory_attachments_for_file(&filename, tool_use_context, &permission_context)
            .await;
    attachments.push(attachment_continuation(AttachmentMessage::new(
        Attachment::OpenedFileInIde { filename },
    )));
    attachments
}

/// Maps to: CC `utils/attachments.ts` `getDynamicSkillAttachments(...)`.
async fn get_dynamic_skill_attachments(
    tool_use_context: &mut ToolUseContext,
) -> Vec<AttachmentContinuation> {
    let Some(triggers) = tool_use_context.dynamic_skill_dir_triggers.clone() else {
        return Vec::new();
    };
    // CC snapshots before I/O and clears the live Set only after that work.
    // Keep those as distinct source turns: an insertion after this snapshot is
    // not processed now, but is still removed by the later unconditional clear.
    let directories = triggers.snapshot();
    // Rust's directory helpers are synchronous; yield at CC's awaited readdir
    // boundary so live insertions can occur after snapshot and before clear.
    tokio::task::yield_now().await;
    let attachments = directories
        .into_iter()
        .filter_map(|skill_dir| {
            let skill_names = std::fs::read_dir(&skill_dir)
                .ok()?
                .flatten()
                .filter_map(|entry| {
                    let file_type = entry.file_type().ok()?;
                    if !(file_type.is_dir() || file_type.is_symlink()) {
                        return None;
                    }
                    std::fs::metadata(entry.path().join("SKILL.md"))
                        .ok()
                        .map(|_| entry.file_name().to_string_lossy().to_string())
                })
                .collect::<Vec<_>>();
            if skill_names.is_empty() {
                return None;
            }
            // CC `:2592` `relative(getCwd(), skillDir)`.
            let display_path = crate::utils::path::node_path_relative(
                &crate::utils::cwd::get_cwd(),
                std::path::Path::new(&skill_dir),
            );
            let id = format!("dynamic-skill-{}", uuid::Uuid::new_v4());
            // CC normalizes dynamic_skill attachments to no API message;
            // retaining the local Attachment record preserves transcript/UI.
            let attachment = AttachmentMessage::new(Attachment::DynamicSkill {
                skill_dir,
                skill_names,
                display_path,
            });
            Some(AttachmentContinuation {
                renderable_message: RenderableMessage {
                    uuid: id,
                    kind: RenderableMessageKind::Attachment(attachment.attachment.clone()),
                },
                model_message: Message::Attachment(attachment),
            })
        })
        .collect();
    triggers.clear();
    attachments
}

static SENT_SKILL_NAMES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, std::collections::HashSet<String>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Maps to: CC `utils/attachments.ts:2636` `suppressNext`.
static SUPPRESS_NEXT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Maps to: CC `utils/attachments.ts:2617-2635` `suppressNextSkillListing`:
/// the resume found a skill listing in the transcript, so the next listing
/// marks every current skill as sent instead of announcing them again.
pub fn suppress_next_skill_listing() {
    SUPPRESS_NEXT.store(true, std::sync::atomic::Ordering::SeqCst);
}

const FILTERED_SKILL_LISTING_MAX: usize = 30;

/// Maps to CC `filterToBundledAndMcp(...)`.
/// Maps to: CC `utils/attachments.ts:2651-2660` `filterToBundledAndMcp`.
fn filter_to_bundled_and_mcp(
    commands: Vec<crate::commands::Command>,
) -> Vec<crate::commands::Command> {
    use crate::skills::load_skills_dir::SkillLoadedFrom;

    let filtered = commands
        .into_iter()
        .filter(|command| {
            matches!(
                command.loaded_from,
                Some(SkillLoadedFrom::Bundled | SkillLoadedFrom::Mcp)
            )
        })
        .collect::<Vec<_>>();
    if filtered.len() > FILTERED_SKILL_LISTING_MAX {
        filtered
            .into_iter()
            .filter(|command| command.loaded_from == Some(SkillLoadedFrom::Bundled))
            .collect()
    } else {
        filtered
    }
}

/// Maps to: CC `utils/attachments.ts:2661-2756`
/// `getSkillListingAttachments`.
fn get_skill_listing_attachments(
    tool_use_context: &mut ToolUseContext,
) -> Vec<AttachmentContinuation> {
    if crate::utils::process_env::var("NODE_ENV").as_deref() == Some("test") {
        return Vec::new();
    }
    if !tool_use_context
        .tools
        .iter()
        .any(|tool| tool_matches_name(tool, crate::tools::skill_tool::constants::SKILL_TOOL_NAME))
    {
        return Vec::new();
    }
    // CC `:2675`: `const cwd = getProjectRoot()` — the listing announces the
    // skills of the project the session started in, whatever the agent's or
    // the session's cwd is now.
    let cwd = crate::bootstrap::state::get_project_root();
    let mut commands = crate::commands::get_skill_tool_commands(&cwd);
    // CC `:2677-2679` reads `toolUseContext.getAppState().mcp.commands` here,
    // so a `prompts/list_changed` update reaches the next attachment.
    let app_state = tool_use_context.get_app_state();
    for command in crate::commands::get_mcp_skill_commands(&app_state.mcp.commands) {
        if !commands
            .iter()
            .any(|existing| existing.name == command.name)
        {
            commands.push(command);
        }
    }
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::ExperimentalSkillSearch,
    ) {
        commands = filter_to_bundled_and_mcp(commands);
    }

    let agent_key = tool_use_context.agent_id.clone().unwrap_or_default();
    let mut sent_by_agent = SENT_SKILL_NAMES
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let sent = sent_by_agent.entry(agent_key).or_default();
    // `:2706-2715`: a resumed transcript already has a listing; only skills
    // loaded after the resume get announced.
    if SUPPRESS_NEXT.swap(false, std::sync::atomic::Ordering::SeqCst) {
        sent.extend(commands.iter().map(|command| command.name.to_string()));
        return Vec::new();
    }
    let new_commands = commands
        .into_iter()
        .filter(|command| !sent.contains(command.name.as_ref()))
        .collect::<Vec<_>>();
    if new_commands.is_empty() {
        return Vec::new();
    }
    let is_initial = sent.is_empty();
    sent.extend(new_commands.iter().map(|command| command.name.to_string()));
    drop(sent_by_agent);
    let model = tool_use_context
        .main_loop_model
        .clone()
        .unwrap_or_else(crate::utils::model::model::get_main_loop_model);
    let context_window = crate::utils::context::get_context_window_for_model(&model, &[]);
    let content = crate::tools::skill_tool::prompt::format_commands_within_budget(
        &new_commands,
        context_window,
    );
    let skill_count = new_commands.len();
    vec![attachment_continuation(AttachmentMessage::new(
        Attachment::SkillListing {
            content,
            skill_count,
            is_initial,
        },
    ))]
}

/// Maps to: CC `utils/attachments.ts:2612-2615` `resetSentSkillNames`.
/// Called by `/clear` and skill-cache invalidation owners so a later turn can
/// announce the refreshed registry; it also drops a pending suppression.
pub(crate) fn reset_sent_skill_names() {
    SENT_SKILL_NAMES
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
    SUPPRESS_NEXT.store(false, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
pub(crate) fn is_skill_listing_suppressed_for_test() -> bool {
    SUPPRESS_NEXT.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(test)]
fn reset_sent_skill_names_for_test() {
    reset_sent_skill_names();
}

/// Maps to: CC `utils/attachments.ts:2883-2935`
/// `getLSPDiagnosticAttachments`.
fn get_lsp_diagnostic_attachments(
    tool_use_context: &ToolUseContext,
    query_source: &QuerySource,
) -> Vec<AttachmentContinuation> {
    // CC gates these under `mainThreadAttachments`, whose predicate is
    // `attachments.ts:770` `const isMainThread = !toolUseContext.agentId`. This
    // port stands in with the query source (CC's `startsWith('agent:')` shape)
    // and excludes it without draining the pending registry. The two are not
    // interchangeable: forked queries carry an id from
    // `create_subagent_context` (or set their own, as the hook agent does)
    // under a source that is not an agent source — hook agent, speculation,
    // side question, prompt suggestion, compact — so swapping the operand
    // here would change which turns lose LSP diagnostics; it is a separate
    // ruling.
    if query_source.is_agent() {
        return Vec::new();
    }

    // LSP diagnostics are only useful if the agent has Bash available to act on
    // them. This mirrors the official preflight before `checkForLSPDiagnostics()`.
    if !tool_use_context
        .tools
        .iter()
        .any(|tool| tool_matches_name(tool, BASH_TOOL_NAME))
    {
        return Vec::new();
    }

    let diagnostic_sets = check_for_lsp_diagnostics();
    if diagnostic_sets.is_empty() {
        return Vec::new();
    }

    let attachments = diagnostic_sets
        .into_iter()
        .map(|set| {
            let files = set.files;
            let id = format!("lsp-diagnostics-{}", uuid::Uuid::new_v4());
            let timestamp = chrono::Utc::now();
            let attachment = AttachmentMessage {
                uuid: id.clone(),
                timestamp,
                attachment: Attachment::Diagnostics {
                    files,
                    is_new: true,
                },
                // Built in-process, so there is no wire form to preserve.
                wire_payload: None,
            };

            AttachmentContinuation {
                renderable_message: RenderableMessage {
                    uuid: id,
                    kind: RenderableMessageKind::Attachment(attachment.attachment.clone()),
                },
                model_message: Message::Attachment(attachment),
            }
        })
        .collect::<Vec<_>>();

    // Official calls this after converting delivered sets, matching the async
    // hook registry cleanup pattern. The Rust registry has already removed sent
    // entries during `check_for_lsp_diagnostics`; this keeps the same boundary.
    clear_all_lsp_diagnostics();

    attachments
}

/// Maps to: CC `utils/attachments.ts:2327-2332` `memoryHeader`.
/// Kept here so resumed attachment normalization uses the producer's header.
pub(crate) fn memory_header(path: &str, mtime_ms: f64) -> String {
    let staleness = crate::memdir::memory_age::memory_freshness_text(mtime_ms);
    if !staleness.is_empty() {
        format!("{staleness}\n\nMemory: {path}:")
    } else {
        format!(
            "Memory (saved {}): {path}:",
            crate::memdir::memory_age::memory_age(mtime_ms)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::lsp::diagnostic_registry::{
        get_pending_lsp_diagnostic_count, register_pending_lsp_diagnostic,
        reset_all_lsp_diagnostic_state,
    };
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{
        AudienceOverrideGuard, EnvVarGuard, FeatureOverrideGuard, PinnedProjectDir, TEST_ENV_LOCK,
        TempProjectDir, audience_tests,
    };

    /// The main thread after a `cd dir`: user input (and its `@`-mentions) is
    /// processed there (CC `processUserInput`), where `getCwd()` is the cwd
    /// state. The original cwd is kept; all three are restored on drop. The
    /// caller holds `TEST_ENV_LOCK`.
    fn main_thread_cd(dir: &std::path::Path) -> PinnedProjectDir {
        let pinned = PinnedProjectDir::at(crate::bootstrap::state::get_original_cwd());
        crate::bootstrap::state::set_cwd_state(dir);
        pinned
    }

    /// CC keeps attachments as plain JS objects: whatever fields a transcript
    /// entry carries survive `JSON.parse` → render → `JSON.stringify`. The
    /// typed enum only declares the fields Cometix reads, so re-serializing it
    /// alone would drop the rest — a payload written by a newer CC, or by a
    /// producer that spread extra keys, would lose them the first time a
    /// session round-trips through Cometix. The transcript payload is
    /// therefore taken from the preserved wire form.
    #[test]
    fn transcript_attachments_round_trip_undeclared_fields_like_official() {
        use crate::types::message::{Attachment, AttachmentMessage};

        let wire = serde_json::json!({
            "type": "skill_listing",
            "content": "- kitty-tui-test: smoke",
            "skillCount": 1,
            "isInitial": false,
            "fieldFromNewerCc": "must survive the round-trip"
        });
        let message = AttachmentMessage::from_wire_payload(
            "attachment-uuid".to_string(),
            chrono::Utc::now(),
            wire.clone(),
        );

        // The typed arm still resolves, so rendering keeps reading real fields.
        assert!(matches!(
            message.attachment,
            Attachment::SkillListing {
                skill_count: 1,
                is_initial: false,
                ..
            }
        ));
        // …and persistence stays byte-for-byte faithful to what CC wrote.
        assert_eq!(message.payload_for_transcript(), wire);
        // The typed projection on its own is where the field is lost — this is
        // what recording used to write.
        let typed_only = serde_json::to_value(&message.attachment).expect("serialize");
        assert!(typed_only.get("fieldFromNewerCc").is_none());

        // Attachments built in-process have no wire form and fall back to the
        // typed projection.
        let live = AttachmentMessage::new(serde_json::json!({
            "type": "compaction_reminder"
        }));
        assert_eq!(live.wire_payload, None);
        assert_eq!(
            live.payload_for_transcript(),
            serde_json::to_value(&live.attachment).expect("serialize")
        );
    }
    use crate::services::lsp::types::{
        Diagnostic, DiagnosticFile, DiagnosticPosition, DiagnosticRange,
    };

    /// Batch-D long-tail #2: the nested payloads typed in this batch must
    /// parse into the typed members (not degrade to `Unknown`) for CC-shaped
    /// wire values, and must re-serialize to the identical wire form.
    #[test]
    fn typed_nested_payloads_parse_and_round_trip_cc_wire_shapes() {
        // `file` → content: FileReadToolOutput (FileReadTool.ts:258-268).
        let file = serde_json::json!({
            "type": "file",
            "filename": "/repo/src/lib.rs",
            "displayPath": "src/lib.rs",
            "content": {
                "type": "text",
                "file": {
                    "filePath": "/repo/src/lib.rs",
                    "content": "fn main() {}\n",
                    "numLines": 1,
                    "startLine": 1,
                    "totalLines": 1
                }
            }
        });
        let parsed = Attachment::from_wire(file.clone());
        assert!(matches!(
            &parsed,
            Attachment::File {
                content: crate::tools::file_read_tool::Output::Text { num_lines, .. },
                ..
            } if num_lines.as_u64() == Some(1)
        ));
        assert_eq!(parsed.to_wire(), file);

        // `edited_image_file` image content, dimensions omitted when absent
        // (FileReadTool.ts:270-301).
        let image = serde_json::json!({
            "type": "edited_image_file",
            "filename": "/repo/logo.png",
            "content": {
                "type": "image",
                "file": {"base64": "aW1n", "type": "image/png", "originalSize": 4}
            }
        });
        let parsed = Attachment::from_wire(image.clone());
        assert!(matches!(
            &parsed,
            Attachment::EditedImageFile {
                content: crate::tools::file_read_tool::Output::Image { media_type, .. },
                ..
            } if media_type == "image/png"
        ));
        assert_eq!(parsed.to_wire(), image);

        // `hook_blocking_error` carries the whole HookBlockingError object
        // (utils/hooks.ts:330-333, toolHooks.ts:105-115).
        let blocking = serde_json::json!({
            "type": "hook_blocking_error",
            "hookName": "PostToolUse:Bash",
            "toolUseID": "toolu_1",
            "hookEvent": "PostToolUse",
            "blockingError": {"blockingError": "stop", "command": "lint.sh"}
        });
        let parsed = Attachment::from_wire(blocking.clone());
        assert!(matches!(
            &parsed,
            Attachment::HookBlockingError { blocking_error, .. }
                if blocking_error.blocking_error == "stop" && blocking_error.command == "lint.sh"
        ));
        assert_eq!(parsed.to_wire(), blocking);

        // `nested_memory` → MemoryFileInfo (utils/claudemd.ts:229-243).
        let memory = serde_json::json!({
            "type": "nested_memory",
            "path": "/repo/docs/CLAUDE.md",
            "displayPath": "docs/CLAUDE.md",
            "content": {
                "path": "/repo/docs/CLAUDE.md",
                "type": "Project",
                "content": "notes",
                "contentDiffersFromDisk": true,
                "rawContent": "<!-- raw -->notes"
            }
        });
        let parsed = Attachment::from_wire(memory.clone());
        assert!(matches!(
            &parsed,
            Attachment::NestedMemory { content, .. }
                if content.memory_type == "Project"
                    && content.raw_content.as_deref() == Some("<!-- raw -->notes")
        ));
        assert_eq!(parsed.to_wire(), memory);

        // `todo_reminder` → TodoList (utils/todo/types.ts:8-18) and
        // `task_reminder` → Task[] (utils/tasks.ts:76-89).
        let todos = serde_json::json!({
            "type": "todo_reminder",
            "itemCount": 1,
            "content": [{"content": "port", "status": "in_progress", "activeForm": "Porting"}]
        });
        let parsed = Attachment::from_wire(todos.clone());
        assert!(matches!(
            &parsed,
            Attachment::TodoReminder { content, .. }
                if content.len() == 1 && content[0].active_form == "Porting"
        ));
        assert_eq!(parsed.to_wire(), todos);
        let tasks = serde_json::json!({
            "type": "task_reminder",
            "itemCount": 1,
            "content": [{
                "id": "1",
                "subject": "port",
                "description": "port batch D",
                "status": "pending",
                "blocks": [],
                "blockedBy": []
            }]
        });
        let parsed = Attachment::from_wire(tasks.clone());
        assert!(matches!(
            &parsed,
            Attachment::TaskReminder { content, .. }
                if content.len() == 1 && content[0].subject == "port"
        ));
        assert_eq!(parsed.to_wire(), tasks);

        // Totality pin: a `file` whose content misses a required schema field
        // must NOT drop — it rides `Attachment::Unknown` losslessly (the D2
        // contract; CC's loose declaration, types/message.ts:112).
        let malformed = serde_json::json!({
            "type": "file",
            "filename": "/repo/src/lib.rs",
            "content": {"type": "text", "file": {"content": "fn main() {}\n"}}
        });
        let parsed = Attachment::from_wire(malformed.clone());
        assert!(matches!(&parsed, Attachment::Unknown(value) if *value == malformed));
        assert_eq!(parsed.wire_type(), "file");
        assert_eq!(parsed.to_wire(), malformed);
    }

    #[test]
    fn at_mention_extract_and_line_parser_match_official_quoted_and_fragment_rules() {
        assert_eq!(
            extract_at_mentioned_files(
                "read @src/main.rs#L10-20 and @\"docs/file with spaces.md\" then @src/main.rs#L10-20 @\"reviewer (agent)\""
            ),
            vec![
                "docs/file with spaces.md".to_string(),
                "src/main.rs#L10-20".to_string(),
            ]
        );
        assert_eq!(
            parse_at_mentioned_file_lines("src/main.rs#L10-20"),
            AtMentionedFileLines {
                filename: "src/main.rs".to_string(),
                line_start: Some(10),
                line_end: Some(20),
            }
        );
        assert_eq!(
            parse_at_mentioned_file_lines("README.md#overview"),
            AtMentionedFileLines {
                filename: "README.md".to_string(),
                line_start: None,
                line_end: None,
            }
        );
        assert_eq!(
            parse_at_mentioned_file_lines("README.md#L0"),
            AtMentionedFileLines {
                filename: "README.md".to_string(),
                line_start: Some(0),
                line_end: Some(0),
            }
        );
        assert_eq!(
            extract_mcp_resource_mentions(
                "use @docs:file:///guide and @docs:file:///guide then @other:resource/path"
            ),
            vec![
                "docs:file:///guide".to_string(),
                "other:resource/path".to_string(),
            ]
        );
        assert_eq!(
            extract_agent_mentions(
                "ask @agent-code-reviewer and @\"plugin:planner (agent)\" then @agent-code-reviewer"
            ),
            vec![
                "plugin:planner".to_string(),
                "agent-code-reviewer".to_string(),
            ]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn user_input_attachment_phase_keeps_file_then_agent_producer_order() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-user-attachment-order-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let _cwd = main_thread_cd(&root);
        std::fs::write(root.join("note.txt"), "note\n").unwrap();
        let agent = crate::tools::agent_tool::load_agents_dir::AgentDefinition::new(
            "reviewer",
            "Review changes",
            crate::tools::agent_tool::load_agents_dir::AgentDefinitionSource::BuiltIn,
        );
        let definitions = crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult {
            active_agents: vec![agent.clone()],
            all_agents: vec![agent],
            failed_files: Vec::new(),
            allowed_agent_types: None,
        };
        let mut context =
            ToolUseContext::default().with_agent_definitions(std::sync::Arc::new(definitions));
        let attachments =
            process_user_input_attachments("inspect @note.txt with @agent-reviewer", &mut context)
                .await;
        assert_eq!(attachments.len(), 2);
        assert!(matches!(
            &attachments[0].model_message,
            Message::Attachment(attachment) if attachment.attachment_type() == "file"
        ));
        assert!(matches!(
            &attachments[1].model_message,
            Message::Attachment(attachment)
                if attachment.attachment_type() == "agent_mention"
                    && attachment.attachment.to_wire()["agentType"] == "reviewer"
        ));
        let _ = std::fs::remove_dir_all(root);
    }

    /// The one-second deadline runs on a paused clock. While a blocking read
    /// runs (the pipe's read never ends by itself) tokio does not move a
    /// paused clock on its own, so the deadline passes only when the test
    /// advances it, once the plain file's worker is in.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn slow_at_mention_sibling_keeps_completed_file_attachment_and_state() {
        use std::os::unix::ffi::OsStrExt as _;

        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-at-mention-timeout-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "completed\n").unwrap();
        let fifo = root.join("z.pipe");
        let fifo_c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
        // The pipe is held open, read and write, so the mention's open waits
        // for no peer and its read then has no data; it is closed only once
        // the deadline has passed (on Linux a close before it would end the
        // read with end of file, and the mention would complete). A deadline
        // that never passes leaves the test to the harness timeout.
        let fifo_for_writer = fifo.clone();
        let writer = std::thread::spawn(move || {
            let held = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&fifo_for_writer)
                .unwrap();
            eprintln!("at-mention: waiting for the file phase's deadline to pass");
            AT_MENTION_DEADLINE_PASSED.wait();
            drop(held);
        });

        let _cwd = main_thread_cd(&root);
        let mut context = ToolUseContext::default();
        let pass_deadline = async {
            eprintln!("at-mention: waiting for the plain file's worker to complete");
            AT_MENTION_WORKER_DONE.notified().await;
            tokio::time::advance(std::time::Duration::from_secs(1)).await;
        };
        let (attachments, ()) = tokio::join!(
            process_user_input_attachments("inspect @a.txt and @z.pipe", &mut context),
            pass_deadline
        );

        assert_eq!(attachments.len(), 1);
        assert!(matches!(
            &attachments[0].model_message,
            Message::Attachment(attachment)
                if attachment.attachment_type() == "file"
                    && attachment.attachment.to_wire()["filename"]
                        .as_str()
                        .is_some_and(|path| path.ends_with("a.txt"))
        ));
        assert!(
            context
                .read_file_state
                .snapshot()
                .into_iter()
                .any(|entry| entry.path.ends_with("a.txt"))
        );
        writer.join().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn at_mention_file_and_directory_flow_through_read_attachment_owner() {
        let root = std::env::temp_dir().join(format!(
            "cometix-at-mention-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let source = root.join("src");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("main.rs"), "one\ntwo\nthree\nfour\n").unwrap();
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _cwd = main_thread_cd(&root);
        let mut context = ToolUseContext::default();
        let attachments =
            process_at_mentioned_files("inspect @src/main.rs#L2-3 and @src", &mut context).await;
        assert_eq!(attachments.len(), 2);
        let file = match &attachments[0].model_message {
            Message::Attachment(attachment) => attachment,
            other => panic!("unexpected file attachment: {other:?}"),
        };
        assert_eq!(file.attachment_type(), "file");
        assert_eq!(
            file.attachment.to_wire()["content"]["file"]["content"],
            "two\nthree"
        );
        let directory = match &attachments[1].model_message {
            Message::Attachment(attachment) => attachment,
            other => panic!("unexpected directory attachment: {other:?}"),
        };
        assert_eq!(directory.attachment_type(), "directory");
        assert_eq!(directory.attachment.to_wire()["content"], "main.rs");
        assert!(context.read_file_state.snapshot().into_iter().any(|entry| {
            entry.path.ends_with("src/main.rs")
                && entry.offset == Some(serde_json::json!(2))
                && entry.limit == Some(serde_json::json!(2))
        }));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn transformed_nested_memory_is_cached_as_partial_raw_disk_view() {
        let root = std::env::temp_dir().join(format!(
            "cometix-nested-memory-partial-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rules = root.join(".claude/rules");
        let target = root.join("src/main.rs");
        std::fs::create_dir_all(&rules).unwrap();
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, "fn main() {}\n").unwrap();
        let rule = rules.join("rust.md");
        let raw = "---\npaths: src/**/*.rs\n---\nrust instruction";
        std::fs::write(&rule, raw).unwrap();
        let mut processed = std::collections::HashSet::new();
        let files = crate::utils::claudemd::get_memory_files_for_nested_directory(
            &root,
            &target,
            &root,
            &mut processed,
        );
        assert_eq!(files.len(), 1);
        let mut context = ToolUseContext::default();

        // Attached inside an agent whose cwd override is `root`.
        let attachments = crate::utils::cwd::CWD_OVERRIDE.sync_scope(root.clone(), || {
            memory_files_to_attachments(files, &mut context, Some(&target))
        });
        assert_eq!(attachments.len(), 1);
        let canonical_rule = std::fs::canonicalize(&rule).unwrap();
        let state = context
            .read_file_state
            .snapshot()
            .into_iter()
            .find(|entry| {
                std::fs::canonicalize(&entry.path)
                    .is_ok_and(|candidate| candidate == canonical_rule)
            })
            .expect("nested memory state");
        assert!(state.is_partial_view);
        assert_eq!(state.content.as_deref(), Some(raw));
        let Message::Attachment(attachment) = &attachments[0].model_message else {
            panic!("expected nested memory attachment")
        };
        assert_eq!(
            attachment.attachment.to_wire()["content"]["content"],
            "rust instruction"
        );
        assert_eq!(
            attachment.attachment.to_wire()["content"]["contentDiffersFromDisk"],
            true
        );
        assert_eq!(
            attachment.attachment.to_wire()["content"]["rawContent"],
            raw
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn at_mention_token_fallback_keeps_truncated_read_state_range() {
        let root = std::env::temp_dir().join(format!(
            "cometix-at-mention-token-fallback-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("dense.json");
        let content = (0..3_000)
            .map(|index| format!("{{\"dense\":{index:010}}}"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, content).unwrap();
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        // Over the estimate, CC asks the API for the exact count
        // (`countTokensWithAPI`); its failure falls back to the estimate.
        let api = crate::utils::test_env::LocalApi::failing();
        let _cwd = main_thread_cd(&root);
        let mut context = ToolUseContext::default();

        let attachments = process_at_mentioned_files("inspect @dense.json", &mut context).await;
        assert_eq!(attachments.len(), 1);
        let Message::Attachment(attachment) = &attachments[0].model_message else {
            panic!("expected file attachment")
        };
        assert_eq!(attachment.attachment.to_wire()["truncated"], true);
        assert!(
            api.requests()
                .iter()
                .any(|request| request.contains("/v1/messages/count_tokens")),
            "the fallback asked the API for the exact count first: {:?}",
            api.requests()
        );
        let state = context
            .read_file_state
            .snapshot()
            .into_iter()
            .find(|entry| entry.path == path.display().to_string())
            .expect("truncated Read state");
        assert_eq!(state.offset, Some(serde_json::json!(1)));
        assert_eq!(state.limit, Some(serde_json::json!(2_000)));
        assert_eq!(
            state
                .content
                .as_deref()
                .unwrap_or_default()
                .split('\n')
                .count(),
            2_000
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn at_mention_read_discovers_nested_dynamic_skill_directory() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        crate::skills::load_skills_dir::clear_dynamic_skills();
        struct DynamicSkillsRestore;
        impl Drop for DynamicSkillsRestore {
            fn drop(&mut self) {
                crate::skills::load_skills_dir::clear_dynamic_skills();
            }
        }
        let _restore = DynamicSkillsRestore;
        let root = std::env::temp_dir().join(format!(
            "cometix-at-mention-dynamic-skill-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let skill_dir = root.join("nested/.claude/skills");
        let source_dir = root.join("nested/src");
        std::fs::create_dir_all(skill_dir.join("alpha")).unwrap();
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::write(skill_dir.join("alpha/SKILL.md"), "# Alpha").unwrap();
        std::fs::write(source_dir.join("value.txt"), "value\n").unwrap();
        let _cwd = main_thread_cd(&root);
        let mut context = ToolUseContext::default();

        let attachments =
            process_at_mentioned_files("inspect @nested/src/value.txt", &mut context).await;
        assert_eq!(attachments.len(), 1);
        assert!(
            context
                .dynamic_skill_dir_triggers
                .as_ref()
                .is_some_and(|triggers| triggers.contains(&skill_dir.display().to_string()))
        );
        let dynamic = get_dynamic_skill_attachments(&mut context).await;
        assert_eq!(dynamic.len(), 1);
        assert!(matches!(
            &dynamic[0].renderable_message.kind,
            RenderableMessageKind::Attachment(Attachment::DynamicSkill {
                skill_names,
                ..
            }) if skill_names == &["alpha"]
        ));
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn nested_live_iteration_accepts_insertion_during_source_await() {
        // At-mention reads resolve against the project dir.
        let project = TempProjectDir::with_files(&[
            ("Cargo.toml", ""),
            ("nested/src/main.rs", "fn main() {}\n"),
            (
                "nested/.claude/rules/joined.md",
                "---\npaths: src/**/*.rs\n---\njoined instruction",
            ),
        ]);
        let cwd = project.path().to_path_buf();
        let joined_target = cwd.join("nested/src/main.rs");
        // The main thread's cwd is the pinned project directory.
        let mut context = ToolUseContext::default();
        let triggers = context
            .nested_memory_attachment_triggers
            .as_ref()
            .unwrap()
            .clone();
        triggers.add(cwd.join("Cargo.toml").display().to_string());

        let mut traversal = Box::pin(get_nested_memory_attachments(&mut context));
        assert!(matches!(
            futures::poll!(&mut traversal),
            std::task::Poll::Pending
        ));
        triggers.add(joined_target.display().to_string());
        let attachments = traversal.await;

        assert!(attachments.iter().any(|attachment| {
            matches!(
                &attachment.model_message,
                Message::Attachment(message)
                    if message.attachment_type() == "nested_memory"
                        && message.attachment.to_wire()["content"]["content"] == "joined instruction"
            )
        }));
        assert!(triggers.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn dynamic_snapshot_clears_insertion_that_arrives_during_source_await() {
        let root = std::env::temp_dir().join(format!(
            "cometix-dynamic-race-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let first = root.join("first");
        let late = root.join("late");
        std::fs::create_dir_all(first.join("alpha")).unwrap();
        std::fs::create_dir_all(late.join("beta")).unwrap();
        std::fs::write(first.join("alpha/SKILL.md"), "# Alpha").unwrap();
        std::fs::write(late.join("beta/SKILL.md"), "# Beta").unwrap();
        let mut context = ToolUseContext::default();
        let triggers = context.dynamic_skill_dir_triggers.as_ref().unwrap().clone();
        triggers.add(first.display().to_string());

        // Inside an agent whose cwd override is `root`.
        let mut traversal = Box::pin(crate::utils::cwd::run_with_cwd_override(
            root.clone(),
            get_dynamic_skill_attachments(&mut context),
        ));
        assert!(matches!(
            futures::poll!(&mut traversal),
            std::task::Poll::Pending
        ));
        triggers.add(late.display().to_string());
        let attachments = traversal.await;

        assert_eq!(attachments.len(), 1);
        let Message::Attachment(message) = &attachments[0].model_message else {
            panic!("expected dynamic skill attachment")
        };
        assert_eq!(
            message.attachment.to_wire()["skillNames"],
            serde_json::json!(["alpha"])
        );
        assert!(triggers.is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn changed_image_uses_second_helper_without_replaying_read_effects() {
        const TINY_PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let root = std::env::temp_dir().join(format!(
            "cometix-changed-image-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("watched.png");
        std::fs::write(&path, TINY_PNG).unwrap();
        let mut context = ToolUseContext {
            read_file_state: crate::tool::SharedFileStateCache::from_entries(vec![
                crate::utils::query_helpers::ReadFileStateEntry {
                    path: path.display().to_string(),
                    content: Some(String::new()),
                    timestamp_ms: Some(0),
                    offset: None,
                    limit: None,
                    is_partial_view: false,
                    source: crate::utils::query_helpers::ReadFileStateSource::Write,
                },
            ]),
            ..ToolUseContext::default()
        };

        // Inside an agent whose cwd override is `root`.
        let attachments =
            crate::utils::cwd::run_with_cwd_override(root.clone(), get_changed_files(&mut context))
                .await;
        assert_eq!(attachments.len(), 1);
        let Message::Attachment(attachment) = &attachments[0].model_message else {
            panic!("expected edited image attachment")
        };
        assert_eq!(attachment.attachment_type(), "edited_image_file");
        assert_eq!(
            attachment.attachment.to_wire()["content"]["file"]["type"],
            "image/png"
        );
        assert_eq!(
            context
                .nested_memory_attachment_triggers
                .as_ref()
                .unwrap()
                .snapshot(),
            vec![path.display().to_string()]
        );
        assert_eq!(context.read_file_state.len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn changed_full_file_state_emits_edited_text_reminder_and_refreshes_cache() {
        let root = std::env::temp_dir().join(format!(
            "cometix-changed-file-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("watched.txt");
        std::fs::write(&path, "new content\n").unwrap();
        let mut context = ToolUseContext {
            read_file_state: crate::tool::SharedFileStateCache::from_entries(vec![
                crate::utils::query_helpers::ReadFileStateEntry {
                    path: path.display().to_string(),
                    content: Some("old content\n".to_string()),
                    timestamp_ms: Some(0),
                    offset: None,
                    limit: None,
                    is_partial_view: false,
                    source: crate::utils::query_helpers::ReadFileStateSource::Write,
                },
            ]),
            ..ToolUseContext::default()
        };

        // Inside an agent whose cwd override is `root`.
        let attachments =
            crate::utils::cwd::run_with_cwd_override(root.clone(), get_changed_files(&mut context))
                .await;
        assert_eq!(attachments.len(), 1);
        let Message::Attachment(attachment) = &attachments[0].model_message else {
            panic!("expected edited text attachment")
        };
        assert_eq!(attachment.attachment_type(), "edited_text_file");
        let normalized = crate::utils::messages::normalize_attachment_for_api(attachment, None);
        assert!(matches!(
            &normalized[0].content[0],
            crate::types::message::UserContent::MetaText(text)
                if text.contains("was modified") && text.contains("new content")
        ));
        let refreshed = context
            .read_file_state
            .snapshot()
            .into_iter()
            .find(|entry| entry.path == path.display().to_string())
            .expect("refreshed state");
        assert_eq!(refreshed.content.as_deref(), Some("new content\n"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn skill_listing_is_agent_scoped_and_announces_dynamic_deltas() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // MCP skills exist only in a build with MCP_SKILLS on; the production
        // build has it off (SrcRef `scripts/build.ts:61`).
        let _feature =
            FeatureOverrideGuard::set(crate::utils::feature_flags::FeatureFlag::McpSkills, true);
        let _node_env = EnvVarGuard::unset("NODE_ENV");
        struct SentSkillNamesRestore(
            std::collections::HashMap<String, std::collections::HashSet<String>>,
        );
        impl Drop for SentSkillNamesRestore {
            fn drop(&mut self) {
                *SENT_SKILL_NAMES
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = self.0.clone();
            }
        }
        let _restore = SentSkillNamesRestore(
            SENT_SKILL_NAMES
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone(),
        );
        reset_sent_skill_names_for_test();
        // An MCP skill: a prompt command marked `loadedFrom: 'mcp'`, named
        // `name`.
        let make_command = |name: &str| {
            let mut command = crate::services::mcp::client::mcp_command_for_test(
                "mcp",
                name,
                Some(&format!("Use {name}")),
                &[],
            );
            command.name = name.to_string().into();
            command.user_facing_name = Some(name.to_string().into());
            command.loaded_from = Some(crate::skills::load_skills_dir::SkillLoadedFrom::Mcp);
            command
        };
        let mut context = ToolUseContext::default();
        context.tools = vec![crate::tools::skill_tool::skill_tool_schema()];
        context.mcp_state_mut().commands = vec![make_command("mcp:first")];

        let initial = get_skill_listing_attachments(&mut context);
        assert_eq!(initial.len(), 1);
        let Message::Attachment(initial) = &initial[0].model_message else {
            panic!("expected skill listing")
        };
        assert!(
            initial.attachment.to_wire()["content"]
                .as_str()
                .is_some_and(|content| content.contains("mcp:first"))
        );
        assert!(get_skill_listing_attachments(&mut context).is_empty());

        context
            .mcp_state_mut()
            .commands
            .push(make_command("mcp:second"));
        let delta = get_skill_listing_attachments(&mut context);
        assert_eq!(delta.len(), 1);
        let Message::Attachment(delta) = &delta[0].model_message else {
            panic!("expected skill delta")
        };
        assert_eq!(delta.attachment.to_wire()["skillCount"], 1);
        assert_eq!(delta.attachment.to_wire()["isInitial"], false);
        assert!(
            delta.attachment.to_wire()["content"]
                .as_str()
                .is_some_and(|content| content.contains("mcp:second"))
        );
    }

    /// Maps to: CC `attachments.ts:2675-2676` —
    /// `getSkillToolCommands(getProjectRoot())`. With the original cwd and the
    /// cwd each in another checkout, the listing announces the project's
    /// skills and neither checkout's.
    #[test]
    fn skill_listing_reads_the_project_root_skills() {
        struct RemoveOnDrop(std::path::PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _node_env = EnvVarGuard::unset("NODE_ENV");
        reset_sent_skill_names_for_test();
        let root = RemoveOnDrop(std::env::temp_dir().canonicalize().unwrap().join(format!(
            "cometix-skill-listing-root-{}",
            uuid::Uuid::new_v4().simple()
        )));
        let project = root.0.join("project");
        let worktree = root.0.join("worktree");
        let cwd = root.0.join("cwd");
        for (checkout, name) in [
            (&project, "project-probe"),
            (&worktree, "worktree-probe"),
            (&cwd, "cwd-probe"),
        ] {
            let skill = checkout.join(".claude/skills").join(name);
            std::fs::create_dir_all(&skill).unwrap();
            std::fs::create_dir_all(checkout.join(".git")).unwrap();
            std::fs::write(
                skill.join("SKILL.md"),
                format!("---\ndescription: {name} description\n---\n{name} body"),
            )
            .unwrap();
        }
        let _project = PinnedProjectDir::at(&project);
        crate::bootstrap::state::set_original_cwd(&worktree);
        crate::bootstrap::state::set_cwd_state(&cwd);
        let mut context = ToolUseContext::default();
        context.tools = vec![crate::tools::skill_tool::skill_tool_schema()];

        let attachments = get_skill_listing_attachments(&mut context);
        let [attachment] = attachments.as_slice() else {
            panic!("expected one skill listing, got {}", attachments.len());
        };
        let Message::Attachment(message) = &attachment.model_message else {
            panic!("expected skill listing");
        };
        let wire = message.attachment.to_wire();
        let content = wire["content"].as_str().expect("skill listing content");
        assert!(content.contains("project-probe"), "{content}");
        assert!(!content.contains("worktree-probe"), "{content}");
        assert!(!content.contains("cwd-probe"), "{content}");
    }

    #[test]
    fn skill_listing_prefers_live_app_state_mcp_commands_over_snapshot() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        // A build with MCP_SKILLS on (production: off, SrcRef
        // `scripts/build.ts:61`).
        let _feature =
            FeatureOverrideGuard::set(crate::utils::feature_flags::FeatureFlag::McpSkills, true);
        struct SentSkillNamesRestore(
            std::collections::HashMap<String, std::collections::HashSet<String>>,
        );
        impl Drop for SentSkillNamesRestore {
            fn drop(&mut self) {
                *SENT_SKILL_NAMES
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = self.0.clone();
            }
        }
        let _restore = SentSkillNamesRestore(
            SENT_SKILL_NAMES
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone(),
        );
        reset_sent_skill_names_for_test();

        // An MCP skill: a prompt command marked `loadedFrom: 'mcp'`, named
        // `name`.
        let make_command = |name: &str| {
            let mut command = crate::services::mcp::client::mcp_command_for_test(
                "mcp",
                name,
                Some(&format!("Use {name}")),
                &[],
            );
            command.name = name.to_string().into();
            command.user_facing_name = Some(name.to_string().into());
            command.loaded_from = Some(crate::skills::load_skills_dir::SkillLoadedFrom::Mcp);
            command
        };
        let mut initial_state = crate::state::app_state_store::AppState::default();
        initial_state.mcp = std::sync::Arc::new(crate::state::app_state_store::McpState {
            commands: vec![make_command("mcp:stale")],
            ..Default::default()
        });
        let store = crate::state::store::AppStore::new(initial_state, None);
        // The context is built before the `prompts/list_changed` update lands
        // in the store. The source reads getAppState() at this point.
        let mut context = ToolUseContext::default().with_app_store(store.clone());
        store.replace_with(|state| {
            let mut mcp = (*state.mcp).clone();
            mcp.commands = vec![make_command("mcp:live")];
            state.mcp = std::sync::Arc::new(mcp);
        });
        context.tools = vec![crate::tools::skill_tool::skill_tool_schema()];

        let attachments = get_skill_listing_attachments(&mut context);
        assert_eq!(attachments.len(), 1);
        let Message::Attachment(message) = &attachments[0].model_message else {
            panic!("expected skill listing");
        };
        let wire = message.attachment.to_wire();
        let content = wire["content"].as_str().expect("skill listing content");
        assert!(content.contains("mcp:live"));
        assert!(!content.contains("mcp:stale"));
    }

    fn diag(message: &str) -> Diagnostic {
        Diagnostic {
            message: message.to_string(),
            severity: "Error".to_string(),
            range: DiagnosticRange {
                start: DiagnosticPosition {
                    line: 2,
                    character: 4,
                },
                end: DiagnosticPosition {
                    line: 2,
                    character: 9,
                },
            },
            source: Some("rust-analyzer".to_string()),
            code: Some("E0425".to_string()),
        }
    }

    fn file(uri: &str, diagnostics: Vec<Diagnostic>) -> DiagnosticFile {
        DiagnosticFile {
            uri: uri.to_string(),
            diagnostics,
        }
    }

    #[tokio::test]
    async fn agent_pending_message_attachments_drain_agent_task_queue() {
        let _task_lock = crate::tasks::local_agent_task::TEST_LOCAL_AGENT_TASK_LOCK
            .lock()
            .unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        let task_id = format!("agent-{}", uuid::Uuid::new_v4());
        let agent = crate::tools::agent_tool::load_agents_dir::AgentDefinition::new(
            "general-purpose",
            "Use for general tasks",
            crate::tools::agent_tool::load_agents_dir::AgentDefinitionSource::BuiltIn,
        );
        let mut context = ToolUseContext::default().with_agent_id(Some(task_id.clone()));
        let store = context.app_store.store_for_tasks().clone();
        crate::tasks::local_agent_task::register_async_agent(
            crate::tasks::local_agent_task::RegisterAsyncAgentParams {
                agent_id: task_id.clone(),
                description: "inspect".to_string(),
                prompt: "read files".to_string(),
                selected_agent: agent,
                tool_use_id: None,
            },
            &store,
        );
        assert_eq!(
            crate::tasks::local_agent_task::queue_pending_message(
                &task_id,
                "continue with tests",
                &store
            ),
            crate::tasks::local_agent_task::QueuePendingMessageResult::Queued
        );
        let attachments = get_attachments(GetAttachmentMessagesParams {
            tool_use_context: &mut context,
            messages: &[],
            query_source: &QuerySource::Agent,
            queued_commands: Vec::new(),
            input: None,
            ide_selection: None,
        })
        .await;
        let queued = attachments
            .iter()
            .find(|attachment| {
                matches!(
                    attachment.renderable_message.kind,
                    RenderableMessageKind::Attachment(Attachment::QueuedCommand { .. })
                )
            })
            .expect("agent pending queued command");
        match &queued.model_message {
            Message::Attachment(attachment) => {
                assert_eq!(attachment.attachment_type(), "queued_command");
                assert!(matches!(
                    &attachment.attachment,
                    Attachment::QueuedCommand { prompt, .. }
                        if prompt.as_str() == Some("continue with tests")
                ));
            }
            other => panic!("unexpected agent pending model message: {other:?}"),
        }
        assert!(
            crate::tasks::local_agent_task::drain_pending_messages(&task_id, &store).is_empty()
        );
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
    }

    /// `get_attachments` is a pure consumer of the caller's snapshot — it
    /// must never reach into the global command queue itself (the drain and
    /// its thread gating live in query.rs `drain_queued_commands_snapshot`,
    /// CC query.ts:1566-1578; CC turn-0 callers pass `[]`).
    #[tokio::test]
    async fn get_attachments_never_touches_the_global_command_queue() {
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::message_queue_manager::clear_command_queue();
        crate::utils::message_queue_manager::enqueue_pending_notification(
            crate::utils::message_queue_manager::QueuedCommand {
                value: "<task-notification/>".to_string(),
                value_blocks: None,
                pre_expansion_value: None,
                pasted_contents: Default::default(),
                mode: "task-notification".to_string(),
                priority: crate::utils::message_queue_manager::QueuePriority::Later,
                agent_id: None,
                is_meta: true,
                origin: None,
                uuid: None,
                skip_slash_commands: true,
                workload: None,
                orphaned_permission: None,
            },
        );
        let attachments = get_attachments(GetAttachmentMessagesParams {
            tool_use_context: &mut ToolUseContext::default(),
            messages: &[],
            query_source: &QuerySource::Prompt,
            queued_commands: Vec::new(),
            input: None,
            ide_selection: None,
        })
        .await;
        assert!(!attachments.iter().any(|attachment| matches!(
            attachment.renderable_message.kind,
            RenderableMessageKind::Attachment(Attachment::QueuedCommand { .. })
        )));
        assert_eq!(
            crate::utils::message_queue_manager::get_command_queue_length(),
            1
        );
        crate::utils::message_queue_manager::clear_command_queue();
    }

    #[tokio::test]
    async fn lsp_diagnostic_attachments_emit_renderable_and_model_messages() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        reset_all_lsp_diagnostic_state();
        register_pending_lsp_diagnostic(
            "rust",
            vec![file("/tmp/a.rs", vec![diag("cannot find value")])],
        );

        let mut context = ToolUseContext {
            tools: vec![crate::tools::bash_tool::bash_tool_schema()],
            ..ToolUseContext::default()
        };
        let messages = Vec::new();
        let attachments = get_attachments(GetAttachmentMessagesParams {
            tool_use_context: &mut context,
            messages: &messages,
            query_source: &QuerySource::Prompt,
            queued_commands: Vec::new(),
            input: None,
            ide_selection: None,
        })
        .await;

        assert_eq!(attachments.len(), 1);
        match &attachments[0].renderable_message.kind {
            RenderableMessageKind::Attachment(Attachment::Diagnostics { files, is_new }) => {
                // The pre-baked display summary is gone (batch D2): the
                // renderer derives it from `files` at render time.
                assert!(is_new);
                assert_eq!(files[0].diagnostics[0].message, "cannot find value");
            }
            other => panic!("unexpected renderable attachment: {other:?}"),
        }

        match &attachments[0].model_message {
            Message::Attachment(attachment) => {
                assert_eq!(attachment.attachment_type(), "diagnostics");
                assert_eq!(
                    attachment.attachment.to_wire()["files"][0]["diagnostics"][0]["message"],
                    "cannot find value"
                );
                // The model value carries no pre-baked display summary
                // (batch D2: the renderer derives it from `files`).
                assert!(attachment.attachment.to_wire().get("summary").is_none());
            }
            other => panic!("unexpected model attachment: {other:?}"),
        }
        assert_eq!(get_pending_lsp_diagnostic_count(), 0);
        reset_all_lsp_diagnostic_state();
    }

    /// CC `getMcpInstructionsDeltaAttachment` reads `instructions` off the
    /// connected records it is given (`mcpInstructionsDelta.ts:79-82`).
    #[test]
    fn mcp_instruction_delta_reads_instructions_from_connected_records() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _gate = EnvVarGuard::set("CLAUDE_CODE_MCP_INSTR_DELTA", "true");
        let clients = [
            crate::services::mcp::types::McpServerConnection::connected_with_instructions_for_test(
                "docs",
                "Use resource templates before tools.",
            ),
        ];

        let attachment =
            get_mcp_instructions_delta_attachment(&clients, &[], "claude-sonnet-4-6", &[])
                .expect("instruction delta");
        assert_eq!(attachment.attachment_type(), "mcp_instructions_delta");
        assert_eq!(
            attachment.attachment.to_wire()["addedBlocks"][0].as_str(),
            Some("## docs\nUse resource templates before tools.")
        );

        // The gate is off: no attachment.
        let _gate = EnvVarGuard::set("CLAUDE_CODE_MCP_INSTR_DELTA", "false");
        assert!(
            get_mcp_instructions_delta_attachment(&clients, &[], "claude-sonnet-4-6", &[])
                .is_none()
        );
    }

    /// The lead of team `alpha`, with `worker` on the team and `inbox`
    /// queued.
    fn lead_context(
        inbox: Vec<crate::hooks::use_inbox_poller::InboxQueuedMessage>,
    ) -> ToolUseContext {
        let context = ToolUseContext::default();
        context.app_store.store_for_tasks().replace_with(|state| {
            let mut team = crate::hooks::use_inbox_poller::InboxPollerTeamContext {
                team_name: "alpha".to_string(),
                lead_agent_id: "team-lead@alpha".to_string(),
                ..Default::default()
            };
            for (id, name) in [("team-lead@alpha", "team-lead"), ("worker@alpha", "worker")] {
                team.teammates.insert(
                    id.to_string(),
                    crate::hooks::use_inbox_poller::InboxPollerTeammateInfo {
                        name: name.to_string(),
                        ..Default::default()
                    },
                );
            }
            state.team_context = Some(std::sync::Arc::new(team));
            state.inbox =
                std::sync::Arc::new(crate::hooks::use_inbox_poller::InboxState { messages: inbox });
        });
        context
    }

    fn mail(
        from: &str,
        text: &str,
        timestamp: &str,
    ) -> crate::utils::teammate_mailbox::TeammateMessageInput {
        crate::utils::teammate_mailbox::TeammateMessageInput {
            from: from.to_string(),
            text: text.to_string(),
            timestamp: timestamp.to_string(),
            color: None,
            summary: None,
        }
    }

    fn queued(
        id: &str,
        from: &str,
        text: &str,
        timestamp: &str,
    ) -> crate::hooks::use_inbox_poller::InboxQueuedMessage {
        crate::hooks::use_inbox_poller::InboxQueuedMessage {
            id: id.to_string(),
            from: from.to_string(),
            text: text.to_string(),
            timestamp: timestamp.to_string(),
            status: crate::hooks::use_inbox_poller::InboxMessageStatus::Pending,
            color: None,
            summary: None,
        }
    }

    fn mailbox_texts(attachments: &[AttachmentContinuation]) -> Vec<String> {
        attachments
            .iter()
            .filter_map(|attachment| match &attachment.model_message {
                Message::Attachment(message) => match &message.attachment {
                    Attachment::TeammateMailbox { messages } => Some(
                        messages
                            .iter()
                            .map(|message| message.text.clone())
                            .collect::<Vec<_>>(),
                    ),
                    _ => None,
                },
                _ => None,
            })
            .flatten()
            .collect()
    }

    audience_tests!(#[test] fn the_lead_gets_its_mailbox_and_queued_inbox_as_one_attachment);

    fn the_lead_gets_its_mailbox_and_queued_inbox_as_one_attachment(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        // CC attachments.ts:3532-3768: the file mailbox and the queued inbox
        // merged and deduplicated, one idle notification per agent, protocol
        // messages left unread, the rest marked read, the queued inbox marked
        // processed, and a shutdown approval acted on. An idle notification
        // without a `from` is always kept (`agent === undefined`).
        let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
            .lock()
            .unwrap();
        let _context_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        // Swarms on, so the external build stops at the `USER_TYPE` gate.
        let _teams = EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        crate::utils::teammate::clear_dynamic_team_context();
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
        let idle = |at: &str| {
            serde_json::json!({"type": "idle_notification", "from": "worker", "timestamp": at})
                .to_string()
        };
        let anonymous_idle =
            serde_json::json!({"type": "idle_notification", "timestamp": "t0"}).to_string();
        let protocol =
            serde_json::json!({"type": "shutdown_request", "requestId": "r1", "from": "worker"})
                .to_string();
        let approval = serde_json::json!({
            "type": "shutdown_approved",
            "requestId": "r2",
            "from": "worker",
            "timestamp": "t5",
        })
        .to_string();
        for message in [
            mail("worker", "hello", "t1"),
            mail("worker", &protocol, "t2"),
            mail("worker", &anonymous_idle, "t0"),
            mail("worker", &idle("t3"), "t3"),
            mail("worker", &idle("t4"), "t4"),
        ] {
            crate::utils::teammate_mailbox::write_to_mailbox("team-lead", message, Some("alpha"))
                .unwrap();
        }
        let context = lead_context(vec![
            // The poller already queued the same message.
            queued("q1", "worker", "hello", "t1"),
            queued("q2", "worker", &approval, "t5"),
        ]);

        let attachments = get_teammate_mailbox_attachments(&context);

        if !crate::utils::build_profile::has_internal_capability(
            crate::utils::build_profile::InternalCapability::AgentSwarms,
        ) {
            // `USER_TYPE !== 'ant'`: nothing is read or marked.
            assert!(attachments.is_empty());
            assert_eq!(
                crate::utils::teammate_mailbox::read_unread_messages("team-lead", Some("alpha"))
                    .len(),
                5
            );
            return;
        }
        assert_eq!(
            mailbox_texts(&attachments),
            vec![
                "hello".to_string(),
                anonymous_idle,
                idle("t4"),
                approval.clone()
            ]
        );
        // Only the protocol message stays unread, for the inbox poller.
        assert_eq!(
            crate::utils::teammate_mailbox::read_unread_messages("team-lead", Some("alpha"))
                .into_iter()
                .map(|message| message.text)
                .collect::<Vec<_>>(),
            vec![protocol]
        );
        let state = context.get_app_state();
        assert!(state.inbox.messages.iter().all(|message| {
            message.status == crate::hooks::use_inbox_poller::InboxMessageStatus::Processed
        }));
        // The approval removed `worker` from the team.
        let teammates = &state.team_context.as_ref().unwrap().teammates;
        assert!(teammates.contains_key("team-lead@alpha"));
        assert!(!teammates.contains_key("worker@alpha"));
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
    }

    audience_tests!(#[tokio::test] async fn the_session_memory_fork_does_not_read_the_lead_mailbox);

    async fn the_session_memory_fork_does_not_read_the_lead_mailbox(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        // CC attachments.ts:900-910: it shares the lead's teamContext and
        // would take the lead's messages.
        let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
            .lock()
            .unwrap();
        let _context_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _teams = EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        crate::utils::teammate::clear_dynamic_team_context();
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
        crate::utils::teammate_mailbox::write_to_mailbox(
            "team-lead",
            mail("worker", "hello", "t1"),
            Some("alpha"),
        )
        .unwrap();
        let internal = crate::utils::build_profile::has_internal_capability(
            crate::utils::build_profile::InternalCapability::AgentSwarms,
        );
        let messages = Vec::new();
        for (source, expected) in [
            (QuerySource::SessionMemory, Vec::<String>::new()),
            (
                QuerySource::Prompt,
                if internal {
                    vec!["hello".to_string()]
                } else {
                    Vec::new()
                },
            ),
        ] {
            let mut context = lead_context(Vec::new());
            let attachments = get_attachments(GetAttachmentMessagesParams {
                tool_use_context: &mut context,
                messages: &messages,
                query_source: &source,
                queued_commands: Vec::new(),
                input: None,
                ide_selection: None,
            })
            .await;
            assert_eq!(mailbox_texts(&attachments), expected, "{source:?}");
        }
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
    }

    audience_tests!(
        #[tokio::test]
        async fn an_in_process_teammate_reads_its_own_mailbox_not_the_lead_inbox
    );

    async fn an_in_process_teammate_reads_its_own_mailbox_not_the_lead_inbox(
        audience: BuildAudience,
    ) {
        let _audience = AudienceOverrideGuard::set(audience);
        // CC attachments.ts:3605-3608: an in-process teammate shares the
        // lead's AppState, whose queued inbox is the lead's.
        let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
            .lock()
            .unwrap();
        let _context_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _teams = EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        crate::utils::teammate::clear_dynamic_team_context();
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
        crate::utils::teammate_mailbox::write_to_mailbox(
            "worker",
            mail("team-lead", "for the worker", "t1"),
            Some("alpha"),
        )
        .unwrap();
        let context = lead_context(vec![queued("q1", "worker", "for the lead", "t2")]);
        let teammate = crate::utils::teammate_context::create_teammate_context(
            crate::utils::teammate_context::CreateTeammateContextConfig {
                agent_id: "worker@alpha".to_string(),
                agent_name: "worker".to_string(),
                team_name: "alpha".to_string(),
                color: None,
                plan_mode_required: false,
                parent_session_id: "parent".to_string(),
                abort_controller: crate::tool::AbortController::default(),
            },
        );
        let attachments =
            crate::utils::teammate_context::run_with_teammate_context(teammate, async {
                get_teammate_mailbox_attachments(&context)
            })
            .await;
        if crate::utils::build_profile::has_internal_capability(
            crate::utils::build_profile::InternalCapability::AgentSwarms,
        ) {
            assert_eq!(
                mailbox_texts(&attachments),
                vec!["for the worker".to_string()]
            );
        } else {
            assert!(attachments.is_empty());
        }
        // The lead's queued message is left for the lead.
        assert_eq!(
            context.get_app_state().inbox.messages[0].status,
            crate::hooks::use_inbox_poller::InboxMessageStatus::Pending
        );
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
    }

    /// The `async_hook_response` attachments of one attachment pass.
    fn async_hook_responses(attachments: &[AttachmentContinuation]) -> Vec<Attachment> {
        attachments
            .iter()
            .filter_map(|attachment| match &attachment.renderable_message.kind {
                RenderableMessageKind::Attachment(
                    response @ Attachment::AsyncHookResponse { .. },
                ) => Some(response.clone()),
                _ => None,
            })
            .collect()
    }

    /// One attachment pass of the main thread (no agent id), its
    /// `async_hook_response` attachments only.
    async fn main_thread_async_hook_responses() -> Vec<Attachment> {
        let mut context = ToolUseContext::default();
        async_hook_responses(
            &get_attachments(GetAttachmentMessagesParams {
                tool_use_context: &mut context,
                messages: &[],
                query_source: &QuerySource::Prompt,
                queued_commands: Vec::new(),
                input: None,
                ide_selection: None,
            })
            .await,
        )
    }

    /// CC `attachments.ts:770`, `:964-966`: the async hook responses are a
    /// main-thread attachment (`isMainThread = !toolUseContext.agentId`). A
    /// subagent's pass leaves a finished hook in the registry; the main
    /// thread's next pass delivers it and removes it.
    #[tokio::test]
    async fn async_hook_responses_are_delivered_on_the_main_thread_only_like_official() {
        use crate::utils::hooks::async_hook_registry::{
            AsyncHookJsonOutput, AsyncHookProcessHandle, RegisterPendingAsyncHookParams,
            clear_all_async_hooks, get_pending_async_hooks, register_pending_async_hook,
        };
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        clear_all_async_hooks();
        register_pending_async_hook(RegisterPendingAsyncHookParams {
            process_id: "async_hook_1".to_string(),
            hook_id: "hook-1".to_string(),
            async_response: AsyncHookJsonOutput::default(),
            hook_name: "PostToolUse:Bash".to_string(),
            hook_event: "PostToolUse".to_string(),
            command: "echo done".to_string(),
            shell_command: Some(AsyncHookProcessHandle::completed(
                "{\"systemMessage\":\"done\"}\n",
                "",
                0,
            )),
            tool_name: None,
            plugin_id: None,
        });

        let mut subagent = ToolUseContext::default().with_agent_id(Some("agent-1".to_string()));
        let attachments = get_attachments(GetAttachmentMessagesParams {
            tool_use_context: &mut subagent,
            messages: &[],
            query_source: &QuerySource::Agent,
            queued_commands: Vec::new(),
            input: None,
            ide_selection: None,
        })
        .await;
        assert!(async_hook_responses(&attachments).is_empty());
        assert_eq!(get_pending_async_hooks().len(), 1);

        let delivered = main_thread_async_hook_responses().await;
        assert_eq!(delivered.len(), 1);
        let Attachment::AsyncHookResponse {
            process_id,
            hook_event,
            response,
            exit_code,
            ..
        } = &delivered[0]
        else {
            unreachable!("filtered to async_hook_response");
        };
        assert_eq!(process_id, "async_hook_1");
        assert_eq!(hook_event, "PostToolUse");
        assert_eq!(response, &serde_json::json!({"systemMessage": "done"}));
        assert_eq!(*exit_code, Some(0));
        assert!(get_pending_async_hooks().is_empty());
    }

    /// CC `hooks.ts:995-1031`, `attachments.ts:964-966`,
    /// `TaskOutput.ts:282-295`: a config-`async` hook returns `backgrounded`
    /// at once and is registered with its own timeout as `asyncTimeout`; once
    /// it finished, the main thread's next attachment pass delivers it as an
    /// `async_hook_response` whose stdout ends with the truncation notice
    /// naming `hook_<pid>.output`, and whose stderr is empty.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_config_async_hook_is_delivered_on_the_next_main_thread_pass_like_official() {
        use crate::utils::hooks::async_hook_registry::{
            clear_all_async_hooks, get_pending_async_hooks,
        };
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let project = TempProjectDir::with_files(&[]);
        // The truncation notice names the output file only when it is written.
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        let _tmp = EnvVarGuard::set("CLAUDE_CODE_TMPDIR", project.path());
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        clear_all_async_hooks();

        // The hook waits for `gate` (at most 30 s), so it is still running
        // until the test lets it go.
        let gate = project.path().join("gate");
        let hook = crate::schemas::hooks::HookCommand {
            command: format!(
                "i=0; while [ ! -e '{}' ] && [ $i -lt 600 ]; do sleep 0.05; i=$((i+1)); done; echo x; echo '{{\"systemMessage\":\"done\"}}'",
                gate.display()
            ),
            is_async: Some(true),
            ..Default::default()
        };
        let result = crate::services::hooks::exec::exec_command_hook(
            &hook,
            "PostToolUse",
            "PostToolUse:Bash",
            "{}",
            std::time::Duration::from_secs(600),
            Vec::new(),
            None,
            None,
            None,
            false,
        )
        .await;
        assert!(result.backgrounded);
        assert_eq!(
            (
                result.stdout.as_str(),
                result.stderr.as_str(),
                result.status
            ),
            ("", "", 0)
        );
        let pending = get_pending_async_hooks();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].hook_event, "PostToolUse");
        assert_eq!(
            pending[0].timeout,
            crate::services::hooks::env::TOOL_HOOK_EXECUTION_TIMEOUT_MS
        );
        let process_id = pending[0].process_id.clone();
        let pid = process_id
            .strip_prefix("async_hook_")
            .expect("an async hook's process id")
            .to_string();

        // Still running: nothing to deliver.
        assert!(main_thread_async_hook_responses().await.is_empty());

        std::fs::write(&gate, "").unwrap();
        // Polled until the hook's exit is collected; a hook that never
        // finishes leaves the test to the harness timeout.
        let delivered = loop {
            let delivered = main_thread_async_hook_responses().await;
            if !delivered.is_empty() {
                break delivered;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        assert_eq!(delivered.len(), 1);
        let Attachment::AsyncHookResponse {
            process_id: delivered_id,
            hook_name,
            hook_event,
            stdout,
            stderr,
            exit_code,
            ..
        } = &delivered[0]
        else {
            unreachable!("filtered to async_hook_response");
        };
        assert_eq!(delivered_id, &process_id);
        assert_eq!(hook_name, "PostToolUse:Bash");
        assert_eq!(hook_event, "PostToolUse");
        let path = crate::utils::task::disk_output::get_task_output_path(&format!("hook_{pid}"));
        assert!(
            stdout.ends_with(&format!(
                "Output truncated (0KB total). Full output saved to: {}",
                path.display()
            )),
            "{stdout}"
        );
        assert_eq!(stderr, "");
        assert_eq!(*exit_code, Some(0));
        assert!(get_pending_async_hooks().is_empty());
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
    }
}
