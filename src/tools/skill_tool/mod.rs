//! Skill tool metadata and UI.
//!
//! Maps to:
//! - CC `tools/SkillTool/SkillTool.ts`
//! - CC `tools/SkillTool/constants.ts`
//! - CC `tools/SkillTool/prompt.ts`
//! - CC `tools/SkillTool/UI.tsx`
//!
//! The inline skill path loads local filesystem skills, materializes the prompt
//! (arguments/env substitutions plus `!` shell command expansion), and injects
//! it as `new_messages`. Forked skills (`context: fork`) run via `run_agent`
//! (CC `executeForkedSkill` / `prepareForkedCommandContext`).

pub mod constants;
pub mod prompt;
pub mod ui;

/// Maps to: CC `SkillTool.ts:291-298` `inputSchema`.
pub fn input_schema() -> &'static crate::utils::zod::Schema {
    static SCHEMA: std::sync::OnceLock<crate::utils::zod::Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        use crate::utils::zod;
        zod::object(vec![
            (
                "skill",
                zod::string()
                    .describe("The skill name. E.g., \"commit\", \"review-pr\", or \"pdf\""),
            ),
            (
                "args",
                zod::string()
                    .optional()
                    .describe("Optional arguments for the skill"),
            ),
        ])
    })
}

pub fn skill_tool_schema() -> crate::types::tools::Tool {
    crate::types::tools::Tool {
        name: constants::SKILL_TOOL_NAME.to_string(),
        description: prompt::get_prompt(),
        input_schema: crate::utils::zod_to_json_schema::zod_to_json_schema(input_schema()),
        ..Default::default()
    }
}

/// CC `tools/SkillTool/SkillTool.ts` `export type Output` (:329) — the
/// inline/forked union (outputSchema :301-326). Each `call()` construction
/// maps to exactly one branch with only that branch's fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Output {
    /// Inline skills (`SkillTool.ts:768-773`, `:1102`). `status` is the
    /// optional `'inline'` literal — present only on the MCP-prompt path.
    Inline {
        success: bool,
        command_name: String,
        allowed_tools: Option<Vec<String>>,
        model: Option<String>,
        status: Option<String>,
        /// Rust transport for CC's sibling `ToolResult.contextModifier`
        /// (`SkillTool.ts:775-839`). CC returns the closure next to `data`;
        /// this port cannot add a field to `crate::tool::ToolResult` without
        /// rewriting every tool's construction site, so the one tool that
        /// produces a modifier hands it out on its own typed output and
        /// `services/tools/tool_execution.rs` picks it up at CC's read
        /// position (`toolExecution.ts:1400`). Not part of the outputSchema:
        /// `ui::output_to_value` never serializes it and `ui::parse_output`
        /// (which reads the recorded `toolUseResult` back) always yields
        /// `None`, so the wire shape stays exactly CC's.
        context_modifier: Option<SkillContextModifier>,
    },
    /// Forked skills (`SkillTool.ts:277-283`).
    Forked {
        success: bool,
        command_name: String,
        agent_id: String,
        result: String,
    },
}

/// Maps to: CC `tools/SkillTool/SkillTool.ts:775-839` — the `contextModifier`
/// closure returned alongside an inline skill's `data`.
///
/// The three fields are exactly the closure's captures (`:651-653`):
/// `allowedTools` is `processedCommand.allowedTools`, i.e. the
/// `parseToolListFromCLI`-expanded specs (`processSlashCommand.tsx:1206-1208`);
/// `model` is the skill's `model:` frontmatter; `effort` is its `effort:`
/// frontmatter.
///
/// This is a THIRD widening rule, not either of the other two:
/// - fork path `createGetAppStateWithAllowedTools` (`forkedAgent.ts:147-171`):
///   early-return when the list is empty, then UNION — scoped to the forked
///   agent's own context.
/// - inline `!` blocks (`loadSkillsDir.ts:377-392`): unconditional REPLACE of
///   the `command` rule source, scoped to this skill's own shell expansion.
/// - this one: a UNION applied AFTER the skill's own execution, to the context
///   threaded into every subsequent tool use of the query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillContextModifier {
    pub allowed_tools: Vec<String>,
    pub model: Option<String>,
    pub effort: Option<crate::utils::effort::EffortValue>,
}

impl SkillContextModifier {
    /// CC `SkillTool.ts:766-773` returns `contextModifier` unconditionally, but
    /// with all three captures empty the closure is the identity function.
    /// Rust models that as `None` so the carrier stays absent instead of
    /// travelling as a no-op through the orchestration layer.
    pub(crate) fn new(
        allowed_tools: Vec<String>,
        model: Option<String>,
        effort: Option<crate::utils::effort::EffortValue>,
    ) -> Option<Self> {
        let modifier = Self {
            allowed_tools,
            model,
            effort,
        };
        (!modifier.is_identity()).then_some(modifier)
    }

    fn is_identity(&self) -> bool {
        self.allowed_tools.is_empty()
            && !self.model.as_deref().is_some_and(|model| !model.is_empty())
            && self.effort.is_none()
    }

    /// Maps to: CC `SkillTool.ts:776-838` — the closure body, in order.
    ///
    /// CC chains `getAppState` wrappers and spreads `options`, and so does
    /// this: the allowed tools and the effort are projections on the read
    /// (`ToolUseContext::wrap_get_app_state`), the model is a write to the
    /// context's own `main_loop_model`. Nothing goes to the `AppStore` — CC's
    /// modifier never calls `setAppState`, and `REPL.tsx:3688-3696` states the
    /// rule for the sibling effort override ("wrapping getAppState keeps the
    /// override out of the global store so background agents and UI
    /// subscribers never see it").
    pub fn modify_context(&self, context: &mut crate::tool::ToolUseContext) {
        // `if (allowedTools.length > 0)` — union into `alwaysAllowRules.command`.
        // CC dedupes with `new Set([...existing, ...allowedTools])` over rule
        // STRINGS; this port stores parsed `PermissionRuleValue`s, so the same
        // dedupe runs over the parsed values.
        if !self.allowed_tools.is_empty() {
            let rules = self
                .allowed_tools
                .iter()
                .map(|spec| {
                    crate::utils::permissions::permission_rule_parser::permission_rule_value_from_string(
                        spec,
                    )
                })
                .collect::<Vec<_>>();
            context.wrap_get_app_state(move |state| {
                let mut permission = (*state.tool_permission_context).clone();
                let entry = permission
                    .always_allow_rules
                    .entry(crate::types::permissions::PermissionRuleSource::Command)
                    .or_default();
                for rule in &rules {
                    if !entry.contains(rule) {
                        entry.push(rule.clone());
                    }
                }
                state.tool_permission_context = std::sync::Arc::new(permission);
            });
        }

        // `if (model)` — JS truthiness, so an empty `model:` is falsy and does
        // not override. CC resolves against `ctx.options.mainLoopModel`, the
        // modifier's own argument; the allowed-tools step above never touches
        // `options`, so reading the running context is the same value.
        if let Some(model) = self.model.as_deref().filter(|model| !model.is_empty()) {
            context.main_loop_model =
                Some(crate::utils::model::model::resolve_skill_model_override(
                    model,
                    context.main_loop_model.as_deref().unwrap_or_default(),
                ));
        }

        // `if (effort !== undefined)` — presence, not truthiness.
        if let Some(effort) = self.effort.clone() {
            context.wrap_get_app_state(move |state| {
                state.effort_value = Some(effort.clone());
            });
        }
    }
}

/// Behavioral half of CC `SkillTool` — dispatched via `crate::tool::ToolCall`.
pub(crate) struct SkillTool;

/// What `call` throws: toolExecution's catch answers with the message alone
/// (`toolExecution.ts:1691`).
fn skill_tool_error(content: impl Into<String>) -> crate::tool::ToolResult {
    crate::tool::ToolResult {
        data: crate::tool::ToolOutput::Composed {
            content: content.into(),
            status: crate::types::message::ToolResultStatus::Error,
        },
        new_messages: Vec::new(),
    }
}

fn normalize_skill_name(value: Option<&str>) -> Option<String> {
    let trimmed = value?.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.strip_prefix('/').unwrap_or(trimmed).to_string())
}

