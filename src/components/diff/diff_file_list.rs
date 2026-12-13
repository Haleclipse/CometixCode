//! Maps to: CC `components/diff/DiffFileList.tsx:1-153`.

use crate::constants::figures;
use crate::hooks::use_diff_data::DiffFile;
use crate::utils::theme::Theme;
use crate::utils::truncate::truncate_start_to_width;
use iocraft::prelude::*;

const MAX_VISIBLE_FILES: usize = 5;

#[derive(Default, Props)]
pub struct DiffFileListProps {
    pub files: Vec<DiffFile>,
    pub selected_index: usize,
}

/// Maps to: CC `DiffFileList.tsx:20-36` scroll-window `useMemo`.
pub fn visible_file_window(file_count: usize, selected_index: usize) -> (usize, usize) {
    if file_count == 0 || file_count <= MAX_VISIBLE_FILES {
        return (0, file_count);
    }
    let mut start = selected_index.saturating_sub(MAX_VISIBLE_FILES / 2);
    let mut end = start + MAX_VISIBLE_FILES;
    if end > file_count {
        end = file_count;
        start = end.saturating_sub(MAX_VISIBLE_FILES);
    }
    (start, end)
}

fn plural_file(count: usize) -> &'static str {
    if count == 1 { "file" } else { "files" }
}

#[derive(Default, Props)]
struct FileItemProps {
    file: DiffFile,
    is_selected: bool,
    max_path_width: usize,
}

fn file_stats_element(file: &DiffFile, is_selected: bool, theme: Theme) -> AnyElement<'static> {
    let inactive = (!is_selected).then_some(theme.inactive);
    if file.is_untracked {
        return element! {
            Text(content: "untracked".to_string(), color: inactive, italic: true, wrap: TextWrap::NoWrap)
        }
        .into_any();
    }
    if file.is_binary {
        return element! {
            Text(content: "Binary file".to_string(), color: inactive, italic: true, wrap: TextWrap::NoWrap)
        }
        .into_any();
    }
    if file.is_large_file {
        return element! {
            Text(content: "Large file modified".to_string(), color: inactive, italic: true, wrap: TextWrap::NoWrap)
        }
        .into_any();
    }

    element! {
        View(flex_direction: FlexDirection::Row) {
            #(if file.lines_added > 0 {
                Some(element! {
                    Text(
                        content: format!("+{}", file.lines_added),
                        color: theme.diff_added_word,
                        weight: if is_selected { Weight::Bold } else { Weight::Normal },
                        wrap: TextWrap::NoWrap,
                    )
                })
            } else {
                None
            })
            #(if file.lines_added > 0 && file.lines_removed > 0 {
                Some(element! { Text(content: " ".to_string(), wrap: TextWrap::NoWrap) })
            } else {
                None
            })
            #(if file.lines_removed > 0 {
                Some(element! {
                    Text(
                        content: format!("-{}", file.lines_removed),
                        color: theme.diff_removed_word,
                        weight: if is_selected { Weight::Bold } else { Weight::Normal },
                        wrap: TextWrap::NoWrap,
                    )
                })
            } else {
                None
            })
            #(if file.is_truncated {
                Some(element! {
                    Text(content: " (truncated)".to_string(), color: inactive, wrap: TextWrap::NoWrap)
                })
            } else {
                None
            })
        }
    }
    .into_any()
}

/// Maps to: CC `DiffFileList.tsx:79-106` `FileItem` and
/// `DiffFileList.tsx:108-153` `FileStats`.
#[component]
fn FileItem(props: &FileItemProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let display_path = truncate_start_to_width(&props.file.path, props.max_path_width);
    let pointer = if props.is_selected {
        format!("{} ", figures::get().pointer)
    } else {
        "  ".to_string()
    };
    let line = format!("{pointer}{display_path}");
    let stats = file_stats_element(&props.file, props.is_selected, *theme);

    element! {
        View(flex_direction: FlexDirection::Row, width: 100pct) {
            Text(
                content: line,
                color: props.is_selected.then_some(theme.background),
                weight: if props.is_selected { Weight::Bold } else { Weight::Normal },
                invert: props.is_selected,
                wrap: TextWrap::NoWrap,
            )
            View(flex_grow: 1.0f32)
            #(vec![stats])
        }
    }
}

/// Maps to: CC `components/diff/DiffFileList.tsx:16-77`
/// `DiffFileList`.
#[component]
pub fn DiffFileList(props: &DiffFileListProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let (columns, _) = hooks.use_terminal_size();
    let (start_index, end_index) = visible_file_window(props.files.len(), props.selected_index);

    if props.files.is_empty() {
        return element! {
            Text(content: "No changed files".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
        }
        .into_any();
    }

    let needs_pagination = props.files.len() > MAX_VISIBLE_FILES;
    let has_more_above = start_index > 0;
    let has_more_below = end_index < props.files.len();
    let max_path_width = (columns as usize).saturating_sub(16 + 3 + 4).max(20);
    let files = props.files[start_index..end_index].to_vec();
    let more_above = if has_more_above {
        format!(" ↑ {start_index} more {}", plural_file(start_index))
    } else {
        " ".to_string()
    };
    let below_count = props.files.len() - end_index;
    let more_below = if has_more_below {
        format!(" ↓ {below_count} more {}", plural_file(below_count))
    } else {
        " ".to_string()
    };

    element! {
        View(flex_direction: FlexDirection::Column, width: 100pct) {
            #(needs_pagination.then(|| element! {
                Text(content: more_above, color: theme.inactive, wrap: TextWrap::NoWrap)
            }))
            #(files.into_iter().enumerate().map(|(index, file)| {
                let key = file.path.clone();
                element! {
                    View(key: key) {
                        FileItem(
                            file: file,
                            is_selected: start_index + index == props.selected_index,
                            max_path_width: max_path_width,
                        )
                    }
                }
            }))
            #(needs_pagination.then(|| element! {
                Text(content: more_below, color: theme.inactive, wrap: TextWrap::NoWrap)
            }))
        }
    }
    .into_any()
}
