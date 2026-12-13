//! Slash command processing seam.
//! Maps to official `utils/processUserInput/processSlashCommand.tsx`: resolve a
//! submitted `/command`, apply command metadata/enabled gates, and return a
//! typed local command UI action plus transcript messages/`should_query`. The
//! Rust port keeps UI side effects out of this module; `screens::repl` executes
//! the returned [`SlashCommandAction`] so REPL remains the UI state owner.

use super::ProcessUserInputBaseResult;
use crate::commands::{self, Command, CommandKind};
use crate::constants::product;
use crate::constants::query_source::QuerySource;
use crate::types::message::{
    RenderableMessage, RenderableMessageKind, SystemMessage, SystemMessageLevel, UserContent,
};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalSettingsTab {
    Status,
    Config,
    Usage,
}

/// Rust name for official CC local-jsx slash command UI payloads.
///
/// The official implementation stores React JSX in `toolJSX`; Cometix stores a
/// typed Rust command UI descriptor instead.
#[derive(Clone, Debug, PartialEq)]
pub enum LocalCommandUi {
    /// Maps to CC commands/plugin/plugin.tsx's returned PluginSettings JSX.
    PluginSettings {
        data: crate::commands::plugin::plugin::PluginSettingsData,
    },
    AddDir {
        args: String,
    },
    Tasks {
        context: std::sync::Arc<crate::tool::ToolUseContext>,
    },
    Settings {
        default_tab: LocalSettingsTab,
        /// What Config reads from the `context` CC hands Settings
        /// (`commands/config/config.tsx`): whether the conversation held an
        /// assistant message when the command ran, for the thinking-mode
        /// warning (`Config.tsx:1597`).
        has_assistant_messages: bool,
        /// `hasAccessToIDEExtensionDiffFeature(context.options.mcpClients)`
        /// (`Config.tsx:295-297`), which shows the Diff tool row.
        is_connected_to_ide: bool,
    },
    ResumePicker,
    Help,
    Hooks,
    Model,
    /// Maps to CC `commands/model/model.tsx` `SetModelAndClose`: `/model
    /// <name>`'s checks and `validateModel` run before its onDone. `None` is
    /// `default`.
    SetModel {
        model: Option<String>,
    },
    Fast,
    Theme,
    Export {
        data: crate::commands::export::export::ExportDialogData,
    },
    Permissions,
    Memory,
    Agents,
    Skills,
    Stats,
    Doctor,
    Diff,
    Sandbox,
    /// Maps to: CC `/btw` local-jsx side-question panel.
    Btw {
        question: String,
        /// Maps to CC `BtwComponentProps.context`: the exact context object
        /// captured when the immediate command is submitted.
        context: std::sync::Arc<crate::tool::ToolUseContext>,
    },
    Copy {
        data: crate::commands::copy::CopyPickerData,
    },
    Mcp {
        args: String,
    },
    /// Maps to CC `commands/login/login.tsx` local JSX flow.
    Login {
        args: String,
    },
    /// Maps to CC `commands/logout/logout.tsx` local JSX flow.
    Logout {
        args: String,
    },
    /// Maps to CC `commands/ide/ide.tsx` local JSX flow.
    Ide {
        args: String,
    },
    /// Maps to: CC `/effort` empty-args EffortPicker (`Zsm`).
    Effort {
        args: Option<String>,
        has_conversation_messages: bool,
    },
}

/// Canonical invocation metadata for a resolved slash command.
///
/// This intentionally stays separate from the command descriptor registry and
/// from the UI payload: official command objects provide metadata such as name
/// and aliases, while the invocation carries the canonical command name and the
/// submitted args used for command/output transcript rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashCommandInvocation {
    pub command_name: String,
    pub args: String,
}

