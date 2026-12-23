//! Maps to: CC
//! `components/permissions/FileEditPermissionRequest/FileEditPermissionRequest.tsx`.
//!
//! Ports file-edit permission copy/path parsing and mounts the retained
//! `FileEditToolDiff` boundary.

use super::file_permission_dialog::{
    FileOperationType, FilePermissionDialog, IDEDiffConfig, IDEDiffFileEdit, IDEDiffSupport,
    create_single_edit_diff_config, file_permission_basename, file_permission_question,
    file_permission_relative_to_cwd,
};
use super::worker_badge::WorkerBadgeProps;
use crate::components::file_edit_tool_diff::{FileEdit, FileEditToolDiff};
use crate::types::permissions::{
    PermissionPromptResponse, PermissionRequest as PermissionRequestData,
};
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct FileEditPermissionRequestProps {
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
        tool_name: "Edit".to_string(),
        mcp_info: None,
        decision_reason: None,
        description: String::new(),
        message: String::new(),
        input_summary: String::new(),
        input: serde_json::Value::Null,
        call_input: None,
        rule: crate::types::permissions::PermissionRuleValue::new("Edit", None),
        suggestions: Vec::new(),
        blocked_path: None,
        metadata: None,
        is_compound_command: false,
        mode: crate::types::permissions::PermissionMode::Default,
    }
}

pub fn file_edit_permission_path(input: &serde_json::Value) -> String {
    input
        .get("file_path")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

pub fn file_edit_permission_edit(input: &serde_json::Value) -> FileEdit {
    FileEdit {
        old_string: input
            .get("old_string")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string(),
        new_string: input
            .get("new_string")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string(),
        replace_all: input
            .get("replace_all")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    }
}

/// Maps to: CC `FileEditPermissionRequest.tsx#ideDiffSupport.getConfig`.
pub fn file_edit_ide_diff_config(input: &serde_json::Value) -> IDEDiffConfig {
    let edit = file_edit_permission_edit(input);
    create_single_edit_diff_config(
        file_edit_permission_path(input),
        edit.old_string,
        edit.new_string,
        Some(edit.replace_all),
    )
}

/// Maps to: CC `FileEditPermissionRequest.tsx#ideDiffSupport.applyChanges`.
pub fn apply_file_edit_ide_changes(
    input: &serde_json::Value,
    modified_edits: &[IDEDiffFileEdit],
) -> serde_json::Value {
    let mut updated = input.clone();
    let Some(first_edit) = modified_edits.first() else {
        return updated;
    };
    let object = updated
        .as_object_mut()
        .expect("file edit permission input is an object");
    object.insert(
        "old_string".to_string(),
        serde_json::Value::String(first_edit.old_string.clone()),
    );
    object.insert(
        "new_string".to_string(),
        serde_json::Value::String(first_edit.new_string.clone()),
    );
    object.insert(
        "replace_all".to_string(),
        serde_json::Value::Bool(first_edit.replace_all.unwrap_or(false)),
    );
    updated
}

/// Maps to: CC `FileEditPermissionRequest` render path.
#[component]
pub fn FileEditPermissionRequest(
    props: &mut FileEditPermissionRequestProps,
    _hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let request = props.request.clone().unwrap_or_else(default_request);
    let path = file_edit_permission_path(&request.input);
    let basename = file_permission_basename(&path);
    let subtitle = (!path.trim().is_empty()).then(|| file_permission_relative_to_cwd(&path));
    // CC `:59-64`.
    let question = file_permission_question("Do you want to make this edit to ", &basename);
    let edit = file_edit_permission_edit(&request.input);

    element! {
        FilePermissionDialog(
            title: "Edit file".to_string(),
            subtitle: subtitle,
            question: Some(question),
            content_children: vec![element! {
                FileEditToolDiff(file_path: path.clone(), edits: vec![edit])
            }.into_any()],
            path: path,
            tool_use_id: request.tool_use_id.clone(),
            on_reject: props.on_reject.clone(),
            operation_type: FileOperationType::Write,
            // CC `:18-38` `ideDiffSupport`.
            ide_diff_support: Some(IDEDiffSupport {
                get_config: file_edit_ide_diff_config,
                apply_changes: apply_file_edit_ide_changes,
            }),
            input: request.input.clone(),
            abort_controller: props.abort_controller.clone(),
            worker_badge: props.worker_badge.clone(),
            on_select: props.on_select.clone(),
        )
    }
}

#[cfg(test)]
mod phase_tp_c_tests {
    use super::*;
    use serde_json::json;

    /// CC `FileEditPermissionRequest.tsx:21`, `:48` read the Edit input's
    /// snake_case keys alone: camelCase spellings, or a `path`, are missing
    /// values — no path, empty strings, no replace-all.
    #[test]
    fn the_edit_dialog_reads_only_the_inputs_own_keys_like_official() {
        let camel = json!({
            "filePath": "/repo/a.rs",
            "path": "/repo/b.rs",
            "oldString": "old",
            "newString": "new",
            "replaceAll": true
        });
        assert_eq!(file_edit_permission_path(&camel), "");
        let edit = file_edit_permission_edit(&camel);
        assert_eq!(edit.old_string, "");
        assert_eq!(edit.new_string, "");
        assert!(!edit.replace_all);

        let snake = json!({
            "file_path": "/repo/a.rs",
            "old_string": "old",
            "new_string": "new",
            "replace_all": true
        });
        assert_eq!(file_edit_permission_path(&snake), "/repo/a.rs");
        let edit = file_edit_permission_edit(&snake);
        assert_eq!(edit.old_string, "old");
        assert_eq!(edit.new_string, "new");
        assert!(edit.replace_all);
    }
}
