//! Maps to: CC
//! `components/permissions/SedEditPermissionRequest/SedEditPermissionRequest.tsx`.
//!
//! Ports the official Bash `sed -i` permission branch: read the target file,
//! compute the previewed substitution via `sedEditParser`, render it through
//! `FilePermissionDialog`, and attach the internal `_simulatedSedEdit` payload
//! to approved input so Bash execution writes exactly the previewed content.
//! Async file snapshots use the retained UI future hook; the pending state
//! renders no dialog, matching the source Suspense fallback.

use super::file_permission_dialog::{
    FileOperationType, FilePermissionDialog, file_permission_basename, file_permission_question,
    file_permission_relative_to_cwd,
};
use super::worker_badge::WorkerBadgeProps;
use crate::components::file_edit_tool_diff::{FileEdit, FileEditToolDiff};
use crate::tools::bash_tool::sed_edit_parser::{SedEditInfo, apply_sed_substitution};
use crate::types::permissions::{
    PermissionPromptChoice, PermissionPromptResponse, PermissionRequest as PermissionRequestData,
};
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct SedEditPermissionRequestProps {
    pub request: Option<PermissionRequestData>,
    pub sed_info: Option<SedEditInfo>,
    pub worker_badge: Option<WorkerBadgeProps>,
    pub on_select: Handler<PermissionPromptResponse>,
    /// CC `onReject`, the REPL's `handleQueuedCommandOnCancel`.
    pub on_reject: Handler<()>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SedFileReadResult {
    pub old_content: String,
    pub file_exists: bool,
}

fn default_request() -> PermissionRequestData {
    PermissionRequestData {
        permission_result: None,
        id: String::new(),
        tool_use_id: String::new(),
        tool_name: "Bash".to_string(),
        mcp_info: None,
        decision_reason: None,
        description: String::new(),
        message: String::new(),
        input_summary: String::new(),
        input: serde_json::Value::Null,
        call_input: None,
        rule: crate::types::permissions::PermissionRuleValue::new("Bash", None),
        suggestions: Vec::new(),
        blocked_path: None,
        metadata: None,
        is_compound_command: false,
        mode: crate::types::permissions::PermissionMode::Default,
    }
}

/// Maps to: CC `contentPromise` file-read branch.
pub fn read_sed_file_content(
    file_path: &str,
) -> futures::future::BoxFuture<'static, std::io::Result<SedFileReadResult>> {
    let path = std::path::Path::new(file_path);
    // CC runs the small encoding probe before starting its readFile promise;
    // the path is already resolved and must not pass through safeResolve again.
    let read = crate::utils::file_read::detect_encoding_for_resolved_path(path).map(|encoding| {
        let encoding = match encoding {
            crate::utils::file_read::FileEncoding::Utf8 => {
                crate::utils::fs_operations::BufferEncoding::Utf8
            }
            crate::utils::file_read::FileEncoding::Utf16Le => {
                crate::utils::fs_operations::BufferEncoding::Utf16Le
            }
        };
        crate::utils::fs_operations::get_fs_implementation().read_file(path, encoding)
    });
    Box::pin(async move {
        let result = match read {
            Ok(read) => read.await,
            Err(error) => Err(error),
        };
        match result {
            Ok(raw) => Ok(SedFileReadResult {
                old_content: raw.to_string_lossy().replace("\r\n", "\n"),
                file_exists: true,
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(SedFileReadResult {
                old_content: String::new(),
                file_exists: false,
            }),
            Err(error) => Err(error),
        }
    })
}

/// Maps to: CC `noChangesMessage`.
pub fn sed_no_changes_message(file_exists: bool) -> &'static str {
    if file_exists {
        "Pattern did not match any content"
    } else {
        "File does not exist"
    }
}

/// Maps to: CC `parseInput` adding `_simulatedSedEdit`.
pub fn sed_edit_updated_input(
    input: &serde_json::Value,
    file_path: &str,
    new_content: &str,
) -> serde_json::Value {
    let mut updated = input.clone();
    let payload = serde_json::json!({
        "filePath": file_path,
        "newContent": new_content,
    });

    if let Some(object) = updated.as_object_mut() {
        object.insert("_simulatedSedEdit".to_string(), payload);
        updated
    } else {
        serde_json::json!({ "_simulatedSedEdit": payload })
    }
}

/// Maps to: CC `SedEditPermissionRequest` / `SedEditPermissionRequestInner`.
#[component]
pub fn SedEditPermissionRequest(
    props: &mut SedEditPermissionRequestProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let request = props.request.clone().unwrap_or_else(default_request);
    let sed_info = props.sed_info.clone().unwrap_or_else(|| SedEditInfo {
        file_path: String::new(),
        pattern: String::new(),
        replacement: String::new(),
        flags: String::new(),
        extended_regex: false,
    });
    let file_path = sed_info.file_path.clone();
    use futures::StreamExt;
    type ReadFuture =
        futures::future::BoxFuture<'static, (u64, std::io::Result<SedFileReadResult>)>;
    let mut requested = hooks.use_state(|| (None::<String>, 0u64));
    let mut snapshot =
        hooks.use_state(|| None::<Result<SedFileReadResult, std::sync::Arc<std::io::Error>>>);
    let channel = hooks.use_const(|| std::sync::Arc::new(async_channel::unbounded::<ReadFuture>()));
    if requested.read().0.as_deref() != Some(file_path.as_str()) {
        let generation = requested.read().1 + 1;
        requested.set((Some(file_path.clone()), generation));
        snapshot.set(None);
        let pending = read_sed_file_content(&file_path);
        let _ = channel
            .0
            .try_send(Box::pin(async move { (generation, pending.await) }));
    }
    let receiver = channel.1.clone();
    hooks.use_future(async move {
        let mut pending = futures::stream::FuturesUnordered::<ReadFuture>::new();
        loop {
            tokio::select! {
                incoming = receiver.recv() => match incoming {
                    Ok(read) => pending.push(read),
                    Err(_) => break,
                },
                completed = pending.next(), if !pending.is_empty() => {
                    if let Some((generation, result)) = completed {
                        if requested.read().1 == generation {
                            snapshot.set(Some(result.map_err(std::sync::Arc::new)));
                        }
                    }
                }
            }
        }
    });
    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
    let read_result = match snapshot.read().clone() {
        None => return element! { View }.into_any(),
        Some(Ok(result)) => result,
        // Like Write's preview owner, propagate non-ENOENT errors rather than
        // converting permission/I/O failures into a nonexistent empty file.
        Some(Err(error)) => {
            panic!("failed to read Sed permission preview for {file_path}: {error}")
        }
    };
    let new_content = apply_sed_substitution(&read_result.old_content, &sed_info);
    // CC `:78-89`, `:126-132`: the whole file as one edit through
    // `FileEditToolDiff`, or the dimmed `noChangesMessage` when nothing
    // changes.
    let content = if read_result.old_content == new_content {
        element! {
            Text(
                content: sed_no_changes_message(read_result.file_exists).to_string(),
                color: theme.inactive,
                wrap: TextWrap::Wrap,
            )
        }
        .into_any()
    } else {
        element! {
            FileEditToolDiff(
                file_path: file_path.clone(),
                edits: vec![FileEdit {
                    old_string: read_result.old_content.clone(),
                    new_string: new_content.clone(),
                    replace_all: false,
                }],
            )
        }
        .into_any()
    };
    let basename = file_permission_basename(&file_path);
    let subtitle =
        (!file_path.trim().is_empty()).then(|| file_permission_relative_to_cwd(&file_path));
    // CC `:120-125`.
    let question = file_permission_question("Do you want to make this edit to ", &basename);
    let updated_input = sed_edit_updated_input(&request.input, &file_path, &new_content);
    let on_select = props.on_select.clone();

    element! {
        FilePermissionDialog(
            title: "Edit file".to_string(),
            subtitle: subtitle,
            question: Some(question),
            content_children: vec![content],
            path: file_path,
            tool_use_id: request.tool_use_id.clone(),
            on_reject: props.on_reject.clone(),
            operation_type: FileOperationType::Write,
            worker_badge: props.worker_badge.clone(),
            on_select: move |mut response: PermissionPromptResponse| {
                // CC `useFilePermissionDialog.ts:103-111`: an approval carries
                // `parseInput`'s input, here the `_simulatedSedEdit` one.
                if matches!(
                    response.choice,
                    PermissionPromptChoice::AllowOnce | PermissionPromptChoice::AlwaysAllow
                ) {
                    response.updated_input = Some(updated_input.clone());
                }
                (on_select)(response);
            },
        )
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::bash_tool::sed_edit_parser::parse_sed_edit_command;
    use crate::types::permissions::{PermissionMode, PermissionRuleValue};
    use crate::utils::theme;

    fn sed_request(command: &str) -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "Bash".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: String::new(),
            message: String::new(),
            input_summary: command.to_string(),
            input: serde_json::json!({ "command": command }),
            call_input: None,
            rule: PermissionRuleValue::new("Bash", Some(command.to_string())),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    /// CC `useFilePermissionDialog.ts:103-111`: approving — once or for the
    /// session — hands `parseInput`'s input, the command with
    /// `_simulatedSedEdit`, to `onAllow`; a reject carries no input.
    #[tokio::test]
    async fn sed_edit_approval_carries_the_simulated_edit_and_a_reject_does_not() {
        use crate::utils::test_render::{KeyBatch, play_keys_async};
        let path = std::env::temp_dir().join(format!(
            "cometix-sed-answer-{}.txt",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&path, "hello old\n").unwrap();
        let command = format!("sed -i 's/old/new/' {}", path.display());
        let sed_info = parse_sed_edit_command(&command).unwrap();
        let answer = |key: KeyCode| {
            let command = command.clone();
            let sed_info = sed_info.clone();
            async move {
                let responses = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                let recorded = std::sync::Arc::clone(&responses);
                let app = element! {
                    ContextProvider(value: Context::owned(
                        crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
                    )) {
                        ContextProvider(value: Context::owned(*theme::current())) {
                            crate::state::app_state::AppStateProvider(
                                children: crate::state::app_state::ProviderChildren::new(move || {
                                    let recorded = std::sync::Arc::clone(&recorded);
                                    element! {
                                        SedEditPermissionRequest(
                                            request: Some(sed_request(&command)),
                                            sed_info: Some(sed_info.clone()),
                                            on_select: move |response: PermissionPromptResponse| {
                                                recorded.lock().unwrap().push(response)
                                            },
                                        )
                                    }
                                    .into_any()
                                }),
                            )
                        }
                    }
                };
                play_keys_async(
                    app.into_any(),
                    (140, 40),
                    vec![KeyBatch::after(
                        "hello new",
                        vec![TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, key))],
                    )],
                )
                .await;
                std::sync::Arc::try_unwrap(responses)
                    .unwrap()
                    .into_inner()
                    .unwrap()
            }
        };

        let approved = answer(KeyCode::Enter).await;
        // Shift+tab, `confirm:cycleMode` — the session approval (CC
        // `:139-145` goes through the same `onChange`).
        let session = answer(KeyCode::BackTab).await;
        let rejected = answer(KeyCode::Esc).await;
        let _ = std::fs::remove_file(&path);

        let simulated = Some(sed_edit_updated_input(
            &serde_json::json!({ "command": command }),
            &path.display().to_string(),
            "hello new\n",
        ));
        assert_eq!(approved.len(), 1, "{approved:?}");
        assert_eq!(approved[0].choice, PermissionPromptChoice::AllowOnce);
        assert_eq!(approved[0].updated_input, simulated);
        assert_eq!(session.len(), 1, "{session:?}");
        assert_eq!(session[0].choice, PermissionPromptChoice::AlwaysAllow);
        assert_eq!(session[0].updated_input, simulated);
        assert_eq!(rejected.len(), 1, "{rejected:?}");
        assert_eq!(rejected[0].choice, PermissionPromptChoice::Deny);
        assert_eq!(rejected[0].updated_input, None);
    }
}