impl SlashCommandInvocation {
    pub fn new(command_name: impl Into<String>, args: impl Into<String>) -> Self {
        Self {
            command_name: command_name.into(),
            args: args.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SlashCommandAction {
    /// Carries the local request declared by CC `commands/advisor.ts`.
    /// The business callback remains owned by `commands/advisor/advisor.rs`;
    /// this carrier retains its input envelope until async validation finishes.
    Advisor {
        args: String,
        context: std::sync::Arc<crate::tool::ToolUseContext>,
        invocation: SlashCommandInvocation,
        user_message: crate::types::message::UserMessage,
    },
    /// Maps to CC commands/reload-plugins/reload-plugins.ts async local call.
    /// A3/A6 retained carrier; processSlashCommand owns its text/error rows.
    ReloadPlugins {
        invocation: SlashCommandInvocation,
        user_message: crate::types::message::UserMessage,
    },
    /// Maps to CC commands/export/export.tsx call promise.
    ExportConversation {
        args: String,
        context: std::sync::Arc<crate::tool::ToolUseContext>,
        invocation: SlashCommandInvocation,
    },
    /// Maps to: CC `commands/terminalSetup/terminalSetup.tsx:174-222` call.
    /// The synchronous dispatcher defers installer I/O to the existing REPL
    /// async callback carrier (PORTING.md A3/A6).
    SetupTerminal {
        invocation: SlashCommandInvocation,
    },
    BranchConversation {
        args: String,
        invocation: SlashCommandInvocation,
    },
    SetSessionColor {
        args: String,
        context: std::sync::Arc<crate::tool::ToolUseContext>,
        invocation: SlashCommandInvocation,
    },
    OpenLocalCommandUi {
        command: LocalCommandUi,
        invocation: SlashCommandInvocation,
    },
    /// A local command UI whose `call` ended in `onDone` before rendering
    /// anything. The result's rows are processSlashCommand's
    /// (`processSlashCommand.tsx:735-813`); REPL replaces them with its
    /// immediate path's (`REPL.tsx:4336-4388`) when the command ran there.
    LocalCommandUiDone {
        invocation: SlashCommandInvocation,
        done: crate::types::command::LocalCommandUiDone,
    },
    ResumeByArg {
        arg: String,
        invocation: SlashCommandInvocation,
    },
    /// REPL owns OSC 52 output; the command module owns content selection and
    /// temp-file fallback formatting.
    CopyToClipboard {
        content: crate::commands::copy::CopyContent,
        invocation: SlashCommandInvocation,
    },
    /// Empty `/rename` awaits the small-model request outside the synchronous
    /// command dispatcher while retaining the original invocation/history.
    GenerateSessionName {
        request: crate::commands::rename::RenameGenerationRequest,
        invocation: SlashCommandInvocation,
    },
    /// `/context` analysis performs memory/config discovery and static ANSI
    /// rendering off the retained update frame, then completes through the
    /// same local-command `onDone(output)` transcript path as CC.
    AnalyzeContext {
        request: crate::commands::context::ContextCommandRequest,
        invocation: SlashCommandInvocation,
    },
    /// Reads/renders the current plan (and optionally opens its editor) outside
    /// the retained submit callback.
    InspectPlan {
        request: crate::commands::plan::plan::PlanInspectionRequest,
        invocation: SlashCommandInvocation,
    },
    /// Runs the model-backed compact pipeline off the retained frame and then
    /// installs the returned compact boundary/history atomically in REPL.
    CompactConversation {
        custom_instructions: String,
        context: std::sync::Arc<crate::tool::ToolUseContext>,
        invocation: SlashCommandInvocation,
        /// CC `processSlashCommand.tsx:862`: the command row, built before
        /// `call` and retained across it.
        user_message: crate::types::message::UserMessage,
        /// CC `:866`: the caveat a compact result keeps, also made before
        /// `call`.
        synthetic_caveat_message: crate::types::message::UserMessage,
    },
    /// Creates/preserves keybindings.json, hands terminal ownership to the
    /// external editor, then reloads the live keybinding runtime off-frame.
    EditKeybindings {
        invocation: SlashCommandInvocation,
        /// The command row, built before `call` (`:862`).
        user_message: crate::types::message::UserMessage,
    },
    /// CC `commands/clear/clear.ts`: the REPL runs `clearConversation`
    /// (`commands::clear::clear_conversation`), then builds the text result
    /// rows around this command row (`:924-934`, caveat `:672-681`), so they
    /// follow the SessionStart('clear') messages.
    ClearConversation {
        user_message: crate::types::message::UserMessage,
    },
    Exit,
    /// Maps to: CC `commands/rewind/rewind.ts` — `context.openMessageSelector()`
    /// then `{type: 'skip'}` (no messages appended).
    OpenMessageSelector,
}

fn next_id(uuid: Option<String>) -> String {
    uuid.unwrap_or_else(|| Uuid::new_v4().to_string())
}

/// Maps to: CC `processSlashCommand.tsx:383-387` `looksLikeCommand`: only
/// `[a-zA-Z0-9:_-]`.
pub(crate) fn looks_like_command(command_name: &str) -> bool {
    command_name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_'))
}

/// CC `processSlashCommand.tsx:404-417`, `:443-470`: slash input answered
/// without a query — the caveat (added on the way out, as
/// [`prepend_local_command_caveat`] does for CC's unconditional exits), the
/// answer as a user row of its own, an optional UI-only warning, and the
/// answer as the headless result.
fn unanswered_slash_input_result(
    answer: String,
    warning: Option<String>,
    preceding_input_blocks: Vec<UserContent>,
) -> ProcessUserInputBaseResult {
    let mut messages = vec![RenderableMessage::user_blocks(
        Uuid::new_v4().to_string(),
        crate::utils::messages::prepare_user_content(answer.clone(), preceding_input_blocks),
    )];
    if let Some(warning) = warning {
        messages.push(RenderableMessage::system_notice(
            Uuid::new_v4().to_string(),
            warning,
            SystemMessageLevel::Warning,
        ));
    }
    ProcessUserInputBaseResult {
        messages,
        should_query: false,
        allowed_tools: None,
        local_action: None,
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: Some(answer),
    }
}

fn warning_result(text: impl Into<String>) -> ProcessUserInputBaseResult {
    // A system row of its own, not the submitted message.
    ProcessUserInputBaseResult {
        messages: vec![RenderableMessage::system_notice(
            Uuid::new_v4().to_string(),
            text,
            SystemMessageLevel::Warning,
        )],
        should_query: false,
        allowed_tools: None,
        local_action: None,
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

/// The command-input row, `prepareUserContent({inputString:
/// formatCommandInput(command, args), precedingInputBlocks})`.
fn command_message(
    id: String,
    command: impl Into<String>,
    args: impl Into<String>,
    preceding_input_blocks: Vec<UserContent>,
) -> RenderableMessage {
    // The row carries the wire text; UserTextMessage's
    // `<command-message>` tag dispatch renders the command breadcrumb.
    RenderableMessage::user_blocks(
        id,
        crate::utils::messages::prepare_user_content(
            format_command_input_tags(&command.into(), &args.into()),
            preceding_input_blocks,
        ),
    )
}

/// Maps to: CC `utils/messages.ts:577-583` `formatCommandInputTags` — the
/// command-input breadcrumb the model sees when a slash command runs. The
/// template-string indentation is preserved verbatim on the wire, and
/// `<command-args>` is always present (even when empty).
fn format_command_input_tags(command: &str, args: &str) -> String {
    use crate::constants::xml::{COMMAND_ARGS_TAG, COMMAND_MESSAGE_TAG, COMMAND_NAME_TAG};

    format!(
        "<{COMMAND_NAME_TAG}>/{command}</{COMMAND_NAME_TAG}>\n            <{COMMAND_MESSAGE_TAG}>{command}</{COMMAND_MESSAGE_TAG}>\n            <{COMMAND_ARGS_TAG}>{args}</{COMMAND_ARGS_TAG}>"
    )
}

/// Builds the transcript/query result for a resolved MCP prompt slash command.
/// Maps to CC `processSlashCommand.tsx:1170-1260`: an MCP prompt is a
/// `type: 'prompt'` command whose `getPromptForCommand` asks the server
/// (`client.ts:2073-2093`), so what the server returned goes through the same
/// `getMessagesForPromptSlashCommand` tail as any prompt command.
pub fn mcp_prompt_slash_command_result(
    uuid: Option<String>,
    command: &Command,
    submitted_args: &str,
    content_blocks: &[Value],
    preceding_input_blocks: Vec<UserContent>,
) -> ProcessUserInputBaseResult {
    let prompt = content_blocks
        .iter()
        .filter_map(|block| {
            crate::utils::conversation::parse_user_content_block(block, &Value::Null)
        })
        .collect();
    prompt_slash_command_messages(
        command,
        submitted_args,
        prompt,
        None,
        Vec::new(),
        preceding_input_blocks,
        uuid,
    )
}

/// CC `processSlashCommand.tsx:705-708` then `:1170` for an MCP prompt
/// command: its use is recorded, its prompt fetched from the server, and the
/// answer is the prompt turn or, on a failed fetch, the prompt-command catch
/// (`:989-1003`). The port's slash dispatch is synchronous, so callers fetch
/// it here, before the hook tail. `preceding_input_blocks` are a block
/// input's blocks before its command text (`precedingInputBlocks`).
pub(crate) async fn process_mcp_prompt_slash_command(
    uuid: Option<String>,
    command: &Command,
    submitted_args: &str,
    preceding_input_blocks: Vec<UserContent>,
) -> ProcessUserInputBaseResult {
    if command.user_invocable {
        crate::utils::suggestions::skill_usage_tracking::record_skill_usage(&command.name);
    }
    let Some(binding) = command.mcp_prompt.as_ref() else {
        return mcp_prompt_slash_command_error_result(
            uuid,
            command,
            submitted_args,
            &anyhow::anyhow!("MCP prompt {} has no server", command.name),
            preceding_input_blocks,
        );
    };
    let arg_names = command
        .arg_names
        .iter()
        .map(|name| name.to_string())
        .collect::<Vec<_>>();
    match crate::services::mcp::client::get_mcp_prompt_for_command(
        &binding.connection,
        &binding.prompt_name,
        &arg_names,
        submitted_args,
    )
    .await
    {
        Ok(blocks) => mcp_prompt_slash_command_result(
            uuid,
            command,
            submitted_args,
            &blocks,
            preceding_input_blocks,
        ),
        Err(error) => mcp_prompt_slash_command_error_result(
            uuid,
            command,
            submitted_args,
            &error,
            preceding_input_blocks,
        ),
    }
}

/// Builds the transcript result for an MCP prompt slash-command error.
/// Maps to CC `processSlashCommand.tsx:989-1003`, the prompt-command catch:
/// `formatCommandInput(command, args)` (the command's user-facing name) plus
/// `<local-command-stderr>String(e)`, no query; and, since that resolves
/// outside `process_slash_command_with_context`, the caveat its exit
/// prepends (`:675-681`).
pub fn mcp_prompt_slash_command_error_result(
    _uuid: Option<String>,
    command: &Command,
    submitted_args: &str,
    error: &anyhow::Error,
    preceding_input_blocks: Vec<UserContent>,
) -> ProcessUserInputBaseResult {
    // The catch's command row is a fresh `createUserMessage`, not the
    // submitted message.
    let command_id = Uuid::new_v4().to_string();
    let output_id = Uuid::new_v4().to_string();
    let mut result = ProcessUserInputBaseResult {
        messages: vec![
            command_message(
                command_id,
                commands::get_command_name(command),
                submitted_args.to_string(),
                preceding_input_blocks,
            ),
            local_command_output_message(
                output_id,
                crate::utils::errors::js_error_string(error),
                true,
            ),
        ],
        should_query: false,
        allowed_tools: None,
        local_action: None,
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    };
    prepend_local_command_caveat(&mut result);
    result
}

/// Maps to: CC `processSlashCommand.tsx` `formatSkillLoadingMetadata(...)`.
pub(crate) fn format_skill_loading_metadata(skill_name: &str, _progress_message: &str) -> String {
    format!(
        "<command-message>{skill_name}</command-message>\n<command-name>{skill_name}</command-name>\n<skill-format>true</skill-format>"
    )
}

/// Maps to: CC `processSlashCommand.tsx:1049-1060`.
fn format_slash_command_loading_metadata(command_name: &str, args: &str) -> String {
    let mut metadata = format!(
        "<command-message>{command_name}</command-message>\n<command-name>/{command_name}</command-name>"
    );
    if !args.is_empty() {
        metadata.push_str(&format!("\n<command-args>{args}</command-args>"));
    }
    metadata
}

/// Maps to: CC `processSlashCommand.tsx:1067-1086`.
fn format_command_loading_metadata(command: &Command, args: &str) -> String {
    use crate::skills::load_skills_dir::SkillLoadedFrom;
    if !command.user_invocable
        && matches!(
            command.loaded_from,
            Some(SkillLoadedFrom::Skills | SkillLoadedFrom::Plugin | SkillLoadedFrom::Mcp)
        )
    {
        return format_skill_loading_metadata(
            &command.name,
            command.progress_message.as_deref().unwrap_or("loading"),
        );
    }
    format_slash_command_loading_metadata(&command.name, args)
}

/// Maps to: CC `processSlashCommand.tsx:1089-1112#processPromptSlashCommand`.
pub(crate) fn process_prompt_slash_command(
    command_name: &str,
    args: &str,
    registry: &[Command],
    context: &crate::tool::ToolUseContext,
    image_content_blocks: Vec<UserContent>,
) -> anyhow::Result<ProcessUserInputBaseResult> {
    // Maps to: CC processSlashCommand.tsx:1089-1112. Tool invocation uses
    // the same prompt owner without the user slash-dispatch enabled gate.
    let command = commands::find_command(command_name, registry)
        .ok_or_else(|| anyhow::anyhow!("Unknown command: {command_name}"))?;
    if command.kind != CommandKind::Prompt {
        let kind = match command.kind {
            CommandKind::Local => "local",
            CommandKind::LocalUi => "local-jsx",
            CommandKind::Prompt => unreachable!(),
        };
        anyhow::bail!(
            "Unexpected {kind} command. Expected 'prompt' command. Use /{command_name} directly in the main conversation."
        );
    }
    // `:1105-1111`: no preceding blocks.
    get_messages_for_prompt_slash_command(
        command,
        args,
        context,
        Vec::new(),
        image_content_blocks,
        None,
    )
}

/// Maps to: CC `processSlashCommand.tsx:1114-1263#getMessagesForPromptSlashCommand`.
fn get_messages_for_prompt_slash_command(
    command: &Command,
    args: &str,
    context: &crate::tool::ToolUseContext,
    preceding_input_blocks: Vec<UserContent>,
    image_content_blocks: Vec<UserContent>,
    uuid: Option<String>,
) -> anyhow::Result<ProcessUserInputBaseResult> {
    // Maps to CC `getMessagesForSlashCommand`: record user-invocable prompt
    // skill usage before materializing the prompt so ranking observes the
    // invocation even when prompt expansion later fails.
    if command.user_invocable {
        crate::utils::suggestions::skill_usage_tracking::record_skill_usage(
            commands::get_command_name(command),
        );
    }
    let Some(get_prompt) = command.get_prompt_for_command else {
        anyhow::bail!(
            "Command /{} is registered as a prompt slash command, but its execution is not wired.",
            commands::get_command_name(command)
        );
    };
    let prompt = get_prompt(command, args, context)?;
    Ok(prompt_slash_command_messages(
        command,
        args,
        prompt,
        context.agent_id.as_deref(),
        image_content_blocks,
        preceding_input_blocks,
        uuid,
    ))
}

/// CC `getMessagesForPromptSlashCommand` (`processSlashCommand.tsx:1170-1260`)
/// once the command's prompt is in hand — its own or, for an MCP prompt,
/// what the server returned (`:1170`): the loading metadata under the
/// submitted id, the prompt as one meta message, the command's permissions,
/// and its model.
pub(crate) fn prompt_slash_command_messages(
    command: &Command,
    args: &str,
    prompt: Vec<UserContent>,
    agent_id: Option<&str>,
    image_content_blocks: Vec<UserContent>,
    preceding_input_blocks: Vec<UserContent>,
    uuid: Option<String>,
) -> ProcessUserInputBaseResult {
    // CC registers permitted frontmatter hooks before recording invocation.
    if let Some(skill) = &command.prompt_command {
        skill.register_skill_hooks(&crate::bootstrap::state::get_session_id());
    }
    let source = command.source.official_name();
    let skill_content = prompt
        .iter()
        .filter_map(|block| match block {
            UserContent::Text(text) | UserContent::MetaText(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    crate::bootstrap::state::add_invoked_skill(
        command.name.as_ref(),
        format!("{source}:{}", command.name),
        skill_content,
        agent_id,
    );
    let allowed_tools = crate::utils::permissions::permission_setup::parse_tool_list_from_cli(
        &command.allowed_tools,
    );
    // CC `:1212-1215`: the pasted images, then a block input's blocks before
    // its command text, then the prompt, under one isMeta envelope. Meta*
    // variants are the established Rust carrier at both UI and wire boundaries.
    let content = image_content_blocks
        .into_iter()
        .chain(preceding_input_blocks)
        .chain(prompt)
        .map(|block| match block {
            UserContent::Text(text) => UserContent::MetaText(text),
            UserContent::Image { media_type, data } => UserContent::MetaImage { media_type, data },
            UserContent::RawImage { block, .. } => UserContent::RawImage {
                block,
                is_meta: true,
            },
            UserContent::RawBlock { block, .. } => UserContent::RawBlock {
                block,
                is_meta: true,
            },
            UserContent::Document { media_type, data } => {
                UserContent::MetaDocument { media_type, data }
            }
            block => block,
        })
        .collect();
    // Existing partial source boundary: CC :1215-1244 extracts attachments
    // from expanded prompt blocks via getAttachmentMessages(skipSkillDiscovery)
    // before command_permissions. That extraction is not wired here yet;
    // sharing this owner with Skill does not supply @file/MCP/agent attachments.
    let model = command
        .prompt_command
        .as_ref()
        .and_then(|prompt| prompt.model.clone());
    ProcessUserInputBaseResult {
        messages: vec![
            RenderableMessage::user(
                next_id(uuid),
                format_command_loading_metadata(command, args),
            ),
            RenderableMessage::user_blocks(Uuid::new_v4().to_string(), content),
            RenderableMessage {
                uuid: Uuid::new_v4().to_string(),
                kind: RenderableMessageKind::Attachment(
                    crate::utils::attachments::Attachment::CommandPermissions {
                        allowed_tools: allowed_tools.clone(),
                        model: model.clone(),
                    },
                ),
            },
        ],
        should_query: true,
        allowed_tools: Some(allowed_tools),
        local_action: None,
        query_source: QuerySource::Prompt,
        // CC `:1254-1260`: `model: command.model`, `effort: command.effort`.
        model,
        effort: command
            .prompt_command
            .as_ref()
            .and_then(|prompt| prompt.effort.clone()),
        result_text: None,
    }
}

fn local_command_output_message(
    id: String,
    output: impl Into<String>,
    is_error: bool,
) -> RenderableMessage {
    use crate::constants::xml::{LOCAL_COMMAND_STDERR_TAG, LOCAL_COMMAND_STDOUT_TAG};
    // The row carries the wire text (CC utils/messages.ts:598 shape);
    // UserTextMessage's `<local-command-std*>` dispatch renders it.
    let output = output.into();
    let text = if is_error {
        format!("<{LOCAL_COMMAND_STDERR_TAG}>{output}</{LOCAL_COMMAND_STDERR_TAG}>")
    } else {
        format!("<{LOCAL_COMMAND_STDOUT_TAG}>{output}</{LOCAL_COMMAND_STDOUT_TAG}>")
    };
    RenderableMessage::user(id, text)
}

/// Rust projection of local-JSX `onDone(result, { display: 'system' })`.
/// Maps to CC `processSlashCommand.tsx:741-798` plus
/// `utils/messages.ts:576-582` `formatCommandInputTags`.
pub(crate) fn system_display_local_command_result(
    _uuid: Option<String>,
    command: &str,
    args: &str,
    output: &str,
) -> ProcessUserInputBaseResult {
    use crate::constants::xml::{
        COMMAND_ARGS_TAG, COMMAND_MESSAGE_TAG, COMMAND_NAME_TAG, LOCAL_COMMAND_STDOUT_TAG,
    };

    // CC processSlashCommand.tsx:769-784: fullscreen suppresses modal
    // dismissal transcript rows, while ordinary system output remains visible.
    // This carrier has no metaMessages; callers with meta data retain it in
    // their source-owned branch.
    if crate::utils::fullscreen::is_fullscreen_env_enabled() && output.ends_with(" dismissed") {
        return ProcessUserInputBaseResult {
            messages: Vec::new(),
            should_query: false,
            allowed_tools: None,
            local_action: None,
            query_source: QuerySource::Prompt,
            model: None,
            effort: None,
            result_text: None,
        };
    }

    let input = format!(
        "<{COMMAND_NAME_TAG}>/{command}</{COMMAND_NAME_TAG}>\n            <{COMMAND_MESSAGE_TAG}>{command}</{COMMAND_MESSAGE_TAG}>\n            <{COMMAND_ARGS_TAG}>{args}</{COMMAND_ARGS_TAG}>"
    );
    ProcessUserInputBaseResult {
        messages: vec![
            // Fresh, as CC's `createCommandInputMessage` mints it.
            RenderableMessage {
                uuid: Uuid::new_v4().to_string(),
                kind: RenderableMessageKind::System(SystemMessage::local_command(input)),
            },
            RenderableMessage {
                uuid: Uuid::new_v4().to_string(),
                kind: RenderableMessageKind::System(SystemMessage::local_command(format!(
                    "<{LOCAL_COMMAND_STDOUT_TAG}>{output}</{LOCAL_COMMAND_STDOUT_TAG}>"
                ))),
            },
        ],
        should_query: false,
        allowed_tools: None,
        local_action: None,
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

fn local_command_result(
    _uuid: Option<String>,
    command: impl Into<String>,
    args: impl Into<String>,
    output: impl Into<String>,
    is_error: bool,
    local_action: Option<SlashCommandAction>,
    preceding_input_blocks: Vec<UserContent>,
) -> ProcessUserInputBaseResult {
    ProcessUserInputBaseResult {
        messages: vec![
            // A fresh `createUserMessage`, not the submitted message.
            command_message(
                Uuid::new_v4().to_string(),
                command,
                args,
                preceding_input_blocks,
            ),
            local_command_output_message(Uuid::new_v4().to_string(), output, is_error),
        ],
        should_query: false,
        allowed_tools: None,
        local_action,
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

pub(crate) fn model_visible_local_command_result(
    _uuid: Option<String>,
    command: &str,
    args: &str,
    output: &str,
    should_query: bool,
    local_action: Option<SlashCommandAction>,
) -> ProcessUserInputBaseResult {
    // CC processSlashCommand.tsx:779-806: both onDone branches send the
    // formatCommandInputTags breadcrumb (NOT a bare `/command`) followed by
    // the `<local-command-stdout>` wrapped result, each a fresh message.
    ProcessUserInputBaseResult {
        messages: vec![
            RenderableMessage::user(
                Uuid::new_v4().to_string(),
                format_command_input_tags(command, args),
            ),
            local_command_output_message(Uuid::new_v4().to_string(), output.to_string(), false),
        ],
        should_query,
        allowed_tools: None,
        local_action,
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

/// Maps to: CC `processSlashCommand.tsx:862-867` before awaiting local call:
/// `createUserMessage({content: prepareUserContent({inputString:
/// formatCommandInput(command, displayArgs), precedingInputBlocks})})`, a
/// block input's blocks before the command text (`displayArgs` masks a
/// sensitive command's args, `:861`; no CC 2.1.88 command sets
/// `isSensitive`, so the port passes the args). A3/A6: retain this envelope
/// across the await instead of changing the input UUID/timestamp when the
/// potentially slow command finishes.
pub(crate) fn local_text_command_input(
    invocation: &SlashCommandInvocation,
    preceding_input_blocks: &[UserContent],
) -> crate::types::message::UserMessage {
    let text = format_command_input_tags(&invocation.command_name, &invocation.args);
    let mut message = crate::utils::messages::create_user_message(text.clone());
    message.content =
        crate::utils::messages::prepare_user_content(text, preceding_input_blocks.to_vec());
    message
}

/// Maps to: CC `processSlashCommand.tsx:924-946` — a `type: 'local'`
/// command's text result (`<local-command-stdout>`) or thrown error
/// (`<local-command-stderr>String(e)`): the command row, then a
/// `createCommandInputMessage` system row ("use system message so it doesn't
/// render as a user bubble"). No caveat: `process_slash_command_with_context`
/// adds it on the way out (`:672-681`), as CC does after `call` returns.
pub(crate) fn local_text_command_messages(
    user_message: crate::types::message::UserMessage,
    output: Result<String, String>,
) -> ProcessUserInputBaseResult {
    // `resultText: result.value` on the text result only; the catch leaves
    // it unset.
    let result_text = output.as_ref().ok().cloned();
    let (tag, output) = match output {
        Ok(output) => (crate::constants::xml::LOCAL_COMMAND_STDOUT_TAG, output),
        Err(error) => (crate::constants::xml::LOCAL_COMMAND_STDERR_TAG, error),
    };
    ProcessUserInputBaseResult {
        messages: vec![
            RenderableMessage {
                uuid: user_message.uuid.clone(),
                kind: RenderableMessageKind::User {
                    message: user_message,
                },
            },
            RenderableMessage {
                uuid: Uuid::new_v4().to_string(),
                kind: RenderableMessageKind::System(SystemMessage::local_command(format!(
                    "<{tag}>{output}</{tag}>"
                ))),
            },
        ],
        should_query: false,
        allowed_tools: None,
        local_action: None,
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text,
    }
}

/// CC `slashCommandMessages` for a `compact` result
/// (`processSlashCommand.tsx:887-904`): the caveat, the command row and, when
/// there is display text, its stdout as a user row timed 100 ms ahead ("--resume
/// looks at latest timestamp message to determine which message to resume
/// from"). They are kept after the summary (`messagesToKeep`), which is why
/// the caveat is not left to `prepend_local_command_caveat` (`isCompactResult`);
/// it is the one made before `call` (`:866`).
pub(crate) fn compact_slash_command_messages(
    synthetic_caveat_message: crate::types::message::UserMessage,
    user_message: crate::types::message::UserMessage,
    display_text: &str,
) -> Vec<crate::types::message::Message> {
    use crate::types::message::Message;
    let mut messages = vec![
        Message::User(synthetic_caveat_message),
        Message::User(user_message),
    ];
    if !display_text.is_empty() {
        let mut stdout = crate::utils::messages::create_user_message(format!(
            "<{tag}>{display_text}</{tag}>",
            tag = crate::constants::xml::LOCAL_COMMAND_STDOUT_TAG
        ));
        stdout.timestamp = chrono::Utc::now() + chrono::Duration::milliseconds(100);
        messages.push(Message::User(stdout));
    }
    messages
}

/// CC's `compact` branch of a `local` command (`processSlashCommand.tsx:
/// 883-922`): the command's own messages are kept after the summary, the
/// microcompact state is reset ("full compact replaces all messages"), and
/// the messages are the post-compact block. Shared by the REPL and the
/// headless engine, which both run `call` outside the dispatch.
pub(crate) fn compact_command_messages(
    command_result: crate::commands::compact::compact::CompactCommandResult,
    synthetic_caveat_message: crate::types::message::UserMessage,
    user_message: crate::types::message::UserMessage,
) -> Vec<crate::types::message::Message> {
    let crate::commands::compact::compact::CompactCommandResult {
        compaction_result: mut result,
        display_text,
    } = command_result;
    result
        .messages_to_keep
        .get_or_insert_with(Vec::new)
        .extend(compact_slash_command_messages(
            synthetic_caveat_message,
            user_message,
            &display_text,
        ));
    crate::services::compact::micro_compact::reset_microcompact_state();
    crate::services::compact::compact::build_post_compact_messages(&result)
}

/// [`local_text_command_messages`] with the caveat CC prepends after `call`
/// returns (`:672-681`), for a deferred `type: 'local'` command: its rows
/// are built when it completes, past `process_slash_command_with_context`.
/// A3/A6: the command row was built before the await and kept its preceding
/// blocks.
pub(crate) fn local_text_command_result(
    user_message: crate::types::message::UserMessage,
    output: Result<String, String>,
) -> ProcessUserInputBaseResult {
    let mut result = local_text_command_messages(user_message, output);
    prepend_local_command_caveat(&mut result);
    result
}

/// Maps to: CC `processSlashCommand.tsx:735-813` local-JSX `onDone`.
/// Reuses the canonical message/tag constructors; the native UI continuation
/// calls this after its component callback, before the ordinary hook tail.
///
/// The default branch's command row is `prepareUserContent({inputString,
/// precedingInputBlocks})` (`:792-797`). `precedingInputBlocks` only comes
/// from array input (`processUserInput.ts:301-345`), which only print
/// submits, and print's command list has no local-JSX command
/// (`main.rs#headless_commands`, CC `main.tsx:3694-3698`); the pasted images
/// (`imageContentBlocks`) are for prompt commands only (`:969`). So the row
/// is the text alone.
pub(crate) fn local_command_ui_done_result(
    command: &str,
    args: &str,
    output: Option<&str>,
    display: Option<crate::types::command::CommandResultDisplay>,
    should_query: bool,
    meta_messages: &[String],
) -> ProcessUserInputBaseResult {
    let mut result = local_command_ui_done_rows(
        None,
        command,
        args,
        output,
        display,
        should_query,
        meta_messages,
    );
    prepend_local_command_caveat(&mut result);
    result
}

/// [`local_command_ui_done_result`] without the caveat, for an `onDone` called
/// inside `call` (an early exit): `process_slash_command_with_context` adds
/// it on the way out (`:672-681`). The result also carries the onDone as
/// [`SlashCommandAction::LocalCommandUiDone`], so REPL can answer through its
/// immediate path instead. Its rows are fresh `createUserMessage`s
/// (`processSlashCommand.tsx:779-808`), not the submitted message, so `uuid`
/// names none of them.
pub(crate) fn local_command_ui_done_messages(
    uuid: Option<String>,
    invocation: SlashCommandInvocation,
    done: crate::types::command::LocalCommandUiDone,
) -> ProcessUserInputBaseResult {
    let mut result = local_command_ui_done_rows(
        uuid,
        &invocation.command_name,
        &invocation.args,
        done.result.as_deref(),
        done.display,
        done.should_query,
        &done.meta_messages,
    );
    result.local_action = Some(SlashCommandAction::LocalCommandUiDone { invocation, done });
    result
}

fn local_command_ui_done_rows(
    uuid: Option<String>,
    command: &str,
    args: &str,
    output: Option<&str>,
    display: Option<crate::types::command::CommandResultDisplay>,
    should_query: bool,
    meta_messages: &[String],
) -> ProcessUserInputBaseResult {
    use crate::types::command::CommandResultDisplay;
    if display == Some(CommandResultDisplay::Skip) {
        return ProcessUserInputBaseResult {
            messages: Vec::new(),
            should_query: false,
            allowed_tools: None,
            local_action: None,
            query_source: QuerySource::Prompt,
            model: None,
            effort: None,
            result_text: None,
        };
    }
    let mut result = if display == Some(CommandResultDisplay::System) {
        // JavaScript interpolation preserves undefined for explicit system
        // output, whereas the default user branch uses NO_CONTENT_MESSAGE.
        system_display_local_command_result(uuid, command, args, output.unwrap_or("undefined"))
    } else {
        model_visible_local_command_result(
            uuid,
            command,
            args,
            output
                .filter(|text| !text.is_empty())
                .unwrap_or(crate::utils::messages::NO_CONTENT_MESSAGE),
            should_query,
            None,
        )
    };
    result.should_query = should_query;
    result.messages.extend(meta_messages.iter().map(|text| {
        let message = crate::utils::messages::create_user_message_with_meta(text.clone(), true);
        RenderableMessage {
            uuid: message.uuid.clone(),
            kind: RenderableMessageKind::User { message },
        }
    }));
    result
}

pub(crate) fn open_local_command_ui(
    command: LocalCommandUi,
    invocation: SlashCommandInvocation,
) -> ProcessUserInputBaseResult {
    ProcessUserInputBaseResult {
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        local_action: Some(SlashCommandAction::OpenLocalCommandUi {
            command,
            invocation,
        }),
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

fn invocation(command: &Command, args: &str) -> SlashCommandInvocation {
    SlashCommandInvocation::new(commands::get_command_name(command), args)
}

macro_rules! define_local_ui_call {
    ($name:ident, $command:expr) => {
        pub(crate) fn $name(
            command: &Command,
            args: &str,
            _uuid: Option<String>,
            _context: &crate::tool::ToolUseContext,
            _preceding_input_blocks: &[UserContent],
        ) -> ProcessUserInputBaseResult {
            open_local_command_ui($command, invocation(command, args))
        }
    };
}

/// The Settings dialog for `/config`, `/status` and `/usage`, with what its
/// Config tab reads from the command's context.
fn settings_ui(
    default_tab: LocalSettingsTab,
    context: &crate::tool::ToolUseContext,
) -> LocalCommandUi {
    LocalCommandUi::Settings {
        default_tab,
        has_assistant_messages: context
            .messages
            .iter()
            .any(|message| matches!(message, crate::types::message::Message::Assistant(_))),
        is_connected_to_ide: crate::utils::ide::has_access_to_ide_extension_diff_feature(
            &context.mcp_clients,
        ),
    }
}

pub(crate) fn call_config(
    command: &Command,
    args: &str,
    _uuid: Option<String>,
    context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    open_local_command_ui(
        settings_ui(LocalSettingsTab::Config, context),
        invocation(command, args),
    )
}

pub(crate) fn call_status(
    command: &Command,
    args: &str,
    _uuid: Option<String>,
    context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    open_local_command_ui(
        settings_ui(LocalSettingsTab::Status, context),
        invocation(command, args),
    )
}

pub(crate) fn call_usage(
    command: &Command,
    args: &str,
    _uuid: Option<String>,
    context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    open_local_command_ui(
        settings_ui(LocalSettingsTab::Usage, context),
        invocation(command, args),
    )
}
define_local_ui_call!(call_help, LocalCommandUi::Help);
define_local_ui_call!(call_hooks, LocalCommandUi::Hooks);
/// Maps to: CC `commands/fast/fast.tsx:227-260` `call`. The org status CC
/// awaits first (`prefetchFastModeStatus`, :239) is the cached one here, as
/// at the picker's mount.
pub(crate) fn call_fast(
    command: &Command,
    args: &str,
    uuid: Option<String>,
    context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    use crate::utils::string_utils::JsTrim;
    let arg = args.js_trim().to_lowercase();
    // A headless session never reaches this: its command table holds no
    // local-jsx command (`main.tsx:3691-3699`, `main::headless_commands`).
    if matches!(arg.as_str(), "on" | "off") {
        // CC `fast.tsx:243-247` hands `handleFastModeShortcut` the context's
        // `getAppState` and `setAppState`.
        let result = commands::fast::handle_fast_mode_shortcut(
            arg == "on",
            || context.get_app_state(),
            &context.app_store.store_for_set_app_state(),
        );
        return local_command_ui_done_messages(
            uuid,
            invocation(command, args),
            crate::types::command::LocalCommandUiDone {
                result: Some(result),
                ..Default::default()
            },
        );
    }
    open_local_command_ui(LocalCommandUi::Fast, invocation(command, args))
}
define_local_ui_call!(call_theme, LocalCommandUi::Theme);
pub(crate) fn call_export(
    command: &Command,
    args: &str,
    _uuid: Option<String>,
    context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    ProcessUserInputBaseResult {
        local_action: Some(SlashCommandAction::ExportConversation {
            args: args.to_string(),
            context: std::sync::Arc::new(context.clone()),
            invocation: invocation(command, args),
        }),
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}
define_local_ui_call!(call_permissions, LocalCommandUi::Permissions);
define_local_ui_call!(call_memory, LocalCommandUi::Memory);
define_local_ui_call!(call_agents, LocalCommandUi::Agents);
define_local_ui_call!(call_skills, LocalCommandUi::Skills);
define_local_ui_call!(call_doctor, LocalCommandUi::Doctor);
define_local_ui_call!(call_diff, LocalCommandUi::Diff);

pub(crate) fn call_resume(
    command: &Command,
    args: &str,
    _uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    let invocation = invocation(command, args);
    if args.is_empty() {
        open_local_command_ui(LocalCommandUi::ResumePicker, invocation)
    } else {
        ProcessUserInputBaseResult {
            messages: Vec::new(),
            should_query: false,
            allowed_tools: None,
            local_action: Some(SlashCommandAction::ResumeByArg {
                arg: args.to_string(),
                invocation,
            }),
            query_source: QuerySource::Prompt,
            model: None,
            effort: None,
            result_text: None,
        }
    }
}

/// The command row of a `type: 'local'` command, built before `call`
/// (CC `processSlashCommand.tsx:862`): `prepareUserContent({inputString,
/// precedingInputBlocks})`. `precedingInputBlocks` only comes from array
/// input (`processUserInput.ts:301-345`): print's local commands (`/compact`,
/// `/context`, `/cost`, `/advisor`, …) can get them; the REPL submits a
/// string, so there they are empty, and the pasted images
/// (`imageContentBlocks`) never reach this row. Its id is fresh, as CC's
/// `createUserMessage` mints it: the submitted id belongs to a prompt's own
/// message, not to a local command's row (so an SDK message id never lands
/// on it). The `uuid` parameter stays for the callers' shape.
pub(crate) fn local_command_input_row(
    command: &Command,
    args: &str,
    _uuid: Option<String>,
    preceding_input_blocks: &[UserContent],
) -> crate::types::message::UserMessage {
    local_text_command_input(&invocation(command, args), preceding_input_blocks)
}

pub(crate) fn call_compact(
    command: &Command,
    args: &str,
    uuid: Option<String>,
    context: &crate::tool::ToolUseContext,
    preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    ProcessUserInputBaseResult {
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        local_action: Some(SlashCommandAction::CompactConversation {
            custom_instructions: args.trim().to_string(),
            context: std::sync::Arc::new(context.clone()),
            invocation: invocation(command, args),
            user_message: local_command_input_row(command, args, uuid, preceding_input_blocks),
            synthetic_caveat_message: crate::utils::messages::create_synthetic_user_caveat_message(
            ),
        }),
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

/// Maps to: CC `commands/clear/clear.ts`. The rows come after the clear: the
/// REPL runs `clearConversation` and then the text result.
pub(crate) fn call_clear(
    command: &Command,
    args: &str,
    uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    ProcessUserInputBaseResult {
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        local_action: Some(SlashCommandAction::ClearConversation {
            user_message: local_command_input_row(command, args, uuid, preceding_input_blocks),
        }),
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

pub(crate) fn call_version(
    command: &Command,
    args: &str,
    uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    local_text_command_messages(
        local_command_input_row(command, args, uuid, preceding_input_blocks),
        Ok(product::VERSION.to_string()),
    )
}

/// Maps to: CC `commands/context/context.tsx#call`.
pub(crate) fn call_context(
    command: &Command,
    args: &str,
    uuid: Option<String>,
    context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    let _ = uuid;
    let invocation = invocation(command, args);
    ProcessUserInputBaseResult {
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        local_action: Some(SlashCommandAction::AnalyzeContext {
            request: commands::context::ContextCommandRequest::new(context),
            invocation,
        }),
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

/// Maps to: CC `commands/context/context-noninteractive.ts#call`.
pub(crate) fn call_context_noninteractive(
    command: &Command,
    args: &str,
    uuid: Option<String>,
    context: &crate::tool::ToolUseContext,
    preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    let request = commands::context::ContextCommandRequest::new(context);
    local_text_command_messages(
        local_command_input_row(command, args, uuid, preceding_input_blocks),
        Ok(commands::context::context_noninteractive::call(&request)),
    )
}

/// Maps to: CC `commands/plan/plan.tsx#call`.
pub(crate) fn call_plan(
    command: &Command,
    args: &str,
    uuid: Option<String>,
    context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    match commands::plan::plan::call(args, context) {
        // CC `plan.tsx:83-87`: `onDone('Enabled plan mode', { shouldQuery })`
        // and nothing else; the mode is already in the state.
        commands::plan::plan::PlanCall::Enabled {
            output,
            should_query,
        } => model_visible_local_command_result(
            uuid,
            commands::get_command_name(command),
            args,
            &output,
            should_query,
            None,
        ),
        commands::plan::plan::PlanCall::Inspect(request) => ProcessUserInputBaseResult {
            messages: Vec::new(),
            should_query: false,
            allowed_tools: None,
            local_action: Some(SlashCommandAction::InspectPlan {
                request,
                invocation: invocation(command, args),
            }),
            query_source: QuerySource::Prompt,
            model: None,
            effort: None,
            result_text: None,
        },
    }
}

/// Maps to: CC `commands/model/model.tsx:305-330` `call`.
pub(crate) fn call_model(
    command: &Command,
    args: &str,
    uuid: Option<String>,
    context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    let state = context.get_app_state();
    match commands::model::call(args, Some(&state)) {
        commands::model::ModelCall::Done(done) => {
            local_command_ui_done_messages(uuid, invocation(command, args), done)
        }
        // `SetModelAndClose` renders nothing; its onDone follows the async
        // validation.
        commands::model::ModelCall::SetModel(model) => open_local_command_ui(
            LocalCommandUi::SetModel { model },
            invocation(command, args),
        ),
        commands::model::ModelCall::Picker => {
            open_local_command_ui(LocalCommandUi::Model, invocation(command, args))
        }
    }
}

/// Maps to: CC `commands/sandbox-toggle/sandbox-toggle.tsx:17-125` `call`.
pub(crate) fn call_sandbox(
    command: &Command,
    args: &str,
    uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    match commands::sandbox::call(args) {
        // Every sandbox-toggle.tsx onDone, errors included, is `onDone(message)`.
        commands::sandbox::SandboxCall::Done(message) => local_command_ui_done_messages(
            uuid,
            invocation(command, args),
            crate::types::command::LocalCommandUiDone {
                result: Some(message),
                ..Default::default()
            },
        ),
        commands::sandbox::SandboxCall::Settings => {
            open_local_command_ui(LocalCommandUi::Sandbox, invocation(command, args))
        }
    }
}

/// Maps to: CC `commands/effort/effort.tsx#call` (`Zsm`).
pub(crate) fn call_effort(
    command: &Command,
    args: &str,
    uuid: Option<String>,
    context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    match commands::effort::effort::call(args, context) {
        commands::effort::effort::EffortCall::OpenPicker => open_local_command_ui(
            LocalCommandUi::Effort {
                args: None,
                has_conversation_messages: !context.messages.is_empty(),
            },
            invocation(command, args),
        ),
        commands::effort::effort::EffortCall::ConfirmArgs(value) => open_local_command_ui(
            LocalCommandUi::Effort {
                args: Some(value),
                has_conversation_messages: !context.messages.is_empty(),
            },
            invocation(command, args),
        ),
        // effort.tsx:138/:158/:171 `onDone(message)`.
        commands::effort::effort::EffortCall::Result(result) => local_command_ui_done_messages(
            uuid,
            invocation(command, args),
            crate::types::command::LocalCommandUiDone {
                result: Some(result.message),
                ..Default::default()
            },
        ),
    }
}

/// Maps to: CC `commands/vim/vim.ts:8-38::call`.
pub(crate) fn call_vim(
    command: &Command,
    args: &str,
    uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    // The command row before `call` (`:862`, `:872`).
    let user_message = local_command_input_row(command, args, uuid, preceding_input_blocks);
    // CC's `saveGlobalConfig` catches a failed locked save and saves again
    // unlocked (`utils/config.ts:834-865`), whose own failed write throws
    // out of `vim.ts`; the port's `save_global_config` returns that error,
    // which lands where CC's catch puts the thrown one (`:935-946`,
    // `String(e)`).
    let output = commands::vim::call()
        .map(|change| change.output)
        .map_err(|error| format!("Error: {error}"));
    local_text_command_messages(user_message, output)
}

pub(crate) fn call_terminal_setup(
    command: &Command,
    args: &str,
    _uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    ProcessUserInputBaseResult {
        local_action: Some(SlashCommandAction::SetupTerminal {
            invocation: invocation(command, args),
        }),
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

pub(crate) fn call_mcp(
    command: &Command,
    args: &str,
    _uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    open_local_command_ui(
        LocalCommandUi::Mcp {
            args: args.to_string(),
        },
        invocation(command, args),
    )
}

/// Maps to: CC `commands/copy/copy.tsx::call`.
pub(crate) fn call_copy(
    command: &Command,
    args: &str,
    uuid: Option<String>,
    context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    match crate::commands::copy::copy::call(&context.messages, args) {
        // copy.tsx:268/:278/:282 `onDone(...)`, all default.
        crate::commands::copy::copy::CopyCall::Output { text, .. } => {
            local_command_ui_done_messages(
                uuid,
                invocation(command, args),
                crate::types::command::LocalCommandUiDone {
                    result: Some(text),
                    ..Default::default()
                },
            )
        }
        crate::commands::copy::copy::CopyCall::Direct(content) => ProcessUserInputBaseResult {
            messages: Vec::new(),
            should_query: false,
            allowed_tools: None,
            local_action: Some(SlashCommandAction::CopyToClipboard {
                content,
                invocation: invocation(command, args),
            }),
            query_source: QuerySource::Prompt,
            model: None,
            effort: None,
            result_text: None,
        },
        crate::commands::copy::copy::CopyCall::Picker(data) => {
            open_local_command_ui(LocalCommandUi::Copy { data }, invocation(command, args))
        }
    }
}

/// Maps to: CC `commands/rename/rename.ts::call`.
pub(crate) fn call_rename(
    command: &Command,
    args: &str,
    uuid: Option<String>,
    context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    match crate::commands::rename::rename::call(context, args) {
        // CC rename.ts:27-30, 41-44, 82: each normal onDone requests
        // display:'system', including teammate rejection and no-context output.
        crate::commands::rename::RenameCall::Output {
            text,
            is_error: false,
        } => local_command_ui_done_messages(
            uuid,
            invocation(command, args),
            crate::types::command::LocalCommandUiDone {
                result: Some(text),
                display: Some(crate::types::command::CommandResultDisplay::System),
                ..Default::default()
            },
        ),
        crate::commands::rename::RenameCall::Output {
            text,
            is_error: true,
        } => {
            // CC processSlashCommand.tsx:844-858 catches failed local-JSX
            // calls, logs them and releases dispatch with no transcript rows.
            crate::utils::log::log_error(crate::utils::log::LogError::new(text));
            ProcessUserInputBaseResult {
                messages: Vec::new(),
                should_query: false,
                allowed_tools: None,
                local_action: None,
                query_source: QuerySource::Prompt,
                model: None,
                effort: None,
                result_text: None,
            }
        }
        crate::commands::rename::RenameCall::Generate(request) => ProcessUserInputBaseResult {
            messages: Vec::new(),
            should_query: false,
            allowed_tools: None,
            local_action: Some(SlashCommandAction::GenerateSessionName {
                request,
                invocation: invocation(command, args),
            }),
            query_source: QuerySource::Prompt,
            model: None,
            effort: None,
            result_text: None,
        },
    }
}

pub(crate) fn call_rewind(
    _command: &Command,
    _args: &str,
    _uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    ProcessUserInputBaseResult {
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        local_action: Some(SlashCommandAction::OpenMessageSelector),
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

pub(crate) fn call_exit(
    _command: &Command,
    _args: &str,
    _uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[UserContent],
) -> ProcessUserInputBaseResult {
    ProcessUserInputBaseResult {
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        local_action: Some(SlashCommandAction::Exit),
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

/// Maps to: CC `commands/init.ts:239-253::getPromptForCommand` through the
/// generic prompt-command transport in `processSlashCommand.tsx`.
pub(crate) fn call_init(
    _command: &Command,
    _args: &str,
    _context: &crate::tool::ToolUseContext,
) -> anyhow::Result<Vec<UserContent>> {
    Ok(vec![UserContent::Text(
        commands::init::get_prompt_for_command().to_string().into(),
    )])
}

pub(crate) fn call_skill_prompt(
    command: &Command,
    args: &str,
    context: &crate::tool::ToolUseContext,
) -> anyhow::Result<Vec<UserContent>> {
    let Some(skill) = command.prompt_command.as_ref() else {
        anyhow::bail!(
            "Command /{} has no loaded prompt implementation.",
            commands::get_command_name(command)
        );
    };
    let session_id = crate::bootstrap::state::get_session_id();
    Ok(vec![UserContent::Text(
        skill
            .get_prompt_for_command(Some(args), &session_id, context)?
            .into(),
    )])
}

pub fn process_slash_command(
    input: &str,
    uuid: Option<String>,
    registry: &[Command],
) -> ProcessUserInputBaseResult {
    process_slash_command_with_context(
        input,
        uuid,
        registry,
        &crate::tool::ToolUseContext::default(),
        Vec::new(),
        Vec::new(),
    )
}

/// Maps to: CC `processSlashCommand.tsx:389-…` `processSlashCommand`.
/// `preceding_input_blocks` are a block input's blocks before its command
/// text (`precedingInputBlocks`, `processUserInput.ts:337-344`), which the
/// command-input rows carry (`prepareUserContent`) — a `local` command's
/// through its `Command.call`. A local-JSX command's row — built when its UI
/// is done, or at dispatch for one that finishes at once (`/plan`, `/model`,
/// `/effort`, `/copy`, …) — stays text: only print submits blocks, and print
/// has no local-JSX command (see `local_command_ui_done_result`). A string
/// input has none.
pub fn process_slash_command_with_context(
    input: &str,
    uuid: Option<String>,
    registry: &[Command],
    context: &crate::tool::ToolUseContext,
    image_content_blocks: Vec<UserContent>,
    preceding_input_blocks: Vec<UserContent>,
) -> ProcessUserInputBaseResult {
    let mut result = process_slash_command_inner(
        input,
        uuid,
        registry,
        context,
        image_content_blocks,
        preceding_input_blocks,
    );
    prepend_local_command_caveat(&mut result);
    result
}

/// Maps to: CC `processSlashCommand.tsx:675-681` — the caveat is prepended at
/// the function's exits, under three exemptions:
///
/// ```text
/// messageShouldQuery || newMessages.every(isSystemLocalCommandMessage) || isCompactResult
///   ? newMessages
///   : [createSyntheticUserCaveatMessage(), ...newMessages]
/// ```
///
/// - `shouldQuery`: the command's output IS the turn's prompt, so it is not
///   "output the user produced on the side" — it is what they are asking.
/// - all-`local_command` system rows: UI-only, filtered before the API, so
///   there is nothing for the model to misread.
/// - a compact result: `isCompactResult` checks the FIRST message
///   (:670-673); compact "handles its own synthetic caveat ordering".
///
/// CC's other exits (:406, :448, :606) prepend unconditionally, and all three
/// satisfy these predicates anyway — `shouldQuery: false` with a non-system
/// first message — so one exit point reproduces every case.
pub(crate) fn prepend_local_command_caveat(result: &mut ProcessUserInputBaseResult) {
    let all_local_command_rows = result
        .messages
        .iter()
        .all(crate::utils::messages::is_system_local_command_message);
    let is_compact_result = result
        .messages
        .first()
        .is_some_and(crate::utils::messages::is_compact_boundary_row);
    if result.should_query || all_local_command_rows || is_compact_result {
        return;
    }
    let caveat = crate::utils::messages::create_synthetic_user_caveat_message();
    result.messages.insert(
        0,
        RenderableMessage {
            uuid: caveat.uuid.clone(),
            kind: RenderableMessageKind::User { message: caveat },
        },
    );
}

fn process_slash_command_inner(
    input: &str,
    uuid: Option<String>,
    registry: &[Command],
    context: &crate::tool::ToolUseContext,
    image_content_blocks: Vec<UserContent>,
    preceding_input_blocks: Vec<UserContent>,
) -> ProcessUserInputBaseResult {
    // CC `processSlashCommand.tsx:401-418`: input that does not parse as a
    // command is answered in place, without a query.
    let Some(parsed) = crate::utils::slash_command_parsing::parse_slash_command(input) else {
        return unanswered_slash_input_result(
            "Commands are in the form `/command [args]`".to_string(),
            None,
            preceding_input_blocks,
        );
    };

    // CC processSlashCommand.tsx:429 passes the exact parsed name to
    // hasCommand over a list that holds enabled commands only
    // (`getCommands`, `commands.ts:483-485`), so the lookup runs over the
    // enabled ones.
    let registry_name = parsed.name.as_str();
    let Some(command) = registry.iter().find(|command| {
        commands::is_command_enabled(command)
            && commands::find_command(registry_name, std::slice::from_ref(*command)).is_some()
    }) else {
        // `:427-490`: a name that looks like a command and is not a path
        // under `/` is an unknown skill; anything else is a prompt.
        let is_file_path = crate::utils::fs_operations::get_fs_implementation()
            .stat_sync(std::path::Path::new(&format!("/{}", parsed.name)))
            .is_ok();
        if looks_like_command(&parsed.name) && !is_file_path {
            return unanswered_slash_input_result(
                format!("Unknown skill: {}", parsed.name),
                // gh-32591: the args survive as a UI-only warning.
                (!parsed.args.is_empty())
                    .then(|| format!("Args from unknown skill: {}", parsed.args)),
                preceding_input_blocks,
            );
        }
        return ProcessUserInputBaseResult {
            messages: vec![RenderableMessage::user_blocks(
                next_id(uuid),
                crate::utils::messages::prepare_user_content(
                    input.to_string(),
                    preceding_input_blocks,
                ),
            )],
            should_query: true,
            allowed_tools: None,
            local_action: None,
            query_source: QuerySource::Prompt,
            model: None,
            effort: None,
            result_text: None,
        };
    };

    // CC `:712-727`: a skill only the model may invoke is refused, without
    // a query.
    if !command.user_invocable {
        return ProcessUserInputBaseResult {
            messages: vec![
                RenderableMessage::user_blocks(
                    Uuid::new_v4().to_string(),
                    crate::utils::messages::prepare_user_content(
                        format!("/{}", parsed.name),
                        preceding_input_blocks,
                    ),
                ),
                RenderableMessage::user(
                    Uuid::new_v4().to_string(),
                    format!(
                        "This skill can only be invoked by Claude, not directly by users. Ask Claude to use the \"{}\" skill for you.",
                        parsed.name
                    ),
                ),
            ],
            should_query: false,
            allowed_tools: None,
            local_action: None,
            query_source: QuerySource::Prompt,
            model: None,
            effort: None,
            result_text: None,
        };
    }

    // CC :507-510 forwards parsedArgs without a second trim.
    let args = parsed.args.as_str();
    if command.kind == CommandKind::Prompt {
        return get_messages_for_prompt_slash_command(
            command,
            args,
            context,
            preceding_input_blocks.clone(),
            image_content_blocks,
            uuid.clone(),
        )
        // CC :989-1003: `<local-command-stderr>String(e)`. Most prompt
        // builders throw plain `Error`s (a skill's malformed shell
        // substitution is `MalformedCommandError`, which keeps the `Error`
        // name); a bad argument name's `new RegExp` is a `SyntaxError` the
        // port does not name (LOCAL_COMMAND_OUTPUT_CENSUS §13).
        .unwrap_or_else(|error| {
            local_command_result(
                uuid,
                commands::get_command_name(command),
                args,
                crate::utils::errors::js_error_string(&error),
                true,
                None,
                preceding_input_blocks,
            )
        });
    }
    // CC :969 hands `imageContentBlocks` to prompt commands only. A local
    // command's row is its input text after `precedingInputBlocks`
    // (`:862-867`; see `local_command_input_row`); CC's local-JSX rows carry
    // them too (`:793-798`), the port's stay text, as print has no local-JSX
    // command.
    if let Some(call) = command.call {
        return call(command, args, uuid, context, &preceding_input_blocks);
    }

    let kind = match command.kind {
        CommandKind::Prompt => "prompt slash command",
        CommandKind::Local => "local command",
        CommandKind::LocalUi => "local command UI",
    };
    warning_result(format!(
        "Command /{} is registered as a {kind}, but its execution is not wired.",
        commands::get_command_name(command)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::declared_commands_for_tests;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{
        AudienceOverrideGuard, EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK, audience_tests,
    };

    fn get_commands() -> &'static [Command] {
        static COMMANDS: std::sync::LazyLock<Vec<Command>> =
            std::sync::LazyLock::new(declared_commands_for_tests);
        &COMMANDS
    }

    /// CC prepends `createSyntheticUserCaveatMessage()` at the slash-command
    /// exits (processSlashCommand.tsx:606,681), so a command's own rows start
    /// after it. Tests address those rows, not the envelope.
    fn rows_after_caveat(result: &ProcessUserInputBaseResult) -> &[RenderableMessage] {
        let is_caveat = result.messages.first().is_some_and(|row| {
            matches!(
                &row.kind,
                RenderableMessageKind::User { message }
                    if matches!(
                        message.first_content_block(),
                        Some(crate::types::message::UserContent::MetaText(text))
                            if text.starts_with(&format!(
                                "<{}>",
                                crate::constants::xml::LOCAL_COMMAND_CAVEAT_TAG
                            ))
                    )
            )
        });
        if is_caveat {
            &result.messages[1..]
        } else {
            &result.messages
        }
    }

    /// User rows carry the wire text; local command output is the full
    /// `<local-command-stdout>`/`<local-command-stderr>` string
    /// (CC utils/messages.ts:598 shape). Returns it verbatim so tests pin the
    /// wire shape, tags included.
    fn local_output(result: &ProcessUserInputBaseResult) -> &str {
        match &rows_after_caveat(result)[1].kind {
            // A `type: 'local'` text result (`:924-946`).
            RenderableMessageKind::System(SystemMessage::LocalCommand { content, .. }) => content,
            _ => user_text(&rows_after_caveat(result)[1]),
        }
    }

    /// Reads the row's Text block the way the renderer does
    /// (CC `Message.tsx:284` text branch).
    fn user_text(message: &RenderableMessage) -> &str {
        match &message.kind {
            RenderableMessageKind::User { message } => match message.first_content_block() {
                Some(crate::types::message::UserContent::Text(text)) => text,
                other => panic!("expected user text block, got {other:?}"),
            },
            other => panic!("expected user row, got {other:?}"),
        }
    }

    /// Exercises real descriptors through the same dispatcher used by REPL.
    /// Every result is local data; even /review only constructs its prompt here.
    #[test]
    fn tui_completed_commands_reach_registered_actions_and_prompt_without_model_io() {
        let context = crate::tool::ToolUseContext::default();
        for input in ["/tasks", "/bashes"] {
            let result = process_slash_command_with_context(
                input,
                None,
                get_commands(),
                &context,
                Vec::new(),
                Vec::new(),
            );
            assert!(!result.should_query);
            assert!(result.messages.is_empty());
            assert!(
                matches!(result.local_action,
                    Some(SlashCommandAction::OpenLocalCommandUi {
                        command: LocalCommandUi::Tasks { context: actual }, invocation,
                    }) if *actual == context && invocation == SlashCommandInvocation::new("tasks", "")
                ),
                "{input}"
            );
        }

        let add_dir = process_slash_command("/add-dir  /tmp/extra", None, get_commands());
        assert!(!add_dir.should_query);
        assert!(add_dir.messages.is_empty());
        assert_eq!(
            add_dir.local_action,
            Some(SlashCommandAction::OpenLocalCommandUi {
                command: LocalCommandUi::AddDir {
                    args: " /tmp/extra".to_string()
                },
                invocation: SlashCommandInvocation::new("add-dir", " /tmp/extra"),
            })
        );

        for (input, expected_args) in [
            ("/color green", "green"),
            ("\u{feff}/color \u{85}green\u{feff}", "\u{85}green"),
            ("/color   GREEN", "  GREEN"),
        ] {
            let result = process_slash_command_with_context(
                input,
                None,
                get_commands(),
                &context,
                Vec::new(),
                Vec::new(),
            );
            assert!(!result.should_query);
            assert!(result.messages.is_empty());
            assert!(
                matches!(result.local_action,
                    Some(SlashCommandAction::SetSessionColor { args, context: actual, invocation })
                        if args == expected_args && *actual == context
                            && invocation == SlashCommandInvocation::new("color", expected_args)
                ),
                "{input:?}"
            );
        }

        let output_style = commands::find_command("output-style", get_commands()).unwrap();
        assert!(output_style.is_hidden);
        let result = process_slash_command("/output-style", None, get_commands());
        assert!(!result.should_query);
        assert!(result.local_action.is_none());
        assert_eq!(result.messages.len(), 2);
        assert!(
            result
                .messages
                .iter()
                .all(crate::utils::messages::is_system_local_command_message)
        );

        let review = process_slash_command("/review 42", None, get_commands());
        assert!(review.should_query);
        assert!(review.local_action.is_none());
        assert!(
            review.messages.iter().any(|row| match &row.kind {
                RenderableMessageKind::User { message } =>
                    message.content.iter().any(|block| matches!(
                        block, UserContent::Text(text) | UserContent::MetaText(text)
                            if text == &crate::commands::review::local_review_prompt("42")
                    )),
                _ => false,
            }),
            "registered review must produce its real local prompt"
        );
    }

    #[test]
    fn dispatch_preserves_official_case_sensitive_command_matching() {
        // CC commands.ts:688-700 compares name/display name/aliases exactly.
        let mut command = crate::commands::color::command();
        command.name = "MiXeD".into();
        let registry = vec![command];
        let accepted = process_slash_command("/MiXeD  green", None, &registry);
        assert!(matches!(accepted.local_action,
            Some(SlashCommandAction::SetSessionColor { args, invocation, .. })
                if args == " green" && invocation.command_name == "MiXeD"
        ));
        let rejected = process_slash_command("/mixed green", None, &registry);
        assert!(rejected.local_action.is_none());
        assert!(!rejected.should_query);
    }

    #[test]
    fn prompt_messages_matches_official_allowed_tools_transport() {
        let command = Command::from_skill(crate::skills::load_skills_dir::SkillCommand {
            name: "review".to_string(),
            display_name: None,
            description: "Review".to_string(),
            has_user_specified_description: true,
            markdown_content: "Review the code".to_string(),
            content_length: 15,
            allowed_tools: vec!["Read(/repo/**)".to_string(), "Grep".to_string()],
            argument_hint: None,
            argument_names: Vec::new(),
            when_to_use: None,
            version: None,
            model: None,
            effort: None,
            disable_model_invocation: false,
            user_invocable: true,
            execution_context: crate::skills::load_skills_dir::SkillExecutionContext::Inline,
            agent: None,
            shell: None,
            hooks: None,
            paths: None,
            source: crate::skills::load_skills_dir::SkillSource::ProjectSettings,
            loaded_from: crate::skills::load_skills_dir::SkillLoadedFrom::Skills,
            skill_root: None,
            file_path: std::path::PathBuf::from("SKILL.md"),
        });
        assert_eq!(
            command.allowed_tools,
            command.prompt_command.as_ref().unwrap().allowed_tools
        );

        let result = get_messages_for_prompt_slash_command(
            &command,
            "",
            &crate::tool::ToolUseContext::default(),
            Vec::new(),
            Vec::new(),
            None,
        )
        .unwrap();

        assert_eq!(
            result.allowed_tools,
            Some(vec!["Read(/repo/**)".to_string(), "Grep".to_string()])
        );
        // CC processSlashCommand.tsx:1247-1251: the same rules travel on the
        // persisted command_permissions attachment, including empty lists.
        assert!(matches!(&result.messages[2].kind,
            RenderableMessageKind::Attachment(crate::utils::attachments::Attachment::CommandPermissions {
                allowed_tools, model: None,
            }) if allowed_tools == &vec!["Read(/repo/**)".to_string(), "Grep".to_string()]
        ));
    }

    #[test]
    fn builtin_prompt_matches_official_command_allowed_tools_transport() {
        let mut command = crate::commands::statusline::command();
        // The generic command owns these grants even without a captured skill.
        assert!(command.prompt_command.is_none());
        for (declared, expected) in [
            (
                vec!["Agent", "Read(~/**)", "Edit(~/.claude/settings.json)"],
                vec!["Agent", "Read(~/**)", "Edit(~/.claude/settings.json)"],
            ),
            (
                vec!["Read,Grep", "Bash(echo hi)"],
                vec!["Read", "Grep", "Bash(echo hi)"],
            ),
            (vec![], vec![]),
        ] {
            command.allowed_tools = declared.into_iter().map(str::to_string).collect();
            let expected = expected.into_iter().map(str::to_string).collect::<Vec<_>>();
            let result = process_slash_command_with_context(
                "/statusline use model and cwd",
                Some("statusline-invocation".into()),
                &[command.clone()],
                &crate::tool::ToolUseContext::default(),
                Vec::new(),
                Vec::new(),
            );
            assert!(result.should_query);
            assert!(result.local_action.is_none());
            assert_eq!(result.messages.len(), 3);
            assert_eq!(result.messages[0].uuid, "statusline-invocation");
            assert!(matches!(&result.messages[0].kind,
                RenderableMessageKind::User { message }
                    if message.content == vec![UserContent::Text(
                        "<command-message>statusline</command-message>\n<command-name>/statusline</command-name>\n<command-args>use model and cwd</command-args>".into()
                    )]
            ));
            assert!(matches!(&result.messages[1].kind,
                RenderableMessageKind::User { message }
                    if message.content == vec![UserContent::MetaText(
                        "Create an Agent with subagent_type \"statusline-setup\" and the prompt \"use model and cwd\"".into()
                    )]
            ));
            assert_eq!(result.allowed_tools, Some(expected.clone()));
            assert!(matches!(&result.messages[2].kind,
                RenderableMessageKind::Attachment(crate::utils::attachments::Attachment::CommandPermissions {
                    allowed_tools, model: None,
                }) if allowed_tools == &expected
            ));
        }
    }

    #[test]
    fn prompt_failure_matches_official_no_invocation_or_meta_payload() {
        // CC processSlashCommand.tsx:1170 throws before :1172-1253's hooks,
        // invocation, image/meta message and command_permissions construction.
        let agent = "failed-prompt-command-agent";
        crate::bootstrap::state::clear_invoked_skills_for_agent(agent);
        let mut command = commands::find_command("init", get_commands())
            .unwrap()
            .clone();
        command.get_prompt_for_command = Some(|_, _, _| anyhow::bail!("fixture prompt failure"));
        let mut context = crate::tool::ToolUseContext::default();
        context.agent_id = Some(agent.to_string());
        let failure =
            process_prompt_slash_command("init", "", &[command.clone()], &context, Vec::new())
                .unwrap_err();
        assert_eq!(failure.to_string(), "fixture prompt failure");
        let result = process_slash_command_with_context(
            "/init",
            None,
            &[command],
            &context,
            vec![UserContent::Image {
                media_type: "image/png".into(),
                data: "ignored".into(),
            }],
            Vec::new(),
        );
        assert!(!result.should_query);
        // CC :989-1003: the command row and `<local-command-stderr>String(e)`
        // (an `Error` keeps its `Error: ` prefix); the exit prepends the
        // caveat (:675-681).
        let row_text = |row: &RenderableMessage| match &row.kind {
            RenderableMessageKind::User { message } => match message.first_content_block() {
                Some(UserContent::Text(text) | UserContent::MetaText(text)) => text.clone(),
                other => panic!("expected a text block, got {other:?}"),
            },
            other => panic!("expected a user row, got {other:?}"),
        };
        let caveat = crate::utils::messages::create_synthetic_user_caveat_message();
        let caveat_text = match caveat.first_content_block() {
            Some(UserContent::Text(text) | UserContent::MetaText(text)) => text.text.clone(),
            other => panic!("caveat text, got {other:?}"),
        };
        assert_eq!(
            result.messages.iter().map(row_text).collect::<Vec<_>>(),
            vec![
                caveat_text,
                format_command_input_tags("init", ""),
                "<local-command-stderr>Error: fixture prompt failure</local-command-stderr>"
                    .to_string(),
            ]
        );
        assert!(crate::bootstrap::state::get_invoked_skills_for_agent(Some(agent)).is_empty());
        let rows = rows_after_caveat(&result);
        assert!(
            !rows
                .iter()
                .any(|row| matches!(&row.kind, RenderableMessageKind::Attachment(_)))
        );
        assert!(!rows.iter().any(|row| matches!(&row.kind,
            RenderableMessageKind::User { message }
                if message.content.iter().any(|block| !matches!(block, UserContent::Text(_)))
        )));
    }

    #[test]
    fn prompt_callback_matches_official_generic_entry_without_user_dispatch_gate() {
        let mut command = commands::find_command("init", get_commands())
            .unwrap()
            .clone();
        command.name = "callback-probe".into();
        command.is_enabled = Some(|| false);
        command.get_prompt_for_command = Some(|_, args, _| {
            Ok(vec![UserContent::Text(
                format!("Loaded {args}; preserve <command-message> in prompt content").into(),
            )])
        });
        let mut context = crate::tool::ToolUseContext::default();
        context.agent_id = Some(format!("callback-probe-{}", Uuid::new_v4()));
        let result = process_prompt_slash_command(
            "callback-probe",
            "payload",
            &[command],
            &context,
            Vec::new(),
        )
        .unwrap();
        assert!(result.should_query);
        assert_eq!(result.messages.len(), 3);
        assert_eq!(
            user_text(&result.messages[0]),
            "<command-message>callback-probe</command-message>\n<command-name>/callback-probe</command-name>\n<command-args>payload</command-args>"
        );
        assert!(
            matches!(&result.messages[1].kind, RenderableMessageKind::User { message }
            if matches!(message.content.as_slice(), [UserContent::MetaText(text)]
                if text == "Loaded payload; preserve <command-message> in prompt content"))
        );
        assert_eq!(
            crate::bootstrap::state::get_invoked_skills_for_agent(context.agent_id.as_deref())
                .len(),
            1
        );
        crate::bootstrap::state::clear_invoked_skills_for_agent(
            context.agent_id.as_deref().unwrap(),
        );
    }

    #[test]
    fn mcp_prompt_slash_command_result_matches_official_command_plus_prompt_shape() {
        let command = crate::services::mcp::client::mcp_command_for_test(
            "docs",
            "summarize",
            Some("Summarize docs"),
            &["path"],
        );
        let result = mcp_prompt_slash_command_result(
            Some("cmd-1".to_string()),
            &command,
            "README.md",
            &[
                serde_json::json!({"type":"text","text":"Read README.md"}),
                serde_json::json!({"type":"text","text":"Summarize key points"}),
            ],
            Vec::new(),
        );

        // CC `processSlashCommand.tsx:1228-1253`: the loading metadata under
        // the submitted id, the server's blocks as one meta message, then the
        // command's permissions.
        assert!(result.should_query);
        assert!(result.local_action.is_none());
        assert_eq!(result.messages.len(), 3);
        assert_eq!(result.messages[0].uuid, "cmd-1");
        assert_eq!(
            user_text(&result.messages[0]),
            "<command-message>mcp__docs__summarize</command-message>\n<command-name>/mcp__docs__summarize</command-name>\n<command-args>README.md</command-args>"
        );
        let RenderableMessageKind::User { message } = &result.messages[1].kind else {
            panic!("expected the prompt message");
        };
        assert_eq!(
            message.content,
            vec![
                crate::types::message::UserContent::MetaText("Read README.md".to_string().into()),
                crate::types::message::UserContent::MetaText(
                    "Summarize key points".to_string().into()
                ),
            ]
        );
        assert!(matches!(
            &result.messages[2].kind,
            RenderableMessageKind::Attachment(
                crate::utils::attachments::Attachment::CommandPermissions { allowed_tools, model: None }
            ) if allowed_tools.is_empty()
        ));
        assert_eq!(result.allowed_tools, Some(Vec::new()));
    }

    #[test]
    fn mcp_prompt_slash_command_error_result_matches_official_stderr_shape() {
        let command = crate::services::mcp::client::mcp_command_for_test(
            "docs",
            "summarize",
            Some("Summarize docs"),
            &["path"],
        );
        // The most common failure: the server cannot be reached
        // (`client.ts:1697-1701`).
        let result = mcp_prompt_slash_command_error_result(
            Some("cmd-1".to_string()),
            &command,
            "README.md",
            &anyhow::Error::new(crate::utils::errors::TelemetrySafeError::new(
                "MCP server \"docs\" is not connected",
            )),
            Vec::new(),
        );

        assert!(!result.should_query);
        assert!(result.local_action.is_none());
        // CC :989-1003 with the exit's caveat (:675-681). The command row is
        // `formatCommandInput`, so the command's user-facing name.
        let row_text = |row: &RenderableMessage| match &row.kind {
            RenderableMessageKind::User { message } => match message.first_content_block() {
                Some(UserContent::Text(text) | UserContent::MetaText(text)) => text.clone(),
                other => panic!("expected a text block, got {other:?}"),
            },
            other => panic!("expected a user row, got {other:?}"),
        };
        let caveat = crate::utils::messages::create_synthetic_user_caveat_message();
        let caveat_text = match caveat.first_content_block() {
            Some(UserContent::Text(text) | UserContent::MetaText(text)) => text.text.clone(),
            other => panic!("caveat text, got {other:?}"),
        };
        assert_eq!(
            result.messages.iter().map(row_text).collect::<Vec<_>>(),
            vec![
                caveat_text,
                "<command-name>/docs:summarize (MCP)</command-name>\n            <command-message>docs:summarize (MCP)</command-message>\n            <command-args>README.md</command-args>".to_string(),
                "<local-command-stderr>TelemetrySafeError: MCP server \"docs\" is not connected</local-command-stderr>".to_string(),
            ]
        );
    }

    /// An MCP prompt is a prompt command (`:1212-1215`, `:974-1003`): a
    /// block input's blocks before its command text lead the prompt's meta
    /// message, and the catch's command row.
    #[test]
    fn mcp_prompt_results_carry_preceding_input_blocks_like_official() {
        let command = crate::services::mcp::client::mcp_command_for_test(
            "docs",
            "summarize",
            Some("Summarize docs"),
            &["path"],
        );
        let document = serde_json::json!({"type": "document",
            "source": {"type": "url", "url": "https://e.invalid/a.pdf"}});
        let preceding = vec![UserContent::RawBlock {
            block: document.clone(),
            is_meta: false,
        }];
        let result = mcp_prompt_slash_command_result(
            Some("cmd-1".to_string()),
            &command,
            "README.md",
            &[serde_json::json!({"type": "text", "text": "Read README.md"})],
            preceding.clone(),
        );
        assert!(matches!(
            &result.messages[1].kind,
            RenderableMessageKind::User { message } if matches!(
                message.content.as_slice(),
                [
                    UserContent::RawBlock { block, is_meta: true },
                    UserContent::MetaText(text),
                ] if *block == document && text == "Read README.md"
            )
        ));

        let failed = mcp_prompt_slash_command_error_result(
            Some("cmd-1".to_string()),
            &command,
            "README.md",
            &anyhow::anyhow!("down"),
            preceding,
        );
        assert!(matches!(
            &rows_after_caveat(&failed)[0].kind,
            RenderableMessageKind::User { message } if matches!(
                message.content.as_slice(),
                [UserContent::RawBlock { block, is_meta: false }, UserContent::Text(text)]
                    if *block == document && text.starts_with("<command-name>/docs:summarize")
            )
        ));
    }

    #[test]
    fn process_slash_command_recognizes_local_command_ui() {
        let result = process_slash_command("/config", Some("cmd-1".to_string()), get_commands());

        assert!(!result.should_query);
        assert!(result.messages.is_empty());
        assert_eq!(
            result.local_action,
            Some(SlashCommandAction::OpenLocalCommandUi {
                command: LocalCommandUi::Settings {
                    default_tab: LocalSettingsTab::Config,
                    has_assistant_messages: false,
                    is_connected_to_ide: false,
                },
                invocation: SlashCommandInvocation::new("config", ""),
            })
        );
    }

    #[test]
    fn process_slash_command_usage_opens_settings_usage_tab() {
        let result = process_slash_command("/usage", Some("cmd-1".to_string()), get_commands());

        assert!(!result.should_query);
        assert_eq!(
            result.local_action,
            Some(SlashCommandAction::OpenLocalCommandUi {
                command: LocalCommandUi::Settings {
                    default_tab: LocalSettingsTab::Usage,
                    has_assistant_messages: false,
                    is_connected_to_ide: false,
                },
                invocation: SlashCommandInvocation::new("usage", ""),
            })
        );
    }

    #[test]
    fn process_slash_command_status_opens_settings_status_tab() {
        let result = process_slash_command("/status", Some("cmd-1".to_string()), get_commands());

        assert!(!result.should_query);
        assert_eq!(
            result.local_action,
            Some(SlashCommandAction::OpenLocalCommandUi {
                command: LocalCommandUi::Settings {
                    default_tab: LocalSettingsTab::Status,
                    has_assistant_messages: false,
                    is_connected_to_ide: false,
                },
                invocation: SlashCommandInvocation::new("status", ""),
            })
        );
    }

    /// CC `Config.tsx:1597` asks `context.messages.some(m => m.type ===
    /// 'assistant')` and `:295-297` `hasAccessToIDEExtensionDiffFeature(
    /// context.options.mcpClients)`; each Settings command reads both from
    /// its own context.
    #[test]
    fn settings_commands_carry_assistant_messages_and_the_ide_from_the_context() {
        let context = |reply: bool, ide: bool| {
            let messages = if reply {
                vec![crate::types::message::Message::Assistant(
                    crate::utils::messages::create_assistant_message("hi".to_string()),
                )]
            } else {
                Vec::new()
            };
            let mut context = crate::tool::ToolUseContext::default().with_messages(messages);
            if ide {
                context.mcp_clients = vec![
                    crate::services::mcp::types::McpServerConnection::connected_for_test(
                        "ide",
                        crate::services::mcp::types::ScopedMcpServerConfig::stdio_for_test("ide"),
                    ),
                ];
            }
            context
        };
        // Each flag on without the other, so neither can stand in for it.
        for (reply, ide) in [(true, false), (false, true)] {
            let context = context(reply, ide);
            for (input, tab) in [
                ("/config", LocalSettingsTab::Config),
                ("/status", LocalSettingsTab::Status),
                ("/usage", LocalSettingsTab::Usage),
            ] {
                let result = process_slash_command_with_context(
                    input,
                    Some("cmd-1".to_string()),
                    get_commands(),
                    &context,
                    Vec::new(),
                    Vec::new(),
                );
                match result.local_action {
                    Some(SlashCommandAction::OpenLocalCommandUi {
                        command:
                            LocalCommandUi::Settings {
                                default_tab,
                                has_assistant_messages,
                                is_connected_to_ide,
                            },
                        ..
                    }) => {
                        assert_eq!(default_tab, tab, "{input}");
                        assert_eq!(has_assistant_messages, reply, "{input}");
                        assert_eq!(is_connected_to_ide, ide, "{input}");
                    }
                    other => panic!("{input}: {other:?}"),
                }
            }
        }
    }

    #[test]
    fn process_slash_command_recognizes_resume_arg_action() {
        let result = process_slash_command(
            "/continue abc123",
            Some("cmd-1".to_string()),
            get_commands(),
        );

        assert!(!result.should_query);
        assert_eq!(
            result.local_action,
            Some(SlashCommandAction::ResumeByArg {
                arg: "abc123".to_string(),
                invocation: SlashCommandInvocation::new("resume", "abc123"),
            })
        );
    }

    #[test]
    fn process_slash_command_rewind_opens_message_selector_like_official() {
        // Maps to: CC commands/rewind/rewind.ts — openMessageSelector + skip.
        let result = process_slash_command("/rewind", Some("cmd-r".to_string()), get_commands());

        assert!(!result.should_query);
        assert!(result.messages.is_empty(), "skip appends no messages");
        assert_eq!(
            result.local_action,
            Some(SlashCommandAction::OpenMessageSelector)
        );
    }

    /// CC `processSlashCommand.tsx:443-470`: the caveat, the answer as a
    /// user row of its own (not the submitted uuid), the args as a UI-only
    /// warning, and the answer as the result text.
    #[test]
    fn process_slash_command_unknown_is_an_unknown_skill_like_official() {
        let result = process_slash_command(
            "/does-not-exist abc",
            Some("u1".to_string()),
            get_commands(),
        );

        assert!(!result.should_query);
        assert!(result.local_action.is_none());
        let rows = rows_after_caveat(&result);
        assert_ne!(rows[0].uuid, "u1");
        assert_eq!(user_text(&rows[0]), "Unknown skill: does-not-exist");
        assert!(matches!(
            &rows[1].kind,
            RenderableMessageKind::System(SystemMessage::Informational { content, .. })
                if content == "Args from unknown skill: abc"
        ));
        assert_eq!(rows.len(), 2);
        assert_eq!(
            result.result_text.as_deref(),
            Some("Unknown skill: does-not-exist")
        );
    }

    /// CC `processSlashCommand.tsx:710-728`: a skill only the model may invoke
    /// is refused without a query and without a result text.
    #[test]
    fn process_slash_command_refuses_a_model_only_skill_like_official() {
        let mut hidden = get_commands()[0].clone();
        hidden.name = std::borrow::Cow::Borrowed("hidden");
        hidden.aliases.clear();
        hidden.user_invocable = false;

        let result = process_slash_command("/hidden arg", Some("u1".to_string()), &[hidden]);

        assert!(!result.should_query);
        assert_eq!(result.result_text, None);
        let rows = rows_after_caveat(&result);
        assert_eq!(rows.len(), 2);
        assert_eq!(user_text(&rows[0]), "/hidden");
        assert_eq!(
            user_text(&rows[1]),
            "This skill can only be invoked by Claude, not directly by users. Ask Claude to use the \"hidden\" skill for you."
        );
    }

    /// The same refusal for the bundled keybindings-help, which only the
    /// model invokes (`skills/bundled/keybindings.ts:298`).
    #[test]
    fn process_slash_command_refuses_keybindings_help_like_official() {
        crate::skills::bundled::keybindings::register_keybindings_skill();
        let commands = crate::skills::bundled_skills::get_bundled_skills();

        let result = process_slash_command("/keybindings-help", Some("u1".to_string()), &commands);

        assert!(!result.should_query);
        assert_eq!(result.result_text, None);
        let rows = rows_after_caveat(&result);
        assert_eq!(rows.len(), 2);
        assert_eq!(user_text(&rows[0]), "/keybindings-help");
        assert_eq!(
            user_text(&rows[1]),
            "This skill can only be invoked by Claude, not directly by users. Ask Claude to use the \"keybindings-help\" skill for you."
        );
    }

    /// `:443-490`: without args there is no warning; a name that is not
    /// command-shaped, or that names a path under `/`, is a prompt.
    #[test]
    fn process_slash_command_routes_unknown_names_like_official() {
        let bare = process_slash_command("/does-not-exist", None, get_commands());
        assert_eq!(rows_after_caveat(&bare).len(), 1);

        let mut inputs = vec!["/a.b explain"];
        if cfg!(unix) {
            inputs.push("/tmp explain this");
        }
        for input in inputs {
            let result = process_slash_command(input, Some("u2".to_string()), get_commands());
            assert!(result.should_query, "{input}");
            assert_eq!(result.messages.len(), 1, "{input}");
            assert_eq!(result.messages[0].uuid, "u2");
            assert_eq!(user_text(&result.messages[0]), input);
            assert_eq!(result.result_text, None);
        }

        let unparsed = process_slash_command("/", None, get_commands());
        assert!(!unparsed.should_query);
        assert_eq!(
            unparsed.result_text.as_deref(),
            Some("Commands are in the form `/command [args]`")
        );
    }

    /// CC `prepareUserContent` (`messages.ts:525-543`) at each command-input
    /// row of the dispatch (`processSlashCommand.tsx:401-418`, `:443-490`,
    /// `:712-727`, `:974-1003`) and the prompt command's main message
    /// (`:1212-1215`, images, then the preceding blocks, then the prompt): a
    /// block input's blocks before its command text come first.
    #[test]
    fn preceding_input_blocks_lead_the_command_rows_like_official() {
        let document = serde_json::json!({"type": "document",
            "source": {"type": "url", "url": "https://e.invalid/a.pdf"}});
        let preceding = || {
            vec![UserContent::RawBlock {
                block: document.clone(),
                is_meta: false,
            }]
        };
        let content = |row: &RenderableMessage| match &row.kind {
            RenderableMessageKind::User { message } => message.content.clone(),
            other => panic!("expected a user row, got {other:?}"),
        };
        let led = |text: &str| {
            let mut blocks = preceding();
            blocks.push(UserContent::Text(text.to_string().into()));
            blocks
        };
        let context = crate::tool::ToolUseContext::default();
        let dispatch = |input: &str, registry: &[Command], images: Vec<UserContent>| {
            process_slash_command_with_context(
                input,
                Some("u1".to_string()),
                registry,
                &context,
                images,
                preceding(),
            )
        };

        let unparsed = dispatch("/", get_commands(), Vec::new());
        assert_eq!(
            content(&rows_after_caveat(&unparsed)[0]),
            led("Commands are in the form `/command [args]`")
        );
        let unknown = dispatch("/does-not-exist", get_commands(), Vec::new());
        assert_eq!(
            content(&rows_after_caveat(&unknown)[0]),
            led("Unknown skill: does-not-exist")
        );
        let path_like = dispatch("/a.b explain", get_commands(), Vec::new());
        assert!(path_like.should_query);
        assert_eq!(path_like.messages[0].uuid, "u1");
        assert_eq!(content(&path_like.messages[0]), led("/a.b explain"));

        let mut hidden = get_commands()[0].clone();
        hidden.name = std::borrow::Cow::Borrowed("hidden");
        hidden.aliases.clear();
        hidden.user_invocable = false;
        let refused = dispatch("/hidden", &[hidden], Vec::new());
        assert_eq!(content(&rows_after_caveat(&refused)[0]), led("/hidden"));

        let image = UserContent::Image {
            media_type: "image/png".into(),
            data: "AAAA".into(),
        };
        let init = commands::find_command("init", get_commands())
            .unwrap()
            .clone();
        let prompt = dispatch("/init", &[init.clone()], vec![image]);
        assert!(prompt.should_query);
        let main = content(&prompt.messages[1]);
        assert!(
            matches!(
                main.as_slice(),
                [
                    UserContent::MetaImage { data, .. },
                    UserContent::RawBlock { block, is_meta: true },
                    UserContent::MetaText(_),
                    ..
                ] if data == "AAAA" && *block == document
            ),
            "{main:?}"
        );

        let mut failing = init;
        failing.get_prompt_for_command = Some(|_, _, _| anyhow::bail!("fixture prompt failure"));
        let failed = dispatch("/init", &[failing], Vec::new());
        assert_eq!(
            content(&rows_after_caveat(&failed)[0]),
            led(&format_command_input_tags("init", ""))
        );
    }

    /// A prompt command puts the blocks before its name into its meta message
    /// as they are (`processSlashCommand.tsx:1212-1215`, `:1242-1245`): a
    /// text block keeps its other keys there, now meta.
    #[test]
    fn a_prompt_command_s_meta_message_keeps_a_preceding_text_block_s_keys_like_official() {
        let keyed = crate::types::message::TextBlockParam::with_block_keys(
            "before".to_string(),
            serde_json::json!({"cache_control": {"type": "ephemeral"}})
                .as_object()
                .unwrap(),
        );
        let init = commands::find_command("init", get_commands())
            .unwrap()
            .clone();
        let prompt = process_slash_command_with_context(
            "/init",
            Some("u1".to_string()),
            &[init],
            &crate::tool::ToolUseContext::default(),
            Vec::new(),
            vec![UserContent::Text(keyed.clone())],
        );
        assert!(prompt.should_query);
        let RenderableMessageKind::User { message } = &prompt.messages[1].kind else {
            panic!("{:?}", prompt.messages[1]);
        };
        assert_eq!(message.content.first(), Some(&UserContent::MetaText(keyed)));
    }

    /// A block input's blocks before its command text, and the row CC makes
    /// of them and a `local` command's input (`processSlashCommand.tsx:
    /// 860-867`: `prepareUserContent({inputString: formatCommandInput(
    /// command, args), precedingInputBlocks})`, built before `call`).
    fn local_row_fixture(name: &str, args: &str) -> (Vec<UserContent>, Vec<UserContent>) {
        let preceding = vec![UserContent::RawBlock {
            block: serde_json::json!({"type": "document",
                "source": {"type": "url", "url": "https://e.invalid/a.pdf"}}),
            is_meta: false,
        }];
        let mut row = preceding.clone();
        row.push(UserContent::Text(
            format_command_input_tags(name, args).into(),
        ));
        (preceding, row)
    }

    /// A text result's row (`/cost`, `:924-935`).
    #[test]
    fn a_local_text_commands_row_carries_preceding_input_blocks_like_official() {
        let (preceding, row) = local_row_fixture("cost", "");
        let cost = process_slash_command_with_context(
            "/cost",
            None,
            get_commands(),
            &crate::tool::ToolUseContext::default(),
            Vec::new(),
            preceding,
        );
        let RenderableMessageKind::User { message } = &rows_after_caveat(&cost)[0].kind else {
            panic!("expected the command row, got {:?}", cost.messages);
        };
        assert_eq!(message.content, row);
    }

    /// The first user row of a result: a local command's input row.
    fn first_user_row(result: &ProcessUserInputBaseResult) -> Vec<UserContent> {
        result
            .messages
            .iter()
            .find_map(|row| match &row.kind {
                RenderableMessageKind::User { message } => Some(message.content.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("a user row in {:?}", result.messages))
    }

    /// `/version`'s text result (`:924-935`), which print reaches in
    /// internal builds.
    #[test]
    fn a_version_row_carries_preceding_input_blocks_like_official() {
        let (preceding, row) = local_row_fixture("version", "");
        let mut version = get_commands()[0].clone();
        version.name = std::borrow::Cow::Borrowed("version");
        version.aliases.clear();
        let result = call_version(
            &version,
            "",
            None,
            &crate::tool::ToolUseContext::default(),
            &preceding,
        );
        assert_eq!(first_user_row(&result), row);
    }

    /// The non-interactive `/context`'s text result (`:924-935`).
    #[test]
    fn a_noninteractive_context_row_carries_preceding_input_blocks_like_official() {
        let (preceding, row) = local_row_fixture("context", "");
        let context_command = get_commands()
            .iter()
            .find(|command| command.name == "context" && command.kind == CommandKind::Local)
            .expect("the non-interactive /context")
            .clone();
        let result = call_context_noninteractive(
            &context_command,
            "",
            None,
            &crate::tool::ToolUseContext::default(),
            &preceding,
        );
        assert_eq!(first_user_row(&result), row);
    }

    /// The row `/compact` carries to the compaction (`:883-922`).
    #[test]
    fn a_compactions_row_carries_preceding_input_blocks_like_official() {
        let (preceding, row) = local_row_fixture("compact", "keep the plan");
        let compact = process_slash_command_with_context(
            "/compact keep the plan",
            None,
            get_commands(),
            &crate::tool::ToolUseContext::default(),
            Vec::new(),
            preceding,
        );
        let Some(SlashCommandAction::CompactConversation { user_message, .. }) =
            &compact.local_action
        else {
            panic!("expected the compaction, got {:?}", compact.local_action);
        };
        assert_eq!(user_message.content, row);
    }

    /// The row an `/advisor` request carries to its awaited call.
    #[test]
    fn an_advisor_requests_row_carries_preceding_input_blocks_like_official() {
        let (preceding, row) = local_row_fixture("advisor", "opus");
        let advisor = crate::commands::advisor::command();
        let dispatched = advisor.call.unwrap()(
            &advisor,
            "opus",
            None,
            &crate::tool::ToolUseContext::default(),
            &preceding,
        );
        let Some(SlashCommandAction::Advisor { user_message, .. }) = &dispatched.local_action
        else {
            panic!(
                "expected the advisor request, got {:?}",
                dispatched.local_action
            );
        };
        assert_eq!(user_message.content, row);
    }

    fn disabled() -> bool {
        false
    }

    #[test]
    /// CC's command list holds enabled commands only (`getCommands`), so a
    /// disabled command is an unknown skill.
    fn process_slash_command_disabled_is_an_unknown_skill_like_official() {
        let mut blocked = get_commands()[0].clone();
        blocked.name = std::borrow::Cow::Borrowed("blocked");
        blocked.aliases.clear();
        blocked.is_enabled = Some(disabled);
        blocked.call = None;

        let result = process_slash_command("/blocked", Some("u1".to_string()), &[blocked]);

        assert!(!result.should_query);
        assert!(result.local_action.is_none());
        assert_eq!(
            result.result_text.as_deref(),
            Some("Unknown skill: blocked")
        );
    }

    /// `/clear` carries its command row out (CC builds it before `call`,
    /// `processSlashCommand.tsx:862`); the caveat and the stdout row come once
    /// the clear has run, so dispatch yields none.
    #[test]
    fn process_slash_command_clear_carries_its_command_row_to_the_clear() {
        let result = process_slash_command("/reset", Some("cmd-1".to_string()), get_commands());

        assert!(!result.should_query);
        assert!(result.messages.is_empty(), "{:?}", result.messages);
        let Some(SlashCommandAction::ClearConversation { user_message }) = &result.local_action
        else {
            panic!("expected the clear action, got {:?}", result.local_action);
        };
        // The command's name, not the alias typed; `<command-args>` is
        // present even when empty.
        assert_eq!(
            user_message.content,
            vec![crate::types::message::UserContent::Text(
                "<command-name>/clear</command-name>\n            <command-message>clear</command-message>\n            <command-args></command-args>".to_string().into()
            )]
        );
        let rows = local_text_command_result(user_message.clone(), Ok(String::new()));
        assert_eq!(rows_after_caveat(&rows).len(), 2, "the caveat comes first");
        assert!(matches!(
            &rows_after_caveat(&rows)[1].kind,
            RenderableMessageKind::System(SystemMessage::LocalCommand { content, .. })
                if content == "<local-command-stdout></local-command-stdout>"
        ));
    }

    /// CC builds a `type: 'local'` command row from `precedingInputBlocks`
    /// (`:862-866`), which a typed command never has; pasted images are
    /// `imageContentBlocks`, used by prompt commands only (`:969`). They must
    /// not reach the command row, where the model would read them.
    #[test]
    fn pasted_images_stay_off_local_command_rows_like_official() {
        let image = UserContent::Image {
            media_type: "image/png".to_string(),
            data: "aGVsbG8=".to_string(),
        };
        let text_only = |message: &crate::types::message::UserMessage| {
            message
                .content
                .iter()
                .all(|block| matches!(block, UserContent::Text(_)))
        };

        let cost = process_slash_command_with_context(
            "/cost",
            None,
            get_commands(),
            &crate::tool::ToolUseContext::default(),
            vec![image.clone()],
            Vec::new(),
        );
        assert!(matches!(
            &rows_after_caveat(&cost)[0].kind,
            RenderableMessageKind::User { message } if text_only(message)
        ));

        let clear = process_slash_command_with_context(
            "/clear",
            None,
            get_commands(),
            &crate::tool::ToolUseContext::default(),
            vec![image],
            Vec::new(),
        );
        assert!(matches!(
            &clear.local_action,
            Some(SlashCommandAction::ClearConversation { user_message }) if text_only(user_message)
        ));
    }

    /// CC `processSlashCommand.tsx:887-904`: a compact result keeps the caveat
    /// made before `call` (`:866`), the command row and, when there is
    /// display text, a user stdout row timed 100 ms ahead so `--resume` lands
    /// on it.
    #[test]
    fn compact_keeps_the_caveat_command_and_a_later_stdout_like_official() {
        use crate::types::message::{Message, UserContent};
        let command = local_text_command_input(&SlashCommandInvocation::new("compact", ""), &[]);
        let caveat = crate::utils::messages::create_synthetic_user_caveat_message();
        let before = chrono::Utc::now();
        let messages =
            compact_slash_command_messages(caveat.clone(), command.clone(), "Compacted (ctrl+o)");

        assert_eq!(messages.len(), 3);
        assert!(matches!(&messages[0], Message::User(kept) if *kept == caveat));
        assert!(matches!(&messages[1], Message::User(row) if row.uuid == command.uuid));
        let Message::User(stdout) = &messages[2] else {
            panic!("expected the stdout row, got {:?}", messages[2]);
        };
        assert_eq!(
            stdout.content,
            vec![UserContent::Text(
                "<local-command-stdout>Compacted (ctrl+o)</local-command-stdout>"
                    .to_string()
                    .into()
            )]
        );
        assert!(stdout.timestamp >= before + chrono::Duration::milliseconds(100));

        assert_eq!(compact_slash_command_messages(caveat, command, "").len(), 2);
    }

    /// CC `processSlashCommand.tsx:924-934`: a `type: 'local'` command's text
    /// result is the command row, then a `system/local_command` stdout row
    /// ("use system message so it doesn't render as a user bubble"), with the
    /// caveat in front.
    #[test]
    fn local_commands_answer_with_a_system_stdout_row_like_official() {
        crate::cost_tracker::reset_cost_state();
        let result = process_slash_command("/cost", Some("cmd-1".to_string()), get_commands());
        let rows = rows_after_caveat(&result);
        assert_eq!(rows.len(), 2, "{:?}", result.messages);
        assert_eq!(result.messages.len(), 3, "the caveat comes first");
        // The command row is a fresh message, not the submitted id
        // (`processSlashCommand.tsx:862`).
        assert!(matches!(
            &rows[0].kind,
            RenderableMessageKind::User { message } if message.uuid != "cmd-1"
                && Uuid::parse_str(&message.uuid).is_ok_and(|id| id.get_version_num() == 4)
        ));
        assert!(
            matches!(
                &rows[1].kind,
                RenderableMessageKind::System(SystemMessage::LocalCommand { content, .. })
                    if content.starts_with("<local-command-stdout>")
            ),
            "{:?}",
            rows[1]
        );
    }

    #[test]
    fn process_slash_command_version_outputs_product_version_for_internal_registry() {
        let _audience = AudienceOverrideGuard::set(BuildAudience::AnthropicInternal);
        let registry = declared_commands_for_tests();
        let result = process_slash_command("/version", Some("cmd-1".to_string()), &registry);

        assert!(!result.should_query);
        assert!(result.local_action.is_none());
        assert_eq!(
            local_output(&result),
            format!(
                "<local-command-stdout>{}</local-command-stdout>",
                product::VERSION
            )
        );
    }

    /// CC `commands/cost/cost.ts:23`: anyone who is not a Claude.ai
    /// subscriber — logged out here, as the harness's mock identity is one —
    /// gets `formatTotalCost()`.
    #[test]
    fn process_slash_command_cost_reads_live_cost_tracker_state() {
        let (_logged_out, _lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        crate::cost_tracker::reset_cost_state();
        crate::bootstrap::state::add_to_total_cost_state(
            1.25,
            crate::entrypoints::sdk::core_schemas::ModelUsage {
                input_tokens: 7,
                output_tokens: 3,
                ..Default::default()
            },
            "claude-test",
        );
        crate::bootstrap::state::add_to_total_duration_state(4_200, 4_200);
        let result = process_slash_command("/cost", Some("cmd-1".to_string()), get_commands());

        assert!(!result.should_query);
        assert!(result.local_action.is_none());
        assert!(local_output(&result).contains("Total cost:            $1.25"));
        assert!(local_output(&result).contains("Total duration (API):  4s"));
        assert!(local_output(&result).contains("7 input, 3 output"));
        crate::cost_tracker::reset_cost_state();
    }

    audience_tests!(
        #[test]
        fn process_slash_command_cost_tells_a_subscriber_what_powers_the_session
    );

    /// CC `commands/cost/cost.ts:6-21`: a Claude.ai subscriber (the harness's
    /// mock identity) is told the subscription powers the session; an ant
    /// also sees the cost.
    fn process_slash_command_cost_tells_a_subscriber_what_powers_the_session(
        audience: BuildAudience,
    ) {
        let _audience = AudienceOverrideGuard::set(audience);
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        assert!(crate::utils::auth::is_claude_ai_subscriber());
        let result = process_slash_command("/cost", Some("cmd-1".to_string()), get_commands());

        let subscription =
            "You are currently using your subscription to power your Claude Code usage";
        if crate::utils::build_profile::has_internal_capability(
            crate::utils::build_profile::InternalCapability::Commands,
        ) {
            assert!(local_output(&result).contains(&format!(
                "{subscription}\n\n[ANT-ONLY] Showing cost anyway:\n "
            )));
        } else {
            assert_eq!(
                local_output(&result),
                format!("<local-command-stdout>{subscription}</local-command-stdout>")
            );
        }
    }

    #[test]
    fn process_slash_command_compact_returns_typed_model_pipeline_action() {
        let result = process_slash_command(
            "/compact preserve imports",
            Some("cmd-1".to_string()),
            get_commands(),
        );

        assert!(!result.should_query);
        assert!(matches!(
            result.local_action,
            Some(SlashCommandAction::CompactConversation {
                custom_instructions,
                invocation: SlashCommandInvocation {
                    command_name,
                    args,
                },
                synthetic_caveat_message,
                ..
            }) if custom_instructions == "preserve imports"
                && command_name == "compact"
                && args == "preserve imports"
                && matches!(
                    synthetic_caveat_message.first_content_block(),
                    Some(crate::types::message::UserContent::MetaText(text))
                        if text.starts_with(&format!(
                            "<{}>",
                            crate::constants::xml::LOCAL_COMMAND_CAVEAT_TAG
                        ))
                )
        ));
    }

    #[test]
    fn process_slash_command_model_info_and_help_are_local_outputs() {
        let info =
            process_slash_command("/model current", Some("cmd-1".to_string()), get_commands());
        let help =
            process_slash_command("/model --help", Some("cmd-2".to_string()), get_commands());

        // The label is `commands::model`'s output; this test only pins that
        // `/model current` routes to it as local stdout.
        assert_eq!(
            local_output(&info),
            format!(
                "<local-command-stdout>Current model: {}</local-command-stdout>",
                crate::commands::model::render_model_label(None)
            )
        );
        assert!(local_output(&help).contains("Run /model to open"));
        // An onDone inside `call` also travels as the action REPL's
        // immediate path reads.
        for result in [&info, &help] {
            assert!(matches!(
                &result.local_action,
                Some(SlashCommandAction::LocalCommandUiDone { invocation, .. })
                    if invocation.command_name == "model"
            ));
        }
        // model.tsx:315 help is `{display: 'system'}`: two system rows and
        // therefore no caveat; the info path (:296/:300) is the default.
        assert_eq!(help.messages.len(), 2, "no caveat over system rows");
        assert!(help.messages.iter().all(|row| matches!(
            row.kind,
            RenderableMessageKind::System(SystemMessage::LocalCommand { .. })
        )));
        assert_eq!(info.messages.len(), 3, "caveat, command, stdout");
        assert!(matches!(
            rows_after_caveat(&info)[1].kind,
            RenderableMessageKind::User { .. }
        ));
    }

    #[test]
    fn process_slash_command_effort_help_matches_official_local_output() {
        let result = process_slash_command(
            "/effort --help",
            Some("cmd-effort".to_string()),
            get_commands(),
        );

        assert!(!result.should_query);
        assert!(matches!(
            result.local_action,
            Some(SlashCommandAction::LocalCommandUiDone { .. })
        ));
        assert_eq!(
            local_output(&result),
            format!(
                "<local-command-stdout>{}</local-command-stdout>",
                crate::commands::effort::effort::usage_text(
                    &crate::utils::model::model::get_main_loop_model()
                )
            )
        );
        assert_eq!(
            user_text(&rows_after_caveat(&result)[0]),
            "<command-name>/effort</command-name>\n            <command-message>effort</command-message>\n            <command-args>--help</command-args>"
        );
    }

    #[test]
    fn process_slash_command_context_defers_analysis_with_live_typed_context() {
        let typed = crate::types::message::Message::User(crate::types::message::UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "context history".to_string().into(),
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
        let context = crate::tool::ToolUseContext::default().with_messages(vec![typed.clone()]);
        let result = process_slash_command_with_context(
            "/context",
            Some("context-command".to_string()),
            get_commands(),
            &context,
            Vec::new(),
            Vec::new(),
        );

        assert!(!result.should_query);
        assert!(result.messages.is_empty());
        assert!(matches!(
            result.local_action,
            Some(SlashCommandAction::AnalyzeContext { request, invocation })
                if request.context.messages == vec![typed]
                    && invocation == SlashCommandInvocation::new("context", "")
        ));
    }

    #[test]
    fn process_slash_command_plan_matches_enable_query_and_inspect_branches() {
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let context = crate::tool::ToolUseContext::default().with_app_store(store.clone());
        let enabled = process_slash_command_with_context(
            "/plan implement the migration",
            Some("plan-command".to_string()),
            get_commands(),
            &context,
            Vec::new(),
            Vec::new(),
        );

        assert!(enabled.should_query);
        assert!(enabled.local_action.is_none());
        // Both onDone branches send the formatCommandInputTags breadcrumb
        // (NOT a bare `/command`) followed by the wrapped stdout result
        // (CC processSlashCommand.tsx:779-806).
        assert_eq!(
            user_text(&enabled.messages[0]),
            "<command-name>/plan</command-name>\n            <command-message>plan</command-message>\n            <command-args>implement the migration</command-args>"
        );
        assert_eq!(
            user_text(&enabled.messages[1]),
            "<local-command-stdout>Enabled plan mode</local-command-stdout>"
        );
        assert_eq!(
            store.get().tool_permission_context.mode,
            crate::types::permissions::PermissionMode::Plan
        );

        let plan_context = crate::tool::ToolUseContext::default().with_app_store(store);
        let inspect = process_slash_command_with_context(
            "/plan",
            None,
            get_commands(),
            &plan_context,
            Vec::new(),
            Vec::new(),
        );
        assert!(!inspect.should_query);
        assert!(inspect.messages.is_empty());
        assert!(matches!(
            inspect.local_action,
            Some(SlashCommandAction::InspectPlan { request, invocation })
                if request.args.is_empty()
                    && invocation == SlashCommandInvocation::new("plan", "")
        ));
    }

    #[test]
    fn process_slash_command_model_without_args_opens_ui_panel() {
        let result = process_slash_command("/model", Some("cmd-1".to_string()), get_commands());

        assert!(!result.should_query);
        assert_eq!(
            result.local_action,
            Some(SlashCommandAction::OpenLocalCommandUi {
                command: LocalCommandUi::Model,
                invocation: SlashCommandInvocation::new("model", ""),
            })
        );
    }

    #[test]
    fn process_slash_command_effort_without_args_opens_ui_panel() {
        let result =
            process_slash_command("/effort", Some("cmd-effort".to_string()), get_commands());

        assert!(!result.should_query);
        assert_eq!(
            result.local_action,
            Some(SlashCommandAction::OpenLocalCommandUi {
                command: LocalCommandUi::Effort {
                    args: None,
                    has_conversation_messages: false,
                },
                invocation: SlashCommandInvocation::new("effort", ""),
            })
        );
    }

    #[test]
    fn process_slash_command_local_command_ui_panels_are_wired() {
        let cases = [
            (
                "/allowed-tools",
                LocalCommandUi::Permissions,
                SlashCommandInvocation::new("permissions", ""),
            ),
            (
                "/memory",
                LocalCommandUi::Memory,
                SlashCommandInvocation::new("memory", ""),
            ),
            (
                "/agents",
                LocalCommandUi::Agents,
                SlashCommandInvocation::new("agents", ""),
            ),
            (
                "/skills",
                LocalCommandUi::Skills,
                SlashCommandInvocation::new("skills", ""),
            ),
            (
                "/doctor",
                LocalCommandUi::Doctor,
                SlashCommandInvocation::new("doctor", ""),
            ),
            (
                "/hooks",
                LocalCommandUi::Hooks,
                SlashCommandInvocation::new("hooks", ""),
            ),
            (
                "/diff",
                LocalCommandUi::Diff,
                SlashCommandInvocation::new("diff", ""),
            ),
            (
                "/login",
                LocalCommandUi::Login {
                    args: String::new(),
                },
                SlashCommandInvocation::new("login", ""),
            ),
            (
                "/logout",
                LocalCommandUi::Logout {
                    args: String::new(),
                },
                SlashCommandInvocation::new("logout", ""),
            ),
            (
                "/ide open",
                LocalCommandUi::Ide {
                    args: "open".to_string(),
                },
                SlashCommandInvocation::new("ide", "open"),
            ),
        ];

        for (input, expected, invocation) in cases {
            let result = process_slash_command(input, Some("cmd-1".to_string()), get_commands());
            assert!(!result.should_query, "{input}");
            assert_eq!(
                result.local_action,
                Some(SlashCommandAction::OpenLocalCommandUi {
                    command: expected,
                    invocation,
                }),
                "{input}"
            );
        }
    }

    #[test]
    fn process_slash_command_sandbox_matches_official_local_output_paths() {
        // An unsupported platform answers every args with its platform error
        // (`sandbox.rs` covers it); the message checks below are uncolored.
        if !crate::utils::sandbox::sandbox_adapter::is_supported_platform() {
            return;
        }
        chalk::set_stdout_level(0);
        let panel =
            process_slash_command("/sandbox", Some("cmd-panel".to_string()), get_commands());
        assert!(!panel.should_query);
        assert_eq!(
            panel.local_action,
            Some(SlashCommandAction::OpenLocalCommandUi {
                command: LocalCommandUi::Sandbox,
                invocation: SlashCommandInvocation::new("sandbox", ""),
            })
        );

        let missing = process_slash_command(
            "/sandbox exclude",
            Some("cmd-sandbox".to_string()),
            get_commands(),
        );
        assert!(!missing.should_query);
        assert!(matches!(
            missing.local_action,
            Some(SlashCommandAction::LocalCommandUiDone { .. })
        ));
        assert!(local_output(&missing).contains("Please provide a command pattern"));
        // sandbox-toggle.tsx reports its errors through plain `onDone(message)`:
        // the default display, a user stdout row after the caveat.
        assert!(local_output(&missing).starts_with("<local-command-stdout>Error: "));
        assert!(matches!(
            rows_after_caveat(&missing)[1].kind,
            RenderableMessageKind::User { .. }
        ));
        assert_eq!(missing.messages.len(), 3, "caveat, command, stdout");

        let unknown = process_slash_command(
            "/sandbox unknown",
            Some("cmd-sandbox-2".to_string()),
            get_commands(),
        );
        assert!(local_output(&unknown).contains("Unknown subcommand"));
    }

    #[test]
    fn process_slash_command_mcp_opens_official_local_ui_panel_for_all_args() {
        let base = process_slash_command("/mcp", Some("cmd-1".to_string()), get_commands());
        let enable = process_slash_command(
            "/mcp enable test-server",
            Some("cmd-2".to_string()),
            get_commands(),
        );
        let reconnect = process_slash_command(
            "/mcp reconnect docs",
            Some("cmd-3".to_string()),
            get_commands(),
        );

        for (result, args) in [
            (base, ""),
            (enable, "enable test-server"),
            (reconnect, "reconnect docs"),
        ] {
            assert!(!result.should_query, "{args}");
            assert!(result.messages.is_empty(), "{args}");
            assert_eq!(
                result.local_action,
                Some(SlashCommandAction::OpenLocalCommandUi {
                    command: LocalCommandUi::Mcp {
                        args: args.to_string(),
                    },
                    invocation: SlashCommandInvocation::new("mcp", args),
                }),
                "{args}"
            );
        }
    }

    #[test]
    fn process_slash_command_copy_receives_typed_history_like_official_context() {
        let context = crate::tool::ToolUseContext::default().with_messages(vec![
            crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::AssistantContent::Text(
                    "older response".to_string().into(),
                )],
                model: None,
                stop_reason: None,
                usage: None,
            }),
            crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::AssistantContent::Text(
                    "latest response".to_string().into(),
                )],
                model: None,
                stop_reason: None,
                usage: None,
            }),
        ]);
        let result = process_slash_command_with_context(
            "/copy 2",
            Some("copy-command".to_string()),
            get_commands(),
            &context,
            Vec::new(),
            Vec::new(),
        );

        assert!(result.messages.is_empty());
        assert_eq!(
            result.local_action,
            Some(SlashCommandAction::CopyToClipboard {
                content: crate::commands::copy::CopyContent {
                    text: "older response".to_string(),
                    filename: "response.md".to_string(),
                },
                invocation: SlashCommandInvocation::new("copy", "2"),
            })
        );
    }

    #[test]
    fn rename_receipts_match_official_system_display_without_caveat() {
        // CC rename/rename.ts:27-30,82 and processSlashCommand.tsx:783-798,
        // 675-681: normal onDone paths are two local_command System rows.
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!("rename-receipt-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _project = PinnedProjectDir::at(&root);
        struct RestoreSession(String, Option<std::path::PathBuf>, std::path::PathBuf);
        impl Drop for RestoreSession {
            fn drop(&mut self) {
                crate::utils::session_storage::clear_session_metadata();
                crate::utils::session_storage::reset_session_file_pointer();
                crate::bootstrap::state::switch_session(self.0.clone(), self.1.clone());
                let _ = std::fs::remove_dir_all(&self.2);
            }
        }
        let _session = RestoreSession(
            crate::bootstrap::state::get_session_id(),
            crate::bootstrap::state::get_session_project_dir(),
            root.clone(),
        );
        crate::bootstrap::state::switch_session(Uuid::new_v4().to_string(), Some(root));
        let _team_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        struct RestoreTeam(Option<crate::utils::teammate::DynamicTeamContext>);
        impl Drop for RestoreTeam {
            fn drop(&mut self) {
                crate::utils::teammate::set_dynamic_team_context(self.0.clone());
            }
        }
        let _restore = RestoreTeam(crate::utils::teammate::get_dynamic_team_context());
        for teammate in [false, true] {
            crate::utils::teammate::set_dynamic_team_context(teammate.then(|| {
                crate::utils::teammate::DynamicTeamContext {
                    agent_id: "agent-1".into(),
                    agent_name: "worker".into(),
                    team_name: "team".into(),
                    color: None,
                    plan_mode_required: false,
                    parent_session_id: None,
                }
            }));
            let store = crate::state::store::AppStore::new(Default::default(), None);
            let context = crate::tool::ToolUseContext::default().with_app_store(store.clone());
            let result = process_slash_command_with_context(
                "/rename  fixed-title  ",
                Some("rename-source-id".into()),
                get_commands(),
                &context,
                Vec::new(),
                Vec::new(),
            );
            assert!(!result.should_query);
            assert!(matches!(
                result.local_action,
                Some(SlashCommandAction::LocalCommandUiDone { .. })
            ));
            assert_eq!(result.messages.len(), 2);
            // A fresh `createCommandInputMessage`, not the submitted id.
            assert_ne!(result.messages[0].uuid, "rename-source-id");
            assert!(
                Uuid::parse_str(&result.messages[0].uuid).is_ok_and(|id| id.get_version_num() == 4)
            );
            assert!(
                result
                    .messages
                    .iter()
                    .all(crate::utils::messages::is_system_local_command_message)
            );
            let expected = if teammate {
                "Cannot rename: This session is a swarm teammate. Teammate names are set by the team leader."
            } else {
                "Session renamed to: fixed-title"
            };
            assert!(matches!(&result.messages[1].kind,
                RenderableMessageKind::System(SystemMessage::LocalCommand { content, .. })
                    if content == &format!("<local-command-stdout>{expected}</local-command-stdout>")));
            assert_eq!(
                store
                    .get()
                    .standalone_agent_context
                    .as_ref()
                    .map(|c| c.name.clone()),
                (!teammate).then(|| "fixed-title".to_string())
            );
        }
    }

    #[test]
    fn rename_failed_call_matches_official_empty_local_jsx_result() {
        // processSlashCommand.tsx:844-858 catches a failed call before onDone.
        // A directory where the transcript should be makes the title write
        // (`rename.ts:57` `saveCustomTitle`) fail.
        let _env_lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let _write_enabled = crate::utils::test_env::EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let root =
            std::env::temp_dir().join(format!("cometix-rename-fail-{}", uuid::Uuid::new_v4()));
        struct RestoreSession(String, Option<std::path::PathBuf>, std::path::PathBuf);
        impl Drop for RestoreSession {
            fn drop(&mut self) {
                crate::utils::session_storage::clear_session_metadata();
                crate::bootstrap::state::switch_session(self.0.clone(), self.1.clone());
                let _ = std::fs::remove_dir_all(&self.2);
            }
        }
        let _session = RestoreSession(
            crate::bootstrap::state::get_session_id(),
            crate::bootstrap::state::get_session_project_dir(),
            root.clone(),
        );
        crate::bootstrap::state::switch_session("rename-fail-session", Some(root));
        std::fs::create_dir_all(crate::utils::session_storage::get_transcript_path(None)).unwrap();

        let result = process_slash_command_with_context(
            "/rename unavailable",
            None,
            get_commands(),
            &crate::tool::ToolUseContext::default(),
            Vec::new(),
            Vec::new(),
        );

        assert!(result.messages.is_empty());
        assert!(!result.should_query);
        assert!(result.local_action.is_none());
    }

    #[test]
    fn process_slash_command_rename_without_args_defers_official_name_generation() {
        let context = crate::tool::ToolUseContext::default().with_messages(vec![
            crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::AssistantContent::Text(
                    "Fix the login flow".to_string().into(),
                )],
                model: None,
                stop_reason: None,
                usage: None,
            }),
        ]);
        let result = process_slash_command_with_context(
            "/rename",
            Some("rename-command".to_string()),
            get_commands(),
            &context,
            Vec::new(),
            Vec::new(),
        );

        assert!(result.messages.is_empty());
        assert!(matches!(
            result.local_action,
            Some(SlashCommandAction::GenerateSessionName {
                request,
                invocation,
            }) if request.messages == context.messages
                && invocation == SlashCommandInvocation::new("rename", "")
        ));
    }

    #[test]
    fn process_slash_command_terminal_setup_matches_official_on_done_null_path() {
        let result =
            process_slash_command("/terminal-setup", Some("cmd-1".to_string()), get_commands());

        assert!(!result.should_query);
        // CC awaits setupTerminal before onDone produces transcript rows.
        assert!(result.messages.is_empty());
        assert_eq!(
            result.local_action,
            Some(SlashCommandAction::SetupTerminal {
                invocation: SlashCommandInvocation::new("terminal-setup", ""),
            })
        );
    }

    /// Maps to: CC `processSlashCommand.tsx:675-681`. `normalizeMessagesForAPI`
    /// turns `local_command` system rows into user messages so the model can
    /// reference earlier command output (`utils/messages.ts:2076-2092`), which
    /// is exactly why the caveat exists — without it that output reads as
    /// something the user said to Claude.
    #[test]
    fn local_command_results_carry_the_synthetic_caveat_but_system_display_ones_do_not() {
        let tag = crate::constants::xml::LOCAL_COMMAND_CAVEAT_TAG;
        let caveat_of = |result: &ProcessUserInputBaseResult| match &result.messages[0].kind {
            RenderableMessageKind::User { message } => match message.first_content_block() {
                // CC's `isMeta: true`.
                Some(crate::types::message::UserContent::MetaText(text))
                    if text.starts_with(&format!("<{tag}>")) =>
                {
                    Some(text.clone())
                }
                _ => None,
            },
            _ => None,
        };

        // A `type: 'local'` text result (CC :924-934): its command row is a
        // user message, so the caveat applies.
        let user_rows = process_slash_command("/cost", Some("c1".to_string()), get_commands());
        let caveat = caveat_of(&user_rows).expect("user-row command results get the caveat");
        assert!(caveat.contains("DO NOT respond to these messages"));

        // `display: 'system'` branch (CC :783-791): every row is
        // `local_command`, which CC exempts via `every(isSystemLocalCommandMessage)`.
        let system_rows =
            system_display_local_command_result(Some("c2".to_string()), "config", "", "output");
        assert!(
            system_rows
                .messages
                .iter()
                .all(crate::utils::messages::is_system_local_command_message),
            "precondition: this branch emits only local_command rows"
        );
        let mut exempted = system_rows;
        prepend_local_command_caveat(&mut exempted);
        assert!(caveat_of(&exempted).is_none());
    }

    #[test]
    fn system_display_matches_official_fullscreen_dismissal_filter() {
        // CC processSlashCommand.tsx:769-798: only system modal-dismissal
        // rows are omitted; default user output and other system output stay.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        for fullscreen in ["0", "1"] {
            let _env = EnvVarGuard::set("CLAUDE_CODE_NO_FLICKER", fullscreen);
            for output in [
                "Permissions dialog dismissed",
                "Workspace dialog dismissed",
                "changed permissions",
            ] {
                let result = system_display_local_command_result(None, "permissions", "", output);
                assert_eq!(
                    result.messages.len(),
                    if fullscreen == "1" && output.ends_with(" dismissed") {
                        0
                    } else {
                        2
                    }
                );
                assert!(!result.should_query);
                assert!(
                    result
                        .messages
                        .iter()
                        .all(crate::utils::messages::is_system_local_command_message)
                );
            }
            let mut result = model_visible_local_command_result(
                None,
                "permissions",
                "",
                "Added directory /workspace for this session",
                false,
                None,
            );
            prepend_local_command_caveat(&mut result);
            assert_eq!(result.messages.len(), 3);
            assert!(
                result
                    .messages
                    .iter()
                    .all(|row| matches!(row.kind, RenderableMessageKind::User { .. }))
            );
        }
    }
}

#[cfg(test)]
mod local_jsx_completion_tests {
    use super::*;

    #[test]
    fn reload_plugins_local_text_matches_official_user_system_and_error_rows() {
        let invocation = SlashCommandInvocation::new("reload-plugins", "ignored args");
        for (output, tag, expected) in [
            (
                Ok("Reloaded: 1 plugin".to_string()),
                "local-command-stdout",
                "Reloaded: 1 plugin",
            ),
            (
                Err("Error: load failed".to_string()),
                "local-command-stderr",
                "Error: load failed",
            ),
        ] {
            let prepared = local_text_command_input(
                &invocation,
                &[UserContent::Text("preceding input".into())],
            );
            let original = prepared.clone();
            let result = local_text_command_result(prepared, output);
            assert!(!result.should_query);
            assert!(result.local_action.is_none());
            assert_eq!(
                result.messages.len(),
                3,
                "one caveat, user input, system output"
            );
            let RenderableMessageKind::User { message } = &result.messages[1].kind else {
                panic!("local text input must retain a user envelope");
            };
            assert_eq!(
                message, &original,
                "await must preserve input UUID/timestamp"
            );
            assert_eq!(
                message.content,
                vec![
                    UserContent::Text("preceding input".into()),
                    UserContent::Text(
                        format_command_input_tags("reload-plugins", "ignored args").into()
                    ),
                ]
            );
            assert!(matches!(&result.messages[2].kind,
                RenderableMessageKind::System(SystemMessage::LocalCommand { content, .. })
                if content == &format!("<{tag}>{expected}</{tag}>")));
        }
        let dispatch = process_slash_command_with_context(
            "/reload-plugins ignored args",
            None,
            &[crate::commands::reload_plugins::command()],
            &crate::tool::ToolUseContext::default(),
            vec![UserContent::Text("before".into())],
            Vec::new(),
        );
        assert!(
            dispatch.messages.is_empty(),
            "deferred dispatch cannot mint a receipt early"
        );
        // CC :969: pasted images reach prompt commands only.
        assert!(matches!(dispatch.local_action,
        Some(SlashCommandAction::ReloadPlugins { user_message, .. })
        if user_message.content == vec![UserContent::Text(
            format_command_input_tags("reload-plugins", "ignored args").into(),
        )]));
    }
    #[test]
    fn local_jsx_retry_completion_matches_official_optional_result_meta_and_skip() {
        use crate::types::command::CommandResultDisplay;
        let result = local_command_ui_done_result(
            "allowed-tools",
            "",
            None,
            None,
            true,
            &["Permission granted for: b, a".into()],
        );
        assert!(result.should_query);
        assert_eq!(result.messages.len(), 3, "retry has no synthetic caveat");
        assert!(
            matches!(&result.messages[0].kind, RenderableMessageKind::User { message } if matches!(&message.content[0], UserContent::Text(text) if text.contains("/allowed-tools")))
        );
        assert!(
            matches!(&result.messages[1].kind, RenderableMessageKind::User { message } if message.content == vec![UserContent::Text("<local-command-stdout>(no content)</local-command-stdout>".into())])
        );
        assert!(
            matches!(&result.messages[2].kind, RenderableMessageKind::User { message } if message.content == vec![UserContent::MetaText("Permission granted for: b, a".into())])
        );
        let system = local_command_ui_done_result(
            "permissions",
            "",
            Some("status"),
            Some(CommandResultDisplay::System),
            false,
            &[],
        );
        assert!(
            system
                .messages
                .iter()
                .all(|row| matches!(row.kind, RenderableMessageKind::System(_)))
        );
        let skipped = local_command_ui_done_result(
            "permissions",
            "",
            None,
            Some(CommandResultDisplay::Skip),
            true,
            &["hidden".into()],
        );
        assert!(!skipped.should_query);
        assert!(skipped.messages.is_empty());
    }
    #[test]
    fn export_dispatch_matches_official_context_args_and_no_model_query() {
        let mut context = crate::tool::ToolUseContext::default();
        context.messages.push(crate::types::message::Message::User(
            crate::utils::messages::create_user_message("export source".into()),
        ));
        let command = crate::commands::declared_commands_for_tests()
            .into_iter()
            .find(|command| command.name == "export")
            .unwrap();
        let result = call_export(&command, "report.md", None, &context, &[]);
        assert!(!result.should_query);
        assert!(result.messages.is_empty());
        let Some(SlashCommandAction::ExportConversation {
            args,
            context: captured,
            invocation,
            ..
        }) = result.local_action
        else {
            panic!("missing deferred export")
        };
        assert_eq!(args, "report.md");
        assert_eq!(captured.messages, context.messages);
        assert_eq!(invocation.command_name, "export");
        assert_eq!(invocation.args, "report.md");
    }
}
