//! Maps to: CC `components/permissions/FilePermissionDialog/permissionOptions.tsx`.

use std::path::{MAIN_SEPARATOR, Path, PathBuf};

use super::FileOperationType;
use crate::components::custom_select::select::SelectOptionLabel;
use crate::tool::ToolPermissionContext;
use crate::utils::permissions::filesystem::normalize_case_for_comparison;
use iocraft::prelude::StyledSegment;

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

/// Maps to: CC `PermissionOptionWithLabel` (`permissionOptions.tsx:64-66`), an
/// `OptionWithDescription` with its `option`. An input row (`type: 'input'`)
/// carries its placeholder; its `onChange` is the dialog's feedback setter,
/// which the dialog wires by value.
#[derive(Clone, Debug, PartialEq)]
pub struct PermissionOptionWithLabel {
    pub value: String,
    pub label: String,
    /// The label's styled spans where CC's is a `<Text>` with a bold part.
    pub label_segments: Option<SelectOptionLabel>,
    pub option: PermissionOption,
    pub input_placeholder: Option<String>,
    pub allow_empty_submit_to_cancel: bool,
}

impl PermissionOptionWithLabel {
    fn select(value: &str, label: impl Into<String>, option: PermissionOption) -> Self {
        Self {
            value: value.to_string(),
            label: label.into(),
            label_segments: None,
            option,
            input_placeholder: None,
            allow_empty_submit_to_cancel: false,
        }
    }

    /// An option whose label is a `<Text>` with bold parts: `parts` are the
    /// spans in order, each with whether it is bold.
    fn select_styled(value: &str, parts: &[(&str, bool)], option: PermissionOption) -> Self {
        let segments = parts
            .iter()
            .map(|(text, bold)| {
                let mut segment = StyledSegment::new(*text);
                if *bold {
                    segment.styles.bold = Some(true);
                }
                segment
            })
            .collect::<Vec<_>>();
        let label = parts.iter().map(|(text, _)| *text).collect::<String>();
        Self {
            label_segments: Some(segments),
            ..Self::select(value, label, option)
        }
    }

    fn input(value: &str, label: &str, placeholder: &str, option: PermissionOption) -> Self {
        Self {
            value: value.to_string(),
            label: label.to_string(),
            label_segments: None,
            option,
            input_placeholder: Some(placeholder.to_string()),
            allow_empty_submit_to_cancel: true,
        }
    }
}

/// Maps to: CC `permissionOptions.tsx:18-35` `isInClaudeFolder`: both paths
/// lowercased (`normalizeCaseForComparison`), the file path inside the
/// folder when it starts with the folder and a separator.
///
/// `:19-20` `expandPath(filePath)` and `` expandPath(`${getOriginalCwd()}/.claude`) ``
/// (`utils/path.ts`, no `baseDir`). CC throws on a null byte; the path is
/// compared as given here.
pub fn is_in_claude_folder(file_path: &str) -> bool {
    let absolute_path = crate::utils::path::expand_path(file_path, None)
        .unwrap_or_else(|_| PathBuf::from(file_path));
    let claude_folder = format!(
        "{}/.claude",
        crate::bootstrap::state::get_original_cwd().display()
    );
    let claude_folder_path = crate::utils::path::expand_path(&claude_folder, None)
        .unwrap_or_else(|_| PathBuf::from(&claude_folder));

    let normalized_absolute_path =
        normalize_case_for_comparison(&absolute_path.display().to_string());
    let normalized_claude_folder_path =
        normalize_case_for_comparison(&claude_folder_path.display().to_string());

    normalized_absolute_path.starts_with(&format!(
        "{normalized_claude_folder_path}{}",
        MAIN_SEPARATOR.to_lowercase()
    )) || normalized_absolute_path.starts_with(&format!("{normalized_claude_folder_path}/"))
}

/// Maps to: CC `permissionOptions.tsx:42-57` `isInGlobalClaudeFolder`:
/// `expandPath(filePath)` against `join(homedir(), '.claude')`, compared as in
/// [`is_in_claude_folder`].
pub fn is_in_global_claude_folder(file_path: &str) -> bool {
    let absolute_path = crate::utils::path::expand_path(file_path, None)
        .unwrap_or_else(|_| PathBuf::from(file_path));
    let global_claude_folder_path = crate::utils::fs_operations::native::join_path(
        &crate::utils::node_os::homedir(),
        Path::new(".claude"),
    );

    let normalized_absolute_path =
        normalize_case_for_comparison(&absolute_path.display().to_string());
    let normalized_global_claude_folder_path =
        normalize_case_for_comparison(&global_claude_folder_path.display().to_string());

    normalized_absolute_path.starts_with(&format!(
        "{normalized_global_claude_folder_path}{}",
        MAIN_SEPARATOR.to_lowercase()
    )) || normalized_absolute_path.starts_with(&format!("{normalized_global_claude_folder_path}/"))
}

