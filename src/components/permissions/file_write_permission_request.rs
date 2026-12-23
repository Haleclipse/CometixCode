//! Maps to: CC
//! `components/permissions/FileWritePermissionRequest/FileWritePermissionRequest.tsx`.
//!
//! Ports the write/create-specific permission dialog copy, file-existence
//! branch, and retained `FileWriteToolDiff` display boundary.

use super::file_permission_dialog::{
    FilePermissionDialog, IDEDiffConfig, IDEDiffFileEdit, IDEDiffSupport,
    create_single_edit_diff_config, file_permission_basename, file_permission_question,
    file_permission_relative_to_cwd,
};
use super::file_write_tool_diff::FileWriteToolDiff;
use super::worker_badge::WorkerBadgeProps;
use crate::types::permissions::{
    PermissionPromptResponse, PermissionRequest as PermissionRequestData,
};
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct FileWritePermissionRequestProps {
    pub request: Option<PermissionRequestData>,
    pub worker_badge: Option<WorkerBadgeProps>,
    /// The row's answer, from FilePermissionDialog.
    pub on_select: Handler<PermissionPromptResponse>,
    /// CC `onReject`, the REPL's `handleQueuedCommandOnCancel`.
    pub on_reject: Handler<()>,
    /// The asking turn's.
    pub abort_controller: Option<crate::tool::AbortController>,
}

fn default_request() -> PermissionRequestData {
    PermissionRequestData {
        permission_result: None,
        id: String::new(),
        tool_use_id: String::new(),
        tool_name: "Write".to_string(),
        mcp_info: None,
        decision_reason: None,
        description: String::new(),
        message: String::new(),
        input_summary: String::new(),
        input: serde_json::Value::Null,
        call_input: None,
        rule: crate::types::permissions::PermissionRuleValue::new("Write", None),
        suggestions: Vec::new(),
        blocked_path: None,
        metadata: None,
        is_compound_command: false,
        mode: crate::types::permissions::PermissionMode::Default,
    }
}

pub fn file_write_permission_path(input: &serde_json::Value) -> String {
    input
        .get("file_path")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

pub fn file_write_permission_content(input: &serde_json::Value) -> String {
    input
        .get("content")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Maps to: CC `FileWritePermissionRequest` single `readFileSync(file_path)`
/// memo that drives both create/overwrite copy and `FileWriteToolDiff`.
pub fn file_write_permission_existing_content(path: &str) -> Option<String> {
    if path.trim().is_empty() {
        return None;
    }
    match crate::utils::file_read::read_file_sync(std::path::Path::new(path)) {
        Ok(content) => Some(content),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("failed to read Write permission preview for {path}: {error}"),
    }
}

pub fn file_write_permission_file_exists(path: &str) -> bool {
    file_write_permission_existing_content(path).is_some()
}

/// Maps to: CC `FileWritePermissionRequest.tsx#ideDiffSupport.getConfig`.
pub fn file_write_ide_diff_config(input: &serde_json::Value) -> IDEDiffConfig {
    let path = file_write_permission_path(input);
    let old_content = file_write_permission_existing_content(&path).unwrap_or_default();
    create_single_edit_diff_config(
        path,
        old_content,
        file_write_permission_content(input),
        Some(false),
    )
}

/// Maps to: CC `FileWritePermissionRequest.tsx#ideDiffSupport.applyChanges`.
pub fn apply_file_write_ide_changes(
    input: &serde_json::Value,
    modified_edits: &[IDEDiffFileEdit],
) -> serde_json::Value {
    let mut updated = input.clone();
    let Some(first_edit) = modified_edits.first() else {
        return updated;
    };
    let object = updated
        .as_object_mut()
        .expect("file write permission input is an object");
    object.insert(
        "content".to_string(),
        serde_json::Value::String(first_edit.new_string.clone()),
    );
    updated
}

/// Maps to: CC `FileWritePermissionRequest` render path.
#[component]
pub fn FileWritePermissionRequest(
    props: &mut FileWritePermissionRequestProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let request = props.request.clone().unwrap_or_else(default_request);
    let path = file_write_permission_path(&request.input);
    // CC `:62-69`: read once per path. The dialog keeps the file as it was
    // when it opened, whatever happens to it meanwhile.
    let existing_content = hooks.use_memo(|| file_write_permission_existing_content(&path), &path);
    let exists = existing_content.is_some();
    let old_content = existing_content.unwrap_or_default();
    let title = if exists {
        "Overwrite file"
    } else {
        "Create file"
    };
    let action_text = if exists { "overwrite" } else { "create" };
    let basename = file_permission_basename(&path);
    let subtitle = (!path.trim().is_empty()).then(|| file_permission_relative_to_cwd(&path));
    // CC `:82-86`.
    let question = file_permission_question(&format!("Do you want to {action_text} "), &basename);
    let new_content = file_write_permission_content(&request.input);

    element! {
        FilePermissionDialog(
            title: title.to_string(),
            subtitle: subtitle,
            question: Some(question),
            content_children: vec![element! {
                FileWriteToolDiff(
                    file_path: path.clone(),
                    content: new_content,
                    file_exists: exists,
                    old_content: old_content,
                )
            }.into_any()],
            // CC `:95` passes no `operationType`: the dialog's default
            // `'write'`, for a new file too.
            path: path,
            tool_use_id: request.tool_use_id.clone(),
            on_reject: props.on_reject.clone(),
            // CC `:20-47` `ideDiffSupport`.
            ide_diff_support: Some(IDEDiffSupport {
                get_config: file_write_ide_diff_config,
                apply_changes: apply_file_write_ide_changes,
            }),
            input: request.input.clone(),
            abort_controller: props.abort_controller.clone(),
            worker_badge: props.worker_badge.clone(),
            on_select: props.on_select.clone(),
        )
    }
}
