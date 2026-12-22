//! Maps to: CC `components/StructuredDiff/Fallback.tsx`.
//!
//! The diff `StructuredDiff` mounts when color-diff does not render: when
//! highlighting is skipped or disabled (`StructuredDiff.tsx:142-163`). Its
//! line model is its own, not color-diff's (`native-ts/color-diff`, ported in
//! `structured_diff.rs`): one line counter from `oldStart`
//! (`numberDiffLines`), a gutter as wide as the largest number shown, word
//! pairs from jsdiff `diffWordsWithSpace`, the theme's diff keys and their
//! `Dimmed` forms when dimmed, and `color='text'` — `overrideTheme` is the
//! theme name, always set (`:87-89`).
//!
//! `format_diff` yields the rows as `ToolRenderLine`s so the line consumers
//! (`structured_diff::render_hunks`, the tool result views) and the component
//! draw the same rows. Each row is CC's `<Box flexDirection="row">` of two
//! `Text`s: the gutter segment (number and sigil), then the content segments.
//! `NoSelect fromLeftEdge` only matters to fullscreen selection and is not
//! drawn. Rows are wrapped by hand and padded to `width` (`:290`, `:346`,
//! `:424`, `:437`), so Ink's default `wrap` leaves them whole in a container
//! at least that wide; they draw `NoWrap`. A narrower container is CC's
//! ThemePicker, which passes `columns` from inside margins and padding
//! (`ThemePicker.tsx:181`): there CC wraps each row's padding onto a second
//! row and this clips it (UI-118).

use crate::components::messages::user_tool_result_message::utils::{
    ToolRenderBackground, ToolRenderLine, ToolRenderSegment, ToolRenderTone,
};
use crate::types::message::StructuredDiffHunk;
use crate::utils::jsdiff::{ChangeObject, diff_words_with_space};
use iocraft::prelude::*;

/// Maps to: CC `CHANGE_THRESHOLD` (`:80`): above this share of changed text a
/// pair shows as whole lines.
const CHANGE_THRESHOLD: f64 = 0.4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineType {
    Add,
    Remove,
    NoChange,
}

/// Maps to: CC `LineObject` (`:57-64`), the shape `DiffLine` (`:47-54`)
/// shares. `matched_line` is the paired line's index in
/// `process_adjacent_lines`' output, which `number_diff_lines` keeps in order;
/// CC holds the object and reads only its `originalCode` (`:234-237`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineObject {
    pub code: String,
    pub i: usize,
    pub line_type: LineType,
    pub original_code: String,
    pub word_diff: bool,
    pub matched_line: Option<usize>,
}

#[derive(Default, Props)]
pub struct StructuredDiffFallbackProps {
    pub patch: StructuredDiffHunk,
    pub dim: bool,
    pub width: usize,
}

/// Maps to: CC `StructuredDiffFallback` (`:82-100`).
#[component]
pub fn StructuredDiffFallback(
    props: &StructuredDiffFallbackProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
    // CC memoizes on the same inputs (`:88-91`); the rows are rebuilt here.
    let diff = format_diff(
        &props.patch.lines,
        props.patch.old_start,
        props.width,
        props.dim,
    );

    element! {
        View(flex_direction: FlexDirection::Column, flex_grow: 1.0f32) {
            #(diff.into_iter().map(|line| {
                let line_background = line.background;
                // The gutter's text, then one text with the content's parts
                // nested in it (`:349-368`, `:454-473`).
                let mut segments = line
                    .segments
                    .into_iter()
                    .map(|segment| {
                        let mut styled = StyledSegment::new(segment.text);
                        // ThemedText: `dimColor` wins over `color`
                        // (`ThemedText.tsx:106-112`).
                        styled.styles.color = Some(if segment.dim_color {
                            theme.inactive
                        } else {
                            theme.text
                        });
                        styled.styles.background_color = segment
                            .background
                            .or(line_background)
                            .map(|background| background.resolve(&theme));
                        styled
                    })
                    .collect::<Vec<_>>();
                let content = segments.split_off(1);
                element! {
                    View {
                        View(flex_direction: FlexDirection::Row) {
                            Text(segments: Some(segments), wrap: TextWrap::NoWrap)
                            Text(segments: Some(content), wrap: TextWrap::NoWrap)
                        }
                    }
                }
            }))
        }
    }
}