/// Maps to CC `SkillTool.ts:451-467` — the rule matcher used by both the deny
/// and allow loops. Both sides are normalized by stripping a leading slash.
fn skill_rule_matches(rule_content: &str, command_name: &str) -> bool {
    let normalized_rule = rule_content.strip_prefix('/').unwrap_or(rule_content);
    if normalized_rule == command_name {
        return true;
    }
    match normalized_rule.strip_suffix(":*") {
        Some(prefix) => command_name.starts_with(prefix),
        None => false,
    }
}

/// Maps to CC `SkillTool.ts:875-933` `SAFE_SKILL_PROPERTIES` /
/// `skillHasOnlySafeProperties(command)`.
///
/// CC enumerates the command object's own keys and asks whether any key
/// outside the allowlist carries a meaningful value. The Command projection's
/// represented unsafe prompt fields are the generic `Command.allowed_tools`
/// and hooks in its optional captured SkillCommand payload. Builtin prompt
/// callbacks do not require that payload, but their tool grants still count.
///
/// `allowedTools` (:320) and `hooks` (:342) really are own keys of CC's command
/// object that the allowlist deliberately omits — a skill that grants tools or
/// installs session hooks must be confirmed. CC's "meaningful value" test skips
/// empty containers (:920-929), so an empty list or `hooks: {}` stays safe.
///
/// `shell` is NOT one of them, and the earlier deviation that treated it as one
/// is withdrawn. CC captures `shell` in the `getPromptForCommand` closure and
/// never assigns it to the command object —
/// `ast-grep --lang ts -p 'return { $$$ } satisfies Command'
/// src/skills/loadSkillsDir.ts` yields the one literal at :317-400, whose keys
/// include `allowedTools` and `hooks` but not `shell` — so a `shell:`-only skill
/// is auto-allowed there and asking here was a visible 1:1 break. It also bought
/// nothing: `FrontmatterShell` is the closed pair `bash | powershell`
/// (`frontmatterParser.ts:339`), it names an interpreter rather than a program,
/// and every `!` block that interpreter runs is itself permission-checked as
/// Bash/PowerShell against the `command` source this skill REPLACED with its own
/// `allowed-tools` (`loadSkillsDir.ts:377-392`) — empty, for a skill that
/// declares only `shell:`. So the prompt could not gate any execution the `!`
/// block would not gate anyway, while `shell: powershell` — the ordinary Windows
/// configuration — paid a confirmation on every invocation.
fn skill_has_only_safe_properties(command: &crate::commands::Command) -> bool {
    command.availability.is_empty()
        && command.call.is_none()
        && !command.supports_non_interactive
        && command.allowed_tools.is_empty()
        && command
            .prompt_command
            .as_ref()
            .is_none_or(|skill| skill.hooks.as_ref().is_none_or(|hooks| hooks.is_empty()))
}

/// Maps to: CC `SkillTool.ts:81-95#getAllCommands`.
/// Execution resolves the full command catalog; the discovery listing has a
/// different filter and must not decide whether a command can be invoked.
///
/// The catalog root is `getProjectRoot()` (`:91-92`): skills stay those of the
/// project the session started in, inside a worktree or an agent's cwd too.
fn get_all_commands(context: &crate::tool::ToolUseContext) -> Vec<crate::commands::Command> {
    // CC `SkillTool.ts:86-90` reads `context.getAppState().mcp.commands` ahead
    // of the catalog load (`:92`).
    let app_state = context.get_app_state();
    let mut commands = crate::commands::get_commands(&crate::bootstrap::state::get_project_root());
    for command in app_state.mcp.commands.iter().filter(|command| {
        command.kind == crate::commands::CommandKind::Prompt
            && command.loaded_from == Some(crate::skills::load_skills_dir::SkillLoadedFrom::Mcp)
    }) {
        if !commands
            .iter()
            .any(|existing| existing.name == command.name)
        {
            commands.push(command.clone());
        }
    }
    commands
}

/// Maps to CC `SkillTool.ts:209-214` command effort merge, which
/// `processSlashCommand.tsx:145-148` repeats for a typed command.
pub(crate) fn forked_skill_agent_definition(
    command: &crate::skills::load_skills_dir::SkillCommand,
    base_agent: &crate::tools::agent_tool::load_agents_dir::AgentDefinition,
) -> crate::tools::agent_tool::load_agents_dir::AgentDefinition {
    let mut agent = base_agent.clone();
    if let Some(effort) = command.effort.clone() {
        agent.effort = Some(effort);
    }
    agent
}

/// Maps to CC `executeForkedSkill` (`SkillTool.ts`:122).
///
/// #156: no `canUseTool`/`parentMessage` params — CC hands `canUseTool` to
/// `runAgent` (`SkillTool.ts:223-234`) only so `query()` can thread it to the
/// child's tool execution; this port's equivalent rides the cloned context
/// (`ToolUseContext.can_use_tool`), see the
/// RunAgentInput note in `run_agent.rs`.
async fn execute_forked_skill(
    command: &crate::skills::load_skills_dir::SkillCommand,
    command_name: &str,
    skill_args: Option<&str>,
    context: &crate::tool::ToolUseContext,
    on_progress: Option<crate::tool::ToolCallProgressFn<'_>>,
    parent_tool_use_id: Option<&str>,
) -> crate::tool::ToolResult {
    use crate::tools::agent_tool::run_agent::{self, RunAgentInput, RunAgentOutcome};
    use crate::utils::forked_agent::{extract_result_text, prepare_forked_command_context};

    let prepared = match prepare_forked_command_context(command, skill_args, context) {
        Ok(prepared) => prepared,
        Err(message) => return skill_tool_error(message),
    };

    let agent_definition = forked_skill_agent_definition(command, &prepared.base_agent);
    // Maps to: CC `tools/SkillTool/SkillTool.ts` passing `{ ...context, getAppState:
    // modifiedGetAppState }` into `runAgent`.
    let forked_context = context
        .clone()
        .with_get_app_state_override(prepared.modified_get_app_state.clone());

    let agent_id = run_agent::create_agent_id(None);
    let run_result = run_agent::run_agent(RunAgentInput {
        agent_definition: &agent_definition,
        prompt: &prepared.skill_content,
        description: Some(command_name),
        model_override: command.model.as_deref(),
        context: &forked_context,
        query_source: crate::constants::query_source::QuerySource::AgentCustom,
        // Maps to CC `SkillTool.ts:223-234`: the forked skill agent runs
        // `isAsync: false` with the PARENT context's tool pool
        // (`availableTools: context.options.tools`), not a recomputed worker
        // pool.
        is_async: false,
        can_show_permission_prompts: None,
        available_tools: Some(forked_context.tools.clone()),
        // CC `SkillTool.ts:223-236` omits `forkContextMessages` entirely, so it
        // is `undefined` there — a skill agent gets no parent conversation.
        fork_context_messages: None,
        preserve_tool_use_results: false,
        transcript_subdir: None,
        // CC `SkillTool.ts:223-234` passes no `override.abortController`; the
        // sync arm then shares the parent's controller (runAgent.ts:524-528).
        r#override: run_agent::RunAgentOverride {
            agent_id: Some(agent_id.as_str()),
            ..Default::default()
        },
        use_exact_tools: false,
        allowed_tools: None,
        worktree_path: None,
        // CC `executeForkedSkill` enters no cwd override: the fork inherits
        // the invoking agent's through ALS, so the run registers itself as
        // derived from `forked_context`.
        cwd_registration: None,
        parent_tool_use_id,
        on_progress,
        background_task_id: None,
        background_start_time_ms: None,
        background_progress_messages: &[],
        content_replacement_state: None,
        background_signal: None,
        on_message: None,
        on_cache_safe_params: None,
        prompt_messages: Some(prepared.prompt_messages),
    })
    .await;
    // CC `:285-288`, its `finally`. The skill's own body is not recorded: the
    // fork has it as its prompt.
    crate::bootstrap::state::clear_invoked_skills_for_agent(&agent_id);

    match run_result {
        Ok(RunAgentOutcome::Completed(completed)) => {
            let result_text = if completed.content.is_empty() {
                extract_result_text(&completed.messages, "Skill execution completed")
            } else {
                completed.content.join("\n")
            };
            crate::tool::ToolResult {
                data: crate::tool::ToolOutput::Skill(Output::Forked {
                    success: true,
                    command_name: command.name.clone(),
                    agent_id: completed.agent_id,
                    result: result_text,
                }),
                new_messages: Vec::new(),
            }
        }
        Ok(RunAgentOutcome::Backgrounded(_)) => skill_tool_error(format!(
            "Skill {command_name} forked execution was backgrounded unexpectedly"
        )),
        // `runAgent` throws `new AbortError()` (`runAgent.ts:808-809`), which
        // the catch renders as the interrupt notice (`toolErrors.ts:6-8`).
        Err(error) if error.is::<crate::tools::agent_tool::run_agent::AgentExecutionAborted>() => {
            skill_tool_error(crate::utils::messages::INTERRUPT_MESSAGE_FOR_TOOL_USE)
        }
        // CC `SkillTool.ts:223` runs the agent inside a try/finally with no
        // catch, and `call()` has none either: the error reaches
        // toolExecution's catch, which answers with `formatError(error)`, no
        // wrapper (`toolExecution.ts:1691`, `:1717-1724`).
        Err(error) => crate::tool::ToolResult {
            data: crate::tool::ToolOutput::Composed {
                content: crate::utils::tool_errors::format_error(&error),
                status: crate::types::message::ToolResultStatus::Error,
            },
            new_messages: Vec::new(),
        },
    }
}

