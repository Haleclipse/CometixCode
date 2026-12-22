//! Maps to: CC `components/permissions/FallbackPermissionRequest.tsx`.
//!
//! Official fallback permission dialog for tools without a bespoke permission
//! request component. Its options go through the shared `PermissionPrompt`,
//! which owns the keys (and so the `select` overlay), the Tab-to-amend
//! feedback inputs and Esc. Analytics are not ported.

use super::permission_dialog::PermissionDialog;
use super::permission_prompt::{FeedbackType, PermissionPrompt, PermissionPromptOption};
use super::permission_rule_explanation::{PermissionRuleExplanation, PermissionRuleToolType};
use super::worker_badge::WorkerBadgeProps;
use crate::types::permissions::{
    PermissionBehavior, PermissionMode, PermissionPromptChoice, PermissionPromptResponse,
    PermissionRequest as PermissionRequestData, PermissionRuleValue, PermissionUpdate,
    PermissionUpdateDestination,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Maps to: CC `FallbackOptionValue` (:19).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FallbackPermissionOptionValue {
    Yes,
    YesDontAskAgain,
    No,
}

impl FallbackPermissionOptionValue {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Yes => "yes",
            Self::YesDontAskAgain => "yes-dont-ask-again",
            Self::No => "no",
        }
    }

    fn from_value(value: &str) -> Option<Self> {
        [Self::Yes, Self::YesDontAskAgain, Self::No]
            .into_iter()
            .find(|option| option.as_str() == value)
    }
}

#[derive(Default, Props)]
pub struct FallbackPermissionRequestProps {
    pub request: Option<PermissionRequestData>,
    pub worker_badge: Option<WorkerBadgeProps>,
    /// CC `handleSelect`'s decisions; Esc is a `Deny` here too.
    pub on_select: Handler<PermissionPromptResponse>,
    /// CC `onReject`, the REPL's `handleQueuedCommandOnCancel`.
    pub on_reject: Handler<()>,
}

fn default_request() -> PermissionRequestData {
    PermissionRequestData {
        permission_result: None,
        id: String::new(),
        tool_use_id: String::new(),
        tool_name: "Tool".to_string(),
        mcp_info: None,
        description: String::new(),
        message: String::new(),
        input_summary: String::new(),
        input: serde_json::Value::Null,
        call_input: None,
        rule: PermissionRuleValue::new("Tool", None),
        decision_reason: None,
        suggestions: Vec::new(),
        blocked_path: None,
        metadata: None,
        is_compound_command: false,
        mode: PermissionMode::Default,
    }
}

/// Maps to: CC `handleSelect(value, feedback)` (FallbackPermissionRequest.tsx
/// :47-106): "yes" and "no" carry the amend feedback (`onAllow(…, [],
/// feedback)` / `onReject(feedback)`); "don't ask again" allows with a
/// localSettings rule for the whole tool (`{ toolName: tool.name }`) and no
/// feedback.
pub fn fallback_permission_response(
    value: FallbackPermissionOptionValue,
    feedback: Option<String>,
    tool_name: &str,
) -> PermissionPromptResponse {
    let with_feedback = |response: PermissionPromptResponse| match feedback {
        Some(feedback) => response.with_feedback(feedback),
        None => response,
    };
    match value {
        FallbackPermissionOptionValue::Yes => with_feedback(PermissionPromptResponse::new(
            PermissionPromptChoice::AllowOnce,
        )),
        FallbackPermissionOptionValue::YesDontAskAgain => {
            PermissionPromptResponse::new(PermissionPromptChoice::AlwaysAllow)
                .with_permission_updates(vec![PermissionUpdate::AddRules {
                    destination: PermissionUpdateDestination::LocalSettings,
                    behavior: PermissionBehavior::Allow,
                    rules: vec![PermissionRuleValue::new(tool_name, None)],
                }])
        }
        FallbackPermissionOptionValue::No => {
            with_feedback(PermissionPromptResponse::new(PermissionPromptChoice::Deny))
        }
    }
}

/// Maps to: CC `options` (FallbackPermissionRequest.tsx:125-153): yes/no
/// amendable, the always-allow label's name and directory bold.
fn fallback_prompt_options(
    user_facing_name: &str,
    original_cwd: &str,
    show_always_allow_options: bool,
) -> Vec<PermissionPromptOption> {
    let mut options = vec![
        PermissionPromptOption::new(FallbackPermissionOptionValue::Yes.as_str(), "Yes")
            .with_feedback(FeedbackType::Accept),
    ];
    if show_always_allow_options {
        let bold = |text: &str| {
            let mut segment = StyledSegment::new(text);
            segment.styles.bold = Some(true);
            segment
        };
        options.push(
            PermissionPromptOption::new(
                FallbackPermissionOptionValue::YesDontAskAgain.as_str(),
                format!(
                    "Yes, and don't ask again for {user_facing_name} commands in {original_cwd}"
                ),
            )
            .with_label_segments(vec![
                StyledSegment::new("Yes, and don't ask again for "),
                bold(user_facing_name),
                StyledSegment::new(" commands in "),
                bold(original_cwd),
            ]),
        );
    }
    options.push(
        PermissionPromptOption::new(FallbackPermissionOptionValue::No.as_str(), "No")
            .with_feedback(FeedbackType::Reject),
    );
    options
}