/// CC `code.slice(1)`: the line without its diff marker.
fn without_marker(code: &str) -> &str {
    code.chars()
        .next()
        .map_or("", |first| &code[first.len_utf8()..])
}

/// Maps to: CC `transformLinesToObjects` (`:103-128`).
pub fn transform_lines_to_objects(lines: &[String]) -> Vec<LineObject> {
    lines
        .iter()
        .map(|code| {
            let line_type = if code.starts_with('+') {
                LineType::Add
            } else if code.starts_with('-') {
                LineType::Remove
            } else {
                LineType::NoChange
            };
            let code = without_marker(code);
            LineObject {
                code: code.to_string(),
                i: 0,
                line_type,
                original_code: code.to_string(),
                word_diff: false,
                matched_line: None,
            }
        })
        .collect()
}

/// Maps to: CC `processAdjacentLines` (`:131-206`): a run of removes followed
/// by a run of adds pairs them in order for word diffing; every line keeps its
/// place.
pub fn process_adjacent_lines(line_objects: Vec<LineObject>) -> Vec<LineObject> {
    let mut processed_lines = Vec::with_capacity(line_objects.len());
    let mut lines = line_objects.into_iter().peekable();
    while let Some(current) = lines.next() {
        if current.line_type != LineType::Remove {
            processed_lines.push(current);
            continue;
        }
        let mut remove_lines = vec![current];
        while let Some(line) = lines.next_if(|line| line.line_type == LineType::Remove) {
            remove_lines.push(line);
        }
        let mut add_lines = Vec::new();
        while let Some(line) = lines.next_if(|line| line.line_type == LineType::Add) {
            add_lines.push(line);
        }
        if !add_lines.is_empty() {
            let base = processed_lines.len();
            let pair_count = remove_lines.len().min(add_lines.len());
            for k in 0..pair_count {
                remove_lines[k].word_diff = true;
                add_lines[k].word_diff = true;
                remove_lines[k].matched_line = Some(base + remove_lines.len() + k);
                add_lines[k].matched_line = Some(base + k);
            }
        }
        // Without adds CC pushes `current` alone (`:193-197`) and meets each
        // following remove the same way, so the run lands unchanged.
        processed_lines.extend(remove_lines);
        processed_lines.extend(add_lines);
    }
    processed_lines
}

/// Maps to: CC `calculateWordDiffs` (`:209-218`).
pub(crate) fn calculate_word_diffs(old_text: &str, new_text: &str) -> Vec<ChangeObject> {
    diff_words_with_space(old_text, new_text)
}

/// Maps to: CC `wrapText(text, width, 'wrap')`: `wrapAnsi` hard, untrimmed
/// (`ink/wrap-text.ts`).
fn wrap_text(text: &str, width: usize) -> String {
    iocraft::wrap_ansi(
        text,
        width,
        iocraft::WrapAnsiOptions {
            hard: true,
            word_wrap: true,
            trim: false,
        },
    )
}

/// JS `string.length`, in UTF-16 code units.
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// CC's line number column: the number right-aligned to `max_width` on a
/// row's first line, blanks after, then one space (`:339-343`, `:429-433`).
fn line_number_string(i: usize, show_number: bool, max_width: usize) -> String {
    if show_number {
        format!("{i:>max_width$} ")
    } else {
        format!("{} ", " ".repeat(max_width))
    }
}