impl crate::tool::ToolCall for SkillTool {
    fn input_schema(&self) -> &'static crate::utils::zod::Schema {
        input_schema()
    }

    fn name(&self) -> &'static str {
        "Skill"
    }

    /// Maps to: CC `SkillTool.ts:344` `prompt: async () =>
    /// getPrompt(getProjectRoot())` — the memoized `getPrompt`
    /// (`SkillTool/prompt.ts:173`) ignores its `_cwd` argument and returns a
    /// constant, so the zero-arg Rust builder is the same value.
    fn prompt(
        &self,
        _tool: &crate::types::tools::Tool,
        _options: &crate::tool::ToolPromptOptions<'_>,
    ) -> String {
        prompt::get_prompt()
    }

    /// Maps to: CC `SkillTool.ts:342`
    /// ``description: async ({ skill }) => `Execute skill: ${skill}` ``.
    ///
    /// This is the TOOL describing itself; `useCanUseTool.tsx:138-143` stamps it
    /// onto `ToolUseConfirm.description`. It is deliberately NOT the string the
    /// Skill dialog's dim line shows — that one is the SKILL's own description,
    /// carried by `PermissionAskDecision.metadata.command`
    /// (`SkillPermissionRequest.tsx:47-52,236`). CC uses the raw `skill` here,
    /// leading slash and all, not the normalized command name.
    fn description(&self, args: &serde_json::Value) -> String {
        format!(
            "Execute skill: {}",
            args.get("skill")
                .and_then(|value| value.as_str())
                .unwrap_or_default()
        )
    }

    /// Maps to: CC `SkillTool.ts:352` `toAutoClassifierInput({ skill })`.
    fn to_auto_classifier_input(&self, args: &serde_json::Value) -> String {
        args.get("skill")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string()
    }

    /// Maps to: CC `SkillTool.ts:354-430` `validateInput({ skill }, context)`.
    /// The remote-canonical branch (:377-396) is ant-only experimental and has
    /// no counterpart here.
    fn validate_input(
        &self,
        args: &serde_json::Value,
        context: &crate::tool::ToolUseContext,
    ) -> crate::tool::ValidationResult {
        use crate::tool::ValidationResult;

        let skill = args
            .get("skill")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        let Some(command_name) = normalize_skill_name(Some(skill)) else {
            return ValidationResult::error(format!("Invalid skill format: {skill}"), 1);
        };

        let commands = get_all_commands(context);
        let Some(command) = crate::commands::find_command(&command_name, &commands) else {
            return ValidationResult::error(format!("Unknown skill: {command_name}"), 2);
        };
        if command.disable_model_invocation {
            return ValidationResult::error(
                format!(
                    "Skill {command_name} cannot be used with {} tool due to disable-model-invocation",
                    constants::SKILL_TOOL_NAME
                ),
                4,
            );
        }
        if command.kind != crate::commands::CommandKind::Prompt {
            return ValidationResult::error(
                format!("Skill {command_name} is not a prompt-based skill"),
                5,
            );
        }
        ValidationResult::Ok
    }

    /// Maps to: CC `SkillTool.ts:432-578` `checkPermissions({ skill, args })`.
    /// Deny rules win, then allow rules, then the safe-properties auto-allow,
    /// and anything left prompts with exact + prefix rule suggestions.
    fn check_permissions(
        &self,
        args: &serde_json::Value,
        context: &crate::tool::ToolUseContext,
    ) -> crate::utils::permissions::permission_result::PermissionResult {
        use crate::types::permissions::{
            PermissionBehavior, PermissionRuleValue, PermissionUpdate, PermissionUpdateDestination,
        };
        use crate::utils::permissions::permission_result::{
            PermissionDecisionReason, PermissionResult,
        };

        let command_name = normalize_skill_name(args.get("skill").and_then(|value| value.as_str()))
            .unwrap_or_default();
        // CC `SkillTool.ts:442-443` reads `appState.toolPermissionContext`
        // once, ahead of the command lookup; both rule passes use that value.
        let permission_context =
            std::sync::Arc::clone(&context.get_app_state().tool_permission_context);
        let commands = get_all_commands(context);
        let command = crate::commands::find_command(&command_name, &commands);

        for behavior in [PermissionBehavior::Deny, PermissionBehavior::Allow] {
            let rules = crate::utils::permissions::permissions::get_rule_by_contents_for_tool_name(
                &permission_context,
                constants::SKILL_TOOL_NAME,
                behavior,
            );
            for (rule_content, rule) in rules {
                if !skill_rule_matches(&rule_content, &command_name) {
                    continue;
                }
                return match behavior {
                    PermissionBehavior::Deny => PermissionResult::Deny {
                        message: "Skill execution blocked by permission rules".to_string(),
                        decision_reason: PermissionDecisionReason::Rule { rule },
                        tool_use_id: None,
                    },
                    _ => PermissionResult::Allow {
                        updated_input: Some(args.clone()),
                        user_modified: None,
                        decision_reason: Some(PermissionDecisionReason::Rule { rule }),
                        tool_use_id: None,
                        accept_feedback: None,
                        content_blocks: Vec::new(),
                    },
                };
            }
        }

        if command.is_some_and(|command| {
            command.kind == crate::commands::CommandKind::Prompt
                && skill_has_only_safe_properties(command)
        }) {
            return PermissionResult::Allow {
                updated_input: Some(args.clone()),
                user_modified: None,
                decision_reason: None,
                tool_use_id: None,
                accept_feedback: None,
                content_blocks: Vec::new(),
            };
        }

        let suggestions = [command_name.clone(), format!("{command_name}:*")]
            .into_iter()
            .map(|rule_content| PermissionUpdate::AddRules {
                destination: PermissionUpdateDestination::LocalSettings,
                behavior: PermissionBehavior::Allow,
                rules: vec![PermissionRuleValue::new(
                    constants::SKILL_TOOL_NAME,
                    Some(rule_content),
                )],
            })
            .collect();
        PermissionResult::Ask {
            message: format!("Execute skill: {command_name}"),
            updated_input: None,
            decision_reason: None,
            suggestions,
            blocked_path: None,
            // Maps to: CC `SkillTool.ts:576`
            // `metadata: commandObj ? { command: commandObj } : undefined` —
            // `commandObj` is the resolved command looked up at `:446-447`
            // (`findCommand(commandName, await getAllCommands(context))`), i.e.
            // the same `command` this function already holds. CC hands over the
            // WHOLE Command object; `PermissionCommandMetadata`
            // (`types/permissions.ts:157-162`) names only `name`/`description`
            // and keeps the rest behind an index signature.
            //
            // `SkillPermissionRequest.tsx:236` renders `commandObj?.description`,
            // which is the SKILL's own description — not
            // `toolUseConfirm.description` (`SkillTool.ts:342`
            // `Execute skill: ${skill}`) and not the decision's `message`.
            metadata: command.as_ref().map(|command| {
                crate::utils::permissions::permission_result::PermissionMetadata::Command {
                    command:
                        crate::utils::permissions::permission_result::PermissionCommandMetadata {
                            name: command.name.to_string(),
                            description: Some(
                                crate::commands::command_description(command).into_owned(),
                            ),
                            extra: std::collections::BTreeMap::new(),
                        },
                }
            }),
            is_bash_security_check_for_misparsing: false,
            pending_classifier_check: None,
            content_blocks: Vec::new(),
        }
    }

    fn call<'a>(
        &'a self,
        args: &'a serde_json::Value,
        request: &'a crate::types::permissions::PermissionRequest,
        context: &'a crate::tool::ToolUseContext,
        _can_use_tool: Option<crate::tool::CanUseToolFn<'a>>,
        _parent_message: Option<&'a crate::types::message::AssistantMessage>,
        on_progress: Option<crate::tool::ToolCallProgressFn<'a>>,
    ) -> futures::future::BoxFuture<'a, crate::tool::ToolResult> {
        Box::pin(async move {
            // An empty name is looked up like any other and finds nothing.
            let command_name =
                normalize_skill_name(args.get("skill").and_then(|value| value.as_str()))
                    .unwrap_or_default();
            let skill_args = args.get("args").and_then(|value| value.as_str());
            let commands = get_all_commands(context);
            // CC's call finds none and hands the name on to
            // `processPromptSlashCommand`, which throws
            // (`processSlashCommand.tsx:1096-1099`).
            let Some(command) = crate::commands::find_command(&command_name, &commands) else {
                return skill_tool_error(format!("Unknown command: {command_name}"));
            };
            // `disable-model-invocation` is `validateInput`'s refusal
            // (`SkillTool.ts:412`); `call` runs what it is handed.
            if let Some(skill) = command.prompt_command.as_deref() {
                if skill.execution_context
                    == crate::skills::load_skills_dir::SkillExecutionContext::Fork
                {
                    return execute_forked_skill(
                        skill,
                        &command_name,
                        skill_args,
                        context,
                        on_progress,
                        Some(request.tool_use_id.as_str()),
                    )
                    .await;
                }
            }
            // CC SkillTool.ts:633-644,754-759: this shared owner performs
            // callback -> hooks -> invocation -> metadata/meta/permissions.
            // Do not independently repeat any of those side effects here.
            let mut processed = match crate::utils::process_user_input::process_slash_command::process_prompt_slash_command(
                &command_name, skill_args.unwrap_or_default(), &commands, context, Vec::new(),
            ) {
                Ok(processed) => processed,
                Err(error) => return skill_tool_error(error.to_string()),
            };
            // The rest of that owner: the expanded prompt's attachments, a
            // submitted input's whole pass (`processSlashCommand.tsx:1222-1252`).
            crate::utils::process_user_input::process_slash_command::add_prompt_command_attachments(
                &mut processed, 0, context,
            )
            .await;
            if !processed.should_query {
                return skill_tool_error("Command processing failed");
            }
            let allowed_tools = processed.allowed_tools.unwrap_or_default();
            let model = command
                .prompt_command
                .as_ref()
                .and_then(|skill| skill.model.clone());
            let effort = command
                .prompt_command
                .as_ref()
                .and_then(|skill| skill.effort.clone());
            // CC SkillTool.ts:734-752 drops only the command display row.
            // Rust's existing Meta* carrier distinguishes callback content
            // from that plain string metadata; attachments remain model-visible.
            let new_messages = processed
                .messages
                .into_iter()
                .filter_map(|row| {
                    use crate::types::message::{Message, RenderableMessageKind, UserContent};
                    match row.kind {
                        RenderableMessageKind::User { message } => {
                            if matches!(message.content.as_slice(), [UserContent::Text(text)]
                            if text.contains("<command-message>"))
                            {
                                None
                            } else {
                                Some(Message::User(message))
                            }
                        }
                        RenderableMessageKind::Attachment(attachment) => Some(Message::Attachment(
                            crate::types::message::AttachmentMessage {
                                uuid: row.uuid,
                                timestamp: chrono::Utc::now(),
                                attachment,
                                wire_payload: None,
                            },
                        )),
                        RenderableMessageKind::System(message) => Some(Message::System(message)),
                        _ => None,
                    }
                })
                .collect();
            crate::tool::ToolResult {
                data: crate::tool::ToolOutput::Skill(Output::Inline {
                    success: true,
                    command_name,
                    allowed_tools: (!allowed_tools.is_empty()).then(|| allowed_tools.clone()),
                    model: model.clone(),
                    status: None,
                    context_modifier: SkillContextModifier::new(allowed_tools, model, effort),
                }),
                new_messages,
            }
        })
    }

    fn map_tool_result_to_tool_result_block_param(
        &self,
        data: &crate::tool::ToolOutput,
        _tool_use_id: &str,
    ) -> (String, crate::types::message::ToolResultStatus) {
        match data {
            crate::tool::ToolOutput::Skill(Output::Forked {
                command_name,
                result,
                ..
            }) => (
                format!(
                    "Skill \"{command_name}\" completed (forked execution).\n\nResult:\n{result}"
                ),
                crate::types::message::ToolResultStatus::Success,
            ),
            crate::tool::ToolOutput::Skill(Output::Inline { command_name, .. }) => (
                format!("Launching skill: {command_name}"),
                crate::types::message::ToolResultStatus::Success,
            ),
            crate::tool::ToolOutput::Composed {
                content, status, ..
            } => (content.clone(), *status),
            _ => (
                "<tool_use_error>tool output variant not handled by Skill result mapper</tool_use_error>"
                    .to_string(),
                crate::types::message::ToolResultStatus::Error,
            ),
        }
    }

    /// Maps to: CC recording SkillTool's `Output` union as the message's
    /// `toolUseResult`.
    fn tool_use_result(&self, data: &crate::tool::ToolOutput) -> Option<serde_json::Value> {
        match data {
            crate::tool::ToolOutput::Skill(output) => Some(ui::output_to_value(output)),
            crate::tool::ToolOutput::Composed {
                content,
                status: crate::types::message::ToolResultStatus::Error,
                ..
            } => {
                // An error `call()` threw is recorded as toolExecution's
                // catch records it, `Error: ${content}` (`:1726`).
                Some(serde_json::Value::String(format!("Error: {content}")))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};

    fn context_with_general_purpose_agent() -> crate::tool::ToolUseContext {
        let agent = crate::tools::agent_tool::load_agents_dir::AgentDefinition::new(
            "general-purpose",
            "General agent",
            crate::tools::agent_tool::load_agents_dir::AgentDefinitionSource::BuiltIn,
        );
        crate::tool::ToolUseContext::default().with_agent_definitions(std::sync::Arc::new(
            crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult {
                active_agents: vec![agent.clone()],
                all_agents: vec![agent],
                failed_files: Vec::new(),
                allowed_agent_types: None,
            },
        ))
    }

    #[test]
    fn skill_execution_matches_official_builtin_prompt_pipeline() {
        use crate::tool::ToolCall;
        use crate::types::message::{Message, UserContent};
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "0");
        let agent = format!("skill-builtin-{}", uuid::Uuid::new_v4());
        let mut context = crate::tool::ToolUseContext::default();
        // Without the Skill tool, the prompt's attachments list no skills.
        context.tools = Vec::new();
        let args = serde_json::json!({"skill": "/init"});
        assert!(SkillTool.validate_input(&args, &context).is_ok());
        assert!(matches!(
            SkillTool.check_permissions(&args, &context),
            crate::utils::permissions::permission_result::PermissionResult::Allow { .. }
        ));
        let listed =
            crate::commands::get_skill_tool_commands(&crate::bootstrap::state::get_original_cwd());
        assert!(!listed.iter().any(|command| command.name == "init"
            && command.source == crate::commands::CommandSource::Builtin));
        let request = crate::utils::permissions::permissions::mock_permission_request_with_input(
            "perm-builtin",
            "toolu_builtin",
            "Skill",
            "init",
            args.clone(),
            crate::types::permissions::PermissionMode::Default,
        );
        let result =
            futures::executor::block_on(crate::utils::agent_context::run_with_agent_context(
                crate::utils::agent_context::subagent_spawn_context(&*agent, "probe", false, None),
                || SkillTool.call(&args, &request, &context, None, None, None),
            ));
        assert!(
            matches!(&result.data, crate::tool::ToolOutput::Skill(Output::Inline {
            success: true, command_name, allowed_tools: None, model: None, status: None, ..
        }) if command_name == "init")
        );
        let expected = crate::commands::init::get_prompt_for_command();
        assert_eq!(result.new_messages.len(), 2);
        assert!(matches!(&result.new_messages[0], Message::User(user)
            if matches!(user.content.as_slice(), [UserContent::MetaText(text)] if text == expected)));
        assert!(
            matches!(&result.new_messages[1], Message::Attachment(attachment)
            if matches!(&attachment.attachment, crate::utils::attachments::Attachment::CommandPermissions {
                allowed_tools, model: None,
            } if allowed_tools.is_empty()))
        );
        let invoked = crate::bootstrap::state::get_invoked_skills_for_agent(Some(&agent));
        assert_eq!(invoked.len(), 1);
        assert_eq!(invoked[0].skill_path, "builtin:init");
        assert_eq!(invoked[0].content, expected);
        crate::bootstrap::state::clear_invoked_skills_for_agent(&agent);
    }

    #[test]
    fn skill_execution_matches_official_catalog_validation_boundaries() {
        use crate::tool::{ToolCall, ValidationResult};
        let mut context = crate::tool::ToolUseContext::default();
        let mut disabled = crate::commands::Command::from_skill(skill_fixture(None));
        disabled.name = "skill-disabled-probe".into();
        disabled.loaded_from = Some(crate::skills::load_skills_dir::SkillLoadedFrom::Mcp);
        disabled.disable_model_invocation = true;
        context.mcp_state_mut().commands.push(disabled);
        let mut plain = crate::commands::Command::from_skill(skill_fixture(None));
        plain.name = "plain-mcp-prompt-probe".into();
        plain.loaded_from = None;
        context.mcp_state_mut().commands.push(plain);
        for (name, code, text) in [
            ("skill-disabled-probe", 4, "disable-model-invocation"),
            ("plain-mcp-prompt-probe", 2, "Unknown skill"),
            ("help", 5, "not a prompt-based skill"),
        ] {
            assert!(
                matches!(SkillTool.validate_input(&serde_json::json!({"skill": name}), &context),
                ValidationResult::Error { message, error_code } if error_code == code && message.contains(text)),
                "{name}"
            );
        }
        let mut duplicate = crate::commands::Command::from_skill(skill_fixture(None));
        duplicate.name = "init".into();
        duplicate.loaded_from = Some(crate::skills::load_skills_dir::SkillLoadedFrom::Mcp);
        context.mcp_state_mut().commands.push(duplicate);
        let catalog = get_all_commands(&context);
        assert_eq!(
            catalog
                .iter()
                .filter(|command| command.name == "init")
                .count(),
            1
        );
        assert_eq!(
            crate::commands::find_command("init", &catalog)
                .unwrap()
                .source,
            crate::commands::CommandSource::Builtin
        );
    }

    /// Maps to: CC `SkillTool.ts:91-92` — the invocable catalog is
    /// `getCommands(getProjectRoot())`. With the original cwd and the cwd each
    /// in another checkout, the project's skill validates and theirs are
    /// unknown.
    #[test]
    fn skill_catalog_is_the_project_root_commands() {
        use crate::tool::{ToolCall, ValidationResult};
        struct RemoveOnDrop(std::path::PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root = RemoveOnDrop(std::env::temp_dir().canonicalize().unwrap().join(format!(
            "cometix-skill-catalog-root-{}",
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
        let context = crate::tool::ToolUseContext::default();

        assert!(matches!(
            SkillTool.validate_input(&serde_json::json!({"skill": "project-probe"}), &context),
            ValidationResult::Ok
        ));
        for other in ["worktree-probe", "cwd-probe"] {
            assert!(
                matches!(
                    SkillTool.validate_input(&serde_json::json!({"skill": other}), &context),
                    ValidationResult::Error { error_code: 2, .. }
                ),
                "{other}"
            );
        }
    }

    #[test]
    fn skill_tool_call_loads_inline_skill_and_injects_prompt_message() {
        use crate::tool::ToolCall;
        use std::io::Write;

        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root =
            std::env::temp_dir().join(format!("cometix-skill-tool-call-{}", uuid::Uuid::new_v4()));
        let skill_file = root
            .join(".claude")
            .join("skills")
            .join("commit")
            .join("SKILL.md");
        std::fs::create_dir_all(skill_file.parent().unwrap()).unwrap();
        let mut file = std::fs::File::create(&skill_file).unwrap();
        file.write_all(
            b"---\ndescription: Commit changes\nallowed-tools: Bash, Read\narguments: message\nmodel: opus\n---\nCreate commit: $message\nDir: ${CLAUDE_SKILL_DIR}\nSession: ${CLAUDE_SESSION_ID}\nFollow @guide.txt",
        )
        .unwrap();
        std::fs::write(root.join("guide.txt"), "commit guide\n").unwrap();

        let old_session = crate::bootstrap::state::get_session_id();
        let project = PinnedProjectDir::at(&root);
        crate::bootstrap::state::set_session_id("session-skill-test");

        let request = crate::utils::permissions::permissions::mock_permission_request_with_input(
            "perm-skill".to_string(),
            "toolu_skill".to_string(),
            "Skill".to_string(),
            "commit".to_string(),
            serde_json::json!({"skill": "/commit", "args": "fix"}),
            crate::types::permissions::PermissionMode::Default,
        );

        // Without the Skill tool, the prompt's attachments list no skills.
        let mut context = crate::tool::ToolUseContext::default();
        context.tools = Vec::new();
        let result = futures::executor::block_on(SkillTool.call(
            &request.input,
            &request,
            &context,
            None,
            None,
            None,
        ));

        drop(project);
        crate::bootstrap::state::set_session_id(old_session);

        let crate::tool::ToolOutput::Skill(Output::Inline {
            command_name,
            allowed_tools,
            model,
            status,
            ..
        }) = result.data
        else {
            panic!("expected inline Skill output");
        };
        assert_eq!(command_name, "commit");
        assert_eq!(
            allowed_tools.as_deref(),
            Some(&["Bash".to_string(), "Read".to_string()][..])
        );
        // The skill's model was resolved when it loaded.
        assert_eq!(
            model,
            Some(crate::utils::model::model::parse_user_specified_model(
                "opus"
            ))
        );
        // The inline main shape carries no status (SkillTool.ts:768-773).
        assert_eq!(status, None);
        assert_eq!(result.new_messages.len(), 3);
        let crate::types::message::Message::User(message) = &result.new_messages[0] else {
            panic!("expected user message");
        };
        let crate::types::message::UserContent::MetaText(text) = &message.content[0] else {
            panic!("expected text content");
        };
        assert!(text.contains("Create commit: fix"));
        assert!(text.contains("Session: session-skill-test"));
        assert!(text.contains("Base directory for this skill:"));
        // What the prompt mentions goes before the permissions
        // (`processSlashCommand.tsx:1236-1252`).
        assert!(
            matches!(&result.new_messages[1], crate::types::message::Message::Attachment(attachment)
            if attachment.attachment_type() == "file"
                && attachment.attachment.to_wire()["content"]["file"]["content"] == "commit guide\n")
        );
        assert!(
            matches!(&result.new_messages[2], crate::types::message::Message::Attachment(attachment)
            if matches!(&attachment.attachment, crate::utils::attachments::Attachment::CommandPermissions { allowed_tools, model }
                if allowed_tools == &vec!["Bash".to_string(), "Read".to_string()]
                    && model == &Some(crate::utils::model::model::parse_user_specified_model("opus"))))
        );
    }

    #[test]
    fn skill_tool_call_expands_allowed_prompt_shell_commands() {
        use crate::tool::ToolCall;
        use std::io::Write;

        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root =
            std::env::temp_dir().join(format!("cometix-skill-tool-shell-{}", uuid::Uuid::new_v4()));
        let skill_file = root
            .join(".claude")
            .join("skills")
            .join("shell")
            .join("SKILL.md");
        std::fs::create_dir_all(skill_file.parent().unwrap()).unwrap();
        let mut file = std::fs::File::create(&skill_file).unwrap();
        // `printf`, not `echo`: `echo` is read-only classified
        // (bash_tool/read_only_validation.rs:1370) and therefore auto-allowed,
        // so an echo fixture would pass without the frontmatter grant.
        file.write_all(
            b"---\ndescription: Shell skill\nallowed-tools: Bash(printf *)\n---\nResult: !`printf skill-shell-output`",
        )
        .unwrap();

        let project = PinnedProjectDir::at(&root);

        let request = crate::utils::permissions::permissions::mock_permission_request_with_input(
            "perm-skill".to_string(),
            "toolu_skill".to_string(),
            "Skill".to_string(),
            "shell".to_string(),
            serde_json::json!({"skill": "shell"}),
            crate::types::permissions::PermissionMode::Default,
        );
        let result = futures::executor::block_on(SkillTool.call(
            &request.input,
            &request,
            &crate::tool::ToolUseContext::default(),
            None,
            None,
            None,
        ));
        drop(project);

        let crate::tool::ToolOutput::Skill(_) = result.data else {
            panic!("expected Skill output");
        };
        let crate::types::message::Message::User(message) = &result.new_messages[0] else {
            panic!("expected user message");
        };
        let crate::types::message::UserContent::MetaText(text) = &message.content[0] else {
            panic!("expected text content");
        };
        assert!(text.contains("Result: skill-shell-output"));
        assert!(!text.contains("!`"));
    }

    /// An agent with its own `cwd` invoking an inline skill whose prompt runs
    /// `` !`pwd` ``: CC expands it on the Skill call's chain
    /// (`loadSkillsDir.ts:371-397`) through BashTool, whose `exec` spawns at
    /// `pwd()` (`Shell.ts:218`) — the agent's override
    /// (`AgentTool.tsx:913-917`). The skill itself is still found under the
    /// project, which the override does not move.
    #[test]
    fn inline_skill_called_by_an_agent_runs_its_shell_commands_in_the_agents_directory() {
        use crate::tool::ToolCall;

        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-skill-agent-shell-{}",
            uuid::Uuid::new_v4()
        ));
        let skill_file = root.join(".claude/skills/where/SKILL.md");
        std::fs::create_dir_all(skill_file.parent().unwrap()).unwrap();
        std::fs::write(
            &skill_file,
            "---\ndescription: Where skill\nallowed-tools: Bash(pwd)\n---\nDir: !`pwd`",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("agent-dir")).unwrap();
        // Canonical, so the shell's `pwd` and the given path agree on macOS.
        let root = root.canonicalize().unwrap();
        let agent_dir = root.join("agent-dir");
        let project = PinnedProjectDir::at(&root);
        let agent_id = format!("agent-skill-shell-{}", uuid::Uuid::new_v4().simple());
        let _registration =
            crate::utils::cwd::register_agent_cwd(&agent_id, Some(&agent_dir), None);
        let context = crate::tool::ToolUseContext::default().with_agent_id(Some(agent_id));
        let request = crate::utils::permissions::permissions::mock_permission_request_with_input(
            "perm-skill".to_string(),
            "toolu_skill".to_string(),
            "Skill".to_string(),
            "where".to_string(),
            serde_json::json!({"skill": "where"}),
            crate::types::permissions::PermissionMode::Default,
        );

        let result = futures::executor::block_on(crate::utils::cwd::run_with_cwd_override(
            agent_dir.clone(),
            SkillTool.call(&request.input, &request, &context, None, None, None),
        ));
        drop(project);
        let _ = std::fs::remove_dir_all(&root);

        let crate::types::message::Message::User(message) = &result.new_messages[0] else {
            panic!("expected user message");
        };
        let crate::types::message::UserContent::MetaText(text) = &message.content[0] else {
            panic!("expected text content");
        };
        assert!(
            text.contains(&format!("Dir: {}", agent_dir.display())),
            "{}",
            text.as_str()
        );
    }

    #[test]
    fn skill_declaring_hooks_is_not_auto_allowed_by_safe_properties() {
        // Maps to CC `SAFE_SKILL_PROPERTIES` (SkillTool.ts:875-908): `hooks` is
        // an own key of the command object (:342) that the allowlist omits, so
        // `skillHasOnlySafeProperties` returns false and the dialog opens. CC's
        // meaningful-value test skips empty containers (:920-929), so `hooks: {}`
        // stays safe. Old shape: `SkillCommand` had no `hooks` field, so a
        // hook-installing skill was silently auto-allowed.
        let plain = skill_fixture(None);
        assert!(skill_has_only_safe_properties(
            &crate::commands::Command::from_skill(plain)
        ));

        let empty = skill_fixture(Some(crate::services::hooks::HooksConfig::new()));
        assert!(skill_has_only_safe_properties(
            &crate::commands::Command::from_skill(empty)
        ));

        let with_hooks = skill_fixture(Some(
            serde_json::from_value(serde_json::json!({
                "Stop": [{"hooks": [{"type": "command", "command": "echo hi"}]}]
            }))
            .unwrap(),
        ));
        assert!(!skill_has_only_safe_properties(
            &crate::commands::Command::from_skill(with_hooks)
        ));
    }

    #[test]
    fn builtin_allowed_tools_matches_official_safe_properties() {
        // CC SkillTool.ts:913-934 checks own command properties, including
        // builtin allowedTools; a filesystem SkillCommand is not required.
        let mut command = crate::commands::statusline::command();
        assert!(command.prompt_command.is_none());
        assert!(!skill_has_only_safe_properties(&command));
        command.allowed_tools.clear();
        assert!(skill_has_only_safe_properties(&command));
        command.allowed_tools.push(String::new());
        // Source tests array length, not the truthiness of each tool string.
        assert!(!skill_has_only_safe_properties(&command));
    }

    #[test]
    fn shell_only_skill_is_auto_allowed_like_official() {
        // Maps to CC `SAFE_SKILL_PROPERTIES` / `skillHasOnlySafeProperties`
        // (SkillTool.ts:875-933). `shell` is not an own key of the command
        // object CC builds (`loadSkillsDir.ts:317-400` — `createSkillCommand`
        // closes over it), so `Object.keys(command)` never sees it and a
        // `shell:`-only skill needs no confirmation. Old shape: the port stored
        // `shell` as a field and treated it like `allowed-tools`, so every
        // `shell: powershell` skill — the ordinary Windows configuration —
        // opened a permission dialog CC does not open. The assert fails; it
        // does not hang.
        let mut shell_only = skill_fixture(None);
        shell_only.shell = Some(crate::utils::frontmatter_parser::FrontmatterShell::PowerShell);
        assert!(skill_has_only_safe_properties(
            &crate::commands::Command::from_skill(shell_only)
        ));

        // The two keys CC's allowlist really does omit still ask.
        let mut with_tools = skill_fixture(None);
        with_tools.allowed_tools = vec!["Bash(rm *)".to_string()];
        assert!(!skill_has_only_safe_properties(
            &crate::commands::Command::from_skill(with_tools)
        ));
    }

    fn skill_fixture(
        hooks: Option<crate::services::hooks::HooksConfig>,
    ) -> crate::skills::load_skills_dir::SkillCommand {
        use crate::skills::load_skills_dir::{
            SkillCommand, SkillExecutionContext, SkillLoadedFrom, SkillSource,
        };
        SkillCommand {
            name: "fixture".to_string(),
            display_name: None,
            description: "Fixture".to_string(),
            has_user_specified_description: true,
            markdown_content: "body".to_string(),
            content_length: 4,
            allowed_tools: Vec::new(),
            argument_hint: None,
            argument_names: Vec::new(),
            when_to_use: None,
            version: None,
            model: None,
            effort: None,
            disable_model_invocation: false,
            user_invocable: true,
            execution_context: SkillExecutionContext::Inline,
            agent: None,
            shell: None,
            hooks,
            paths: None,
            source: SkillSource::ProjectSettings,
            loaded_from: SkillLoadedFrom::Skills,
            skill_root: None,
            file_path: std::path::PathBuf::from("SKILL.md"),
        }
    }

    fn command_allow_rules(
        context: &crate::tool::ToolUseContext,
    ) -> Vec<crate::types::permissions::PermissionRuleValue> {
        context
            .get_app_state()
            .tool_permission_context
            .always_allow_rules
            .get(&crate::types::permissions::PermissionRuleSource::Command)
            .cloned()
            .unwrap_or_default()
    }

    #[test]
    fn skill_context_modifier_applies_all_three_frontmatter_overrides() {
        // Maps to CC `SkillTool.ts:775-838`. Old shape: the port produced no
        // `contextModifier` at all, so a skill's `allowed-tools`, `model:` and
        // `effort:` reached only the skill's own `!` blocks and were invisible
        // to every tool use the model made afterwards.
        let modifier = SkillContextModifier::new(
            vec!["Bash(printf *)".to_string()],
            Some("opus".to_string()),
            Some(crate::utils::effort::EffortValue::Named("high".to_string())),
        )
        .expect("frontmatter carries all three captures");

        let mut context = crate::tool::ToolUseContext::default();
        context.main_loop_model = Some("claude-sonnet-4-5".to_string());
        modifier.modify_context(&mut context);

        assert_eq!(
            command_allow_rules(&context),
            vec![crate::types::permissions::PermissionRuleValue::new(
                "Bash",
                Some("printf *".to_string())
            )]
        );
        assert_eq!(context.main_loop_model.as_deref(), Some("opus"));
        // CC `SkillTool.ts:822-836`: the effort is what the wrapped
        // `getAppState` reports.
        assert_eq!(
            context.get_app_state().effort_value,
            Some(crate::utils::effort::EffortValue::Named("high".to_string()))
        );
    }

    #[test]
    fn skill_context_modifier_unions_command_rules_instead_of_replacing_them() {
        // CC `SkillTool.ts:788-803` spreads the existing `command` rules into a
        // `new Set` before appending — a UNION. That is a THIRD rule, distinct
        // from the two the port already had: the fork path
        // (`forkedAgent.ts:147-171`) also unions but only for the forked
        // agent's own context, and the inline `!` block override
        // (`loadSkillsDir.ts:377-392`) unconditionally REPLACES `command`.
        let mut context = crate::tool::ToolUseContext::default();
        context
            .tool_permission_context_mut()
            .always_allow_rules
            .insert(
                crate::types::permissions::PermissionRuleSource::Command,
                vec![crate::types::permissions::PermissionRuleValue::new(
                    "Read", None,
                )],
            );

        let modifier = SkillContextModifier::new(
            vec!["Bash(printf *)".to_string(), "Read".to_string()],
            None,
            None,
        )
        .expect("allowed-tools alone is enough");
        modifier.modify_context(&mut context);

        // The pre-existing rule survives (union, not replace) and the duplicate
        // `Read` is deduped, matching CC's `new Set([...])`.
        assert_eq!(
            command_allow_rules(&context),
            vec![
                crate::types::permissions::PermissionRuleValue::new("Read", None),
                crate::types::permissions::PermissionRuleValue::new(
                    "Bash",
                    Some("printf *".to_string())
                ),
            ]
        );
    }

    #[test]
    fn skill_context_modifier_stays_out_of_the_app_store() {
        // CC's modifier only wraps `getAppState`; it never calls `setAppState`.
        // `REPL.tsx:3688-3696` states the rule for the sibling effort override:
        // "wrapping getAppState keeps the override out of the global store so
        // background agents and UI subscribers (Spinner, LogoV2) never see it."
        // So the effect is scoped to this query's context chain and is gone
        // once the next user turn builds a fresh `getToolUseContext(...)`.
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let mut context = crate::tool::ToolUseContext::default().with_app_store(store.clone());

        let modifier =
            SkillContextModifier::new(vec!["Bash(printf *)".to_string()], None, None).unwrap();
        modifier.modify_context(&mut context);

        assert_eq!(command_allow_rules(&context).len(), 1);
        assert!(
            store
                .get()
                .tool_permission_context
                .always_allow_rules
                .get(&crate::types::permissions::PermissionRuleSource::Command)
                .is_none()
        );
    }

    #[test]
    fn skill_context_modifier_absent_when_every_capture_is_empty() {
        // CC's closure is the identity function with no allowedTools, a falsy
        // `model` (empty string is falsy in JS) and `effort === undefined`.
        assert!(SkillContextModifier::new(Vec::new(), None, None).is_none());
        assert!(SkillContextModifier::new(Vec::new(), Some(String::new()), None).is_none());
        assert!(SkillContextModifier::new(Vec::new(), Some("opus".to_string()), None).is_some());

        // A falsy `model` alone does not override, matching `if (model)`.
        let mut context = crate::tool::ToolUseContext::default();
        context.main_loop_model = Some("claude-sonnet-4-5".to_string());
        SkillContextModifier::new(vec!["Read".to_string()], Some(String::new()), None)
            .unwrap()
            .modify_context(&mut context);
        assert_eq!(
            context.main_loop_model.as_deref(),
            Some("claude-sonnet-4-5")
        );
    }

    #[test]
    fn skill_tool_call_returns_the_context_modifier_from_frontmatter() {
        use crate::tool::ToolCall;
        use std::io::Write;

        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-skill-tool-modifier-{}",
            uuid::Uuid::new_v4()
        ));
        let skill_file = root
            .join(".claude")
            .join("skills")
            .join("review")
            .join("SKILL.md");
        std::fs::create_dir_all(skill_file.parent().unwrap()).unwrap();
        let mut file = std::fs::File::create(&skill_file).unwrap();
        file.write_all(
            b"---\ndescription: Review\nallowed-tools: Bash(printf *), Read\nmodel: opus\neffort: high\n---\nReview body",
        )
        .unwrap();

        let project = PinnedProjectDir::at(&root);
        let request = crate::utils::permissions::permissions::mock_permission_request_with_input(
            "perm-skill".to_string(),
            "toolu_skill".to_string(),
            "Skill".to_string(),
            "review".to_string(),
            serde_json::json!({"skill": "review"}),
            crate::types::permissions::PermissionMode::Default,
        );
        let result = futures::executor::block_on(SkillTool.call(
            &request.input,
            &request,
            &crate::tool::ToolUseContext::default(),
            None,
            None,
            None,
        ));
        drop(project);
        let _ = std::fs::remove_dir_all(&root);

        let crate::tool::ToolOutput::Skill(Output::Inline {
            context_modifier, ..
        }) = &result.data
        else {
            panic!("expected inline Skill output");
        };
        let modifier = context_modifier
            .as_ref()
            .expect("inline skills return a contextModifier");
        assert_eq!(
            modifier.allowed_tools,
            vec!["Bash(printf *)".to_string(), "Read".to_string()]
        );
        // The skill's model was resolved when it loaded.
        assert_eq!(
            modifier.model,
            Some(crate::utils::model::model::parse_user_specified_model(
                "opus"
            ))
        );
        assert_eq!(
            modifier.effort,
            Some(crate::utils::effort::EffortValue::Named("high".to_string()))
        );

        // The carrier never reaches the recorded `toolUseResult`: CC's wire
        // shape is the `data` object alone (`SkillTool.ts:768-773`).
        let recorded = SkillTool.tool_use_result(&result.data).unwrap();
        assert!(recorded.get("effort").is_none());
        assert!(recorded.get("contextModifier").is_none());
    }

    /// CC `SkillTool.ts:82-90`: only MCP skills (`loadedFrom === 'mcp'`) join
    /// the catalog, "not plain MCP prompts". A plain prompt's command name is
    /// an unknown skill even though `mcp.commands` holds it.
    #[test]
    fn plain_mcp_prompts_are_not_skills() {
        use crate::tool::ToolCall as _;
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let prompt = |prompt_name: &str| {
            crate::services::mcp::client::mcp_command_for_test(
                "docs",
                prompt_name,
                Some("Summarize docs"),
                &["path"],
            )
        };
        let mut skill = prompt("skill");
        skill.loaded_from = Some(crate::skills::load_skills_dir::SkillLoadedFrom::Mcp);
        let mut context = crate::tool::ToolUseContext::default();
        context
            .mcp_state_mut()
            .commands
            .extend([prompt("summarize"), skill]);

        let catalog = get_all_commands(&context);
        assert!(
            !catalog
                .iter()
                .any(|command| command.name == "mcp__docs__summarize")
        );
        assert!(
            catalog
                .iter()
                .any(|command| command.name == "mcp__docs__skill")
        );

        let request = crate::utils::permissions::permissions::mock_permission_request_with_input(
            "perm-skill".to_string(),
            "toolu_skill".to_string(),
            "Skill".to_string(),
            "mcp__docs__summarize".to_string(),
            serde_json::json!({"skill": "mcp__docs__summarize", "args": "README.md"}),
            crate::types::permissions::PermissionMode::Default,
        );
        let result = futures::executor::block_on(SkillTool.call(
            &request.input,
            &request,
            &context,
            None,
            None,
            None,
        ));
        let crate::tool::ToolOutput::Composed { content, .. } = result.data else {
            panic!("expected a tool error");
        };
        assert!(
            content.contains("Unknown command: mcp__docs__summarize"),
            "{content}"
        );
    }

    #[test]
    fn prepare_forked_skill_resolves_general_purpose_and_prompt() {
        use std::io::Write;

        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root =
            std::env::temp_dir().join(format!("cometix-skill-tool-fork-{}", uuid::Uuid::new_v4()));
        let skill_file = root
            .join(".claude")
            .join("skills")
            .join("deep")
            .join("SKILL.md");
        std::fs::create_dir_all(skill_file.parent().unwrap()).unwrap();
        let mut file = std::fs::File::create(&skill_file).unwrap();
        file.write_all(
            b"---\ndescription: Deep dive\ncontext: fork\nallowed-tools: Read, Grep\neffort: high\n---\nDeep body",
        )
        .unwrap();
        let project = PinnedProjectDir::at(&root);

        let commands = crate::skills::load_skills_dir::get_skill_dir_commands(&root);
        let command = crate::skills::load_skills_dir::find_skill_command("deep", &commands)
            .expect("fork skill");
        let prepared = crate::utils::forked_agent::prepare_forked_command_context(
            &command,
            None,
            &context_with_general_purpose_agent(),
        )
        .expect("prepare forked context");
        drop(project);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(prepared.base_agent.agent_type, "general-purpose");
        assert_eq!(
            forked_skill_agent_definition(&command, &prepared.base_agent).effort,
            Some(crate::utils::effort::EffortValue::Named("high".to_string()))
        );
        assert!(prepared.skill_content.contains("Deep body"));
        assert!(
            !crate::tool::ToolUseContext::default()
                .with_get_app_state_override(prepared.modified_get_app_state)
                .get_app_state()
                .tool_permission_context
                .always_allow_rules
                .is_empty()
        );
    }

    /// CC `SkillTool.ts:223`: the forked skill's `runAgent` sits in a
    /// try/finally with no catch, so a SubagentStart batch that throws — an
    /// SDK callback answering another event's name (`runAgent.ts:532-543`,
    /// `hooks.ts:582-590`) — reaches toolExecution's catch, which answers with
    /// the bare `formatError` text, no `Skill … forked execution failed:`
    /// wrapper, and records `Error: …` (`toolExecution.ts:1691-1726`).
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn a_forked_skill_rejected_by_its_subagent_start_hooks_fails_unwrapped_like_official() {
        use crate::tool::ToolCall;
        use std::io::Write;

        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let root = std::env::temp_dir().join(format!(
            "cometix-skill-fork-subagent-start-{}",
            uuid::Uuid::new_v4()
        ));
        let skill_file = root
            .join(".claude")
            .join("skills")
            .join("deep")
            .join("SKILL.md");
        std::fs::create_dir_all(skill_file.parent().unwrap()).unwrap();
        let mut file = std::fs::File::create(&skill_file).unwrap();
        file.write_all(b"---\ndescription: Deep dive\ncontext: fork\n---\nDeep body")
            .unwrap();
        let project = PinnedProjectDir::at(&root);
        let commands = crate::skills::load_skills_dir::get_skill_dir_commands(&root);
        let command = crate::skills::load_skills_dir::find_skill_command("deep", &commands)
            .expect("fork skill");
        let callback = crate::schemas::hooks::RegisteredHook::Callback(
            crate::schemas::hooks::HookCallback {
                callback: std::sync::Arc::new(|_input: serde_json::Value, _tool_use_id| {
                    Box::pin(async {
                        serde_json::json!({ "hookSpecificOutput": { "hookEventName": "PostToolUse" } })
                    })
                }),
                timeout: Some(5),
                internal: false,
            },
        );
        crate::bootstrap::state::clear_registered_hooks();
        crate::bootstrap::state::register_hook_callbacks(std::collections::HashMap::from([(
            "SubagentStart".to_string(),
            vec![crate::schemas::hooks::RegisteredHookMatcher {
                matcher: None,
                hooks: vec![callback],
                ..Default::default()
            }],
        )]));
        let context =
            context_with_general_purpose_agent().with_main_loop_model("claude-sonnet-4-6");

        let result = crate::utils::cwd::run_with_cwd_override(
            root.clone(),
            execute_forked_skill(&command, "deep", None, &context, None, None),
        )
        .await;
        crate::bootstrap::state::clear_registered_hooks();
        drop(project);
        let _ = std::fs::remove_dir_all(&root);

        let expected = "Hook returned incorrect event name: expected 'SubagentStart' but got \
                        'PostToolUse'. Full stdout: {\n  \"hookSpecificOutput\": {\n    \
                        \"hookEventName\": \"PostToolUse\"\n  }\n}";
        let (content, status) =
            SkillTool.map_tool_result_to_tool_result_block_param(&result.data, "toolu_skill_fork");
        assert_eq!(
            (content.as_str(), status),
            (expected, crate::types::message::ToolResultStatus::Error)
        );
        assert_eq!(
            SkillTool.tool_use_result(&result.data),
            Some(serde_json::Value::String(format!("Error: {expected}")))
        );
    }
}

