//! Maps to: CC `components/permissions/shellPermissionHelpers.tsx`.
//!
//! Official shell permission dialogs share this label builder for Bash and
//! PowerShell. The Rust port keeps the helper pure: callers provide the
//! already-computed permission suggestions and the current working directory.
//! Directory permission suggestions (`addDirectories`) are parsed and rendered;
//! applying them remains the permission response owner's responsibility.

use crate::components::custom_select::select::SelectOptionLabel;
use crate::types::permissions::PermissionUpdate;
use crate::utils::permissions::shell_rule_matching::permission_rule_extract_prefix;
use iocraft::prelude::StyledSegment;
use std::collections::BTreeSet;

fn plain(text: impl Into<String>) -> StyledSegment {
    StyledSegment::new(text.into())
}

/// CC `<Text bold>{…}</Text>` inside the label's `<Text>` flow.
fn bold(text: impl Into<String>) -> StyledSegment {
    let mut segment = StyledSegment::new(text.into());
    segment.styles.bold = Some(true);
    segment
}

/// The label's plain text: what the option's string `label` holds.
pub fn label_text(label: &SelectOptionLabel) -> String {
    label.iter().map(|segment| segment.text.as_str()).collect()
}

fn basename_or_path(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    std::path::Path::new(trimmed)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .to_string()
}

/// Maps to: CC `commandListDisplay(...)` (`shellPermissionHelpers.tsx:8-27`):
/// the commands bold, the joining words plain.
fn command_list_display(commands: &[String]) -> SelectOptionLabel {
    match commands.len() {
        0 => Vec::new(),
        1 => vec![bold(commands[0].clone())],
        2 => vec![
            bold(commands[0].clone()),
            plain(" and "),
            bold(commands[1].clone()),
        ],
        _ => vec![
            bold(commands[..commands.len() - 1].join(", ")),
            plain(", and "),
            bold(commands[commands.len() - 1].clone()),
        ],
    }
}

/// Maps to: CC `commandListDisplayTruncated(...)` (`:29-36`).
pub fn command_list_display_truncated(commands: &[String]) -> SelectOptionLabel {
    // `plainText.length > 50`: JS length, in UTF-16 units.
    if commands.join(", ").encode_utf16().count() > 50 {
        return vec![plain("similar")];
    }
    command_list_display(commands)
}

/// Maps to: CC `formatPathList(...)` (`:38-71`): the directory names bold,
/// each followed by the platform separator.
pub fn format_path_list(paths: &[String]) -> SelectOptionLabel {
    if paths.is_empty() {
        return Vec::new();
    }

    let sep = std::path::MAIN_SEPARATOR;
    let names = paths
        .iter()
        .map(|path| basename_or_path(path))
        .collect::<Vec<_>>();
    match names.len() {
        1 => vec![bold(names[0].clone()), plain(sep.to_string())],
        2 => vec![
            bold(names[0].clone()),
            plain(format!("{sep} and ")),
            bold(names[1].clone()),
            plain(sep.to_string()),
        ],
        _ => vec![
            bold(names[0].clone()),
            plain(format!("{sep}, ")),
            bold(names[1].clone()),
            plain(format!("{sep} and {} more", names.len().saturating_sub(2))),
        ],
    }
}