/// One row: the gutter `Text` (`dimColor` as given) and the content `Text`
/// (`dimColor={dim}`) holding `content` and `padding` spaces, both on
/// `background`. A content part's own `Text` sets only a background, so it
/// takes the content's colour and, without one, its background.
fn fallback_row(
    gutter: String,
    gutter_dim_color: bool,
    content: Vec<ToolRenderSegment>,
    padding: usize,
    background: Option<ToolRenderBackground>,
    dim: bool,
) -> ToolRenderLine {
    let with_background = |segment: ToolRenderSegment| match background {
        Some(background) if segment.background.is_none() => segment.with_background(background),
        _ => segment,
    };
    let mut segments = Vec::with_capacity(content.len() + 2);
    segments.push(with_background(
        ToolRenderSegment::new(gutter).with_dim_color(gutter_dim_color),
    ));
    segments.extend(
        content
            .into_iter()
            .map(|segment| with_background(segment.with_dim_color(dim))),
    );
    if padding > 0 {
        segments.push(with_background(
            ToolRenderSegment::new(" ".repeat(padding)).with_dim_color(dim),
        ));
    }
    let text = segments
        .iter()
        .map(|segment| segment.text.as_str())
        .collect::<String>();
    let line = ToolRenderLine::new(text, ToolRenderTone::Text).with_segments(segments);
    match background {
        Some(background) => line.with_background(background),
        None => line,
    }
}

/// Maps to: CC `generateWordDiffElements` (`:221-371`). `None` is CC's
/// `null`: the pair changed too much, or the diff is dimmed, and renders as
/// whole lines.
fn generate_word_diff_elements(
    item: &LineObject,
    matched_original_code: &str,
    width: usize,
    max_width: usize,
    dim: bool,
) -> Option<Vec<ToolRenderLine>> {
    let (removed_line_text, added_line_text) = if item.line_type == LineType::Remove {
        (item.original_code.as_str(), matched_original_code)
    } else {
        (matched_original_code, item.original_code.as_str())
    };
    let word_diffs = calculate_word_diffs(removed_line_text, added_line_text);

    // `:242-250`. Two empty texts give NaN, which is not above the threshold.
    let total_length = js_length(removed_line_text) + js_length(added_line_text);
    let changed_length = word_diffs
        .iter()
        .filter(|part| part.added || part.removed)
        .map(|part| js_length(&part.value))
        .sum::<usize>();
    let change_ratio = changed_length as f64 / total_length as f64;
    if change_ratio > CHANGE_THRESHOLD || dim {
        return None;
    }

    let diff_prefix = if item.line_type == LineType::Add {
        "+"
    } else {
        "-"
    };
    let diff_prefix_width = diff_prefix.len();
    let available_content_width =
        (width as isize - max_width as isize - 1 - diff_prefix_width as isize).max(1) as usize;

    // `:261-326`.
    let mut wrapped_lines: Vec<(Vec<ToolRenderSegment>, usize)> = Vec::new();
    let mut current_line: Vec<ToolRenderSegment> = Vec::new();
    let mut current_line_width = 0usize;
    for part in &word_diffs {
        let part_background = match item.line_type {
            LineType::Add if part.added => Some(Some(ToolRenderBackground::DiffAddedWord)),
            LineType::Add if !part.removed => Some(None),
            LineType::Remove if part.removed => Some(Some(ToolRenderBackground::DiffRemovedWord)),
            LineType::Remove if !part.added => Some(None),
            _ => None,
        };
        let Some(part_background) = part_background else {
            continue;
        };
        let part_wrapped = wrap_text(&part.value, available_content_width);
        for (line_idx, part_line) in part_wrapped.split('\n').enumerate() {
            if part_line.is_empty() {
                continue;
            }
            let part_line_width = iocraft::string_width(part_line);
            if (line_idx > 0 || current_line_width + part_line_width > available_content_width)
                && !current_line.is_empty()
            {
                wrapped_lines.push((std::mem::take(&mut current_line), current_line_width));
                current_line_width = 0;
            }
            let segment = ToolRenderSegment::new(part_line);
            current_line.push(match part_background {
                Some(background) => segment.with_background(background),
                None => segment,
            });
            current_line_width += part_line_width;
        }
    }
    if !current_line.is_empty() {
        wrapped_lines.push((current_line, current_line_width));
    }

    // `:329-370`.
    let line_background = match (item.line_type, dim) {
        (LineType::Add, true) => ToolRenderBackground::DiffAddedDimmed,
        (LineType::Add, false) => ToolRenderBackground::DiffAdded,
        (_, true) => ToolRenderBackground::DiffRemovedDimmed,
        (_, false) => ToolRenderBackground::DiffRemoved,
    };
    Some(
        wrapped_lines
            .into_iter()
            .enumerate()
            .map(|(line_index, (content, content_width))| {
                let line_num_str = line_number_string(item.i, line_index == 0, max_width);
                let used_width = line_num_str.len() + diff_prefix_width + content_width;
                let padding = width.saturating_sub(used_width);
                fallback_row(
                    format!("{line_num_str}{diff_prefix}"),
                    dim,
                    content,
                    padding,
                    Some(line_background),
                    dim,
                )
            })
            .collect(),
    )
}

