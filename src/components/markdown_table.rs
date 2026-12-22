//! Maps to: CC `components/MarkdownTable.tsx`.
//!
//! Official MarkdownTable receives a marked table token, formats each cell to
//! ANSI, computes terminal-aware column widths, and either renders a bordered
//! horizontal table or switches to a vertical key/value layout when wrapping
//! would make rows too tall. This Rust boundary receives the already-formatted
//! ANSI cell strings from `Markdown` (equivalent to CC's `formatToken(...)`)
//! and owns the table layout/wrapping/rendering responsibility.

use crate::components::markdown::{PERMISSION_COLOR_END, PERMISSION_COLOR_START};
use crate::constants::figures::figures;
use crate::utils::ansi_tokenize::{
    AnsiCode, Token, ansi_codes_to_string, tokenize, undo_ansi_codes,
};
use crate::utils::slice_ansi::active_start_codes;
use crate::utils::string_utils::JsTrim;
use iocraft::prelude::*;
use iocraft::string_width;
use marked_rs::Align;

/// Accounts for parent indentation and terminal resize races.
/// Maps to: CC `MarkdownTable.tsx#SAFETY_MARGIN`.
const SAFETY_MARGIN: usize = 4;

/// Maps to: CC `MarkdownTable.tsx#MIN_COLUMN_WIDTH`.
const MIN_COLUMN_WIDTH: usize = 3;

/// Maps to: CC `MarkdownTable.tsx#MAX_ROW_LINES`.
const MAX_ROW_LINES: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TableAlignment {
    #[default]
    None,
    Left,
    Center,
    Right,
}

impl From<Option<Align>> for TableAlignment {
    fn from(value: Option<Align>) -> Self {
        match value {
            Some(Align::Left) => Self::Left,
            Some(Align::Center) => Self::Center,
            Some(Align::Right) => Self::Right,
            None => Self::None,
        }
    }
}

#[derive(Default, Props)]
pub struct MarkdownTableProps {
    /// ANSI-formatted header cell contents. Maps to CC `token.header` after
    /// `formatToken(...)`.
    pub headers: Vec<String>,
    pub aligns: Vec<TableAlignment>,
    /// ANSI-formatted body rows. Maps to CC `token.rows` after
    /// `formatToken(...)`.
    pub rows: Vec<Vec<String>>,
    /// Maps to CC test-only `forceWidth` prop.
    pub force_width: Option<usize>,
}

/// Maps to: CC `components/MarkdownTable.tsx#MarkdownTable`.
#[component]
pub fn MarkdownTable(
    props: &MarkdownTableProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let (columns, _) = hooks.use_terminal_size();
    let terminal_width = props.force_width.unwrap_or(columns as usize).max(1);
    let text = render_markdown_table_text(
        props.headers.clone(),
        props.aligns.clone(),
        props.rows.clone(),
        terminal_width,
    );

    element! {
        Ansi(content: text, wrap: TextWrap::NoWrap)
    }
}

/// Maps to: CC `MarkdownTable` final `tableLines`/vertical string result.
pub fn render_markdown_table_text(
    headers: Vec<String>,
    aligns: Vec<TableAlignment>,
    rows: Vec<Vec<String>>,
    terminal_width: usize,
) -> String {
    render_markdown_table_lines(headers, aligns, rows, terminal_width).join("\n")
}

/// Maps to: CC `components/MarkdownTable.tsx#MarkdownTable` layout logic.
pub fn render_markdown_table_lines(
    headers: Vec<String>,
    aligns: Vec<TableAlignment>,
    rows: Vec<Vec<String>>,
    terminal_width: usize,
) -> Vec<String> {
    let column_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    if column_count == 0 {
        return Vec::new();
    }

    MarkdownTableLayout::new(headers, aligns, rows, terminal_width.max(1)).render()
}

