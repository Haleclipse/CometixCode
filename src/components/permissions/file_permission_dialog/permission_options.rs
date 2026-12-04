//! Maps to: CC `components/permissions/FilePermissionDialog/permissionOptions.tsx`.

use std::path::{Component, Path, PathBuf};

use super::FileOperationType;
use crate::tool::ToolPermissionContext;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PermissionSessionScope {
    ClaudeFolder,
    GlobalClaudeFolder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PermissionOption {
    AcceptOnce,
    AcceptSession {
        scope: Option<PermissionSessionScope>,
    },
    Reject,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionOptionWithLabel {
    pub value: String,
    pub label: String,
    pub option: PermissionOption,
    pub input_placeholder: Option<String>,
    pub allow_empty_submit_to_cancel: bool,
}

impl PermissionOptionWithLabel {
    fn select(value: &str, label: impl Into<String>, option: PermissionOption) -> Self {
        Self {
            value: value.to_string(),
            label: label.into(),
            option,
            input_placeholder: None,
            allow_empty_submit_to_cancel: false,
        }
    }

    fn input(value: &str, label: &str, placeholder: &str, option: PermissionOption) -> Self {
        Self {
            value: value.to_string(),
            label: label.to_string(),
            option,
            input_placeholder: Some(placeholder.to_string()),
            allow_empty_submit_to_cancel: true,
        }
    }
}

/// Maps to: CC `permissionOptions.tsx:18-35` `isInClaudeFolder`.
///
/// `:19` `expandPath(filePath)` (`utils/path.ts`, no `baseDir`). CC throws on
/// a null byte; the path is compared as given here.
pub fn is_in_claude_folder(file_path: &str) -> bool {
    let path = crate::utils::path::expand_path(file_path, None)
        .unwrap_or_else(|_| PathBuf::from(file_path));
    let claude_dir = normalize_path(&crate::bootstrap::state::get_original_cwd().join(".claude"));
    is_descendant_of(&path, &claude_dir)
}

/// Maps to: CC `permissionOptions.tsx:42-57` `isInGlobalClaudeFolder`.
///
/// `:43` `expandPath(filePath)`, as in [`is_in_claude_folder`].
pub fn is_in_global_claude_folder(file_path: &str) -> bool {
    let path = crate::utils::path::expand_path(file_path, None)
        .unwrap_or_else(|_| PathBuf::from(file_path));
    let claude_dir = normalize_path(&crate::utils::node_os::homedir().join(".claude"));
    is_descendant_of(&path, &claude_dir)
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn is_descendant_of(path: &Path, parent: &Path) -> bool {
    path.starts_with(parent) && path != parent
}

/// Maps to: CC `permissionOptions.tsx:70-201` `getFilePermissionOptions`.
/// CC shows an input row only when both its input mode and its feedback
/// callback are given; the Rust dialog has no feedback input yet, so the
/// input modes stand alone.
pub fn get_file_permission_options(
    file_path: &str,
    tool_permission_context: &ToolPermissionContext,
    operation_type: FileOperationType,
    yes_input_mode: bool,
    no_input_mode: bool,
) -> Vec<PermissionOptionWithLabel> {
    let mut options = Vec::new();
    // CC `:88-92`.
    let mode_cycle_shortcut = crate::keybindings::shortcut_format::get_shortcut_display(
        "chat:cycleMode",
        &crate::keybindings::types::ContextName::Chat,
        "shift+tab",
    );

    // When in input mode, show input field
    if yes_input_mode {
        options.push(PermissionOptionWithLabel::input(
            "yes",
            "Yes",
            "and tell Claude what to do next",
            PermissionOption::AcceptOnce,
        ));
    } else {
        options.push(PermissionOptionWithLabel::select(
            "yes",
            "Yes",
            PermissionOption::AcceptOnce,
        ));
    }

    let in_allowed_path = crate::utils::permissions::filesystem::path_in_allowed_working_path(
        file_path,
        tool_permission_context,
        None,
    );

    // Check if this is a .claude/ folder path (project or global)
    let in_claude_folder = is_in_claude_folder(file_path);
    let in_global_claude_folder = is_in_global_claude_folder(file_path);

    // Option 2: For .claude/ folder, show special option instead of generic session option
    if (in_claude_folder || in_global_claude_folder) && operation_type != FileOperationType::Read {
        options.push(PermissionOptionWithLabel::select(
            if in_global_claude_folder {
                "yes-global-claude-folder"
            } else {
                "yes-claude-folder"
            },
            "Yes, and allow Claude to edit its own settings for this session",
            PermissionOption::AcceptSession {
                scope: Some(if in_global_claude_folder {
                    PermissionSessionScope::GlobalClaudeFolder
                } else {
                    PermissionSessionScope::ClaudeFolder
                }),
            },
        ));
    } else {
        // Option 2: Allow all changes/reads during session
        let label = if in_allowed_path {
            // Inside working directory
            match operation_type {
                FileOperationType::Read => "Yes, during this session".to_string(),
                FileOperationType::Write | FileOperationType::Create => {
                    format!("Yes, allow all edits during this session ({mode_cycle_shortcut})")
                }
            }
        } else {
            // Outside working directory - include directory name
            let dir_path = crate::utils::path::get_directory_for_path(file_path);
            let dir_name = Path::new(&dir_path)
                .file_name()
                .and_then(|value| value.to_str())
                .filter(|value| !value.is_empty())
                .unwrap_or("this directory");
            match operation_type {
                FileOperationType::Read => {
                    format!("Yes, allow reading from {dir_name}/ during this session")
                }
                FileOperationType::Write | FileOperationType::Create => format!(
                    "Yes, allow all edits in {dir_name}/ during this session ({mode_cycle_shortcut})"
                ),
            }
        };
        options.push(PermissionOptionWithLabel::select(
            "yes-session",
            label,
            PermissionOption::AcceptSession { scope: None },
        ));
    }

    // When in input mode, show input field for reject
    if no_input_mode {
        options.push(PermissionOptionWithLabel::input(
            "no",
            "No",
            "and tell Claude what to do differently",
            PermissionOption::Reject,
        ));
    } else {
        options.push(PermissionOptionWithLabel::select(
            "no",
            "No",
            PermissionOption::Reject,
        ));
    }

    options
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{PinnedProjectDir, TEST_ENV_LOCK, TempProjectDir};

    fn labels(options: &[PermissionOptionWithLabel]) -> Vec<&str> {
        options.iter().map(|option| option.label.as_str()).collect()
    }

    /// CC `:88-92`: the session label shows the `chat:cycleMode` binding the
    /// loaded keybindings give.
    #[test]
    fn session_label_shows_the_configured_mode_cycle_shortcut_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let project = TempProjectDir::with_files(&[("src/main.rs", "")]);
        crate::keybindings::load_user_bindings::set_cached_keybindings_for_testing(vec![
            crate::keybindings::types::ParsedBinding {
                chord: crate::keybindings::parser::parse_chord("ctrl+y"),
                action: Some("chat:cycleMode".to_string()),
                context: crate::keybindings::types::ContextName::Chat,
            },
        ]);
        let options = get_file_permission_options(
            &project.path().join("src/main.rs").display().to_string(),
            &ToolPermissionContext::default(),
            FileOperationType::Write,
            false,
            false,
        );
        assert_eq!(
            options[1].label,
            "Yes, allow all edits during this session (ctrl+y)"
        );
    }

    /// CC `:95-111`, `:181-198`: the input modes turn Yes and No into input
    /// rows with CC's placeholders.
    #[test]
    fn permission_options_match_official_input_mode_rows() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let project = TempProjectDir::with_files(&[("src/main.rs", "")]);
        let options = get_file_permission_options(
            &project.path().join("src/main.rs").display().to_string(),
            &ToolPermissionContext::default(),
            FileOperationType::Write,
            true,
            true,
        );
        assert_eq!(options[0].value, "yes");
        assert_eq!(
            options[0].input_placeholder.as_deref(),
            Some("and tell Claude what to do next")
        );
        assert_eq!(options[1].value, "yes-session");
        assert_eq!(options[2].value, "no");
        assert_eq!(
            options[2].input_placeholder.as_deref(),
            Some("and tell Claude what to do differently")
        );
    }

    /// CC `:113-178`: inside the working directory, the session label by
    /// operation; a project `.claude/` file, the settings option scoped to
    /// the project folder — but not for a read.
    #[test]
    fn file_permission_options_match_official_read_write_and_claude_folder_labels() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let project =
            TempProjectDir::with_files(&[("src/main.rs", ""), (".claude/settings.json", "{}")]);
        let context = ToolPermissionContext::default();
        let inside = project.path().join("src/main.rs").display().to_string();
        assert_eq!(
            labels(&get_file_permission_options(
                &inside,
                &context,
                FileOperationType::Write,
                false,
                false
            )),
            vec![
                "Yes",
                "Yes, allow all edits during this session (shift+tab)",
                "No"
            ]
        );
        assert_eq!(
            get_file_permission_options(&inside, &context, FileOperationType::Read, false, false)
                [1]
            .label,
            "Yes, during this session"
        );

        let settings = project
            .path()
            .join(".claude/settings.json")
            .display()
            .to_string();
        let claude = get_file_permission_options(
            &settings,
            &context,
            FileOperationType::Write,
            false,
            false,
        );
        assert_eq!(claude[1].value, "yes-claude-folder");
        assert_eq!(
            claude[1].label,
            "Yes, and allow Claude to edit its own settings for this session"
        );
        assert_eq!(
            claude[1].option,
            PermissionOption::AcceptSession {
                scope: Some(PermissionSessionScope::ClaudeFolder)
            }
        );
        assert_eq!(
            get_file_permission_options(&settings, &context, FileOperationType::Read, false, false)
                [1]
            .value,
            "yes-session"
        );
    }

    /// CC `:151-170`: outside the working directory the label names the
    /// directory — unless the context's additional working directories take
    /// it in (`pathInAllowedWorkingPath(filePath, toolPermissionContext)`).
    #[test]
    fn file_permission_options_name_the_outside_directory_unless_the_context_allows_it() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _project = TempProjectDir::with_files(&[]);
        let outside_dir = std::env::temp_dir().join("cometix-file-perm-context");
        let outside = outside_dir.join("example.txt").display().to_string();
        assert_eq!(
            get_file_permission_options(
                &outside,
                &ToolPermissionContext::default(),
                FileOperationType::Read,
                false,
                false
            )[1]
            .label,
            "Yes, allow reading from cometix-file-perm-context/ during this session"
        );

        let mut context = ToolPermissionContext::default();
        context.additional_working_directories.insert(
            outside_dir.display().to_string(),
            crate::types::permissions::AdditionalWorkingDirectory {
                path: outside_dir.display().to_string(),
                source: crate::types::permissions::PermissionRuleSource::Session,
            },
        );
        assert_eq!(
            get_file_permission_options(&outside, &context, FileOperationType::Read, false, false)
                [1]
            .label,
            "Yes, during this session"
        );
    }

    /// CC `isInClaudeFolder` (`:18-35`) expands the file path against
    /// `getCwd()` (`:19` `expandPath(filePath)`) and compares it with the
    /// `.claude` folder under the original cwd (`:20`). After a main-thread
    /// `cd .claude` (`Shell.ts:447-464` `setCwd`) a relative `commands/x.md`
    /// is that folder's file; the process cwd is neither directory here.
    #[cfg(unix)]
    #[test]
    fn is_in_claude_folder_matches_official_get_cwd_expansion() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _project = PinnedProjectDir::at("/projects/original");
        crate::bootstrap::state::set_cwd_state("/projects/original/.claude");

        assert_eq!(
            (
                is_in_claude_folder("commands/x.md"),
                is_in_claude_folder("../src/main.rs"),
            ),
            (true, false)
        );
    }
}
