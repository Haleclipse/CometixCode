//! Maps to: CC `components/permissions/FilePermissionDialog/*`.
//!
//! This module ports the official file-permission dialog boundary shared by
//! filesystem, edit, write, notebook and sed-edit permission requests. The
//! dialog reads the permission context from AppState and hands up the shaped
//! `PermissionPromptResponse` (choice, permission updates, feedback), which
//! the REPL applies. The IDE diff branch (`useDiffInIDE`, `ShowInIDEPrompt`)
//! is not ported.

pub mod ide_diff_config;
pub mod permission_options;
pub mod use_file_permission_dialog;
pub mod use_permission_handler;

pub use ide_diff_config::{
    FileEdit as IDEDiffFileEdit, IDEDiffChangeInput, IDEDiffConfig, IDEDiffEditMode,
    IDEDiffSupport, create_single_edit_diff_config,
};

use self::permission_options::{PermissionOption, PermissionOptionWithLabel};
use self::use_file_permission_dialog::{UseFilePermissionDialogProps, use_file_permission_dialog};
use super::permission_dialog::PermissionDialog;
use super::worker_badge::WorkerBadgeProps;
use crate::components::custom_select::{
    Select, SelectInputOptionData, SelectInputOptionMeta, SelectOptionData, UseSelectInputOptions,
    UseSelectStateProps, use_select_input, use_select_state,
};
use crate::tool::ToolPermissionContext;
use crate::types::permissions::{PermissionPromptResponse, PermissionUpdate};
use crate::utils::string_utils::JsTrim;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::collections::BTreeMap;
use std::path::Path;

/// Maps to: CC `FileOperationType` (`permissionOptions.tsx:68`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FileOperationType {
    Read,
    #[default]
    Write,
    Create,
}

#[derive(Default, Props)]
pub struct FilePermissionDialogProps {
    pub title: String,
    pub subtitle: Option<String>,
    /// CC `question?: string | React.ReactNode` (`:40`, default
    /// `'Do you want to proceed?'` at `:66`): every caller's node is one `<Text>` with
    /// a bold span, carried as that text's segments.
    pub question: Option<Vec<StyledSegment>>,
    /// Text convenience for official `content?: React.ReactNode`.
    pub content: Option<String>,
    /// Rich retained content (StructuredDiff/HighlightedCode/etc.).
    pub content_children: Vec<AnyElement<'static>>,
    pub path: String,
    pub operation_type: FileOperationType,
    /// The row's `toolUseID`, the part of CC's `toolUseConfirm` the dialog
    /// reads itself (`usePermissionRequestLogging`, `:91`).
    pub tool_use_id: String,
    pub worker_badge: Option<WorkerBadgeProps>,
    /// The chosen option's response, shaped as CC's `onChange` hands the
    /// option to its permission handler (`useFilePermissionDialog.ts:89-136`).
    pub on_select: Handler<PermissionPromptResponse>,
    /// CC `onReject`, the REPL's `handleQueuedCommandOnCancel`.
    pub on_reject: Handler<()>,
}

/// A file option as the shared Select takes it: an input row (Tab-to-amend)
/// with its placeholder and no initial value.
fn to_select_option(option: &PermissionOptionWithLabel) -> SelectOptionData {
    SelectOptionData {
        label: option.label.clone(),
        description: None,
        dim_description: true,
        value: option.value.clone(),
        disabled: false,
        input: option
            .input_placeholder
            .as_ref()
            .map(|placeholder| SelectInputOptionData {
                placeholder: Some(placeholder.clone()),
                value: String::new(),
                initial_value: None,
                show_label_with_value: false,
                label_value_separator: None,
                reset_cursor_on_update: false,
            }),
    }
}

/// CC `feedback.trim() || undefined`.
fn trimmed_feedback(feedback: &str) -> Option<String> {
    Some(feedback.js_trim().to_string()).filter(|feedback| !feedback.is_empty())
}

/// Rust/iocraft enum adapter delegating to CC
/// `utils/permissions/filesystem.ts:1414-1474#generateSuggestions`'s canonical
/// owner in `utils::permissions::filesystem`.
pub fn generate_file_permission_suggestions(
    file_path: &str,
    operation_type: FileOperationType,
    tool_permission_context: &ToolPermissionContext,
) -> Vec<PermissionUpdate> {
    let operation_type = match operation_type {
        FileOperationType::Read => {
            crate::utils::permissions::filesystem::FilesystemOperationType::Read
        }
        FileOperationType::Write => {
            crate::utils::permissions::filesystem::FilesystemOperationType::Write
        }
        FileOperationType::Create => {
            crate::utils::permissions::filesystem::FilesystemOperationType::Create
        }
    };
    crate::utils::permissions::filesystem::generate_suggestions(
        file_path,
        operation_type,
        tool_permission_context,
        None,
    )
}

/// Maps to: CC `relative(getCwd(), file_path)`, the subtitle of the file
/// permission requests (`FileEditPermissionRequest.tsx:58`,
/// `FileWritePermissionRequest.tsx:81`, `SedEditPermissionRequest.tsx:119`)
/// and the non-verbose notebook path (`NotebookEditToolDiff.tsx:126`).
pub fn file_permission_relative_to_cwd(file_path: &str) -> String {
    crate::utils::path::node_path_relative(&crate::utils::cwd::get_cwd(), Path::new(file_path))
}

/// The leaves' question: `<Text>{lead}<Text bold>{basename}</Text>?</Text>`
/// (`FileEditPermissionRequest.tsx:59-64`, `FileWritePermissionRequest.tsx:82-86`,
/// `SedEditPermissionRequest.tsx:120-125`,
/// `NotebookEditPermissionRequest.tsx:54-59`).
pub fn file_permission_question(lead: &str, basename: &str) -> Vec<StyledSegment> {
    let mut bold = StyledSegment::new(basename);
    bold.styles.bold = Some(true);
    vec![StyledSegment::new(lead), bold, StyledSegment::new("?")]
}