/// Pipe-table fallback used by `Markdown` text formatting.
/// Maps to: CC `utils/markdown.ts#padAligned` callers for non-component table
/// formatting.
pub fn format_table_token_pipe(
    headers: Vec<String>,
    aligns: Vec<TableAlignment>,
    rows: Vec<Vec<String>>,
) -> String {
    if headers.is_empty() {
        return String::new();
    }

    let mut widths = headers
        .iter()
        .map(|cell| string_width(cell).max(MIN_COLUMN_WIDTH))
        .collect::<Vec<_>>();
    for row in &rows {
        for (idx, cell) in row.iter().enumerate() {
            if idx >= widths.len() {
                widths.push(MIN_COLUMN_WIDTH);
            }
            widths[idx] = widths[idx].max(string_width(cell).max(MIN_COLUMN_WIDTH));
        }
    }

    let mut out = String::new();
    out.push_str("| ");
    for (idx, cell) in headers.iter().enumerate() {
        let width = widths[idx];
        let alignment = aligns.get(idx).copied().unwrap_or_default();
        out.push_str(&pad_aligned(cell, string_width(cell), width, alignment));
        out.push_str(" | ");
    }
    out = out.trim_end().to_string();
    out.push('\n');

    out.push('|');
    for width in &widths {
        out.push_str(&"-".repeat(width + 2));
        out.push('|');
    }
    out.push('\n');

    for row in rows {
        out.push_str("| ");
        for (idx, cell) in row.iter().enumerate() {
            let width = widths[idx];
            let alignment = aligns.get(idx).copied().unwrap_or_default();
            out.push_str(&pad_aligned(cell, string_width(cell), width, alignment));
            out.push_str(" | ");
        }
        out = out.trim_end().to_string();
        out.push('\n');
    }

    out.push('\n');
    out
}

#[derive(Clone, Debug)]
struct MarkdownTableLayout {
    headers: Vec<String>,
    aligns: Vec<TableAlignment>,
    rows: Vec<Vec<String>>,
    column_widths: Vec<usize>,
    terminal_width: usize,
    needs_hard_wrap: bool,
}

impl MarkdownTableLayout {
    fn new(
        mut headers: Vec<String>,
        mut aligns: Vec<TableAlignment>,
        mut rows: Vec<Vec<String>>,
        terminal_width: usize,
    ) -> Self {
        let column_count = headers
            .len()
            .max(rows.iter().map(Vec::len).max().unwrap_or(0));
        headers.resize(column_count, String::new());
        aligns.resize(column_count, TableAlignment::None);
        for row in &mut rows {
            row.resize(column_count, String::new());
        }

        let min_widths = (0..column_count)
            .map(|idx| {
                let mut width = min_cell_width(&headers[idx]);
                for row in &rows {
                    width = width.max(min_cell_width(&row[idx]));
                }
                width
            })
            .collect::<Vec<_>>();
        let ideal_widths = (0..column_count)
            .map(|idx| {
                let mut width = ideal_cell_width(&headers[idx]);
                for row in &rows {
                    width = width.max(ideal_cell_width(&row[idx]));
                }
                width
            })
            .collect::<Vec<_>>();

        let border_overhead = 1 + column_count * 3;
        let available_width = terminal_width
            .saturating_sub(border_overhead + SAFETY_MARGIN)
            .max(column_count * MIN_COLUMN_WIDTH);
        let total_min = min_widths.iter().sum::<usize>();
        let total_ideal = ideal_widths.iter().sum::<usize>();
        let mut needs_hard_wrap = false;

        let column_widths = if total_ideal <= available_width {
            ideal_widths
        } else if total_min <= available_width {
            let extra_space = available_width - total_min;
            let overflows = ideal_widths
                .iter()
                .zip(&min_widths)
                .map(|(ideal, min)| ideal.saturating_sub(*min))
                .collect::<Vec<_>>();
            let total_overflow = overflows.iter().sum::<usize>();
            min_widths
                .iter()
                .enumerate()
                .map(|(idx, min)| {
                    if total_overflow == 0 {
                        return *min;
                    }
                    let share = overflows[idx] as f64 / total_overflow as f64;
                    min + (share * extra_space as f64).floor() as usize
                })
                .collect()
        } else {
            needs_hard_wrap = true;
            let scale_factor = available_width as f64 / total_min as f64;
            min_widths
                .iter()
                .map(|width| {
                    ((*width as f64 * scale_factor).floor() as usize).max(MIN_COLUMN_WIDTH)
                })
                .collect()
        };

        Self {
            headers,
            aligns,
            rows,
            column_widths,
            terminal_width,
            needs_hard_wrap,
        }
    }

    fn render(&self) -> Vec<String> {
        if self.use_vertical_format() {
            return self.render_vertical_format();
        }

        let mut lines = Vec::new();
        lines.push(self.render_border_line(TableBorderKind::Top));
        lines.extend(self.render_row_lines(&self.headers, true));
        lines.push(self.render_border_line(TableBorderKind::Middle));
        for (idx, row) in self.rows.iter().enumerate() {
            lines.extend(self.render_row_lines(row, false));
            if idx + 1 < self.rows.len() {
                lines.push(self.render_border_line(TableBorderKind::Middle));
            }
        }
        lines.push(self.render_border_line(TableBorderKind::Bottom));

        let max_line_width = lines
            .iter()
            .map(|line| string_width(line.as_str()))
            .max()
            .unwrap_or(0);
        if max_line_width > self.terminal_width.saturating_sub(SAFETY_MARGIN) {
            self.render_vertical_format()
        } else {
            lines
        }
    }

