//! Maps to: CC
//! `components/permissions/FilesystemPermissionRequest/FilesystemPermissionRequest.tsx`.
//!
//! Shared permission request for read-only filesystem tools (`Read`, `Glob`,
//! `Grep`) and any filesystem tool that exposes a path but does not have a
//! specialized edit/write dialog.

use super::file_permission_dialog::{
    FileOperationType, FilePermissionDialog, file_permission_path_from_input,
    file_permission_tool_use_message, file_permission_user_facing_name,
};
use super::worker_badge::WorkerBadgeProps;
use crate::types::permissions::{
    PermissionPromptResponse, PermissionRequest as PermissionRequestData,
};
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct FilesystemPermissionRequestProps {
    pub request: Option<PermissionRequestData>,
    pub worker_badge: Option<WorkerBadgeProps>,
    /// Maps to: CC `PermissionRequestProps.verbose`
    /// (`PermissionRequest.tsx:121`), forwarded into
    /// `tool.renderToolUseMessage(input, { theme, verbose })` at `:65-68`.
    ///
    /// The producer chain is CC's: `useAppState(s => s.verbose)`
    /// (`REPL.tsx:973`) → `<PermissionRequest verbose={verbose} …>` (`:6045`) →
    /// `PermissionRequest.tsx:227`. It was a named seam until #134 wired that
    /// chain; `FileReadTool/UI.tsx:53-62` gates the ` · lines N-M` suffix on it.
    pub verbose: bool,
    /// The row's answer, from FilePermissionDialog or the fallback.
    pub on_select: Handler<PermissionPromptResponse>,
    /// CC `onReject`, the REPL's `handleQueuedCommandOnCancel`.
    pub on_reject: Handler<()>,
}

fn default_request() -> PermissionRequestData {
    PermissionRequestData {
        permission_result: None,
        id: String::new(),
        tool_use_id: String::new(),
        tool_name: "Read".to_string(),
        mcp_info: None,
        decision_reason: None,
        description: String::new(),
        message: String::new(),
        input_summary: String::new(),
        input: serde_json::Value::Null,
        call_input: None,
        rule: crate::types::permissions::PermissionRuleValue::new("Read", None),
        suggestions: Vec::new(),
        blocked_path: None,
        metadata: None,
        is_compound_command: false,
        mode: crate::types::permissions::PermissionMode::Default,
    }
}

/// Maps to: CC `FilesystemPermissionRequest.tsx:32` `pathFromToolUse(...)`,
/// whose `null` selects the `FallbackPermissionRequest` branch at `:47-58`.
///
/// The `input_summary` fallback this used to carry has no CC counterpart, and
/// after #123 `input_summary` is the permission-RULE-content projection rather
/// than a display string — substituting it here hid the missing path instead of
/// taking CC's fallback branch.
pub fn filesystem_permission_path(request: &PermissionRequestData) -> Option<String> {
    file_permission_path_from_input(&request.tool_name, &request.input)
}

/// Maps to: CC `FilesystemPermissionRequest.tsx:61-72` — the `content` box,
/// `` `${userFacingName}(${tool.renderToolUseMessage(input, {theme, verbose})})` ``.
///
/// CC always emits the parentheses; a renderer returning `null` contributes no
/// children, so the line is `Name()`. That is the same shape
/// `fallback_tool_preview` produces for `FallbackPermissionRequest.tsx:166-172`.
pub fn filesystem_permission_content(request: &PermissionRequestData, verbose: bool) -> String {
    let user_facing_name = file_permission_user_facing_name(&request.tool_name, &request.input);
    let message = file_permission_tool_use_message(&request.tool_name, &request.input, verbose);
    format!("{user_facing_name}({message})")
}

/// Maps to: CC `FilesystemPermissionRequest.tsx:37-41` —
/// `` `${toolUseConfirm.tool.isReadOnly(input) ? 'Read' : 'Edit'} file` ``.
pub fn filesystem_permission_title(request: &PermissionRequestData) -> String {
    let is_read_only = crate::services::tools::tool_execution::find_tool_call(&request.tool_name)
        .is_some_and(|tool| tool.is_read_only(&request.input));
    let operation = if is_read_only { "Read" } else { "Edit" };
    format!("{operation} file")
}

/// Maps to: CC `FilesystemPermissionRequest` render path.
#[component]
pub fn FilesystemPermissionRequest(
    props: &mut FilesystemPermissionRequestProps,
    _hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let request = props.request.clone().unwrap_or_else(default_request);
    let title = filesystem_permission_title(&request);
    let content = filesystem_permission_content(&request, props.verbose);
    // Maps to: CC `FilesystemPermissionRequest.tsx:47-58` — no path means the
    // generic dialog, not an empty-path file dialog.
    let Some(path) = filesystem_permission_path(&request) else {
        return element! {
            super::fallback_permission_request::FallbackPermissionRequest(
                request: Some(request),
                worker_badge: props.worker_badge.clone(),
                on_reject: props.on_reject.clone(),
                on_select: props.on_select.clone(),
            )
        }
        .into_any();
    };
    // Maps to: CC `:85` `operationType={isReadOnly ? 'read' : 'write'}`, the
    // same `tool.isReadOnly(input)` the title uses.
    let operation_type =
        if crate::services::tools::tool_execution::find_tool_call(&request.tool_name)
            .is_some_and(|tool| tool.is_read_only(&request.input))
        {
            FileOperationType::Read
        } else {
            FileOperationType::Write
        };

    // CC `:61-72`: the content box is this request's own.
    let content = element! {
        View(
            flex_direction: FlexDirection::Column,
            padding_left: 2u32,
            padding_right: 2u32,
            padding_top: 1u32,
            padding_bottom: 1u32,
        ) {
            Text(content: content, wrap: TextWrap::Wrap)
        }
    }
    .into_any();

    element! {
        FilePermissionDialog(
            title: title,
            content_children: vec![content],
            path: path,
            tool_use_id: request.tool_use_id.clone(),
            on_reject: props.on_reject.clone(),
            operation_type: operation_type,
            worker_badge: props.worker_badge.clone(),
            on_select: props.on_select.clone(),
        )
    }
    .into_any()
}