pub fn file_permission_basename(file_path: &str) -> String {
    Path::new(file_path)
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or(file_path)
        .to_string()
}

/// Maps to: CC
/// `FilesystemPermissionRequest.tsx:11-21#pathFromToolUse` — `'getPath' in tool
/// && typeof tool.getPath === 'function'` then `tool.getPath(input)` inside a
/// `try`/`catch` that returns `null`.
///
/// The Rust analogue of `toolUseConfirm.tool` is the runtime registry
/// (`find_tool_call`), and `ToolCall::get_path` is the ported `Tool.getPath?`
/// (default `None` = CC's absent method). This used to be a hardcoded
/// tool-name→input-key table, which had already drifted: it returned `None` for
/// a `Glob`/`Grep` without an explicit `path`, while `GlobTool.ts:88-90` /
/// `GrepTool.ts:195-197` fall back to `getCwd()`, so those requests took CC's
/// "no path → FallbackPermissionRequest" branch by accident.
pub fn file_permission_path_from_input(
    tool_name: &str,
    input: &serde_json::Value,
) -> Option<String> {
    crate::services::tools::tool_execution::find_tool_call(tool_name)
        .and_then(|tool| tool.get_path(input))
        .filter(|path| !path.is_empty())
}

/// Maps to: CC `FilesystemPermissionRequest.tsx:33-35`
/// `toolUseConfirm.tool.userFacingName(toolUseConfirm.input)`.
///
/// Resolved off the registry so each tool answers for itself, exactly as CC
/// does. The previous hardcoded table returned `"Edit"` for FileEditTool —
/// a string `UI.tsx:28-52` never produces (it returns `Update`, `Create` or
/// `Updated plan`) — plus `"Write"` for a plan-directory write, `"Glob"` and
/// `"Grep"` where both CC tools return `"Search"`.
///
/// An unresolved name falls back to the tool name, which is `buildTool`'s
/// EFFECTIVE default: `TOOL_DEFAULTS.userFacingName` is `() => ''`, but
/// `buildTool` overwrites it with `() => def.name` before spreading `def`
/// (`Tool.ts:786-791`).
pub fn file_permission_user_facing_name(tool_name: &str, input: &serde_json::Value) -> String {
    crate::services::tools::tool_execution::find_tool_call(tool_name)
        .map(|tool| tool.user_facing_name(Some(input)))
        .unwrap_or_else(|| tool_name.to_string())
}

/// Maps to: CC `FilesystemPermissionRequest.tsx:65-68`
/// `toolUseConfirm.tool.renderToolUseMessage(input, { theme, verbose })`.
///
/// `verbose` is the component's `verbose` prop, not a constant — the Fallback
/// dialog is the one that hardcodes `verbose: true`
/// (`FallbackPermissionRequest.tsx:168-171`).
pub fn file_permission_tool_use_message(
    tool_name: &str,
    input: &serde_json::Value,
    verbose: bool,
) -> String {
    crate::components::messages::assistant_tool_use_message::render_tool_use_message(
        tool_name,
        input,
        crate::components::messages::user_tool_result_message::utils::ToolRenderOptions {
            verbose,
            ..Default::default()
        },
    )
    .unwrap_or_default()
}

/// Maps to: CC `FilePermissionDialog.tsx:93-104` `symlinkTarget`:
/// `safeResolvePath(getFsImplementation(), expandPath(path))`, returning the
/// resolved path when `isSymlink`. `expandPath` takes no `baseDir` (`~` is
/// the home directory and a relative path resolves against `getCwd()`); CC
/// throws on a null byte inside the memo, here the dialog shows no symlink
/// line instead. `safeResolvePath` (`fsOperations.ts:138-178`) leaves UNC
/// paths and special files untouched and counts any symlinked component,
/// since `isSymlink` is the realpath differing from the given spelling.
///
/// `:94` `!path`: CC's `path` is `string | null`, carried here as the empty
/// string, and an empty `expandPath` would otherwise be `getCwd()` itself.
pub fn symlink_target_for_dialog(
    file_path: &str,
    operation_type: FileOperationType,
) -> Option<String> {
    if file_path.is_empty() || operation_type == FileOperationType::Read {
        return None;
    }
    let expanded_path = crate::utils::path::expand_path(file_path, None).ok()?;
    let resolved = crate::utils::fs_operations::safe_resolve_path(
        crate::utils::fs_operations::get_fs_implementation().as_ref(),
        &expanded_path,
    );
    resolved
        .is_symlink
        .then(|| resolved.resolved_path.display().to_string())
}

/// Maps to: CC `FilePermissionDialog.tsx:210-221` — `isSymlinkOutsideCwd` is
/// `relative(getCwd(), symlinkTarget).startsWith('..')`, read at render.
fn symlink_warning(symlink_target: &str) -> String {
    let outside_cwd = crate::utils::path::node_path_relative(
        &crate::utils::cwd::get_cwd(),
        Path::new(symlink_target),
    )
    .starts_with("..");
    if outside_cwd {
        format!("This will modify {symlink_target} (outside working directory) via a symlink")
    } else {
        format!("Symlink target: {symlink_target}")
    }
}