#[cfg(test)]
mod phase_tp_d_tests {
    use super::*;
    use crate::utils::test_env::{PinnedProjectDir, TEST_ENV_LOCK};

    /// CC `SkillTool.ts:412`: `disable-model-invocation` is `validateInput`'s
    /// refusal (code 4); `call` runs the skill it is handed, as it does when
    /// a hook or the SDK bypasses validation.
    #[test]
    fn call_runs_a_skill_only_validation_refuses_like_official() {
        use crate::tool::{ToolCall, ValidationResult};
        struct RemoveOnDrop(std::path::PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = RemoveOnDrop(std::env::temp_dir().canonicalize().unwrap().join(format!(
            "cometix-phase-skill-hidden-{}",
            uuid::Uuid::new_v4().simple()
        )));
        let skill = root.0.join(".claude/skills/hidden-probe");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::create_dir_all(root.0.join(".git")).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\ndescription: Hidden probe\ndisable-model-invocation: true\n---\nHidden body",
        )
        .unwrap();
        let _project = PinnedProjectDir::at(&root.0);
        crate::bootstrap::state::set_cwd_state(&root.0);
        let context = crate::tool::ToolUseContext::default();
        let input = serde_json::json!({"skill": "hidden-probe"});

        assert!(matches!(
            SkillTool.validate_input(&input, &context),
            ValidationResult::Error { error_code: 4, ref message, .. }
                if message.contains("disable-model-invocation")
        ));

        let request = crate::utils::permissions::permissions::mock_permission_request_with_input(
            "perm-phase-skill".to_string(),
            "toolu_phase_skill".to_string(),
            "Skill".to_string(),
            "hidden-probe".to_string(),
            input.clone(),
            crate::types::permissions::PermissionMode::Default,
        );
        let result = futures::executor::block_on(
            SkillTool.call(&input, &request, &context, None, None, None),
        );

        assert!(
            matches!(
                &result.data,
                crate::tool::ToolOutput::Skill(Output::Inline { command_name, .. })
                    if command_name == "hidden-probe"
            ),
            "{:?}",
            SkillTool.map_tool_result_to_tool_result_block_param(&result.data, "toolu_phase_skill")
        );
    }
}

