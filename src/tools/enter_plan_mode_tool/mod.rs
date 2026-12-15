//! EnterPlanMode tool metadata, UI, and call path.
//!
//! Maps to:
//! - CC `tools/EnterPlanModeTool/EnterPlanModeTool.ts`
//! - CC `tools/EnterPlanModeTool/constants.ts`
//! - CC `tools/EnterPlanModeTool/prompt.ts`
//! - CC `tools/EnterPlanModeTool/UI.tsx`

pub mod constants;
pub mod prompt;
pub mod ui;

/// Maps to: CC `EnterPlanModeTool.ts:21-25` `inputSchema` — `z.strictObject({})`,
/// no parameters. Built once per process, as CC's `lazySchema()` does.
pub fn input_schema() -> &'static crate::utils::zod::Schema {
    static SCHEMA: std::sync::OnceLock<crate::utils::zod::Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| crate::utils::zod::strict_object(vec![]))
}

pub fn enter_plan_mode_tool_schema() -> crate::types::tools::Tool {
    crate::types::tools::Tool {
        name: constants::ENTER_PLAN_MODE_TOOL_NAME.to_string(),
        description: prompt::get_enter_plan_mode_tool_prompt(),
        input_schema: crate::utils::zod_to_json_schema::zod_to_json_schema(input_schema()),
        ..Default::default()
    }
}

/// CC `tools/EnterPlanModeTool/EnterPlanModeTool.ts` outputSchema (:28-32).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub(crate) message: String,
}

/// Official EnterPlanMode acknowledgement output.
pub(crate) fn enter_plan_mode_output() -> Output {
    Output {
        message: "Entered plan mode. You should now focus on exploring the codebase and designing an implementation approach."
            .to_string(),
    }
}

fn enter_plan_mode_model_content(message: &str) -> String {
    // Maps to CC `mapToolResultToToolResultBlockParam` (:103-118). The same
    // `isPlanModeInterviewPhaseEnabled()` gate drives the prompt's
    // WHAT_HAPPENS_SECTION, so both must read it.
    if crate::utils::plan_mode_v2::is_plan_mode_interview_phase_enabled() {
        return format!(
            "{message}\n\nDO NOT write or edit any files except the plan file. Detailed workflow instructions will follow."
        );
    }
    format!(
        "{message}\n\nIn plan mode, you should:\n1. Thoroughly explore the codebase to understand existing patterns\n2. Identify similar features and architectural approaches\n3. Consider multiple approaches and their trade-offs\n4. Use AskUserQuestion if you need to clarify the approach\n5. Design a concrete implementation strategy\n6. When ready, use ExitPlanMode to present your plan for approval\n\nRemember: DO NOT write or edit any files yet. This is a read-only exploration and planning phase."
    )
}

/// Maps to: CC `EnterPlanModeTool.call` (:77-101).
pub(crate) fn enter_plan_mode_call(
    context: &crate::tool::ToolUseContext,
) -> Result<Output, String> {
    use crate::types::permissions::{
        PermissionMode, PermissionUpdate, PermissionUpdateDestination,
    };
    use crate::utils::permissions::permission_mode::to_external_permission_mode;
    use crate::utils::permissions::permission_setup::prepare_context_for_plan_mode;
    use crate::utils::permissions::permission_update::apply_permission_update;

    if context.agent_id.is_some() {
        return Err("EnterPlanMode tool cannot be used in agent contexts".to_string());
    }

    let current_mode = context.get_app_state().tool_permission_context.mode;
    let from_mode = to_external_permission_mode(current_mode);
    crate::bootstrap::state::handle_plan_mode_transition(from_mode, "plan");

    context.set_app_state(|state| {
        let prepared = prepare_context_for_plan_mode(&state.tool_permission_context);
        let updated = apply_permission_update(
            &prepared,
            &PermissionUpdate::SetMode {
                mode: PermissionMode::Plan,
                destination: PermissionUpdateDestination::Session,
            },
        );
        state.set_tool_permission_context(updated);
    });

    Ok(enter_plan_mode_output())
}

/// Behavioral half of CC `EnterPlanModeTool` — dispatched via `crate::tool::ToolCall`.
pub(crate) struct EnterPlanModeTool;