fn original_cwd_for_label() -> String {
    crate::bootstrap::state::get_original_cwd()
        .display()
        .to_string()
}

/// CC `toolUseConfirm.tool.userFacingName(toolUseConfirm.input)`: the tool's
/// OWN method, evaluated at render time against the live input. Empty for the
/// tools whose method answers `''` (AskUserQuestion, plan mode).
///
/// The Rust analogue of `toolUseConfirm.tool` is the runtime registry
/// (`find_tool_call`, the same lookup `fill_tool_description` uses one step
/// earlier in this path). An unresolved name falls back to the tool name, which
/// is exactly `buildTool`'s effective default: `TOOL_DEFAULTS.userFacingName`
/// is `() => ''`, but `buildTool` overwrites it with `() => def.name` before
/// spreading `def` (`Tool.ts:786-791`).
///
/// Dynamic `mcp__*` tools are never in the static registry — CC creates them per
/// connection in `fetchToolsForClient(...)` — so their `userFacingName` is the
/// session's MCP `Tool` the dialog finds (`mcp_tool`, CC's
/// `toolUseConfirm.tool`): `Tool::mcp_user_facing_name`, with the annotation
/// title (`client.ts:1974`) and the spread overrides' names (`:1977-1987`,
/// which carry no `" (MCP)"`). A request whose tool is not among them (a
/// worker's, or a server since gone) still has its `mcp_info`
/// (`Tool.mcpInfo`, `client.ts:1774`), read through
/// `services::mcp::client::mcp_tool_user_facing_name` with the raw tool name.
pub(super) fn request_user_facing_name(
    request: &PermissionRequestData,
    mcp_tool: Option<&crate::types::tools::Tool>,
) -> String {
    mcp_tool
        .and_then(crate::types::tools::Tool::mcp_user_facing_name)
        .or_else(|| {
            crate::services::tools::tool_execution::find_tool_call(&request.tool_name)
                .map(|tool| tool.user_facing_name(Some(&request.input)))
        })
        .or_else(|| {
            request.mcp_info.as_ref().map(|info| {
                crate::services::mcp::client::mcp_tool_user_facing_name(
                    &info.server_name,
                    &crate::services::mcp::client::mcp_tool_display_name(None, &info.tool_name),
                )
            })
        })
        .unwrap_or_else(|| request.tool_name.clone())
}

/// Maps to: CC `FallbackPermissionRequest.tsx:30-35`: the tool's name
/// ([`request_user_facing_name`]) with one trailing `" (MCP)"` stripped,
/// returned as `(stripped, was_mcp)`.
///
/// This used to be derived from `request.title`, a field whose only producer
/// fabricated `"Claude wants to use {tool}"` — a string that does not exist
/// anywhere in CC. It fed BOTH the body line and the always-allow option label.
pub fn fallback_user_facing_names(
    request: &PermissionRequestData,
    mcp_tool: Option<&crate::types::tools::Tool>,
) -> (String, bool) {
    let mut original = request_user_facing_name(request, mcp_tool);
    if original.is_empty() {
        original = request.tool_name.clone();
    }
    match original.strip_suffix(" (MCP)") {
        Some(stripped) => (stripped.to_string(), true),
        None => (original, false),
    }
}

/// Maps to: CC `FallbackPermissionRequest.tsx:166-172` — the text before the
/// dim `' (MCP)'`: `` `${userFacingName}(` ``, the tool's own
/// `renderToolUseMessage(input, { theme, verbose: true })` and `')'`. The flag
/// is whether the ORIGINAL name ended with `' (MCP)'` (`:173`).
///
/// A renderer returning `null` produces no children, i.e. `Name()` — CC's
/// row-hiding meaning for `null` belongs to `AssistantToolUseMessage.tsx:148-150`
/// and has no counterpart inside a dialog that is already on screen. An MCP
/// tool with spread overrides (`client.ts:1977-1987`) renders through them.
pub fn fallback_tool_preview(
    request: &PermissionRequestData,
    mcp_tool: Option<&crate::types::tools::Tool>,
) -> (String, bool) {
    let (user_facing_name, is_mcp) = fallback_user_facing_names(request, mcp_tool);
    let mcp_rendering = mcp_tool.and_then(|tool| {
        Some((
            tool.mcp_rendering_overrides?,
            tool.mcp_info.as_ref()?.tool_name.as_str(),
        ))
    });
    let rendered = match mcp_rendering {
        Some((overrides, server_tool_name)) => {
            overrides.render_tool_use_message(&request.input, server_tool_name, true)
        }
        None => crate::components::messages::assistant_tool_use_message::render_tool_use_message(
            &request.tool_name,
            &request.input,
            crate::components::messages::user_tool_result_message::utils::ToolRenderOptions {
                verbose: true,
                ..Default::default()
            },
        ),
    }
    .unwrap_or_default();
    (format!("{user_facing_name}({rendered})"), is_mcp)
}