fn add_rule_entries<'a>(
    suggestions: &'a [PermissionUpdate],
) -> Vec<&'a crate::types::permissions::PermissionRuleValue> {
    suggestions
        .iter()
        .flat_map(|suggestion| match suggestion {
            PermissionUpdate::AddRules { rules, .. } => rules.iter().collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect()
}

fn add_directory_entries(suggestions: &[PermissionUpdate]) -> Vec<String> {
    suggestions
        .iter()
        .flat_map(|suggestion| match suggestion {
            PermissionUpdate::AddDirectories { directories, .. } => directories.clone(),
            _ => Vec::new(),
        })
        .collect()
}

/// Maps to: CC `generateShellSuggestionsLabel(...)` (`:79-213`). The label is
/// a ReactNode with bold directory names, commands and cwd; it comes back as
/// the segments of one text flow ([`label_text`] gives the plain string).
pub fn generate_shell_suggestions_label(
    suggestions: &[PermissionUpdate],
    shell_tool_name: &str,
    current_cwd: &str,
    command_transform: Option<fn(&str) -> String>,
) -> Option<SelectOptionLabel> {
    let all_rules = add_rule_entries(suggestions);
    let read_rules = all_rules
        .iter()
        .copied()
        .filter(|rule| rule.tool_name == "Read")
        .collect::<Vec<_>>();
    let shell_rules = all_rules
        .iter()
        .copied()
        .filter(|rule| rule.tool_name == shell_tool_name)
        .collect::<Vec<_>>();

    let directories = add_directory_entries(suggestions);

    // CC :100-102 `ruleContent?.replace('/**', '')`: the first occurrence,
    // wherever it sits.
    let read_paths = read_rules
        .into_iter()
        .filter_map(|rule| rule.rule_content.as_deref())
        .map(|content| content.replacen("/**", "", 1))
        .filter(|path| !path.is_empty())
        .collect::<Vec<_>>();

    // CC :104-112: `if (!rule.ruleContent) return []` drops an empty one too.
    let mut seen = BTreeSet::new();
    let shell_commands = shell_rules
        .into_iter()
        .filter_map(|rule| rule.rule_content.as_deref())
        .filter(|rule_content| !rule_content.is_empty())
        .map(|rule_content| permission_rule_extract_prefix(rule_content).unwrap_or(rule_content))
        .map(|command| {
            command_transform
                .map(|transform| transform(command))
                .unwrap_or_else(|| command.to_string())
        })
        .filter(|command| seen.insert(command.clone()))
        .collect::<Vec<_>>();

    let has_directories = !directories.is_empty();
    let has_read_paths = !read_paths.is_empty();
    let has_commands = !shell_commands.is_empty();

    let sep = std::path::MAIN_SEPARATOR;
    let flow = |parts: Vec<Vec<StyledSegment>>| -> SelectOptionLabel {
        parts.into_iter().flatten().collect()
    };

    if has_read_paths && !has_directories && !has_commands {
        if read_paths.len() == 1 {
            let dir_name = basename_or_path(&read_paths[0]);
            return Some(vec![
                plain("Yes, allow reading from "),
                bold(dir_name),
                plain(format!("{sep} from this project")),
            ]);
        }
        return Some(flow(vec![
            vec![plain("Yes, allow reading from ")],
            format_path_list(&read_paths),
            vec![plain(" from this project")],
        ]));
    }

    if has_directories && !has_read_paths && !has_commands {
        if directories.len() == 1 {
            let dir_name = basename_or_path(&directories[0]);
            return Some(vec![
                plain("Yes, and always allow access to "),
                bold(dir_name),
                plain(format!("{sep} from this project")),
            ]);
        }
        return Some(flow(vec![
            vec![plain("Yes, and always allow access to ")],
            format_path_list(&directories),
            vec![plain(" from this project")],
        ]));
    }

    if has_commands && !has_directories && !has_read_paths {
        return Some(flow(vec![
            vec![plain("Yes, and don't ask again for ")],
            command_list_display_truncated(&shell_commands),
            vec![plain(" commands in "), bold(current_cwd)],
        ]));
    }

    if (has_directories || has_read_paths) && !has_commands {
        let all_paths = directories
            .iter()
            .chain(read_paths.iter())
            .cloned()
            .collect::<Vec<_>>();
        if has_directories && has_read_paths {
            return Some(flow(vec![
                vec![plain("Yes, and always allow access to ")],
                format_path_list(&all_paths),
                vec![plain(" from this project")],
            ]));
        }
    }

    if (has_directories || has_read_paths) && has_commands {
        let all_paths = directories
            .iter()
            .chain(read_paths.iter())
            .cloned()
            .collect::<Vec<_>>();
        if all_paths.len() == 1 && shell_commands.len() == 1 {
            return Some(flow(vec![
                vec![plain("Yes, and allow access to ")],
                format_path_list(&all_paths),
                vec![plain(" and ")],
                command_list_display_truncated(&shell_commands),
                vec![plain(" commands")],
            ]));
        }
        return Some(flow(vec![
            vec![plain("Yes, and allow ")],
            format_path_list(&all_paths),
            vec![plain(" access and ")],
            command_list_display_truncated(&shell_commands),
            vec![plain(" commands")],
        ]));
    }

    None
}