/// Maps to: CC `FilePermissionDialog/FilePermissionDialog.tsx` render path.
#[component]
pub fn FilePermissionDialog(
    props: &mut FilePermissionDialogProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // CC `:91`.
    super::hooks::use_permission_request_logging(&mut hooks, &props.tool_use_id);
    // CC `:93-104`, memoized on `[path, operationType]`.
    let symlink_target = hooks.use_memo(
        || symlink_target_for_dialog(&props.path, props.operation_type),
        (props.path.clone(), props.operation_type),
    );
    // CC `:106-127`.
    let file_dialog_result = use_file_permission_dialog(
        &mut hooks,
        UseFilePermissionDialogProps {
            file_path: props.path.clone(),
            operation_type: props.operation_type,
            on_select: props.on_select.clone(),
            on_reject: props.on_reject.clone(),
        },
    );
    let options = file_dialog_result.options.clone();
    let select_options = options.iter().map(to_select_option).collect::<Vec<_>>();
    let option_labels = options
        .iter()
        .filter_map(|option| {
            option
                .label_segments
                .clone()
                .map(|segments| (option.value.clone(), segments))
        })
        .collect::<BTreeMap<_, _>>();

    // CC `:235-259` `<Select options inlineDescriptions onChange onCancel
    // onFocus onInputModeToggle>`: the shared Select owns the keys (arrows,
    // digits, Tab, Esc) and registers the `select` overlay. An input option's
    // text comes back through `on_input_change`, its Enter and Esc through
    // `on_input_submit` and `on_cancel`.
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: select_options
                .iter()
                .map(|option| option.value.clone())
                .collect(),
            default_value: None,
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            has_on_cancel: true,
            has_on_input_mode_toggle: true,
            option_metas: options
                .iter()
                .map(|option| {
                    let typed = match option.value.as_str() {
                        "yes" => &file_dialog_result.accept_feedback,
                        "no" => &file_dialog_result.reject_feedback,
                        _ => "",
                    };
                    SelectInputOptionMeta {
                        value: option.value.clone(),
                        is_input: option.input_placeholder.is_some(),
                        input_has_value: option.input_placeholder.is_some()
                            && !typed.js_trim().is_empty(),
                        allow_empty_submit_to_cancel: option.allow_empty_submit_to_cancel,
                        ..Default::default()
                    }
                })
                .collect(),
            ..Default::default()
        },
    );
    let mut input_submitted = hooks.use_state(|| None::<String>);
    let mut input_cancelled = hooks.use_state(|| false);

    // CC `onFocus={value => setFocusedOption(value)}`.
    if let Some(value) = state.navigation.take_focus_change() {
        file_dialog_result.set_focused_option(&value);
    }
    // CC `onInputModeToggle={handleInputModeToggle}`.
    if let Some(value) = events.take_input_mode_toggle() {
        file_dialog_result.handle_input_mode_toggle(&value);
    }
    let submitted = input_submitted.read().clone();
    if submitted.is_some() {
        input_submitted.set(None);
    }
    let accepted = events.take_accepted().or(submitted);
    let cancelled = events.take_cancelled() || input_cancelled.get();
    if input_cancelled.get() {
        input_cancelled.set(false);
    }
    let cycle_mode_requested = file_dialog_result.take_cycle_mode_request();
    if let Some(selected) =
        accepted.and_then(|value| options.iter().find(|option| option.value == value))
    {
        // CC `:240-255`: a reject carries the No feedback, an accept-once
        // the Yes feedback, a session approval none. CC's own `onChange`
        // (`:183-186`) trims it again on the way to the hook.
        let feedback = match selected.option {
            PermissionOption::Reject => trimmed_feedback(&file_dialog_result.reject_feedback),
            PermissionOption::AcceptOnce => trimmed_feedback(&file_dialog_result.accept_feedback),
            PermissionOption::AcceptSession { .. } => None,
        };
        file_dialog_result.on_change(&selected.option, feedback);
    } else if cancelled {
        // CC `:256` `onCancel={() => onChange({ type: 'reject' })}`: no
        // feedback, whatever was typed.
        file_dialog_result.on_change(&PermissionOption::Reject, None);
    } else if cycle_mode_requested {
        // `useFilePermissionDialog.ts:139-151`, one answer per render: a
        // shift+tab arriving with a Select answer in the same frame yields to
        // it (CC answers in arrival order; registered with PORTING's
        // same-frame keys row).
        file_dialog_result.handle_cycle_mode();
    }

    let navigation = state.navigation.snapshot();
    let question = props
        .question
        .clone()
        .unwrap_or_else(|| vec![StyledSegment::new("Do you want to proceed?")]);
    let warning = symlink_target.as_deref().map(symlink_warning);
    let content_children = props.content_children.drain(..).collect::<Vec<_>>();
    // CC `:262-269`.
    let show_tab_to_amend = (file_dialog_result.focused_option == "yes"
        && !file_dialog_result.yes_input_mode)
        || (file_dialog_result.focused_option == "no" && !file_dialog_result.no_input_mode);
    let footer = if show_tab_to_amend {
        "Esc to cancel · Tab to amend"
    } else {
        "Esc to cancel"
    };
    let feedback_result = file_dialog_result.clone();

    element! {
        View(flex_direction: FlexDirection::Column) {
            PermissionDialog(
                title: props.title.clone(),
                subtitle: props.subtitle.clone(),
                inner_padding_x: Some(0u32),
                worker_badge: props.worker_badge.clone(),
            ) {
                #(warning.map(|warning| element! {
                    View(padding_left: 1u32, padding_right: 1u32, margin_bottom: 1u32) {
                        Text(content: warning, color: theme.warning, wrap: TextWrap::Wrap)
                    }
                }))
                #(if !content_children.is_empty() {
                    Some(element! {
                        View(flex_direction: FlexDirection::Column, padding_top: 1u32, padding_bottom: 1u32) {
                            #(content_children)
                        }
                    }.into_any())
                } else {
                    props.content.as_ref().filter(|content| !content.trim().is_empty()).map(|content| element! {
                        View(flex_direction: FlexDirection::Column, padding_left: 2u32, padding_right: 2u32, padding_top: 1u32, padding_bottom: 1u32) {
                            Text(content: content.clone(), wrap: TextWrap::Wrap)
                        }
                    }.into_any())
                })
                View(flex_direction: FlexDirection::Column, padding_left: 1u32, padding_right: 1u32) {
                    Text(segments: Some(question), wrap: TextWrap::Wrap)
                    Select(
                        options: select_options,
                        option_labels,
                        inline_descriptions: true,
                        focused_index: navigation.focused_index().unwrap_or(0),
                        visible_from_index: navigation.visible_from_index,
                        visible_option_count: navigation.visible_option_count,
                        selected_value: state.committed_value(),
                        on_input_change: Handler::from(move |(key, text): (String, String)| {
                            // CC `onAcceptFeedbackChange` / `onRejectFeedbackChange`.
                            match key.as_str() {
                                "yes" => feedback_result.set_accept_feedback(text),
                                "no" => feedback_result.set_reject_feedback(text),
                                _ => {}
                            }
                        }),
                        on_input_submit: Handler::from(move |(key, _text): (String, String)| {
                            let mut input_submitted = input_submitted;
                            input_submitted.set(Some(key));
                        }),
                        on_cancel: Handler::from(move |()| {
                            let mut input_cancelled = input_cancelled;
                            input_cancelled.set(true);
                        }),
                    )
                }
            }
            View(padding_left: 1u32, padding_right: 1u32, margin_top: 1u32) {
                Text(content: footer.to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::permissions::{
        PermissionBehavior, PermissionMode, PermissionPromptChoice, PermissionUpdateDestination,
    };
    use crate::utils::test_env::{PinnedProjectDir, TempProjectDir};
    use crate::utils::test_render::{KeyBatch, play_keys, play_keys_async};
    use crate::utils::theme;
    use std::sync::{Arc, Mutex};

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn chars(text: &str) -> Vec<TerminalEvent> {
        text.chars().map(|ch| key(KeyCode::Char(ch))).collect()
    }

    /// A session approval whose explicit update list is empty (accept-edits
    /// mode already allows the edit, `filesystem.ts:1444-1451`), every field
    /// spelled out.
    fn session_answer_with_no_updates() -> PermissionPromptResponse {
        PermissionPromptResponse {
            choice: PermissionPromptChoice::AlwaysAllow,
            updated_input: None,
            permission_updates: Vec::new(),
            feedback: None,
            content_blocks: Vec::new(),
            permission_updates_explicit: true,
            decision_message: None,
            decision_reason: None,
            tool_use_id: None,
            user_modified: None,
        }
    }

    /// The warning line for `file_path`, as the dialog draws it.
    fn warning_for(file_path: &str, operation_type: FileOperationType) -> Option<String> {
        symlink_target_for_dialog(file_path, operation_type).map(|target| symlink_warning(&target))
    }

    fn render_dialog(path: String, operation_type: FileOperationType) -> String {
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        FilePermissionDialog(
                            title: "Edit file".to_string(),
                            subtitle: Some(file_permission_relative_to_cwd(&path)),
                            question: Some(file_permission_question("Do you want to edit ", &file_permission_basename(&path))),
                            content: Some(format!("Edit({path})")),
                            path: path.clone(),
                            operation_type: operation_type,
                        )
                    }.into_any()),
                )
            }
        }
        .render(Some(120))
        .to_string()
    }

    #[test]
    fn file_permission_suggestions_match_official_session_updates() {
        // Fixtures are paths inside the pinned project.
        let project = TempProjectDir::with_files(&[("src/main.rs", "")]);
        let cwd_file = project.path().join("src/main.rs");
        let updates = generate_file_permission_suggestions(
            &cwd_file.display().to_string(),
            FileOperationType::Write,
            &ToolPermissionContext::default(),
        );
        assert_eq!(
            updates,
            vec![PermissionUpdate::SetMode {
                destination: PermissionUpdateDestination::Session,
                mode: PermissionMode::AcceptEdits,
            }]
        );

        let accept_edits = ToolPermissionContext {
            mode: PermissionMode::AcceptEdits,
            ..ToolPermissionContext::default()
        };
        let cwd_file_path = cwd_file.display().to_string();
        let response = use_permission_handler::handle_permission_option(
            &PermissionOption::AcceptSession { scope: None },
            &use_permission_handler::PermissionHandlerParams {
                path: &cwd_file_path,
                tool_permission_context: &accept_edits,
                operation_type: FileOperationType::Write,
            },
            use_permission_handler::PermissionHandlerOptions::default(),
        );
        assert_eq!(response, session_answer_with_no_updates());

        let outside = std::env::temp_dir()
            .join("cometix-file-perm-suggestions")
            .join("example.txt");
        let outside_updates = generate_file_permission_suggestions(
            &outside.display().to_string(),
            FileOperationType::Create,
            &ToolPermissionContext::default(),
        );
        assert!(matches!(
            outside_updates.as_slice(),
            [
                PermissionUpdate::SetMode {
                    mode: PermissionMode::AcceptEdits,
                    ..
                },
                PermissionUpdate::AddDirectories { .. }
            ]
        ));

        let read_updates = generate_file_permission_suggestions(
            &outside.display().to_string(),
            FileOperationType::Read,
            &ToolPermissionContext::default(),
        );
        assert!(matches!(
            read_updates.first(),
            Some(PermissionUpdate::AddRules {
                behavior: PermissionBehavior::Allow,
                rules,
                ..
            }) if rules.first().is_some_and(|rule| rule.tool_name == "Read" && rule.rule_content.as_deref().is_some_and(|content| content.ends_with("/**")))
        ));
    }

    /// CC `FilePermissionDialog.tsx:97` resolves `expandPath(path)` (`~` is the
    /// home directory, `utils/path.ts:63-65`), and `:210-211` calls the target
    /// outside the working directory when `relative(getCwd(), target)` starts
    /// with `..`. After a main-thread `cd sub` (`Shell.ts:447-464` `setCwd`),
    /// `getCwd()` is the cwd state; the process cwd is neither directory here.
    #[cfg(unix)]
    #[test]
    fn symlink_warning_matches_official_get_cwd_base_and_tilde_expansion() {
        use crate::utils::test_env::{EnvVarGuard, HOME_VAR, TEST_ENV_LOCK};
        use std::os::unix::fs::symlink;

        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-dialog-symlink-cwd-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(root.join("project/sub")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        let project = root.join("project");
        let sub = project.join("sub");
        let inside = sub.join("inside.txt");
        let sibling = project.join("sibling.txt");
        std::fs::write(&inside, "").unwrap();
        std::fs::write(&sibling, "").unwrap();
        symlink(&inside, sub.join("link-in")).unwrap();
        symlink(&sibling, sub.join("link-out")).unwrap();
        symlink(&inside, root.join("home/link-home")).unwrap();
        let _project = PinnedProjectDir::at(&project);
        crate::bootstrap::state::set_cwd_state(&sub);
        let _home = EnvVarGuard::set(HOME_VAR, root.join("home"));

        assert_eq!(
            warning_for(
                &sub.join("link-in").display().to_string(),
                FileOperationType::Write
            ),
            Some(format!("Symlink target: {}", inside.display()))
        );
        assert_eq!(
            warning_for(
                &sub.join("link-out").display().to_string(),
                FileOperationType::Write
            ),
            Some(format!(
                "This will modify {} (outside working directory) via a symlink",
                sibling.display()
            ))
        );
        assert_eq!(
            warning_for("~/link-home", FileOperationType::Create),
            Some(format!("Symlink target: {}", inside.display()))
        );
        assert_eq!(warning_for("~/link-home", FileOperationType::Read), None);

        // `safeResolvePath` (`fsOperations.ts:163-166`) compares the whole
        // realpath with the given spelling, so a linked parent directory
        // counts even though the file itself is not a link.
        std::fs::create_dir_all(root.join("elsewhere")).unwrap();
        let elsewhere = root.join("elsewhere/notes.txt");
        std::fs::write(&elsewhere, "").unwrap();
        symlink(root.join("elsewhere"), sub.join("link-dir")).unwrap();
        assert_eq!(
            warning_for(
                &sub.join("link-dir/notes.txt").display().to_string(),
                FileOperationType::Write
            ),
            Some(format!(
                "This will modify {} (outside working directory) via a symlink",
                elsewhere.display()
            ))
        );

        // `:94` `!path`: an empty path has no symlink line, even when
        // `getCwd()`, which `expandPath('')` would give, is itself a link.
        symlink(&sub, root.join("sub-link")).unwrap();
        crate::bootstrap::state::set_cwd_state(root.join("sub-link"));
        assert_eq!(warning_for("", FileOperationType::Write), None);
        let _ = std::fs::remove_dir_all(root);
    }

    /// CC `safeResolvePath` returns a UNC path untouched before any
    /// filesystem access (`fsOperations.ts:142-146`), so the dialog has no
    /// symlink line for it.
    #[cfg(windows)]
    #[test]
    fn symlink_warning_matches_official_unc_paths_unresolved() {
        assert_eq!(
            warning_for(r"\\server\share\notes.txt", FileOperationType::Write),
            None
        );
    }

    /// CC titles the file permission requests with `relative(getCwd(),
    /// file_path)` (`FileEditPermissionRequest.tsx:58`,
    /// `FileWritePermissionRequest.tsx:81`); after a main-thread `cd sub`
    /// (`Shell.ts:447-464` `setCwd`) that is relative to the cwd state, not
    /// the original cwd.
    #[cfg(unix)]
    #[test]
    fn file_permission_subtitle_matches_official_relative_to_get_cwd() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let _project = PinnedProjectDir::at("/projects/original");
        crate::bootstrap::state::set_cwd_state("/projects/original/sub");

        assert_eq!(
            (
                file_permission_relative_to_cwd("/projects/original/sub/a.txt"),
                file_permission_relative_to_cwd("/projects/original/b.txt"),
            ),
            ("a.txt".to_string(), "../b.txt".to_string())
        );
    }

    #[test]
    fn file_permission_dialog_renders_official_shell_and_footer() {
        // Fixtures are paths inside the pinned project.
        let project = TempProjectDir::with_files(&[("src/main.rs", "")]);
        let path = project.path().join("src/main.rs");
        let text = render_dialog(path.display().to_string(), FileOperationType::Write);
        assert!(text.contains("Edit file"), "canvas=\n{text}");
        assert!(
            text.contains("Do you want to edit main.rs?"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("2. Yes, allow all edits during this session (shift+tab)"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Esc to cancel · Tab to amend"),
            "canvas=\n{text}"
        );
    }

    #[derive(Default, Props)]
    struct FileDialogHarnessProps {
        path: String,
        sink: Option<Arc<Mutex<Vec<PermissionPromptResponse>>>>,
    }

    /// Draws the store's overlays and every answer the dialog handed up
    /// (`Choice` or `Choice:feedback`), so a test can wait for the frame that
    /// carries them; `sink` keeps the answers whole.
    #[component]
    fn FileDialogHarness(
        props: &FileDialogHarnessProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let store = hooks.use_const(|| {
            crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            )
        });
        let runtime = hooks.use_const(
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings,
        );
        let calls = hooks.use_state(Vec::<String>::new);
        let overlays = {
            let mut overlays = store
                .get()
                .active_overlays
                .iter()
                .cloned()
                .collect::<Vec<_>>();
            overlays.sort();
            overlays.join(",")
        };
        let shown = format!("overlays=[{overlays}] calls=[{}]", calls.read().join(","));
        let sink = props.sink.clone();
        element! {
            ContextProvider(value: Context::owned(store.clone())) {
                ContextProvider(value: Context::owned(runtime.clone())) {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        View(flex_direction: FlexDirection::Column) {
                            FilePermissionDialog(
                                title: "Edit file".to_string(),
                                path: props.path.clone(),
                                operation_type: FileOperationType::Write,
                                on_select: move |response: PermissionPromptResponse| {
                                    let mut calls = calls;
                                    calls.write().push(match &response.feedback {
                                        Some(feedback) => format!("{:?}:{feedback}", response.choice),
                                        None => format!("{:?}", response.choice),
                                    });
                                    if let Some(sink) = &sink {
                                        sink.lock().unwrap().push(response);
                                    }
                                },
                            )
                            Text(content: shown)
                        }
                    }
                }
            }
        }
    }

    /// What the harness drew once `batches` have been played: `settled`, the
    /// frame after the last batch was handled (the end state), and `last`,
    /// the final frame, whose answer list also shows an answer repeated on
    /// the exit render.
    struct Answered {
        settled: String,
        last: String,
    }

    fn answer_file_dialog(
        path: &str,
        sink: Option<Arc<Mutex<Vec<PermissionPromptResponse>>>>,
        batches: Vec<KeyBatch>,
    ) -> Answered {
        let played = play_keys(
            element!(FileDialogHarness(path: path.to_string(), sink)).into_any(),
            (120, 30),
            batches,
        );
        Answered {
            settled: played.settled.last().expect("a frame").to_string(),
            last: played.frames.last().expect("a frame").to_string(),
        }
    }

    /// The overlay is up: the dialog is ready for keys.
    fn ready(keys: Vec<TerminalEvent>) -> KeyBatch {
        KeyBatch::after("overlays=[select]", keys)
    }

    /// CC `FilePermissionDialog.tsx:235-259`: the shared Select — numbered,
    /// under its `select` overlay — with Enter on Yes answering once, on the
    /// session option for the session, a digit choosing by number, and Esc
    /// rejecting through `onCancel={() => onChange({ type: 'reject' })}`.
    /// `:262-269`: " · Tab to amend" only while Yes or No is focused and
    /// closed.
    #[test]
    fn file_permission_dialog_answers_through_the_shared_select() {
        let project = TempProjectDir::with_files(&[("src/main.rs", "")]);
        let path = project.path().join("src/main.rs").display().to_string();

        let first = answer_file_dialog(&path, None, vec![ready(Vec::new())]);
        for line in [
            "❯ 1. Yes",
            "2. Yes, allow all edits during this session (shift+tab)",
            "3. No",
            "Esc to cancel · Tab to amend",
        ] {
            assert!(
                first.settled.contains(line),
                "{line}\nframe=\n{}",
                first.settled
            );
        }
        assert!(
            first.last.contains("overlays=[select] calls=[]"),
            "frame=\n{}",
            first.last
        );

        let enter = answer_file_dialog(&path, None, vec![ready(vec![key(KeyCode::Enter)])]);
        assert!(
            enter.last.contains("calls=[AllowOnce]"),
            "frame=\n{}",
            enter.last
        );

        let session_focused =
            answer_file_dialog(&path, None, vec![ready(vec![key(KeyCode::Down)])]).settled;
        assert!(
            session_focused.contains("❯ 2."),
            "frame=\n{session_focused}"
        );
        assert!(
            session_focused.contains("Esc to cancel") && !session_focused.contains("Tab to amend"),
            "frame=\n{session_focused}"
        );

        // `:266`: on No, closed, the footer offers Tab again.
        let no_focused = answer_file_dialog(
            &path,
            None,
            vec![
                ready(vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Down)]),
            ],
        )
        .settled;
        assert!(no_focused.contains("❯ 3. No"), "frame=\n{no_focused}");
        assert!(
            no_focused.contains("Esc to cancel · Tab to amend"),
            "frame=\n{no_focused}"
        );

        let session = answer_file_dialog(
            &path,
            None,
            vec![
                ready(vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Enter)]),
            ],
        );
        assert!(
            session.last.contains("calls=[AlwaysAllow]"),
            "frame=\n{}",
            session.last
        );

        let digit = answer_file_dialog(&path, None, vec![ready(vec![key(KeyCode::Char('3'))])]);
        assert!(
            digit.last.contains("calls=[Deny]"),
            "frame=\n{}",
            digit.last
        );

        let esc = answer_file_dialog(&path, None, vec![ready(vec![key(KeyCode::Esc)])]);
        assert!(esc.last.contains("calls=[Deny]"), "frame=\n{}", esc.last);
    }

    /// CC `useFilePermissionDialog.ts:169-198`, `permissionOptions.tsx:95-111`,
    /// `:181-198`, `FilePermissionDialog.tsx:240-255`: Tab turns the focused
    /// Yes or No into an input (and drops " · Tab to amend"); Enter answers
    /// with what was typed — accept once with the Yes text, reject with the No
    /// text; Esc from the input rejects without it.
    #[test]
    fn file_permission_dialog_amends_yes_and_no_with_feedback() {
        let project = TempProjectDir::with_files(&[("src/main.rs", "")]);
        let path = project.path().join("src/main.rs").display().to_string();

        let opened = answer_file_dialog(&path, None, vec![ready(vec![key(KeyCode::Tab)])]).settled;
        assert!(
            opened.contains("and tell Claude what to do next"),
            "frame=\n{opened}"
        );
        assert!(
            opened.contains("Esc to cancel") && !opened.contains("Tab to amend"),
            "frame=\n{opened}"
        );

        // `useFilePermissionDialog.ts:178-181`: a second Tab closes it again.
        let closed = answer_file_dialog(
            &path,
            None,
            vec![
                ready(vec![key(KeyCode::Tab)]),
                KeyBatch::after("and tell Claude what to do next", vec![key(KeyCode::Tab)]),
            ],
        )
        .settled;
        assert!(
            !closed.contains("and tell Claude what to do next"),
            "frame=\n{closed}"
        );
        assert!(
            closed.contains("Esc to cancel · Tab to amend"),
            "frame=\n{closed}"
        );

        let yes = answer_file_dialog(
            &path,
            None,
            vec![
                ready(vec![key(KeyCode::Tab)]),
                KeyBatch::after("and tell Claude what to do next", chars("keep going")),
                KeyBatch::after("keep going", vec![key(KeyCode::Enter)]),
            ],
        );
        assert!(
            yes.last.contains("calls=[AllowOnce:keep going]"),
            "frame=\n{}",
            yes.last
        );

        // `use-select-input.ts:265-277`: a digit on an input row that allows
        // an empty submit answers at once, here with what was typed in it.
        let digit = answer_file_dialog(
            &path,
            None,
            vec![
                ready(vec![key(KeyCode::Tab)]),
                KeyBatch::after("and tell Claude what to do next", chars("keep")),
                KeyBatch::after("keep", vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Char('1'))]),
            ],
        );
        assert!(
            digit.last.contains("calls=[AllowOnce:keep]"),
            "frame=\n{}",
            digit.last
        );

        let no = answer_file_dialog(
            &path,
            None,
            vec![
                ready(vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 3.", vec![key(KeyCode::Tab)]),
                KeyBatch::after("and tell Claude what to do differently", chars("use make")),
                KeyBatch::after("use make", vec![key(KeyCode::Enter)]),
            ],
        );
        assert!(
            no.last.contains("calls=[Deny:use make]"),
            "frame=\n{}",
            no.last
        );

        let esc = answer_file_dialog(
            &path,
            None,
            vec![
                ready(vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 3.", vec![key(KeyCode::Tab)]),
                KeyBatch::after("and tell Claude what to do differently", chars("use make")),
                KeyBatch::after("use make", vec![key(KeyCode::Esc)]),
            ],
        );
        assert!(esc.last.contains("calls=[Deny]"), "frame=\n{}", esc.last);
    }

    /// CC `useFilePermissionDialog.ts:154-167`: leaving Yes closes its input
    /// when nothing was typed in it — back on Yes it is the plain option with
    /// " · Tab to amend" — and keeps it open when something was.
    #[test]
    fn file_permission_dialog_closes_an_empty_input_on_leaving_it() {
        let project = TempProjectDir::with_files(&[("src/main.rs", "")]);
        let path = project.path().join("src/main.rs").display().to_string();

        let empty = answer_file_dialog(
            &path,
            None,
            vec![
                ready(vec![key(KeyCode::Tab)]),
                KeyBatch::after("and tell Claude what to do next", vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Up)]),
            ],
        )
        .settled;
        assert!(empty.contains("❯ 1. Yes"), "frame=\n{empty}");
        assert!(
            !empty.contains("and tell Claude what to do next"),
            "frame=\n{empty}"
        );
        assert!(
            empty.contains("Esc to cancel · Tab to amend"),
            "frame=\n{empty}"
        );

        // `:160-162`: the same for No.
        let empty_no = answer_file_dialog(
            &path,
            None,
            vec![
                ready(vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 3.", vec![key(KeyCode::Tab)]),
                KeyBatch::after(
                    "and tell Claude what to do differently",
                    vec![key(KeyCode::Up)],
                ),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Down)]),
            ],
        )
        .settled;
        assert!(empty_no.contains("❯ 3. No"), "frame=\n{empty_no}");
        assert!(
            !empty_no.contains("and tell Claude what to do differently"),
            "frame=\n{empty_no}"
        );
        assert!(
            empty_no.contains("Esc to cancel · Tab to amend"),
            "frame=\n{empty_no}"
        );

        let typed = answer_file_dialog(
            &path,
            None,
            vec![
                ready(vec![key(KeyCode::Tab)]),
                KeyBatch::after("and tell Claude what to do next", chars("keep")),
                KeyBatch::after("keep", vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Up)]),
            ],
        )
        .settled;
        assert!(typed.contains("keep"), "frame=\n{typed}");
        assert!(
            typed.contains("Esc to cancel") && !typed.contains("Tab to amend"),
            "frame=\n{typed}"
        );
    }

    /// CC `useFilePermissionDialog.ts:139-151`: shift+tab (`confirm:cycleMode`)
    /// answers with the first accept-session option whatever its scope — in
    /// the project's `.claude` folder the settings option, whose session rule
    /// is `Edit(/.claude/**)` (`usePermissionHandler.ts:105-129`).
    #[test]
    fn file_permission_dialog_cycle_mode_takes_the_claude_folder_option() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let project = TempProjectDir::with_files(&[(".claude/settings.json", "{}")]);
        let path = project
            .path()
            .join(".claude/settings.json")
            .display()
            .to_string();
        let sink = Arc::new(Mutex::new(Vec::new()));
        let last = answer_file_dialog(
            &path,
            Some(Arc::clone(&sink)),
            vec![KeyBatch::until(
                "the settings option under the overlay",
                |text| {
                    text.contains("overlays=[select]")
                        && text.contains(
                            "2. Yes, and allow Claude to edit its own settings for this session",
                        )
                },
                vec![key(KeyCode::BackTab)],
            )],
        )
        .last;
        assert!(last.contains("calls=[AlwaysAllow]"), "frame=\n{last}");
        let answers = sink.lock().unwrap();
        assert_eq!(
            answers[0].permission_updates,
            vec![use_permission_handler::claude_folder_permission_update(
                permission_options::PermissionSessionScope::ClaudeFolder
            )]
        );
    }

    /// One answer per render: shift+tab arriving in the same terminal read as
    /// Esc yields to the Select's reject instead of answering a session grant
    /// first (CC answers in arrival order — PORTING's same-frame keys row).
    #[test]
    fn file_permission_dialog_cycle_mode_yields_to_a_select_answer_in_the_same_frame() {
        let project = TempProjectDir::with_files(&[("src/main.rs", "")]);
        let path = project.path().join("src/main.rs").display().to_string();
        let both = answer_file_dialog(
            &path,
            None,
            vec![ready(vec![key(KeyCode::Esc), key(KeyCode::BackTab)])],
        );
        assert!(both.last.contains("calls=[Deny]"), "frame=\n{}", both.last);
    }

    /// Esc then Enter in one terminal read answer the Esc first, a reject:
    /// CC calls `onCancel`, then `onChange`, whose allow the prompt, already
    /// settled, ignores. Enter then Esc answer the allow first.
    #[test]
    fn file_permission_dialog_answers_esc_and_enter_in_one_read_in_arrival_order() {
        let project = TempProjectDir::with_files(&[("src/main.rs", "")]);
        let path = project.path().join("src/main.rs").display().to_string();
        let rejected = answer_file_dialog(
            &path,
            None,
            vec![ready(vec![key(KeyCode::Esc), key(KeyCode::Enter)])],
        );
        assert!(
            rejected.last.contains("calls=[Deny,AllowOnce]"),
            "frame=\n{}",
            rejected.last
        );
        let allowed = answer_file_dialog(
            &path,
            None,
            vec![ready(vec![key(KeyCode::Enter), key(KeyCode::Esc)])],
        );
        assert!(
            allowed.last.contains("calls=[AllowOnce"),
            "frame=\n{}",
            allowed.last
        );
    }

    /// CC `useFilePermissionDialog.ts:63`, `:85`: the options follow the
    /// context as it changes — an additional working directory added while
    /// the dialog is up turns the outside-directory session label into the
    /// in-directory one.
    #[tokio::test]
    async fn file_permission_dialog_follows_permission_context_changes() {
        use futures::StreamExt;
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let _project = TempProjectDir::with_files(&[]);
        let dir_name = format!("cometix-dialog-follow-{}", uuid::Uuid::new_v4().simple());
        let outside_dir = std::env::temp_dir().join(&dir_name);
        let path = outside_dir.join("notes.txt").display().to_string();
        let store = crate::state::store::AppStore::new(Default::default(), None);
        let mut app = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        FilePermissionDialog(
                            title: "Create file".to_string(),
                            path: path.clone(),
                            operation_type: FileOperationType::Write,
                        )
                    }.into_any()),
                )
            }
        };
        let mut frames = Box::pin(app.mock_terminal_render_loop(
            MockTerminalConfig::with_events(futures::stream::pending()).with_size(140, 30),
        ));
        let outside_label = format!("Yes, allow all edits in {dir_name}/ during this session");
        eprintln!("waiting for: the outside-directory label");
        loop {
            let text = frames.next().await.expect("frame").to_string();
            if text.contains(&outside_label) {
                break;
            }
        }

        store.replace_with(|state| {
            Arc::make_mut(&mut state.tool_permission_context)
                .additional_working_directories
                .insert(
                    outside_dir.display().to_string(),
                    crate::types::permissions::AdditionalWorkingDirectory {
                        path: outside_dir.display().to_string(),
                        source: crate::types::permissions::PermissionRuleSource::Session,
                    },
                );
        });
        eprintln!("waiting for: the in-directory label");
        loop {
            let text = frames.next().await.expect("frame").to_string();
            if text.contains("Yes, allow all edits during this session") {
                assert!(!text.contains(&outside_label), "canvas=\n{text}");
                break;
            }
        }
    }

    /// CC `useFilePermissionDialog.ts:63`, `:74-86`, `:89-136`: the dialog's
    /// options and its answer come from AppState's permission context. An
    /// additional working directory takes a file outside the cwd in (the
    /// session label names no directory), and in accept-edits mode the
    /// session answer — shift+tab, `confirm:cycleMode` — carries no updates.
    #[tokio::test]
    async fn file_permission_dialog_reads_the_permission_context_from_app_state() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let _project = TempProjectDir::with_files(&[]);
        let outside_dir = std::env::temp_dir().join(format!(
            "cometix-dialog-context-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let path = outside_dir.join("notes.txt").display().to_string();
        let mut initial = crate::state::app_state_store::AppState::default();
        {
            let context = Arc::make_mut(&mut initial.tool_permission_context);
            context.mode = PermissionMode::AcceptEdits;
            context.additional_working_directories.insert(
                outside_dir.display().to_string(),
                crate::types::permissions::AdditionalWorkingDirectory {
                    path: outside_dir.display().to_string(),
                    source: crate::types::permissions::PermissionRuleSource::Session,
                },
            );
        }
        let store = crate::state::store::AppStore::new(initial, None);
        let selected = Arc::new(Mutex::new(Vec::new()));
        let selected_clone = selected.clone();
        let app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store),
                        children: crate::state::app_state::ProviderChildren::new(move || {
                            let selected = Arc::clone(&selected_clone);
                            element! {
                                FilePermissionDialog(
                                    title: "Create file".to_string(),
                                    path: path.clone(),
                                    operation_type: FileOperationType::Write,
                                    on_select: move |response: PermissionPromptResponse| {
                                        selected.lock().unwrap().push(response)
                                    },
                                )
                            }
                            .into_any()
                        }),
                    )
                }
            }
        };
        let played = play_keys_async(
            app.into_any(),
            (120, 30),
            KeyBatch::each(vec![key(KeyCode::BackTab)]),
        )
        .await;
        let text = played.frames.last().expect("a frame").to_string();
        assert!(
            text.contains("Yes, allow all edits during this session (shift+tab)"),
            "canvas=\n{text}"
        );
        let selected = selected.lock().unwrap();
        assert_eq!(selected.as_slice(), &[session_answer_with_no_updates()]);
    }
}