impl crate::tool::ToolCall for EnterPlanModeTool {
    fn input_schema(&self) -> &'static crate::utils::zod::Schema {
        input_schema()
    }

    fn name(&self) -> &'static str {
        "EnterPlanMode"
    }

    /// Maps to: CC `EnterPlanModeTool.ts:43-45` `async prompt() { return
    /// getEnterPlanModeToolPrompt() }` — same source the wire schema renders.
    fn prompt(
        &self,
        _tool: &crate::types::tools::Tool,
        _options: &crate::tool::ToolPromptOptions<'_>,
    ) -> String {
        prompt::get_enter_plan_mode_tool_prompt()
    }

    fn search_hint(&self) -> Option<&'static str> {
        Some("switch to plan mode to design an approach before coding")
    }

    /// Maps to: CC `EnterPlanModeTool.ts:39` `maxResultSizeChars`.
    fn max_result_size_chars(&self) -> usize {
        100_000
    }

    /// Maps to: CC `EnterPlanModeTool.ts:40-42` `description()`.
    fn description(&self, _args: &serde_json::Value) -> String {
        "Requests permission to enter plan mode for complex tasks requiring exploration and design"
            .to_string()
    }

    /// Maps to: CC `EnterPlanModeTool.ts:52-54` `userFacingName()` — the
    /// empty string.
    fn user_facing_name(&self, _args: Option<&serde_json::Value>) -> String {
        String::new()
    }

    fn should_defer(&self) -> bool {
        true
    }

    /// Maps to: CC `EnterPlanModeTool.isEnabled()` channels guard (:56-67):
    /// `(feature('KAIROS') || feature('KAIROS_CHANNELS')) &&
    /// getAllowedChannels().length > 0` → false. These are build features,
    /// not the `tengu_harbor` GrowthBook gate. Paired with the same gate on
    /// ExitPlanMode so plan mode isn't a trap.
    fn is_enabled(&self) -> bool {
        let kairos_built = crate::utils::feature_flags::feature_enabled(
            crate::utils::feature_flags::FeatureFlag::Kairos,
        ) || crate::utils::feature_flags::feature_enabled(
            crate::utils::feature_flags::FeatureFlag::KairosChannels,
        );
        if kairos_built && !crate::bootstrap::state::get_allowed_channels().is_empty() {
            return false;
        }
        true
    }

    fn is_concurrency_safe(&self, _args: &serde_json::Value) -> bool {
        true
    }

    fn is_read_only(&self, _args: &serde_json::Value) -> bool {
        true
    }

    fn call<'a>(
        &'a self,
        args: &'a serde_json::Value,
        request: &'a crate::types::permissions::PermissionRequest,
        context: &'a crate::tool::ToolUseContext,
        _can_use_tool: Option<crate::tool::CanUseToolFn<'a>>,
        _parent_message: Option<&'a crate::types::message::AssistantMessage>,
        _on_progress: Option<crate::tool::ToolCallProgressFn<'a>>,
    ) -> futures::future::BoxFuture<'a, crate::tool::ToolResult> {
        Box::pin(async move {
            let _ = args;
            let _ = request;
            match enter_plan_mode_call(context) {
                Ok(output) => crate::tool::ToolResult {
                    data: crate::tool::ToolOutput::EnterPlanMode(output),
                    new_messages: Vec::new(),
                },
                Err(message) => crate::tool::ToolResult {
                    data: crate::tool::ToolOutput::Composed {
                        // What `call` throws: the catch answers with the
                        // message alone (`toolExecution.ts:1691`).
                        content: message,
                        status: crate::types::message::ToolResultStatus::Error,
                    },
                    new_messages: Vec::new(),
                },
            }
        })
    }

    fn map_tool_result_to_tool_result_block_param(
        &self,
        data: &crate::tool::ToolOutput,
        _tool_use_id: &str,
    ) -> (String, crate::types::message::ToolResultStatus) {
        match data {
            crate::tool::ToolOutput::EnterPlanMode(output) => (
                enter_plan_mode_model_content(&output.message),
                crate::types::message::ToolResultStatus::Success,
            ),
            crate::tool::ToolOutput::Composed {
                content, status, ..
            } => (content.clone(), *status),
            _ => (
                "<tool_use_error>EnterPlanMode returned an unexpected output variant</tool_use_error>"
                    .to_string(),
                crate::types::message::ToolResultStatus::Error,
            ),
        }
    }

    /// Maps to: CC recording EnterPlanModeTool's `Output` as the message's
    /// `toolUseResult`.
    fn tool_use_result(&self, data: &crate::tool::ToolOutput) -> Option<serde_json::Value> {
        match data {
            crate::tool::ToolOutput::EnterPlanMode(output) => Some(ui::output_to_value(output)),
            crate::tool::ToolOutput::Composed {
                content,
                status: crate::types::message::ToolResultStatus::Error,
                ..
            } => {
                // CC's catch records `Error: ${content}` (`toolExecution.ts:1726`).
                Some(serde_json::Value::String(format!("Error: {content}")))
            }
            _ => None,
        }
    }
}