/// Maps to: CC `permissionOptions.tsx:70-201` `getFilePermissionOptions`.
/// CC shows an input row only when both its input mode and its feedback
/// callback are given; its one caller (`useFilePermissionDialog.ts:74-86`)
/// always gives the callbacks, which the dialog wires by value here, so the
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
            "yes-claude-folder",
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
        let session = PermissionOption::AcceptSession { scope: None };
        let shortcut = format!("({mode_cycle_shortcut})");
        let option = if in_allowed_path {
            // Inside working directory
            match operation_type {
                FileOperationType::Read => PermissionOptionWithLabel::select(
                    "yes-session",
                    "Yes, during this session",
                    session,
                ),
                FileOperationType::Write | FileOperationType::Create => {
                    PermissionOptionWithLabel::select_styled(
                        "yes-session",
                        &[
                            ("Yes, allow all edits during this session ", false),
                            (&shortcut, true),
                        ],
                        session,
                    )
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
            let dir = format!("{dir_name}/");
            match operation_type {
                FileOperationType::Read => PermissionOptionWithLabel::select_styled(
                    "yes-session",
                    &[
                        ("Yes, allow reading from ", false),
                        (&dir, true),
                        (" during this session", false),
                    ],
                    session,
                ),
                FileOperationType::Write | FileOperationType::Create => {
                    PermissionOptionWithLabel::select_styled(
                        "yes-session",
                        &[
                            ("Yes, allow all edits in ", false),
                            (&dir, true),
                            (" during this session ", false),
                            (&shortcut, true),
                        ],
                        session,
                    )
                }
            }
        };
        options.push(option);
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

    fn spans(option: &PermissionOptionWithLabel) -> Option<Vec<(String, bool)>> {
        option.label_segments.as_ref().map(|segments| {
            segments
                .iter()
                .map(|segment| (segment.text.clone(), segment.styles.bold == Some(true)))
                .collect()
        })
    }

    /// CC `:137-172`: the session labels' bold parts — the shortcut, and
    /// outside the working directory the directory — spelling out the plain
    /// label; the in-directory read label is a plain string.
    #[test]
    fn session_labels_bold_the_directory_and_the_shortcut_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let project = TempProjectDir::with_files(&[("src/main.rs", "")]);
        let context = ToolPermissionContext::default();
        let inside = project.path().join("src/main.rs").display().to_string();
        let outside = std::env::temp_dir()
            .join("cometix-file-perm-bold")
            .join("example.txt")
            .display()
            .to_string();
        let session = |path: &str, operation_type| {
            get_file_permission_options(path, &context, operation_type, false, false).remove(1)
        };
        let owned = |parts: &[(&str, bool)]| {
            Some(
                parts
                    .iter()
                    .map(|(text, bold)| (text.to_string(), *bold))
                    .collect::<Vec<_>>(),
            )
        };

        assert_eq!(
            spans(&session(&inside, FileOperationType::Write)),
            owned(&[
                ("Yes, allow all edits during this session ", false),
                ("(shift+tab)", true),
            ])
        );
        assert_eq!(spans(&session(&inside, FileOperationType::Read)), None);
        assert_eq!(
            spans(&session(&outside, FileOperationType::Read)),
            owned(&[
                ("Yes, allow reading from ", false),
                ("cometix-file-perm-bold/", true),
                (" during this session", false),
            ])
        );
        let outside_write = session(&outside, FileOperationType::Write);
        assert_eq!(
            spans(&outside_write),
            owned(&[
                ("Yes, allow all edits in ", false),
                ("cometix-file-perm-bold/", true),
                (" during this session ", false),
                ("(shift+tab)", true),
            ])
        );
        let joined = spans(&outside_write)
            .unwrap()
            .into_iter()
            .map(|(text, _)| text)
            .collect::<String>();
        assert_eq!(joined, outside_write.label);
    }

    /// CC `:126-135`: a file in `~/.claude` gets the settings option with
    /// the global scope — and the same value, `'yes-claude-folder'`, as the
    /// project folder's.
    #[cfg(unix)]
    #[test]
    fn global_claude_folder_option_matches_official_value_and_scope() {
        use crate::utils::test_env::{EnvVarGuard, HOME_VAR};
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _project = TempProjectDir::with_files(&[]);
        let home = std::env::temp_dir().join(format!(
            "cometix-file-perm-home-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _home = EnvVarGuard::set(HOME_VAR, &home);
        let settings = home.join(".claude/settings.json").display().to_string();

        let options = get_file_permission_options(
            &settings,
            &ToolPermissionContext::default(),
            FileOperationType::Write,
            false,
            false,
        );
        assert_eq!(options[1].value, "yes-claude-folder");
        assert_eq!(
            options[1].option,
            PermissionOption::AcceptSession {
                scope: Some(PermissionSessionScope::GlobalClaudeFolder)
            }
        );
    }

    /// CC `:18-57`: both checks lowercase the two paths
    /// (`normalizeCaseForComparison`) and look for the folder followed by a
    /// separator — so a differently cased `.claude` counts, and neither the
    /// folder itself nor a sibling whose name only starts with `.claude`
    /// does.
    #[cfg(unix)]
    #[test]
    fn claude_folder_checks_compare_lowercased_paths_like_official() {
        use crate::utils::test_env::{EnvVarGuard, HOME_VAR};
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _project = PinnedProjectDir::at("/projects/original");
        let _home = EnvVarGuard::set(HOME_VAR, "/home/someone");

        assert!(is_in_claude_folder(
            "/projects/original/.CLAUDE/settings.json"
        ));
        assert!(is_in_claude_folder(
            "/Projects/Original/.claude/commands/x.md"
        ));
        assert!(!is_in_claude_folder("/projects/original/.claude"));
        assert!(!is_in_claude_folder("/projects/original/.claudex/x.md"));

        assert!(is_in_global_claude_folder(
            "/home/someone/.Claude/settings.json"
        ));
        assert!(is_in_global_claude_folder("~/.claude/agents/a.md"));
        assert!(!is_in_global_claude_folder("/home/someone/.claude"));
        assert!(!is_in_global_claude_folder("/home/someone/.claude-old/x"));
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