/// Maps to: CC `formatDiff` (`:373-477`) — `overrideTheme` is always set, so
/// every row is `color='text'`.
pub fn format_diff(
    lines: &[String],
    starting_line_number: usize,
    width: usize,
    dim: bool,
) -> Vec<ToolRenderLine> {
    let safe_width = width.max(1);
    let line_objects = transform_lines_to_objects(lines);
    let processed_lines = process_adjacent_lines(line_objects);
    let ls = number_diff_lines(processed_lines, starting_line_number);

    // `:392-394`.
    let max_line_number = ls.iter().map(|line| line.i).max().unwrap_or(0);
    let max_width = max_line_number.to_string().len() + 1;

    ls.iter()
        .flat_map(|item| {
            if item.word_diff {
                if let Some(word_diff_elements) = item
                    .matched_line
                    .and_then(|index| ls.get(index))
                    .and_then(|matched_line| {
                        generate_word_diff_elements(
                            item,
                            &matched_line.original_code,
                            safe_width,
                            max_width,
                            dim,
                        )
                    })
                {
                    return word_diff_elements;
                }
            }

            // `:417-476`: "  " for unchanged, "+ " or "- " for changes.
            let diff_prefix_width = 2;
            let available_content_width =
                (safe_width as isize - max_width as isize - 1 - diff_prefix_width).max(1) as usize;
            let wrapped_text = wrap_text(&item.code, available_content_width);
            let sigil = match item.line_type {
                LineType::Add => '+',
                LineType::Remove => '-',
                LineType::NoChange => ' ',
            };
            let background = match (item.line_type, dim) {
                (LineType::Add, true) => Some(ToolRenderBackground::DiffAddedDimmed),
                (LineType::Add, false) => Some(ToolRenderBackground::DiffAdded),
                (LineType::Remove, true) => Some(ToolRenderBackground::DiffRemovedDimmed),
                (LineType::Remove, false) => Some(ToolRenderBackground::DiffRemoved),
                (LineType::NoChange, _) => None,
            };
            wrapped_text
                .split('\n')
                .enumerate()
                .map(|(line_index, line)| {
                    let line_num_str = line_number_string(item.i, line_index == 0, max_width);
                    let content_width = line_num_str.len() + 1 + iocraft::string_width(line);
                    let padding = safe_width.saturating_sub(content_width);
                    fallback_row(
                        format!("{line_num_str}{sigil}"),
                        dim || item.line_type == LineType::NoChange,
                        vec![ToolRenderSegment::new(line)],
                        padding,
                        background,
                        dim,
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Maps to: CC `numberDiffLines` (`:479-534`): one counter from `startLine`.
/// An unchanged or added line takes it and moves it on; a run of removes
/// counts on from its first line, then the counter returns there, so the adds
/// that follow repeat the removes' numbers.
pub fn number_diff_lines(diff: Vec<LineObject>, start_line: usize) -> Vec<LineObject> {
    let mut i = start_line;
    let mut result = Vec::with_capacity(diff.len());
    let mut queue = diff.into_iter().peekable();
    while let Some(mut current) = queue.next() {
        match current.line_type {
            LineType::NoChange | LineType::Add => {
                current.i = i;
                i += 1;
                result.push(current);
            }
            LineType::Remove => {
                current.i = i;
                result.push(current);
                let mut num_removed = 0;
                while let Some(mut line) = queue.next_if(|line| line.line_type == LineType::Remove)
                {
                    i += 1;
                    line.i = i;
                    result.push(line);
                    num_removed += 1;
                }
                i -= num_removed;
            }
        }
    }
    result
}