pub fn truncate_to_lines(input: &str, max_lines: usize) -> String {
    if max_lines == 0 {
        return String::new();
    }
    let mut lines = input.lines();
    let mut out = Vec::new();
    for _ in 0..max_lines {
        let Some(line) = lines.next() else {
            return out.join("\n");
        };
        out.push(line.to_string());
    }
    if lines.next().is_some() {
        if let Some(last) = out.last_mut() {
            last.push('…');
        }
    }
    out.join("\n")
}

/// Maps to: CC `FallbackPermissionRequest` render path.
#[component]
pub fn FallbackPermissionRequest(
    props: &FallbackPermissionRequestProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let request = props.request.clone().unwrap_or_else(default_request);
    // CC `FallbackPermissionRequest.tsx:45`.
    super::hooks::use_permission_request_logging(&mut hooks, &request.tool_use_id);
    // CC's `toolUseConfirm.tool` for an MCP request: the session's MCP tool.
    let app_state = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.get());
    let mcp_tool = app_state.as_deref().and_then(|state| {
        state
            .mcp
            .tools
            .iter()
            .find(|tool| tool.is_mcp && tool.name == request.tool_name)
    });
    let (user_facing_name, _) = fallback_user_facing_names(&request, mcp_tool);
    let original_cwd = original_cwd_for_label();
    // CC :124 `shouldShowAlwaysAllowOptions()`.
    let options = fallback_prompt_options(
        &user_facing_name,
        &original_cwd,
        crate::utils::permissions::permissions_loader::should_show_always_allow_options(),
    );
    // CC :47-106 `handleSelect`.
    let handle_select = {
        let on_select = props.on_select.clone();
        let on_reject = props.on_reject.clone();
        let tool_name = request.tool_name.clone();
        Handler::from(move |(value, feedback): (String, Option<String>)| {
            if let Some(value) = FallbackPermissionOptionValue::from_value(&value) {
                // CC :99-100: `toolUseConfirm.onReject(feedback)`, then
                // `onReject()`. The answer here wakes the turn's thread at
                // once, where CC's promise lets the turn go on only after
                // both calls, so `on_reject` goes first: the queue is popped
                // before the turn can read it.
                if value == FallbackPermissionOptionValue::No {
                    on_reject(());
                }
                on_select(fallback_permission_response(value, feedback, &tool_name));
            }
        })
    };
    // CC :107-121 `handleCancel`: the rejection without feedback.
    let handle_cancel = {
        let on_select = props.on_select.clone();
        let on_reject = props.on_reject.clone();
        Handler::from(move |()| {
            on_reject(());
            on_select(PermissionPromptResponse::new(PermissionPromptChoice::Deny));
        })
    };
    // CC `:166-178`: one `<Text>`, the suffix a nested `<Text dimColor>`.
    let (preview, is_mcp) = fallback_tool_preview(&request, mcp_tool);
    let mut preview = vec![StyledSegment::new(preview)];
    if is_mcp {
        let mut suffix = StyledSegment::new(" (MCP)");
        suffix.styles.color = Some(theme.inactive);
        preview.push(suffix);
    }
    let description = truncate_to_lines(&request.description, 3);

    element! {
        PermissionDialog(
            title: "Tool use".to_string(),
            worker_badge: props.worker_badge.clone(),
        ) {
            View(flex_direction: FlexDirection::Column, padding_left: 2u32, padding_right: 2u32, padding_top: 1u32, padding_bottom: 1u32) {
                Text(segments: Some(preview), wrap: TextWrap::Wrap)
                #(if description.trim().is_empty() {
                    None
                } else {
                    Some(element! { Text(content: description, color: theme.inactive, wrap: TextWrap::Wrap) })
                })
            }
            View(flex_direction: FlexDirection::Column) {
                PermissionRuleExplanation(
                    decision_reason: request.decision_reason.clone(),
                    tool_type: PermissionRuleToolType::Tool,
                    permission_mode: request.mode,
                )
                // CC :185-190.
                PermissionPrompt(
                    options,
                    on_select: handle_select,
                    on_cancel: handle_cancel,
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::theme;

    fn fallback_request() -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "CustomTool".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: "line1\nline2\nline3\nline4".to_string(),
            message: String::new(),
            input_summary: "arg: value".to_string(),
            input: serde_json::json!({"description":"arg: value"}),
            call_input: None,
            rule: PermissionRuleValue::new("CustomTool", Some("arg: value".to_string())),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    /// Builds the Agent request through the production producers rather than by
    /// hand: `mock_permission_request_with_input` is what
    /// `hasPermissionsToUseToolInner` uses, and `fill_tool_description` is the
    /// Rust owner of CC `useCanUseTool.tsx:138-143`
    /// (`await tool.description(input, …)`).
    fn agent_request(input: serde_json::Value) -> PermissionRequestData {
        let mut request =
            crate::utils::permissions::permissions::mock_permission_request_with_input(
                "perm-agent",
                "toolu_agent",
                "Agent",
                serde_json::to_string(&input).unwrap_or_default(),
                input,
                PermissionMode::Default,
            );
        crate::hooks::tool_permission::handlers::interactive_handler::fill_tool_description(
            &mut request,
        );
        request
    }

    fn explore_input() -> serde_json::Value {
        serde_json::json!({
            "description": "Explore workdir files",
            "prompt": "List the files under the working directory and summarise them.",
            "subagent_type": "Explore",
            "model": "haiku"
        })
    }

    /// Maps to: CC `services/mcp/client.ts:1971-1975` — a dynamic MCP tool's
    /// `userFacingName()` is `` `${client.name} - ${displayName} (MCP)` `` —
    /// read by `FallbackPermissionRequest.tsx:30-35`, which strips the trailing
    /// `' (MCP)'` for the label and re-appends it dim at `:173-177`.
    ///
    /// `mcp__*` tools are not in the static registry (CC creates them per
    /// connection), so before this the dialog rendered the bare
    /// `mcp__server__tool` and the strip branch was unreachable.
    #[test]
    fn fallback_user_facing_names_matches_official_mcp_tool_name() {
        let mut request = fallback_request();
        request.tool_name = "mcp__github__create_issue".to_string();
        request.mcp_info = Some(crate::types::tools::McpToolInfo {
            server_name: "github".to_string(),
            tool_name: "create_issue".to_string(),
        });

        let (user_facing_name, is_mcp) = fallback_user_facing_names(&request, None);
        assert_eq!(user_facing_name, "github - create_issue");
        assert!(is_mcp);
        let (preview, is_mcp) = fallback_tool_preview(&request, None);
        assert!(
            preview.starts_with("github - create_issue(") && preview.ends_with(')'),
            "preview={preview}"
        );
        assert!(is_mcp);

        let text = element! {
            // The dialog writes AppState (`usePermissionRequestLogging`).
            ContextProvider(value: Context::owned(crate::state::store::AppStore::new(Default::default(), None))) {
            ContextProvider(value: Context::owned(*theme::current())) {
                FallbackPermissionRequest(
                    request: Some(request),                )
            }
            }
        }
        .render(Some(160))
        .to_string();
        assert!(text.contains("github - create_issue"), "canvas=\n{text}");
        assert!(text.contains("(MCP)"), "canvas=\n{text}");
        assert!(
            !text.contains("mcp__github__create_issue"),
            "canvas=\n{text}"
        );
    }

    /// Maps to: CC keeping two strings with two owners —
    /// `ToolUseConfirm.description` from `await tool.description(input, …)`
    /// (`useCanUseTool.tsx:138-143`, rendered dim at
    /// `FallbackPermissionRequest.tsx:179`) and `PermissionDecision.message`
    /// (`types/permissions.ts:233`, consumed by the MODEL at
    /// `services/tools/toolExecution.ts:1023`).
    ///
    /// A deny carrying its own explanation must not overwrite what the tool
    /// said about itself; before #132 both landed on `description`.
    #[test]
    fn fallback_permission_request_matches_official_description_survives_deny_message() {
        let mut request = agent_request(explore_input());
        assert_eq!(request.description, "Launch a new agent");
        request.message =
            crate::utils::messages::build_yolo_rejection_message("spawning agents is restricted");

        assert_eq!(request.description, "Launch a new agent");
        let text = element! {
            // The dialog writes AppState (`usePermissionRequestLogging`).
            ContextProvider(value: Context::owned(crate::state::store::AppStore::new(Default::default(), None))) {
            ContextProvider(value: Context::owned(*theme::current())) {
                FallbackPermissionRequest(
                    request: Some(request),                )
            }
            }
        }
        .render(Some(140))
        .to_string();
        assert!(text.contains("Launch a new agent"), "canvas=\n{text}");
        assert!(
            !text.contains("Permission for this action has been denied"),
            "canvas=\n{text}"
        );
    }
}