#[cfg(test)]
mod phase_tp_e_tests {
    use super::*;
    use crate::utils::test_env::{PinnedProjectDir, TEST_ENV_LOCK};

    /// CC `processSlashCommand.tsx:1096-1099`: a name `call` finds no command
    /// for throws `Unknown command: <name>` — the bare text, no
    /// `<tool_use_error>`, no `Error: `.
    #[test]
    fn call_of_an_unknown_command_throws_its_bare_text_like_official() {
        use crate::tool::ToolCall;
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!(
            "cometix-tp-e-unknown-skill-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let _project = PinnedProjectDir::at(&root);
        let input = serde_json::json!({ "skill": "no-such-skill-tp-e" });
        let request = crate::utils::permissions::permissions::mock_permission_request_with_input(
            "perm-skill-tp-e",
            "toolu_skill_tp_e",
            "Skill",
            "no-such-skill-tp-e",
            input.clone(),
            crate::types::permissions::PermissionMode::Default,
        );

        let result = futures::executor::block_on(SkillTool.call(
            &input,
            &request,
            &crate::tool::ToolUseContext::default(),
            None,
            None,
            None,
        ));
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(
            SkillTool.map_tool_result_to_tool_result_block_param(&result.data, "toolu_skill_tp_e"),
            (
                "Unknown command: no-such-skill-tp-e".to_string(),
                crate::types::message::ToolResultStatus::Error
            )
        );
    }
}