    fn use_vertical_format(&self) -> bool {
        !self.rows.is_empty() && self.max_row_lines() > MAX_ROW_LINES
    }

    fn max_row_lines(&self) -> usize {
        let mut max_lines = self
            .headers
            .iter()
            .enumerate()
            .map(|(idx, cell)| {
                wrap_table_cell(cell, self.column_widths[idx], self.needs_hard_wrap).len()
            })
            .max()
            .unwrap_or(1);
        for row in &self.rows {
            for (idx, cell) in row.iter().enumerate() {
                max_lines = max_lines.max(
                    wrap_table_cell(cell, self.column_widths[idx], self.needs_hard_wrap).len(),
                );
            }
        }
        max_lines
    }

    fn render_row_lines(&self, cells: &[String], is_header: bool) -> Vec<String> {
        let cell_lines = cells
            .iter()
            .enumerate()
            .map(|(idx, cell)| wrap_table_cell(cell, self.column_widths[idx], self.needs_hard_wrap))
            .collect::<Vec<_>>();
        let max_lines = cell_lines.iter().map(Vec::len).max().unwrap_or(1).max(1);
        let offsets = cell_lines
            .iter()
            .map(|lines| (max_lines - lines.len()) / 2)
            .collect::<Vec<_>>();
        let figures = figures();

        let mut result = Vec::new();
        for line_idx in 0..max_lines {
            let mut line = String::from(figures.line_vertical);
            for col_idx in 0..cells.len() {
                let content_line_idx = line_idx as isize - offsets[col_idx] as isize;
                let content = if content_line_idx >= 0 {
                    cell_lines[col_idx]
                        .get(content_line_idx as usize)
                        .map(String::as_str)
                        .unwrap_or("")
                } else {
                    ""
                };
                let align = if is_header {
                    TableAlignment::Center
                } else {
                    self.aligns[col_idx]
                };
                line.push(' ');
                line.push_str(&pad_aligned(
                    content,
                    string_width(content),
                    self.column_widths[col_idx],
                    align,
                ));
                line.push(' ');
                line.push_str(figures.line_vertical);
            }
            result.push(line);
        }
        result
    }

    fn render_border_line(&self, kind: TableBorderKind) -> String {
        let figures = figures();
        let (left, middle, cross, right) = match kind {
            TableBorderKind::Top => (
                figures.line_down_right,
                figures.line,
                figures.line_down_left_right,
                figures.line_down_left,
            ),
            TableBorderKind::Middle => (
                figures.line_up_down_right,
                figures.line,
                figures.line_up_down_left_right,
                figures.line_up_down_left,
            ),
            TableBorderKind::Bottom => (
                figures.line_up_right,
                figures.line,
                figures.line_up_left_right,
                figures.line_up_left,
            ),
        };

        let mut line = String::from(left);
        for (idx, width) in self.column_widths.iter().enumerate() {
            line.push_str(&middle.repeat(width + 2));
            if idx + 1 < self.column_widths.len() {
                line.push_str(cross);
            } else {
                line.push_str(right);
            }
        }
        line
    }

    fn render_vertical_format(&self) -> Vec<String> {
        let separator_width = self.terminal_width.saturating_sub(1).min(40);
        let separator = figures().line.repeat(separator_width);
        let wrap_indent = "  ";
        let mut lines = Vec::new();

        for (row_idx, row) in self.rows.iter().enumerate() {
            if row_idx > 0 && !separator.is_empty() {
                lines.push(separator.clone());
            }

            for (col_idx, cell) in row.iter().enumerate() {
                // CC `:264` `getPlainText`
                let label = self
                    .headers
                    .get(col_idx)
                    .map(|label| strip_ansi_for_width(label))
                    .filter(|label| !label.is_empty())
                    .unwrap_or_else(|| format!("Column {}", col_idx + 1));
                let value = normalize_vertical_table_value(cell);
                let first_line_width = self
                    .terminal_width
                    .saturating_sub(string_width(label.as_str()) + 3);
                let subsequent_line_width =
                    self.terminal_width.saturating_sub(wrap_indent.len() + 1);
                let first_pass = wrap_table_cell(&value, first_line_width.max(10), false);
                let first_line = first_pass.first().cloned().unwrap_or_default();
                let wrapped_value =
                    if first_pass.len() <= 1 || subsequent_line_width <= first_line_width {
                        first_pass
                    } else {
                        let remaining = first_pass
                            .iter()
                            .skip(1)
                            .map(|line| trim_wrapped_row(line))
                            .collect::<Vec<_>>()
                            .join(" ");
                        let mut next = vec![first_line];
                        next.extend(wrap_table_cell(&remaining, subsequent_line_width, false));
                        next
                    };

                lines.push(format!(
                    "\x1b[1m{}:\x1b[22m {}",
                    label,
                    wrapped_value.first().map(String::as_str).unwrap_or("")
                ));
                for line in wrapped_value.iter().skip(1) {
                    if !trim_wrapped_row(line).is_empty() {
                        lines.push(format!("{wrap_indent}{line}"));
                    }
                }
            }
        }

        lines
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TableBorderKind {
    Top,
    Middle,
    Bottom,
}

fn min_cell_width(cell: &str) -> usize {
    let plain = strip_ansi_for_width(cell);
    plain
        .split_whitespace()
        .map(string_width)
        .max()
        .unwrap_or(MIN_COLUMN_WIDTH)
        .max(MIN_COLUMN_WIDTH)
}

fn ideal_cell_width(cell: &str) -> usize {
    string_width(cell).max(MIN_COLUMN_WIDTH)
}

/// The styles open at a point of a cell.
#[derive(Default)]
struct CellStyle {
    codes: Vec<AnsiCode>,
    permission_color: bool,
}

impl CellStyle {
    fn apply(&mut self, escape: &str) {
        match escape {
            PERMISSION_COLOR_START => self.permission_color = true,
            PERMISSION_COLOR_END => self.permission_color = false,
            _ => {
                for token in tokenize(escape) {
                    if let Token::Ansi(code) = token {
                        self.codes.push(code);
                    }
                }
                self.codes = active_start_codes(&self.codes);
            }
        }
    }

    fn close(&self, line: &mut String) {
        line.push_str(&ansi_codes_to_string(&undo_ansi_codes(&self.codes)));
        if self.permission_color {
            line.push_str(PERMISSION_COLOR_END);
        }
    }

    fn open(&self, line: &mut String) {
        if self.permission_color {
            line.push_str(PERMISSION_COLOR_START);
        }
        line.push_str(&ansi_codes_to_string(&self.codes));
    }
}

/// Maps to: CC `MarkdownTable.tsx:45-65` `wrapText`: `wrapAnsi`'s rows, the
/// empty ones left out.
///
/// The rows are laid out without the escapes, whose width `wrapAnsi` leaves
/// out too, and the escapes put back where they stood, with the styles open
/// at a break closed before it and opened again after. `wrapAnsi` cannot do
/// that part here: the permission color is a marker, no SGR code, until the
/// line is drawn. Deviation: every open style closes and reopens, where
/// `wrapAnsi` (npm's and Bun's) does so for the last code alone, and not if
/// it has parameters; the others stay open in CC, and run on into the
/// table's borders and the cells beside.
pub(crate) fn wrap_table_cell(text: &str, width: usize, hard: bool) -> Vec<String> {
    if width == 0 {
        return vec![text.to_string()];
    }

    // Trailing newlines would otherwise create extra blank lines.
    let text = text.js_trim_end();
    let wrapped = iocraft::wrap_ansi(
        &strip_ansi_for_width(text),
        width,
        iocraft::WrapAnsiOptions {
            hard,
            word_wrap: true,
            trim: false,
        },
    );

    let mut lines = Vec::new();
    let mut style = CellStyle::default();
    let mut rest = text;
    for row in wrapped.split('\n') {
        let mut line = String::new();
        style.open(&mut line);
        for ch in row.chars() {
            rest = take_escapes(rest, &mut style, &mut line);
            line.push(ch);
            rest = rest.strip_prefix(ch).unwrap_or(rest);
        }
        // Past a blank `wrapAnsi` breaks at, the escapes belong to the word
        // it moved to the next row.
        let next = after_escapes(rest);
        if !row.ends_with(' ') || next.is_empty() || next.starts_with(['\r', '\n']) {
            rest = take_escapes(rest, &mut style, &mut line);
        }
        style.close(&mut line);
        // The break is `wrapAnsi`'s, or one of the text's own.
        rest = ["\r\n", "\r", "\n"]
            .iter()
            .find_map(|newline| rest.strip_prefix(newline))
            .unwrap_or(rest);
        if !row.is_empty() {
            lines.push(line);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Moves the escapes `text` starts with onto `line`, and returns the rest.
fn take_escapes<'a>(mut text: &'a str, style: &mut CellStyle, line: &mut String) -> &'a str {
    while let Some(end) = ansi_escape_end(text, 0) {
        let (escape, rest) = text.split_at(end);
        style.apply(escape);
        line.push_str(escape);
        text = rest;
    }
    text
}

/// `text` without the escapes it starts with.
fn after_escapes(mut text: &str) -> &str {
    while let Some(end) = ansi_escape_end(text, 0) {
        text = &text[end..];
    }
    text
}

/// `trim()` of a row as CC has it: `wrapAnsi` leaves the permission color
/// open at a break, so none of its escapes stand outside the row's blanks
/// there.
fn trim_wrapped_row(row: &str) -> String {
    let row = row.trim();
    let (start, row) = row
        .strip_prefix(PERMISSION_COLOR_START)
        .map_or(("", row), |row| (PERMISSION_COLOR_START, row));
    let (end, row) = row
        .strip_suffix(PERMISSION_COLOR_END)
        .map_or(("", row), |row| (PERMISSION_COLOR_END, row));
    let row = row.trim();
    if row.is_empty() {
        return String::new();
    }
    format!("{start}{row}{end}")
}

/// Maps to: CC `utils/markdown.ts#padAligned`.
pub(crate) fn pad_aligned(
    content: &str,
    display_width: usize,
    target_width: usize,
    align: TableAlignment,
) -> String {
    let padding = target_width.saturating_sub(display_width);
    match align {
        TableAlignment::Center => {
            let left = padding / 2;
            format!(
                "{}{}{}",
                " ".repeat(left),
                content,
                " ".repeat(padding - left)
            )
        }
        TableAlignment::Right => format!("{}{}", " ".repeat(padding), content),
        TableAlignment::Left | TableAlignment::None => {
            format!("{}{}", content, " ".repeat(padding))
        }
    }
}

fn ansi_escape_end(input: &str, start: usize) -> Option<usize> {
    let rest = &input[start..];
    if !rest.starts_with('\x1b') {
        return None;
    }

    if rest.starts_with("\x1b[") {
        let final_rel = rest[2..].find(|ch: char| ('@'..='~').contains(&ch))?;
        let final_idx = start + 2 + final_rel;
        let final_char = input[final_idx..].chars().next()?;
        return Some(final_idx + final_char.len_utf8());
    }

    if rest.starts_with("\x1b]") {
        let body_start = start + 2;
        let bel_end = input[body_start..]
            .find('\x07')
            .map(|rel| body_start + rel + 1);
        let st_end = input[body_start..]
            .find("\x1b\\")
            .map(|rel| body_start + rel + 2);
        return match (bel_end, st_end) {
            (Some(bel), Some(st)) => Some(bel.min(st)),
            (Some(bel), None) => Some(bel),
            (None, Some(st)) => Some(st),
            (None, None) => None,
        };
    }

    let mut end = start + 1;
    if let Some(next) = input[end..].chars().next() {
        end += next.len_utf8();
        if matches!(next, '(' | ')' | '*' | '+') {
            if let Some(designator) = input[end..].chars().next() {
                end += designator.len_utf8();
            }
        }
    }
    Some(end)
}

pub(crate) fn strip_ansi_for_width(input: &str) -> String {
    let mut out = String::new();
    let mut idx = 0;
    while idx < input.len() {
        if let Some(end) = ansi_escape_end(input, idx) {
            idx = end;
            continue;
        }
        let Some(ch) = input[idx..].chars().next() else {
            break;
        };
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

fn normalize_vertical_table_value(text: &str) -> String {
    let mut out = String::new();
    let mut last_was_space = false;
    for ch in text.trim().chars() {
        if ch.is_whitespace() {
            if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
        } else {
            out.push(ch);
            last_was_space = false;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_table_wrapping_preserves_ansi_style_across_lines() {
        let hard_wrapped = wrap_table_cell("\x1b[31mabcdef\x1b[0m", 3, true);
        assert_eq!(
            hard_wrapped
                .iter()
                .map(|line| strip_ansi_for_width(line))
                .collect::<Vec<_>>(),
            vec!["abc".to_string(), "def".to_string()]
        );
        assert!(hard_wrapped[0].starts_with("\x1b[31m"));
        assert!(hard_wrapped[0].ends_with("\x1b[39m"));
        assert!(hard_wrapped[1].starts_with("\x1b[31m"));
    }
}
