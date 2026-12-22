//! Maps to: CC `utils/Cursor.ts`.
//! Immutable terminal cursor/text editing model. Source offsets retain UTF-16
//! units; `offset()` projects to UTF-8 for native rendering. Only
//! source movement operations consult shared Intl grapheme/word boundaries.

use crate::utils::intl::{get_grapheme_segmenter, get_word_segmenter};
use crate::utils::string_utils::{JsTrim, is_js_whitespace};
use crate::vim::types::FindType;
use regex::Regex;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

use self::kill_ring::{
    KillDirection, get_last_kill, push_to_kill_ring, record_yank, update_yank_len, yank_pop,
};

pub mod kill_ring {
    //! Maps to the process-global kill-ring helpers in CC `utils/Cursor.ts`.

    use std::sync::{Mutex, OnceLock};

    const KILL_RING_MAX_SIZE: usize = 10;

    #[derive(Default)]
    struct KillRing {
        entries: Vec<String>,
        index: usize,
        last_action_was_kill: bool,
        last_action_was_yank: bool,
        last_yank_start: usize,
        last_yank_len: usize,
    }

    static KILL_RING: OnceLock<Mutex<KillRing>> = OnceLock::new();

    fn ring() -> &'static Mutex<KillRing> {
        KILL_RING.get_or_init(|| Mutex::new(KillRing::default()))
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum KillDirection {
        Append,
        Prepend,
    }

    /// Maps to: `pushToKillRing(text, direction)`.
    pub fn push_to_kill_ring(text: impl Into<String>, direction: KillDirection) {
        let text = text.into();
        if text.is_empty() {
            return;
        }

        if let Ok(mut ring) = ring().lock() {
            if ring.last_action_was_kill && !ring.entries.is_empty() {
                match direction {
                    KillDirection::Append => ring.entries[0].push_str(&text),
                    KillDirection::Prepend => {
                        ring.entries[0] = format!("{}{}", text, ring.entries[0]);
                    }
                }
            } else {
                ring.entries.insert(0, text);
                if ring.entries.len() > KILL_RING_MAX_SIZE {
                    ring.entries.pop();
                }
            }
            ring.index = 0;
            ring.last_action_was_kill = true;
            ring.last_action_was_yank = false;
        }
    }

    /// Maps to: `getLastKill()`.
    pub fn get_last_kill() -> String {
        ring()
            .lock()
            .ok()
            .and_then(|ring| ring.entries.first().cloned())
            .unwrap_or_default()
    }

    /// Maps to: `resetKillAccumulation()`.
    pub fn reset_kill_accumulation() {
        if let Ok(mut ring) = ring().lock() {
            ring.last_action_was_kill = false;
        }
    }

    /// Maps to: `recordYank(start, length)`. Both values use source UTF-16 units.
    pub fn record_yank(start: usize, len: usize) {
        if let Ok(mut ring) = ring().lock() {
            ring.last_yank_start = start;
            ring.last_yank_len = len;
            ring.last_action_was_yank = true;
            ring.index = 0;
        }
    }

    /// Maps to: `yankPop()`.
    pub fn yank_pop() -> Option<(String, usize, usize)> {
        let mut ring = ring().lock().ok()?;
        if !ring.last_action_was_yank || ring.entries.len() <= 1 {
            return None;
        }
        ring.index = (ring.index + 1) % ring.entries.len();
        let text = ring.entries[ring.index].clone();
        Some((text, ring.last_yank_start, ring.last_yank_len))
    }

    /// Maps to: `updateYankLength(length)`.
    pub fn update_yank_len(len: usize) {
        if let Ok(mut ring) = ring().lock() {
            ring.last_yank_len = len;
        }
    }

    /// Maps to: `resetYankState()`.
    pub fn reset_yank_state() {
        if let Ok(mut ring) = ring().lock() {
            ring.last_action_was_yank = false;
        }
    }

    #[cfg(test)]
    pub fn clear_kill_ring_for_tests() {
        if let Ok(mut ring) = ring().lock() {
            *ring = KillRing::default();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cursor {
    text: String,
    columns: usize,
    offset: usize,
    source_offset: usize,
    /// `wrappedLines` (`Cursor.ts:1143-1148`).
    wrapped_lines: MeasureCache<Vec<WrappedLine>>,
    /// `getGraphemeBoundaries()` (`Cursor.ts:1150-1160`).
    grapheme_boundaries: MeasureCache<Vec<usize>>,
}

/// What CC's `MeasuredText` measures lazily, shared by the cursors moved over
/// one text; a new text measures afresh.
#[derive(Clone, Default)]
struct MeasureCache<T>(std::sync::Arc<OnceLock<T>>);

impl<T> PartialEq for MeasureCache<T> {
    /// A cache: cursors compare by text, width and offset alone.
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl<T> Eq for MeasureCache<T> {}

impl<T> std::fmt::Debug for MeasureCache<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MeasureCache")
    }
}

/// Maps to: CC `Cursor.ts:134-139` `isVimWordChar`: one letter, digit, mark
/// or `_`. It is asked of a grapheme, so a cluster of several code points is
/// none.
pub fn is_vim_word_char(grapheme: &str) -> bool {
    static VIM_WORD_CHAR: OnceLock<Regex> = OnceLock::new();
    VIM_WORD_CHAR
        .get_or_init(|| Regex::new(r"^[\p{L}\p{N}\p{M}_]$").expect("valid vim word-char regex"))
        .is_match(grapheme)
}

/// Maps to: CC `Cursor.ts:135-141` `isVimWhitespace`.
pub fn is_vim_whitespace(grapheme: &str) -> bool {
    grapheme.contains(is_js_whitespace)
}

/// Maps to: CC `Cursor.ts:142-143` `isVimPunctuation`.
pub fn is_vim_punctuation(grapheme: &str) -> bool {
    !grapheme.is_empty() && !is_vim_whitespace(grapheme) && !is_vim_word_char(grapheme)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KillEdit {
    pub cursor: Cursor,
    pub killed: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedLine {
    pub before: String,
    pub cursor: String,
    pub after: String,
    /// The UTF-16 offset in the cursor's text where the row begins (its
    /// `startOffset`, before `getWrappedText` trims it). `BaseTextInput` starts
    /// the first visible row's highlights there, as CC moves them by
    /// `viewportCharOffset`.
    pub start: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CursorPosition {
    pub line: usize,
    pub column: usize,
}

/// Maps to: CC `utils/Cursor.ts:1108-1123` `WrappedLine`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WrappedLine {
    /// The row as `wrapAnsi` returns it, before `getWrappedText` trims it.
    text: String,
    /// Where the row starts in the cursor's text (UTF-8 bytes here; CC's
    /// `startOffset` is the same position in UTF-16 units).
    start_offset: usize,
    is_preceded_by_newline: bool,
    ends_with_newline: bool,
}

impl Cursor {
    /// Maps to: `Cursor.fromText(text, columns, offset)`.
    pub fn from_text(text: impl Into<String>, columns: usize, offset: usize) -> Self {
        // CC normalizes via MeasuredText before all cursor operations.
        let text = text.into().nfc().collect::<String>();
        let offset = clamp_byte_offset(&text, offset);
        let source_offset = text[..offset].encode_utf16().count();
        Self {
            text,
            source_offset,
            // CC reserves one terminal column for the cursor cell
            // (`new MeasuredText(text, columns - 1)`); at one column that is a
            // zero width, which `wrapAnsi` leaves unwrapped.
            columns: columns.saturating_sub(1),
            offset,
            wrapped_lines: MeasureCache::default(),
            grapheme_boundaries: MeasureCache::default(),
        }
    }

    /// Maps to: CC `Cursor.ts:162-174` fromText + `MeasuredText` NFC constructor.
    /// JS UTF-16 offset is applied *after* NFC, as a number; normalizing a prefix
    /// would change the source cursor position when text composes across a seam.
    /// A valid insertion can leave the numeric offset inside a surrogate pair
    /// after NFC. Preserve it; only the native byte view projects to scalar start.
    pub fn from_text_utf16(text: impl Into<String>, columns: usize, offset: usize) -> Self {
        let text = text.into().nfc().collect::<String>();
        let source_offset = offset.min(text.encode_utf16().count());
        let offset = utf16_offset_to_byte(&text, source_offset);
        Self {
            text,
            columns: columns.saturating_sub(1),
            offset,
            source_offset,
            wrapped_lines: MeasureCache::default(),
            grapheme_boundaries: MeasureCache::default(),
        }
    }

    /// UTF-16 projection for source callers; ordinary `offset()` stays UTF-8.
    pub fn offset_utf16(&self) -> usize {
        self.source_offset
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn offset(&self) -> usize {
        self.offset
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    pub fn is_at_start(&self) -> bool {
        self.source_offset == 0
    }

    pub fn is_at_end(&self) -> bool {
        // Inside the last character's surrogate pair the byte offset is that
        // character's start, so neither is the end.
        self.offset >= self.text.len()
    }

    /// Maps to: `cursor.left()`, including Image chip hopping.
    pub fn left(&self) -> Self {
        if self.is_at_start() {
            return self.clone();
        }
        if let Some((start, _end)) = self.image_ref_ending_at(self.offset) {
            return self.with_offset(start);
        }
        // Inside a surrogate pair, the pair's own start is before the cursor.
        let inside_pair = self.text[..self.offset].encode_utf16().count() < self.source_offset;
        self.with_offset(self.prev_offset(self.offset + usize::from(inside_pair)))
    }

    /// Maps to: `cursor.right()`, including Image chip hopping.
    pub fn right(&self) -> Self {
        if self.is_at_end() {
            return self.clone();
        }
        if let Some((_start, end)) = self.image_ref_starting_at(self.offset) {
            return self.with_offset(end);
        }
        self.with_offset(self.next_offset(self.offset))
    }

    /// Maps to: CC `Cursor.ts:428-443` `startOfLine()` (visual wrapped line):
    /// at a row's start, the previous row's start; else this row's
    /// (`startOfCurrentLine`, `:414-425`).
    pub fn start_of_line(&self) -> Self {
        let lines = self.wrapped_lines();
        let CursorPosition { line, column } = get_position_from_offset(lines, self.offset);
        if column == 0 && line > 0 {
            return self.with_offset(get_offset_from_position(lines, line - 1, 0));
        }
        self.with_offset(get_offset_from_position(lines, line, 0))
    }

    /// Maps to: CC `Cursor.ts:455-460` `endOfLine()` (visual wrapped line):
    /// the column of the row's width, untrimmed (`getLineLength`, `:1424-1427`).
    pub fn end_of_line(&self) -> Self {
        let lines = self.wrapped_lines();
        let CursorPosition { line, .. } = get_position_from_offset(lines, self.offset);
        let column = get_line(lines, line).map_or(0, |wrapped| string_width(&wrapped.text));
        self.with_offset(get_offset_from_position(lines, line, column))
    }

    /// Maps to: CC `Cursor.ts:353-375` `up()`: the same column on the row
    /// above, or its end when that row (as `getWrappedText` shows it) is
    /// narrower.
    pub fn up(&self) -> Self {
        let lines = self.wrapped_lines();
        let CursorPosition { line, column } = get_position_from_offset(lines, self.offset);
        if line == 0 {
            return self.clone();
        }

        let Some(prev_line) = lines.get(line - 1).map(wrapped_text_of) else {
            return self.clone();
        };

        let prev_line_display_width = string_width(prev_line);
        let column = column.min(prev_line_display_width);
        self.with_offset(get_offset_from_position(lines, line - 1, column))
    }

    /// Maps to: CC `Cursor.ts:377-410` `down()`: the same column on the row
    /// below, or its end when that row is narrower; on the last row the
    /// cursor stays, and the caller decides (prompt history).
    pub fn down(&self) -> Self {
        let lines = self.wrapped_lines();
        let CursorPosition { line, column } = get_position_from_offset(lines, self.offset);
        if line + 1 >= lines.len() {
            return self.clone();
        }

        let Some(next_line) = lines.get(line + 1).map(wrapped_text_of) else {
            return self.clone();
        };

        let next_line_display_width = string_width(next_line);
        let column = column.min(next_line_display_width);
        self.with_offset(get_offset_from_position(lines, line + 1, column))
    }

    /// Maps to: CC `Cursor.ts:511-531` `upLogicalLine()`: the same column,
    /// counted in UTF-16 units from the line start, on the logical line above.
    pub fn up_logical_line(&self) -> Self {
        let current_start = self.find_logical_line_start(self.offset);

        // At first line - stay at beginning.
        if current_start == 0 {
            return self.with_offset(0);
        }

        // Calculate target column position.
        // CC's raw `this.offset - currentStart`: the UTF-16 offset, which NFC
        // can leave inside a surrogate pair, not the byte view's char start.
        let current_column = self.source_offset - self.text[..current_start].encode_utf16().count();

        // Find previous line bounds.
        let prev_line_end = current_start - 1;
        let prev_line_start = self.find_logical_line_start(prev_line_end);

        self.create_cursor_with_column(prev_line_start, prev_line_end, current_column)
    }

    /// Maps to: CC `Cursor.ts:533-553` `downLogicalLine()`: the same UTF-16
    /// column on the logical line below.
    pub fn down_logical_line(&self) -> Self {
        let current_start = self.find_logical_line_start(self.offset);
        let current_end = self.find_logical_line_end(self.offset);

        // At last line - stay at end.
        if current_end >= self.text.len() {
            return self.with_offset(self.text.len());
        }

        // Calculate target column position.
        // CC's raw `this.offset - currentStart`: the UTF-16 offset, which NFC
        // can leave inside a surrogate pair, not the byte view's char start.
        let current_column = self.source_offset - self.text[..current_start].encode_utf16().count();

        // Find next line bounds.
        let next_line_start = current_end + 1;
        let next_line_end = self.find_logical_line_end(next_line_start);

        self.create_cursor_with_column(next_line_start, next_line_end, current_column)
    }

    /// Maps to: CC `Cursor.ts:483-493` `createCursorWithColumn`: the column
    /// clamped to the line's UTF-16 length, then snapped back to a grapheme
    /// boundary so it never lands mid-grapheme.
    fn create_cursor_with_column(
        &self,
        line_start: usize,
        line_end: usize,
        target_column: usize,
    ) -> Self {
        let line_length = self.text[line_start..line_end].encode_utf16().count();
        let clamped_column = target_column.min(line_length);
        let raw_offset =
            line_start + utf16_offset_to_byte(&self.text[line_start..], clamped_column);
        self.with_offset(snap_to_grapheme_boundary(&self.text, raw_offset))
    }

    /// Maps to: `cursor.prevWord()` using Unicode word segmentation.
    pub fn prev_word(&self) -> Self {
        if self.is_at_start() {
            return self.clone();
        }
        self.with_offset(prev_word_start(&self.text, self.source_offset))
    }

    /// Maps to: `cursor.nextWord()` using Unicode word segmentation.
    pub fn next_word(&self) -> Self {
        if self.is_at_end() {
            return self.clone();
        }
        self.with_offset(next_word_start(&self.text, self.source_offset))
    }

    /// Maps to: CC `Cursor.ts:495-497` `endOfLogicalLine`.
    pub fn end_of_logical_line(&self) -> Self {
        self.with_offset(self.find_logical_line_end(self.offset))
    }

    /// Maps to: CC `Cursor.ts:499-501` `startOfLogicalLine`.
    pub fn start_of_logical_line(&self) -> Self {
        self.with_offset(self.find_logical_line_start(self.offset))
    }

    /// Maps to: CC `Cursor.ts:503-509` `firstNonBlankInLogicalLine`: the line
    /// start when the line is blank.
    pub fn first_non_blank_in_logical_line(&self) -> Self {
        let start = self.find_logical_line_start(self.offset);
        let end = self.find_logical_line_end(self.offset);
        let blanks = self.text[start..end]
            .find(|ch: char| !is_js_whitespace(ch))
            .unwrap_or(0);
        self.with_offset(start + blanks)
    }

    /// Past the graphemes from `pos` on that are `kind`.
    fn skip_graphemes(&self, mut pos: usize, kind: fn(&str) -> bool) -> usize {
        while pos < self.text.len() && kind(self.grapheme_at(pos)) {
            pos = self.next_offset(pos);
        }
        pos
    }

    /// Maps to: CC `Cursor.ts:658-689` `nextVimWord`. A vim word is a run of
    /// word characters or a run of punctuation.
    pub fn next_vim_word(&self) -> Self {
        if self.is_at_end() {
            return self.clone();
        }
        let mut pos = self.offset;
        let current_grapheme = self.grapheme_at(pos);
        if is_vim_word_char(current_grapheme) {
            pos = self.skip_graphemes(pos, is_vim_word_char);
        } else if is_vim_punctuation(current_grapheme) {
            pos = self.skip_graphemes(pos, is_vim_punctuation);
        }
        self.with_offset(self.skip_graphemes(pos, is_vim_whitespace))
    }

    /// Maps to: CC `Cursor.ts:691-735` `endOfVimWord`: the last grapheme of
    /// the word after this one, or of this word when the cursor is not on it
    /// yet.
    pub fn end_of_vim_word(&self) -> Self {
        if self.is_at_end() {
            return self.clone();
        }
        let mut pos = self.skip_graphemes(self.next_offset(self.offset), is_vim_whitespace);
        if pos >= self.text.len() {
            return self.with_offset(self.text.len());
        }
        let char_at_pos = self.grapheme_at(pos);
        let kind: fn(&str) -> bool = if is_vim_word_char(char_at_pos) {
            is_vim_word_char
        } else {
            is_vim_punctuation
        };
        loop {
            let next_pos = self.next_offset(pos);
            if next_pos >= self.text.len() || !kind(self.grapheme_at(next_pos)) {
                break;
            }
            pos = next_pos;
        }
        self.with_offset(pos)
    }

    /// Maps to: CC `Cursor.ts:737-772` `prevVimWord`.
    pub fn prev_vim_word(&self) -> Self {
        if self.is_at_start() {
            return self.clone();
        }
        let mut pos = self.prev_offset(self.offset);
        while pos > 0 && is_vim_whitespace(self.grapheme_at(pos)) {
            pos = self.prev_offset(pos);
        }
        // At position 0 with whitespace means no previous word exists, go to
        // start
        let char_at_pos = self.grapheme_at(pos);
        if is_vim_whitespace(char_at_pos) {
            return self.with_offset(0);
        }
        let kind: fn(&str) -> bool = if is_vim_word_char(char_at_pos) {
            is_vim_word_char
        } else {
            is_vim_punctuation
        };
        while pos > 0 {
            let prev_pos = self.prev_offset(pos);
            if !kind(self.grapheme_at(prev_pos)) {
                break;
            }
            pos = prev_pos;
        }
        self.with_offset(pos)
    }

    /// Maps to: CC `Cursor.ts:774-786` `nextWORD`. A WORD is a run of
    /// non-blanks.
    #[allow(non_snake_case)]
    pub fn next_WORD(&self) -> Self {
        let mut next_cursor = self.clone();
        // If we're on a non-whitespace character, move to the next whitespace
        while !next_cursor.is_over_whitespace() && !next_cursor.is_at_end() {
            next_cursor = next_cursor.right();
        }
        // now move to the next non-whitespace character
        while next_cursor.is_over_whitespace() && !next_cursor.is_at_end() {
            next_cursor = next_cursor.right();
        }
        next_cursor
    }

    /// Maps to: CC `Cursor.ts:788-819` `endOfWORD`.
    #[allow(non_snake_case)]
    pub fn end_of_WORD(&self) -> Self {
        let mut cursor = self.clone();
        loop {
            if cursor.is_at_end() {
                return cursor;
            }
            // Check if we're already at the end of a WORD (current character
            // is non-whitespace, but next character is whitespace or we're at
            // the end); if so, move to the next WORD
            let next = cursor.right();
            if cursor.is_over_whitespace() || !(next.is_over_whitespace() || next.is_at_end()) {
                break;
            }
            cursor = next;
        }
        // If we're on a whitespace character, find the next WORD
        if cursor.is_over_whitespace() {
            cursor = cursor.next_WORD();
        }
        // Now move to the end of the current WORD
        while !cursor.right().is_over_whitespace() && !cursor.is_at_end() {
            cursor = cursor.right();
        }
        cursor
    }

    /// Maps to: CC `Cursor.ts:821-843` `prevWORD`.
    #[allow(non_snake_case)]
    pub fn prev_WORD(&self) -> Self {
        let mut cursor = self.clone();
        // if we are already at the beginning of a WORD, step off it
        if cursor.left().is_over_whitespace() {
            cursor = cursor.left();
        }
        // Move left over any whitespace characters
        while cursor.is_over_whitespace() && !cursor.is_at_start() {
            cursor = cursor.left();
        }
        // If we're over a non-whitespace character, move to the start of this
        // WORD
        if !cursor.is_over_whitespace() {
            while !cursor.left().is_over_whitespace() && !cursor.is_at_start() {
                cursor = cursor.left();
            }
        }
        cursor
    }

    /// Maps to: CC `Cursor.ts:1004-1007` `startOfFirstLine`.
    pub fn start_of_first_line(&self) -> Self {
        self.with_offset(0)
    }

    /// Maps to: CC `Cursor.ts:1009-1020` `startOfLastLine`: with one logical
    /// line, `startOfLine`'s wrapped row.
    pub fn start_of_last_line(&self) -> Self {
        match self.text.rfind('\n') {
            None => self.start_of_line(),
            Some(last_newline) => self.with_offset(last_newline + 1),
        }
    }

    /// Maps to: CC `Cursor.ts:1022-1032` `goToLine`: the start of a logical
    /// line, counted from 1.
    pub fn go_to_line(&self, line_number: usize) -> Self {
        let offset = self
            .text
            .match_indices('\n')
            .take(line_number.saturating_sub(1))
            .last()
            .map_or(0, |(newline, _)| newline + 1);
        self.with_offset(offset)
    }

    /// Maps to: CC `Cursor.ts:1062-1105` `findCharacter`: where vim's
    /// `f`/`F`/`t`/`T` go for the `count`th `character`.
    pub fn find_character(
        &self,
        character: &str,
        find_type: FindType,
        count: usize,
    ) -> Option<usize> {
        let mut found = 0;
        let mut is_target = |pos: usize| {
            found += usize::from(self.grapheme_at(pos) == character);
            found == count && self.grapheme_at(pos) == character
        };
        match find_type {
            FindType::Forward | FindType::ForwardTill => {
                let mut pos = self.next_offset(self.offset);
                while pos < self.text.len() {
                    if is_target(pos) {
                        return Some(if find_type == FindType::ForwardTill {
                            self.offset.max(self.prev_offset(pos))
                        } else {
                            pos
                        });
                    }
                    pos = self.next_offset(pos);
                }
            }
            FindType::Backward | FindType::BackwardTill => {
                let mut pos = self.offset;
                while pos > 0 {
                    pos = self.prev_offset(pos);
                    if is_target(pos) {
                        return Some(if find_type == FindType::BackwardTill {
                            self.offset.min(self.next_offset(pos))
                        } else {
                            pos
                        });
                    }
                }
            }
        }
        None
    }

    /// Maps to: CC `Cursor.ts:845-859` modifyText.
    pub fn modify_text(&self, end: &Self, insert: &str) -> Self {
        // Execute JS slice arithmetic in UTF-16 before projecting to String.
        // If the final edit creates an unpaired surrogate, String necessarily
        // renders U+FFFD; its original code unit is not losslessly retained.
        let units: Vec<_> = self.text.encode_utf16().collect();
        let mut edited = units[..self.source_offset].to_vec();
        edited.extend(insert.encode_utf16());
        edited.extend_from_slice(&units[end.source_offset.min(units.len())..]);
        let text = String::from_utf16_lossy(&edited);
        let offset = self.offset_utf16() + insert.nfc().collect::<String>().encode_utf16().count();
        Self::from_text_utf16(text, self.columns + 1, offset)
    }

    /// Maps to: CC `Cursor.ts:861-864` insert.
    pub fn insert(&self, insert: &str) -> Self {
        self.modify_text(self, insert)
    }

    /// Maps to: `cursor.del()`.
    pub fn del(&self) -> Self {
        if self.is_at_end() {
            return self.clone();
        }
        self.modify_text(&self.right(), "")
    }

    /// Maps to: `cursor.backspace()`.
    pub fn backspace(&self) -> Self {
        if self.is_at_start() {
            return self.clone();
        }
        self.left().modify_text(self, "")
    }

    /// Maps to: `cursor.deleteTokenBefore() ?? cursor.backspace()` consumers.
    pub fn delete_token_before(&self) -> Option<Self> {
        // Cursor at Image chip start is the "selected" state — delete chip forward.
        if let Some((_start, end)) = self.image_ref_starting_at(self.offset) {
            let end = if self.text[end..].starts_with(' ') {
                next_boundary(&self.text, end)
            } else {
                end
            };
            return Some(self.replace_range(self.offset, end, ""));
        }

        if self.is_at_start() {
            return None;
        }

        // Only trigger token deletion at token boundary.
        if self
            .text
            .get(self.offset..)
            .and_then(|s| s.chars().next())
            .is_some_and(|ch| !ch.is_whitespace())
        {
            return None;
        }

        let before = &self.text[..self.offset];
        let captures = token_before_re().captures(before)?;
        let whole = captures.get(0)?;
        let leading_len = captures.get(1).map(|m| m.as_str().len()).unwrap_or(0);
        let start = whole.start() + leading_len;
        Some(self.replace_range(start, self.offset, ""))
    }

    /// Maps to: `cursor.deleteToLineStart()`.
    pub fn delete_to_line_start(&self) -> KillEdit {
        if self.source_offset > 0
            && self.text.encode_utf16().nth(self.source_offset - 1) == Some(u16::from(b'\n'))
        {
            return KillEdit {
                cursor: self.left().modify_text(self, ""),
                killed: "\n".into(),
            };
        }

        let start = self.start_of_line();
        let units: Vec<_> = self.text.encode_utf16().collect();
        let killed = String::from_utf16_lossy(&units[start.source_offset..self.source_offset]);
        KillEdit {
            cursor: start.modify_text(self, ""),
            killed,
        }
    }

    /// Maps to: `cursor.deleteToLineEnd()`.
    pub fn delete_to_line_end(&self) -> KillEdit {
        let end = if self.text.encode_utf16().nth(self.source_offset) == Some(u16::from(b'\n')) {
            next_boundary(&self.text, self.offset)
        } else {
            self.end_of_line().offset
        };
        let end = self.with_offset(end);
        let units: Vec<_> = self.text.encode_utf16().collect();
        let killed = String::from_utf16_lossy(&units[self.source_offset..end.source_offset]);
        KillEdit {
            cursor: self.modify_text(&end, ""),
            killed,
        }
    }

    /// Maps to: `cursor.deleteWordBefore()`.
    pub fn delete_word_before(&self) -> KillEdit {
        if self.is_at_start() {
            return KillEdit {
                cursor: self.clone(),
                killed: String::new(),
            };
        }
        let start = self.snap_out_of_image_ref(self.prev_word().offset, SnapToward::Start);
        let start_cursor = self.with_offset(start);
        let units: Vec<_> = self.text.encode_utf16().collect();
        let killed =
            String::from_utf16_lossy(&units[start_cursor.source_offset..self.source_offset]);
        KillEdit {
            cursor: start_cursor.modify_text(self, ""),
            killed,
        }
    }

    /// Maps to: `cursor.deleteWordAfter()`.
    pub fn delete_word_after(&self) -> Self {
        if self.is_at_end() {
            return self.clone();
        }
        let end = self.snap_out_of_image_ref(self.next_word().offset, SnapToward::End);
        self.modify_text(&self.with_offset(end), "")
    }

    /// Maps to: CC `hooks/useTextInput.ts:198-207` yank (native Cursor adapter).
    pub fn yank(&self) -> Self {
        let text = get_last_kill();
        if text.is_empty() {
            return self.clone();
        }
        let start = self.offset_utf16();
        let cursor = self.insert(&text);
        record_yank(start, text.encode_utf16().count());
        cursor
    }

    /// Maps to: CC `hooks/useTextInput.ts:209-222` handleYankPop (native adapter).
    pub fn yank_pop(&self) -> Self {
        let Some((replacement, start, len)) = yank_pop() else {
            return self.clone();
        };
        // Maps to: CC hooks/useTextInput.ts:209-222 handleYankPop. The ring
        // records raw UTF-16 lengths; only Cursor::from_text_utf16 applies NFC.
        let units: Vec<_> = self.text.encode_utf16().collect();
        let mut edited = units[..start.min(units.len())].to_vec();
        edited.extend(replacement.encode_utf16());
        edited.extend_from_slice(&units[start.saturating_add(len).min(units.len())..]);
        let text = String::from_utf16_lossy(&edited);
        let replacement_len = replacement.encode_utf16().count();
        update_yank_len(replacement_len);
        Self::from_text_utf16(text, self.columns + 1, start + replacement_len)
    }

    pub fn kill_to_line_start(&self) -> Self {
        let edit = self.delete_to_line_start();
        push_to_kill_ring(edit.killed, KillDirection::Prepend);
        edit.cursor
    }

    pub fn kill_to_line_end(&self) -> Self {
        let edit = self.delete_to_line_end();
        push_to_kill_ring(edit.killed, KillDirection::Append);
        edit.cursor
    }

    pub fn kill_word_before(&self) -> Self {
        let edit = self.delete_word_before();
        push_to_kill_ring(edit.killed, KillDirection::Prepend);
        edit.cursor
    }

    /// Maps to: CC `Cursor.ts:1046-1048` `getPosition()` —
    /// `measuredText.getPositionFromOffset(this.offset)`.
    pub fn get_position(&self) -> CursorPosition {
        get_position_from_offset(&self.wrapped_lines(), self.offset)
    }

    /// Maps to: CC `Cursor.ts:172-184` `getViewportStartLine`.
    pub fn get_viewport_start_line(&self, max_visible_lines: Option<usize>) -> usize {
        let lines = self.wrapped_lines();
        let CursorPosition { line, .. } = get_position_from_offset(lines, self.offset);
        viewport_range(lines.len(), line, max_visible_lines).0
    }

    /// Maps to: CC `Cursor.ts:186-191` `getViewportCharOffset` (a byte offset
    /// here).
    pub fn get_viewport_char_offset(&self, max_visible_lines: Option<usize>) -> usize {
        let start_line = self.get_viewport_start_line(max_visible_lines);
        if start_line == 0 {
            return 0;
        }
        self.wrapped_lines()
            .get(start_line)
            .map_or(0, |line| line.start_offset)
    }

    /// Maps to: CC `Cursor.ts:193-201` `getViewportCharEnd` (a byte offset
    /// here).
    pub fn get_viewport_char_end(&self, max_visible_lines: Option<usize>) -> usize {
        let start_line = self.get_viewport_start_line(max_visible_lines);
        let all_lines = self.wrapped_lines();
        let Some(max_visible) = max_visible_lines.filter(|n| *n > 0) else {
            return self.text.len();
        };
        let end_line = (start_line + max_visible).min(all_lines.len());
        if end_line >= all_lines.len() {
            return self.text.len();
        }
        all_lines
            .get(end_line)
            .map_or(self.text.len(), |line| line.start_offset)
    }

    /// Render with a synthetic cursor cell. Maps to `cursor.render(...)` in CC,
    /// but returns structured line segments so iocraft can style the cursor cell.
    ///
    /// A non-empty `mask` hides the text as CC's `Cursor.ts:224-240` does: the
    /// last line keeps its trailing 6 graphemes, so the user can confirm what
    /// they pasted, and earlier wrapped lines are masked whole, so a narrow
    /// terminal does not leak the start of a token; other lines are trimmed
    /// (`:242`) and the cursor falls on the masked text by display width
    /// (`:250-269`).
    ///
    /// `cursor_char` is CC's `cursorChar` (`' '` while the cursor shows, `''`
    /// otherwise — `TextInput.tsx:119`, `VimTextInput.tsx:34`): the cell a
    /// cursor past the line's last grapheme falls on.
    pub fn render_lines(
        &self,
        cursor_char: &str,
        max_visible_lines: Option<usize>,
        mask: &str,
    ) -> Vec<RenderedLine> {
        let lines = self.wrapped_lines();
        let CursorPosition { line, column } = get_position_from_offset(lines, self.offset);
        let all_lines = get_wrapped_text(lines);
        let (start_line, end_line) = viewport_range(all_lines.len(), line, max_visible_lines);

        // Each visible row's UTF-16 start in the text, counted from the
        // previous one. A start can go back: around a `\r\n` (which `wrapAnsi`
        // reads as `\n`) or a lone `\r`, a blank row finds the first `\n` from
        // `lastNewLinePos + 1` (`"ab\r\ncd\r\n\r\nef"` starts `[0, 4, 3, 10]`,
        // as in CC).
        let mut counted = (0, 0);
        let mut start_of = |wrapped: &WrappedLine| {
            let (byte, utf16) = counted;
            let start = wrapped.start_offset;
            let units = if start >= byte {
                utf16 + self.text[byte..start].encode_utf16().count()
            } else {
                utf16 - self.text[start..byte].encode_utf16().count()
            };
            counted = (start, units);
            units
        };

        all_lines[start_line..end_line]
            .iter()
            .enumerate()
            .map(|(i, text)| {
                let current_line = i + start_line;
                let start = start_of(&lines[current_line]);
                let display_text = if mask.is_empty() {
                    text.clone()
                } else {
                    masked_line(text, mask, current_line + 1 == all_lines.len())
                };
                // Looking for the line with the cursor.
                if line != current_line {
                    return RenderedLine {
                        before: display_text.js_trim_end().to_string(),
                        cursor: String::new(),
                        after: String::new(),
                        start,
                    };
                }
                RenderedLine {
                    start,
                    ..split_at_column(&display_text, column, cursor_char)
                }
            })
            .collect()
    }

    pub(crate) fn with_offset(&self, offset: usize) -> Self {
        // The same text (already NFC) and width: CC's `new Cursor(
        // this.measuredText, offset)` keeps its `MeasuredText`.
        let offset = clamp_byte_offset(&self.text, offset);
        Self {
            offset,
            source_offset: self.text[..offset].encode_utf16().count(),
            ..self.clone()
        }
    }

    /// Maps to: CC `Cursor.ts:1150-1160` `getGraphemeBoundaries`.
    fn grapheme_boundaries(&self) -> &[usize] {
        self.grapheme_boundaries
            .0
            .get_or_init(|| grapheme_boundaries(&self.text))
    }

    /// Maps to: CC `Cursor.ts:1496-1501` `nextOffset`: the first grapheme
    /// boundary past `offset`.
    pub(crate) fn next_offset(&self, offset: usize) -> usize {
        let boundaries = self.grapheme_boundaries();
        let next = boundaries.partition_point(|boundary| *boundary <= offset);
        boundaries.get(next).copied().unwrap_or(self.text.len())
    }

    /// Maps to: CC `Cursor.ts:1503-1510` `prevOffset`: the last grapheme
    /// boundary before `offset`.
    pub(crate) fn prev_offset(&self, offset: usize) -> usize {
        let boundaries = self.grapheme_boundaries();
        let past = boundaries.partition_point(|boundary| *boundary < offset);
        past.checked_sub(1).map_or(0, |prev| boundaries[prev])
    }

    /// Maps to: CC `Cursor.ts:980-984` `graphemeAt`.
    fn grapheme_at(&self, pos: usize) -> &str {
        &self.text[pos.min(self.text.len())..self.next_offset(pos)]
    }

    /// Maps to: CC `Cursor.ts:986-989` `isOverWhitespace`.
    fn is_over_whitespace(&self) -> bool {
        self.text[self.offset..].starts_with(is_js_whitespace)
    }

    fn replace_range(&self, start: usize, end: usize, replacement: &str) -> Self {
        self.with_offset(start)
            .modify_text(&self.with_offset(end), replacement)
    }

    /// Maps to: CC `MeasuredText.wrappedLines` (`Cursor.ts:1143-1148`):
    /// measured once, then cached.
    fn wrapped_lines(&self) -> &[WrappedLine] {
        self.wrapped_lines
            .0
            .get_or_init(|| measure_wrapped_text(&self.text, self.columns))
    }

    fn find_logical_line_start(&self, from_offset: usize) -> usize {
        let from_offset = clamp_cursor(&self.text, from_offset);
        self.text[..from_offset]
            .rfind('\n')
            .map(|idx| idx + 1)
            .unwrap_or(0)
    }

    fn find_logical_line_end(&self, from_offset: usize) -> usize {
        let from_offset = clamp_cursor(&self.text, from_offset);
        self.text[from_offset..]
            .find('\n')
            .map(|idx| from_offset + idx)
            .unwrap_or(self.text.len())
    }

    fn image_ref_ending_at(&self, offset: usize) -> Option<(usize, usize)> {
        let prefix = self.text.get(..offset)?;
        image_ref_re()
            .find_iter(prefix)
            .find_map(|m| (m.end() == offset).then_some((m.start(), m.end())))
    }

    fn image_ref_starting_at(&self, offset: usize) -> Option<(usize, usize)> {
        // The prefix first: the search below goes on through the whole rest.
        let suffix = self
            .text
            .get(offset..)
            .filter(|suffix| suffix.starts_with("[Image #"))?;
        image_ref_re()
            .find(suffix)
            .and_then(|m| (m.start() == 0).then_some((offset, offset + m.end())))
    }

    /// Maps to: CC `Cursor.ts:340-351` `snapOutOfImageRef`.
    pub(crate) fn snap_out_of_image_ref(&self, offset: usize, toward: SnapToward) -> usize {
        for m in image_ref_re().find_iter(&self.text) {
            if offset > m.start() && offset < m.end() {
                return match toward {
                    SnapToward::Start => m.start(),
                    SnapToward::End => m.end(),
                };
            }
        }
        offset
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SnapToward {
    Start,
    End,
}

fn viewport_range(total: usize, cursor_line: usize, max_visible: Option<usize>) -> (usize, usize) {
    let Some(max_visible) = max_visible.filter(|n| *n > 0) else {
        return (0, total);
    };
    if total <= max_visible {
        return (0, total);
    }
    let half = max_visible / 2;
    let mut start = cursor_line.saturating_sub(half);
    let end = (start + max_visible).min(total);
    if end - start < max_visible {
        start = end.saturating_sub(max_visible);
    }
    (start, end)
}

/// CC `stringWidth` (`ink/stringWidth.ts`), which `Cursor` and `MeasuredText`
/// measure with: escapes stripped, controls (tabs too) zero wide.
fn string_width(text: &str) -> usize {
    iocraft::string_width(text)
}

/// Maps to: CC `MeasuredText.measureWrappedText` (`Cursor.ts:1293-1369`):
/// `wrapAnsi(text, columns, { hard: true, trim: false })` — word wrap, a
/// break's space left at the row's end — then each row found again in the
/// text (`indexOf` from the previous row's end) for its start; a blank row is
/// the next newline after the last one found.
fn measure_wrapped_text(text: &str, columns: usize) -> Vec<WrappedLine> {
    let wrapped_text = iocraft::wrap_ansi(
        text,
        columns,
        iocraft::WrapAnsiOptions {
            hard: true,
            word_wrap: true,
            trim: false,
        },
    );

    let mut wrapped_lines = Vec::new();
    let mut search_offset = 0;
    // CC's `lastNewLinePos`, its `-1` as `None`.
    let mut last_new_line_pos: Option<usize> = None;

    for (i, line_text) in wrapped_text.split('\n').enumerate() {
        let is_preceded_by_newline = |start_offset: usize| {
            i == 0 || (start_offset > 0 && text.as_bytes()[start_offset - 1] == b'\n')
        };

        if line_text.is_empty() {
            // For blank lines, find the next newline character after the last
            // one.
            let from = last_new_line_pos.map_or(0, |pos| pos + 1);
            last_new_line_pos = text
                .get(from..)
                .and_then(|rest| rest.find('\n'))
                .map(|pos| from + pos);

            match last_new_line_pos {
                Some(start_offset) => wrapped_lines.push(WrappedLine {
                    text: String::new(),
                    start_offset,
                    is_preceded_by_newline: is_preceded_by_newline(start_offset),
                    ends_with_newline: true,
                }),
                // If we can't find another newline, this must be the end of
                // text.
                None => wrapped_lines.push(WrappedLine {
                    text: String::new(),
                    start_offset: text.len(),
                    is_preceded_by_newline: is_preceded_by_newline(text.len()),
                    ends_with_newline: false,
                }),
            }
        } else {
            // For non-blank lines, find the text in the text. CC throws when
            // it is missing ("Failed to find wrapped line in text" — only an
            // escape `wrapAnsi` re-opens can do it); the row stays at the
            // search offset here.
            let start_offset = text
                .get(search_offset..)
                .and_then(|rest| rest.find(line_text))
                .map_or(search_offset, |pos| search_offset + pos);

            // A found row ends on a char boundary already; the clamp only
            // guards the not-found fallback.
            search_offset = clamp_byte_offset(text, start_offset + line_text.len());

            // Check if this line ends with a newline in the text.
            let potential_newline_pos = start_offset + line_text.len();
            let ends_with_newline = potential_newline_pos < text.len()
                && text.as_bytes()[potential_newline_pos] == b'\n';

            if ends_with_newline {
                last_new_line_pos = Some(potential_newline_pos);
            }

            wrapped_lines.push(WrappedLine {
                text: line_text.to_string(),
                start_offset,
                is_preceded_by_newline: is_preceded_by_newline(start_offset),
                ends_with_newline,
            });
        }
    }

    wrapped_lines
}

/// Maps to: CC `MeasuredText.getWrappedText` (`Cursor.ts:1371-1375`): a
/// soft-wrapped row without its leading whitespace.
fn get_wrapped_text(lines: &[WrappedLine]) -> Vec<String> {
    lines
        .iter()
        .map(|line| wrapped_text_of(line).to_string())
        .collect()
}

/// One row of [`get_wrapped_text`].
fn wrapped_text_of(line: &WrappedLine) -> &str {
    if line.is_preceded_by_newline {
        &line.text
    } else {
        line.text.js_trim_start()
    }
}

/// Maps to: CC `MeasuredText.getLine` (`Cursor.ts:1381-1384`): the row,
/// clamped to the rows there are.
fn get_line(lines: &[WrappedLine], line: usize) -> Option<&WrappedLine> {
    lines.get(line.min(lines.len().saturating_sub(1)))
}

/// Maps to: CC `MeasuredText.getOffsetFromPosition` (`Cursor.ts:1386-1422`).
fn get_offset_from_position(lines: &[WrappedLine], line: usize, column: usize) -> usize {
    let Some(wrapped_line) = get_line(lines, line) else {
        return 0;
    };

    // Handle blank lines specially.
    if wrapped_line.text.is_empty() && wrapped_line.ends_with_newline {
        return wrapped_line.start_offset;
    }

    // Account for leading whitespace. CC adds its length in UTF-16 units to
    // the display column.
    let leading_whitespace = if wrapped_line.is_preceded_by_newline {
        0
    } else {
        let trimmed = wrapped_line.text.js_trim_start();
        wrapped_line.text[..wrapped_line.text.len() - trimmed.len()]
            .encode_utf16()
            .count()
    };

    // Convert display column to string index.
    let display_column_with_leading = column + leading_whitespace;
    let string_index =
        display_width_to_string_index(&wrapped_line.text, display_column_with_leading);

    // Calculate the actual offset.
    let offset = wrapped_line.start_offset + string_index;

    // For normal lines.
    let line_end = wrapped_line.start_offset + wrapped_line.text.len();

    // Don't allow going past the end of the current line into the next line
    // unless we're at the very end of the text.
    let mut max_offset = line_end;
    let line_display_width = string_width(&wrapped_line.text);
    if wrapped_line.ends_with_newline && column > line_display_width {
        // Allow positioning after the newline.
        max_offset = line_end + 1;
    }

    offset.min(max_offset)
}

/// Maps to: CC `MeasuredText.getPositionFromOffset` (`Cursor.ts:1429-1481`).
fn get_position_from_offset(lines: &[WrappedLine], offset: usize) -> CursorPosition {
    for (line, current_line) in lines.iter().enumerate() {
        let next_line = lines.get(line + 1);
        if offset >= current_line.start_offset
            && next_line.is_none_or(|next_line| offset < next_line.start_offset)
        {
            // Calculate string position within the line.
            let string_pos_in_line = offset - current_line.start_offset;

            // Handle leading whitespace for wrapped lines.
            let display_column = if current_line.is_preceded_by_newline {
                // For lines preceded by newline, calculate display width
                // directly.
                string_index_to_display_width(&current_line.text, string_pos_in_line)
            } else {
                // For wrapped lines, we need to account for trimmed
                // whitespace.
                let trimmed_text = current_line.text.js_trim_start();
                let leading_whitespace = current_line.text.len() - trimmed_text.len();
                if string_pos_in_line < leading_whitespace {
                    // Cursor is in the trimmed whitespace area, position at
                    // start.
                    0
                } else {
                    // Calculate display width from the trimmed text.
                    string_index_to_display_width(
                        trimmed_text,
                        string_pos_in_line - leading_whitespace,
                    )
                }
            };

            return CursorPosition {
                line,
                column: display_column,
            };
        }
    }

    // If we're past the last character, return the end of the last line.
    let line = lines.len().saturating_sub(1);
    CursorPosition {
        line,
        column: lines.get(line).map_or(0, |last| string_width(&last.text)),
    }
}

/// Maps to: CC `MeasuredText.stringIndexToDisplayWidth` (`Cursor.ts:1233-1237`).
fn string_index_to_display_width(text: &str, index: usize) -> usize {
    if index == 0 {
        return 0;
    }
    match text.get(..index) {
        Some(prefix) if index < text.len() => string_width(prefix),
        _ => string_width(text),
    }
}

/// Maps to: CC `MeasuredText.displayWidthToStringIndex` (`Cursor.ts:1240-1267`):
/// the end of the last grapheme that fits within `target_width`.
fn display_width_to_string_index(text: &str, target_width: usize) -> usize {
    if target_width == 0 || text.is_empty() {
        return 0;
    }

    let mut current_width = 0;
    let mut current_offset = 0;

    for segment in get_grapheme_segmenter().segment(text) {
        let segment_width = string_width(segment.segment);

        if current_width + segment_width > target_width {
            break;
        }

        current_width += segment_width;
        current_offset = segment.index + segment.segment.len();
    }

    current_offset
}

/// Maps to: CC `utils/Cursor.ts:224-240` — a wrapped line as the mask shows
/// it: the last line keeps its trailing 6 graphemes, the others are masked
/// whole.
fn masked_line(text: &str, mask: &str, is_last_line: bool) -> String {
    let graphemes = get_grapheme_segmenter().segment(text);
    if !is_last_line {
        return mask.repeat(graphemes.len());
    }
    let visible_count = graphemes.len().min(6);
    let mask_count = graphemes.len() - visible_count;
    let split_offset = if graphemes.len() > visible_count {
        graphemes[mask_count].index
    } else {
        0
    };
    format!("{}{}", mask.repeat(mask_count), &text[split_offset..])
}

/// Maps to: CC `utils/Cursor.ts:250-269` — the cursor line split in one pass
/// over its graphemes, the cursor falling on the first one that reaches past
/// the cursor's display column, or on the cursor character when none does;
/// what follows the cursor is trimmed (`:295`). The caller sets `start`.
fn split_at_column(display: &str, column: usize, cursor_char: &str) -> RenderedLine {
    let mut before = String::new();
    let mut at_cursor = None;
    let mut after = String::new();
    let mut current_width = 0;
    for segment in get_grapheme_segmenter().segment(display) {
        if at_cursor.is_some() {
            after.push_str(segment.segment);
            continue;
        }
        let next_width = current_width + string_width(segment.segment);
        if next_width > column {
            at_cursor = Some(segment.segment.to_string());
        } else {
            current_width = next_width;
            before.push_str(segment.segment);
        }
    }
    RenderedLine {
        before,
        cursor: at_cursor.unwrap_or_else(|| cursor_char.to_string()),
        after: after.js_trim_end().to_string(),
        start: 0,
    }
}

/// Native UTF-16 → UTF-8 index carrier. It does not normalize text or segment it.
pub fn utf16_offset_to_byte(text: &str, offset: usize) -> usize {
    let mut units = 0;
    for (byte, character) in text.char_indices() {
        if units + character.len_utf16() > offset {
            return byte;
        }
        units += character.len_utf16();
    }
    text.len()
}

fn clamp_byte_offset(text: &str, cursor: usize) -> usize {
    let mut cursor = cursor.min(text.len());
    while cursor > 0 && !text.is_char_boundary(cursor) {
        cursor -= 1;
    }
    cursor
}

pub fn clamp_cursor(text: &str, cursor: usize) -> usize {
    snap_to_grapheme_boundary(text, clamp_byte_offset(text, cursor))
}

fn grapheme_boundaries(text: &str) -> Vec<usize> {
    let mut boundaries = get_grapheme_segmenter()
        .segment(text)
        .into_iter()
        .map(|segment| segment.index)
        .collect::<Vec<_>>();
    if boundaries.first().copied() != Some(0) {
        boundaries.insert(0, 0);
    }
    if boundaries.last().copied() != Some(text.len()) {
        boundaries.push(text.len());
    }
    boundaries
}

fn snap_to_grapheme_boundary(text: &str, cursor: usize) -> usize {
    if cursor == 0 || cursor >= text.len() {
        return cursor.min(text.len());
    }
    grapheme_boundaries(text)
        .into_iter()
        .take_while(|boundary| *boundary <= cursor)
        .last()
        .unwrap_or(0)
}

fn next_boundary(text: &str, cursor: usize) -> usize {
    let cursor = clamp_byte_offset(text, cursor);
    if cursor >= text.len() {
        return text.len();
    }
    grapheme_boundaries(text)
        .into_iter()
        .find(|boundary| *boundary > cursor)
        .unwrap_or(text.len())
}

fn word_ranges(text: &str) -> Vec<(usize, usize)> {
    // Maps to: CC Cursor.ts:1173-1188 MeasuredText.getWordBoundaries,
    // consumed by nextWord/prevWord. The native adapter only projects offsets.
    get_word_segmenter()
        .segment(text)
        .into_iter()
        .filter(|segment| segment.is_word_like.unwrap_or(false))
        .map(|segment| (segment.index, segment.index + segment.segment.len()))
        .collect()
}

fn prev_word_start(text: &str, cursor: usize) -> usize {
    if cursor == 0 {
        return 0;
    }
    let mut candidate = 0;
    for (start, end) in word_ranges(text) {
        let start_units = text[..start].encode_utf16().count();
        let end_units = text[..end].encode_utf16().count();
        if start_units < cursor {
            if cursor > start_units && cursor <= end_units {
                return start;
            }
            candidate = start;
        } else {
            break;
        }
    }
    candidate
}

fn next_word_start(text: &str, cursor: usize) -> usize {
    if cursor >= text.encode_utf16().count() {
        return text.len();
    }
    for (start, _) in word_ranges(text) {
        if text[..start].encode_utf16().count() > cursor {
            return start;
        }
    }
    text.len()
}

fn image_ref_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[Image #\d+\]").expect("valid image ref regex"))
}

fn token_before_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(^|\s)\[(Pasted text #\d+(?: \+\d+ lines)?|Image #\d+|\.\.\.Truncated text #\d+ \+\d+ lines\.\.\.)\]$",
        )
        .expect("valid token ref regex")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::kill_ring::clear_kill_ring_for_tests;

    #[test]
    fn word_navigation_uses_utf8_boundaries() {
        let text = "你好 world";
        let c = Cursor::from_text(text, 80, text.len()).prev_word();
        assert_eq!(&text[c.offset()..], "world");
    }

    #[test]
    fn grapheme_movement_keeps_emoji_family_together() {
        let text = "a👨‍👩‍👧‍👦b";
        let c = Cursor::from_text(text, 80, text.len()).left().left();
        assert_eq!(&text[c.offset()..], "👨‍👩‍👧‍👦b");
    }
    #[test]
    fn word_movement_and_deletion_match_bun_oracle_with_accepted_icu78_differences() {
        // Bun source run: all previous oracle offsets retained, plus raw
        // input length. Cursor.ts nextWord/prevWord/deleteWordBefore/After;
        // .test/system-icu-0912/bun-oracle.json replaces the Node77 oracle.
        // UTF-16 expected indices remain in their original units.
        // User-accepted 2026-09-13: colon word editing and four Khmer
        // grapheme steps use fixed native ICU78 results; all other rows
        // remain Bun results. Original oracle is retained in research/.
        type Operation<'a> = (
            usize,
            usize,
            usize,
            usize,
            &'a str,
            &'a str,
            usize,
            &'a str,
            usize,
            usize,
        );
        let cases: &[(&str, &[Operation<'_>])] = &[
            ("", &[(0, 0, 0, 0, "", "", 0, "", 0, 0)]),
            (
                "你好 世界",
                &[
                    (0, 3, 0, 0, "你好 世界", "", 0, "世界", 0, 1),
                    (1, 3, 0, 0, "好 世界", "你", 1, "你世界", 0, 2),
                    (2, 3, 0, 0, " 世界", "你好", 2, "你好世界", 1, 3),
                    (3, 5, 0, 0, "世界", "你好 ", 3, "你好 ", 2, 4),
                    (4, 5, 3, 3, "你好 界", "世", 4, "你好 世", 3, 5),
                    (5, 5, 3, 3, "你好 ", "世界", 5, "你好 世界", 4, 5),
                ],
            ),
            (
                "你好世界",
                &[
                    (0, 2, 0, 0, "你好世界", "", 0, "世界", 0, 1),
                    (1, 2, 0, 0, "好世界", "你", 1, "你世界", 0, 2),
                    (2, 4, 0, 0, "世界", "你好", 2, "你好", 1, 3),
                    (3, 4, 2, 2, "你好界", "世", 3, "你好世", 2, 4),
                    (4, 4, 2, 2, "你好", "世界", 4, "你好世界", 3, 4),
                ],
            ),
            (
                "私は学生です",
                &[
                    (0, 1, 0, 0, "私は学生です", "", 0, "は学生です", 0, 1),
                    (1, 2, 0, 0, "は学生です", "私", 1, "私学生です", 0, 2),
                    (2, 4, 1, 1, "私学生です", "は", 2, "私はです", 1, 3),
                    (3, 4, 2, 2, "私は生です", "学", 3, "私は学です", 2, 4),
                    (4, 6, 2, 2, "私はです", "学生", 4, "私は学生", 3, 5),
                    (5, 6, 4, 4, "私は学生す", "で", 5, "私は学生で", 4, 6),
                    (6, 6, 4, 4, "私は学生", "です", 6, "私は学生です", 5, 6),
                ],
            ),
            (
                "こんにちは世界",
                &[
                    (0, 5, 0, 0, "こんにちは世界", "", 0, "世界", 0, 1),
                    (1, 5, 0, 0, "んにちは世界", "こ", 1, "こ世界", 0, 2),
                    (2, 5, 0, 0, "にちは世界", "こん", 2, "こん世界", 1, 3),
                    (3, 5, 0, 0, "ちは世界", "こんに", 3, "こんに世界", 2, 4),
                    (4, 5, 0, 0, "は世界", "こんにち", 4, "こんにち世界", 3, 5),
                    (5, 7, 0, 0, "世界", "こんにちは", 5, "こんにちは", 4, 6),
                    (6, 7, 5, 5, "こんにちは界", "世", 6, "こんにちは世", 5, 7),
                    (7, 7, 5, 5, "こんにちは", "世界", 7, "こんにちは世界", 6, 7),
                ],
            ),
            (
                "안녕하세요 세계",
                &[
                    (0, 6, 0, 0, "안녕하세요 세계", "", 0, "세계", 0, 1),
                    (1, 6, 0, 0, "녕하세요 세계", "안", 1, "안세계", 0, 2),
                    (2, 6, 0, 0, "하세요 세계", "안녕", 2, "안녕세계", 1, 3),
                    (3, 6, 0, 0, "세요 세계", "안녕하", 3, "안녕하세계", 2, 4),
                    (4, 6, 0, 0, "요 세계", "안녕하세", 4, "안녕하세세계", 3, 5),
                    (5, 6, 0, 0, " 세계", "안녕하세요", 5, "안녕하세요세계", 4, 6),
                    (6, 8, 0, 0, "세계", "안녕하세요 ", 6, "안녕하세요 ", 5, 7),
                    (7, 8, 6, 6, "안녕하세요 계", "세", 7, "안녕하세요 세", 6, 8),
                    (
                        8,
                        8,
                        6,
                        6,
                        "안녕하세요 ",
                        "세계",
                        8,
                        "안녕하세요 세계",
                        7,
                        8,
                    ),
                ],
            ),
            (
                "alpha-beta",
                &[
                    (0, 6, 0, 0, "alpha-beta", "", 0, "beta", 0, 1),
                    (1, 6, 0, 0, "lpha-beta", "a", 1, "abeta", 0, 2),
                    (2, 6, 0, 0, "pha-beta", "al", 2, "albeta", 1, 3),
                    (3, 6, 0, 0, "ha-beta", "alp", 3, "alpbeta", 2, 4),
                    (4, 6, 0, 0, "a-beta", "alph", 4, "alphbeta", 3, 5),
                    (5, 6, 0, 0, "-beta", "alpha", 5, "alphabeta", 4, 6),
                    (6, 10, 0, 0, "beta", "alpha-", 6, "alpha-", 5, 7),
                    (7, 10, 6, 6, "alpha-eta", "b", 7, "alpha-b", 6, 8),
                    (8, 10, 6, 6, "alpha-ta", "be", 8, "alpha-be", 7, 9),
                    (9, 10, 6, 6, "alpha-a", "bet", 9, "alpha-bet", 8, 10),
                    (10, 10, 6, 6, "alpha-", "beta", 10, "alpha-beta", 9, 10),
                ],
            ),
            // Accepted ICU78: one word, so next/previous target 11/0.
            // Bun/ICU74 splits at the colon (next 6, previous 6 in world).
            (
                "hello:world",
                &[
                    (0, 11, 0, 0, "hello:world", "", 0, "", 0, 1),
                    (1, 11, 0, 0, "ello:world", "h", 1, "h", 0, 2),
                    (2, 11, 0, 0, "llo:world", "he", 2, "he", 1, 3),
                    (3, 11, 0, 0, "lo:world", "hel", 3, "hel", 2, 4),
                    (4, 11, 0, 0, "o:world", "hell", 4, "hell", 3, 5),
                    (5, 11, 0, 0, ":world", "hello", 5, "hello", 4, 6),
                    (6, 11, 0, 0, "world", "hello:", 6, "hello:", 5, 7),
                    (7, 11, 0, 0, "orld", "hello:w", 7, "hello:w", 6, 8),
                    (8, 11, 0, 0, "rld", "hello:wo", 8, "hello:wo", 7, 9),
                    (9, 11, 0, 0, "ld", "hello:wor", 9, "hello:wor", 8, 10),
                    (10, 11, 0, 0, "d", "hello:worl", 10, "hello:worl", 9, 11),
                    (11, 11, 0, 0, "", "hello:world", 11, "hello:world", 10, 11),
                ],
            ),
            (
                "can't foo_bar 3.14",
                &[
                    (
                        0,
                        6,
                        0,
                        0,
                        "can't foo_bar 3.14",
                        "",
                        0,
                        "foo_bar 3.14",
                        0,
                        1,
                    ),
                    (
                        1,
                        6,
                        0,
                        0,
                        "an't foo_bar 3.14",
                        "c",
                        1,
                        "cfoo_bar 3.14",
                        0,
                        2,
                    ),
                    (
                        2,
                        6,
                        0,
                        0,
                        "n't foo_bar 3.14",
                        "ca",
                        2,
                        "cafoo_bar 3.14",
                        1,
                        3,
                    ),
                    (
                        3,
                        6,
                        0,
                        0,
                        "'t foo_bar 3.14",
                        "can",
                        3,
                        "canfoo_bar 3.14",
                        2,
                        4,
                    ),
                    (
                        4,
                        6,
                        0,
                        0,
                        "t foo_bar 3.14",
                        "can'",
                        4,
                        "can'foo_bar 3.14",
                        3,
                        5,
                    ),
                    (
                        5,
                        6,
                        0,
                        0,
                        " foo_bar 3.14",
                        "can't",
                        5,
                        "can'tfoo_bar 3.14",
                        4,
                        6,
                    ),
                    (6, 14, 0, 0, "foo_bar 3.14", "can't ", 6, "can't 3.14", 5, 7),
                    (
                        7,
                        14,
                        6,
                        6,
                        "can't oo_bar 3.14",
                        "f",
                        7,
                        "can't f3.14",
                        6,
                        8,
                    ),
                    (
                        8,
                        14,
                        6,
                        6,
                        "can't o_bar 3.14",
                        "fo",
                        8,
                        "can't fo3.14",
                        7,
                        9,
                    ),
                    (
                        9,
                        14,
                        6,
                        6,
                        "can't _bar 3.14",
                        "foo",
                        9,
                        "can't foo3.14",
                        8,
                        10,
                    ),
                    (
                        10,
                        14,
                        6,
                        6,
                        "can't bar 3.14",
                        "foo_",
                        10,
                        "can't foo_3.14",
                        9,
                        11,
                    ),
                    (
                        11,
                        14,
                        6,
                        6,
                        "can't ar 3.14",
                        "foo_b",
                        11,
                        "can't foo_b3.14",
                        10,
                        12,
                    ),
                    (
                        12,
                        14,
                        6,
                        6,
                        "can't r 3.14",
                        "foo_ba",
                        12,
                        "can't foo_ba3.14",
                        11,
                        13,
                    ),
                    (
                        13,
                        14,
                        6,
                        6,
                        "can't  3.14",
                        "foo_bar",
                        13,
                        "can't foo_bar3.14",
                        12,
                        14,
                    ),
                    (
                        14,
                        18,
                        6,
                        6,
                        "can't 3.14",
                        "foo_bar ",
                        14,
                        "can't foo_bar ",
                        13,
                        15,
                    ),
                    (
                        15,
                        18,
                        14,
                        14,
                        "can't foo_bar .14",
                        "3",
                        15,
                        "can't foo_bar 3",
                        14,
                        16,
                    ),
                    (
                        16,
                        18,
                        14,
                        14,
                        "can't foo_bar 14",
                        "3.",
                        16,
                        "can't foo_bar 3.",
                        15,
                        17,
                    ),
                    (
                        17,
                        18,
                        14,
                        14,
                        "can't foo_bar 4",
                        "3.1",
                        17,
                        "can't foo_bar 3.1",
                        16,
                        18,
                    ),
                    (
                        18,
                        18,
                        14,
                        14,
                        "can't foo_bar ",
                        "3.14",
                        18,
                        "can't foo_bar 3.14",
                        17,
                        18,
                    ),
                ],
            ),
            (
                "élan café",
                &[
                    (0, 5, 0, 0, "élan café", "", 0, "café", 0, 1),
                    (1, 5, 0, 0, "lan café", "é", 1, "écafé", 0, 2),
                    (2, 5, 0, 0, "an café", "él", 2, "élcafé", 1, 3),
                    (3, 5, 0, 0, "n café", "éla", 3, "élacafé", 2, 4),
                    (4, 5, 0, 0, " café", "élan", 4, "élancafé", 3, 5),
                    (5, 9, 0, 0, "café", "élan ", 5, "élan ", 4, 6),
                    (6, 9, 5, 5, "élan afé", "c", 6, "élan c", 5, 7),
                    (7, 9, 5, 5, "élan fé", "ca", 7, "élan ca", 6, 8),
                    (8, 9, 5, 5, "élan é", "caf", 8, "élan caf", 7, 9),
                    (9, 9, 5, 5, "élan ", "café", 9, "élan café", 8, 9),
                    (11, 9, 5, 5, "élan ", "café", 9, "élan café", 8, 9),
                ],
            ),
            (
                "A👩‍💻B",
                &[
                    (0, 6, 0, 0, "A👩‍💻B", "", 0, "B", 0, 1),
                    (1, 6, 0, 0, "👩‍💻B", "A", 1, "AB", 0, 6),
                    (6, 7, 0, 0, "B", "A👩‍💻", 6, "A👩‍💻", 1, 7),
                    (7, 7, 6, 6, "A👩‍💻", "B", 7, "A👩‍💻B", 6, 7),
                ],
            ),
            (
                "👨‍👩‍👧‍👦 hello",
                &[
                    (0, 12, 0, 0, "👨‍👩‍👧‍👦 hello", "", 0, "hello", 0, 11),
                    (11, 12, 0, 0, " hello", "👨‍👩‍👧‍👦", 11, "👨‍👩‍👧‍👦hello", 0, 12),
                    (12, 17, 0, 0, "hello", "👨‍👩‍👧‍👦 ", 12, "👨‍👩‍👧‍👦 ", 11, 13),
                    (13, 17, 12, 12, "👨‍👩‍👧‍👦 ello", "h", 13, "👨‍👩‍👧‍👦 h", 12, 14),
                    (14, 17, 12, 12, "👨‍👩‍👧‍👦 llo", "he", 14, "👨‍👩‍👧‍👦 he", 13, 15),
                    (15, 17, 12, 12, "👨‍👩‍👧‍👦 lo", "hel", 15, "👨‍👩‍👧‍👦 hel", 14, 16),
                    (16, 17, 12, 12, "👨‍👩‍👧‍👦 o", "hell", 16, "👨‍👩‍👧‍👦 hell", 15, 17),
                    (17, 17, 12, 12, "👨‍👩‍👧‍👦 ", "hello", 17, "👨‍👩‍👧‍👦 hello", 16, 17),
                ],
            ),
            (
                "👩‍💻你好，世界！",
                &[
                    (0, 5, 0, 0, "👩‍💻你好，世界！", "", 0, "你好，世界！", 0, 5),
                    (5, 8, 0, 0, "你好，世界！", "👩‍💻", 5, "👩‍💻世界！", 0, 6),
                    (6, 8, 5, 5, "👩‍💻好，世界！", "你", 6, "👩‍💻你世界！", 5, 7),
                    (7, 8, 5, 5, "👩‍💻，世界！", "你好", 7, "👩‍💻你好世界！", 6, 8),
                    (8, 11, 5, 5, "👩‍💻世界！", "你好，", 8, "👩‍💻你好，", 7, 9),
                    (9, 11, 8, 8, "👩‍💻你好，界！", "世", 9, "👩‍💻你好，世", 8, 10),
                    (
                        10,
                        11,
                        8,
                        8,
                        "👩‍💻你好，！",
                        "世界",
                        10,
                        "👩‍💻你好，世界",
                        9,
                        11,
                    ),
                    (
                        11,
                        11,
                        8,
                        8,
                        "👩‍💻你好，",
                        "世界！",
                        11,
                        "👩‍💻你好，世界！",
                        10,
                        11,
                    ),
                ],
            ),
            (
                "[Image #12] x",
                &[
                    (0, 1, 0, 0, "[Image #12] x", "", 0, " x", 0, 11),
                    (1, 8, 0, 0, "Image #12] x", "[", 1, "[ x", 0, 2),
                    (2, 8, 1, 0, "mage #12] x", "[I", 2, "[I x", 1, 3),
                    (3, 8, 1, 0, "age #12] x", "[Im", 3, "[Im x", 2, 4),
                    (4, 8, 1, 0, "ge #12] x", "[Ima", 4, "[Ima x", 3, 5),
                    (5, 8, 1, 0, "e #12] x", "[Imag", 5, "[Imag x", 4, 6),
                    (6, 8, 1, 0, " #12] x", "[Image", 6, "[Image x", 5, 7),
                    (7, 8, 1, 0, "#12] x", "[Image ", 7, "[Image  x", 6, 8),
                    (8, 12, 1, 0, "12] x", "[Image #", 8, "[Image #x", 7, 9),
                    (9, 12, 8, 0, "2] x", "[Image #1", 9, "[Image #1x", 8, 10),
                    (10, 12, 8, 0, "] x", "[Image #12", 10, "[Image #12x", 9, 11),
                    (11, 12, 8, 0, " x", "[Image #12]", 11, "[Image #12]x", 0, 12),
                    (
                        12,
                        13,
                        8,
                        0,
                        "x",
                        "[Image #12] ",
                        12,
                        "[Image #12] ",
                        11,
                        13,
                    ),
                    (
                        13,
                        13,
                        12,
                        12,
                        "[Image #12] ",
                        "x",
                        13,
                        "[Image #12] x",
                        12,
                        13,
                    ),
                ],
            ),
            (
                "foo\nbar baz",
                &[
                    (0, 4, 0, 0, "foo\nbar baz", "", 0, "bar baz", 0, 1),
                    (1, 4, 0, 0, "oo\nbar baz", "f", 1, "fbar baz", 0, 2),
                    (2, 4, 0, 0, "o\nbar baz", "fo", 2, "fobar baz", 1, 3),
                    (3, 4, 0, 0, "\nbar baz", "foo", 3, "foobar baz", 2, 4),
                    (4, 8, 0, 0, "bar baz", "foo\n", 4, "foo\nbaz", 3, 5),
                    (5, 8, 4, 4, "foo\nar baz", "b", 5, "foo\nbbaz", 4, 6),
                    (6, 8, 4, 4, "foo\nr baz", "ba", 6, "foo\nbabaz", 5, 7),
                    (7, 8, 4, 4, "foo\n baz", "bar", 7, "foo\nbarbaz", 6, 8),
                    (8, 11, 4, 4, "foo\nbaz", "bar ", 8, "foo\nbar ", 7, 9),
                    (9, 11, 8, 8, "foo\nbar az", "b", 9, "foo\nbar b", 8, 10),
                    (10, 11, 8, 8, "foo\nbar z", "ba", 10, "foo\nbar ba", 9, 11),
                    (11, 11, 8, 8, "foo\nbar ", "baz", 11, "foo\nbar baz", 10, 11),
                ],
            ),
            (
                "ภาษาไทยภาษาไทย",
                &[
                    (0, 4, 0, 0, "ภาษาไทยภาษาไทย", "", 0, "ไทยภาษาไทย", 0, 1),
                    (1, 4, 0, 0, "าษาไทยภาษาไทย", "ภ", 1, "ภไทยภาษาไทย", 0, 2),
                    (2, 4, 0, 0, "ษาไทยภาษาไทย", "ภา", 2, "ภาไทยภาษาไทย", 1, 3),
                    (3, 4, 0, 0, "าไทยภาษาไทย", "ภาษ", 3, "ภาษไทยภาษาไทย", 2, 4),
                    (4, 7, 0, 0, "ไทยภาษาไทย", "ภาษา", 4, "ภาษาภาษาไทย", 3, 5),
                    (5, 7, 4, 4, "ภาษาทยภาษาไทย", "ไ", 5, "ภาษาไภาษาไทย", 4, 6),
                    (6, 7, 4, 4, "ภาษายภาษาไทย", "ไท", 6, "ภาษาไทภาษาไทย", 5, 7),
                    (7, 11, 4, 4, "ภาษาภาษาไทย", "ไทย", 7, "ภาษาไทยไทย", 6, 8),
                    (8, 11, 7, 7, "ภาษาไทยาษาไทย", "ภ", 8, "ภาษาไทยภไทย", 7, 9),
                    (9, 11, 7, 7, "ภาษาไทยษาไทย", "ภา", 9, "ภาษาไทยภาไทย", 8, 10),
                    (
                        10,
                        11,
                        7,
                        7,
                        "ภาษาไทยาไทย",
                        "ภาษ",
                        10,
                        "ภาษาไทยภาษไทย",
                        9,
                        11,
                    ),
                    (
                        11,
                        14,
                        7,
                        7,
                        "ภาษาไทยไทย",
                        "ภาษา",
                        11,
                        "ภาษาไทยภาษา",
                        10,
                        12,
                    ),
                    (
                        12,
                        14,
                        11,
                        11,
                        "ภาษาไทยภาษาทย",
                        "ไ",
                        12,
                        "ภาษาไทยภาษาไ",
                        11,
                        13,
                    ),
                    (
                        13,
                        14,
                        11,
                        11,
                        "ภาษาไทยภาษาย",
                        "ไท",
                        13,
                        "ภาษาไทยภาษาไท",
                        12,
                        14,
                    ),
                    (
                        14,
                        14,
                        11,
                        11,
                        "ภาษาไทยภาษา",
                        "ไทย",
                        14,
                        "ภาษาไทยภาษาไทย",
                        13,
                        14,
                    ),
                ],
            ),
            // Accepted ICU78 grapheme steps (separate from terminal width):
            // right@1: Bun 3 -> ICU78 5; left@5: 3 -> 1;
            // right@11: 13 -> 15; left@15: 13 -> 11.
            // All word movement/deletion fields retain the Bun oracle.
            (
                "កម្ពុជាភាសាខ្មែរ",
                &[
                    (0, 7, 0, 0, "កម្ពុជាភាសាខ្មែរ", "", 0, "ភាសាខ្មែរ", 0, 1),
                    (1, 7, 0, 0, "ម្ពុជាភាសាខ្មែរ", "ក", 1, "កភាសាខ្មែរ", 0, 5),
                    (3, 7, 0, 0, "ពុជាភាសាខ្មែរ", "កម្", 3, "កម្ភាសាខ្មែរ", 1, 5),
                    (5, 7, 0, 0, "ជាភាសាខ្មែរ", "កម្ពុ", 5, "កម្ពុភាសាខ្មែរ", 1, 7),
                    (7, 16, 0, 0, "ភាសាខ្មែរ", "កម្ពុជា", 7, "កម្ពុជា", 5, 9),
                    (9, 16, 7, 7, "កម្ពុជាសាខ្មែរ", "ភា", 9, "កម្ពុជាភា", 7, 11),
                    (11, 16, 7, 7, "កម្ពុជាខ្មែរ", "ភាសា", 11, "កម្ពុជាភាសា", 9, 15),
                    (13, 16, 7, 7, "កម្ពុជាមែរ", "ភាសាខ្", 13, "កម្ពុជាភាសាខ្", 11, 15),
                    (15, 16, 7, 7, "កម្ពុជារ", "ភាសាខ្មែ", 15, "កម្ពុជាភាសាខ្មែ", 11, 16),
                    (16, 16, 7, 7, "កម្ពុជា", "ភាសាខ្មែរ", 16, "កម្ពុជាភាសាខ្មែរ", 15, 16),
                ],
            ),
            (
                "… — 👩‍💻",
                &[
                    (0, 9, 0, 0, "… — 👩‍💻", "", 0, "", 0, 1),
                    (1, 9, 0, 0, " — 👩‍💻", "…", 1, "…", 0, 2),
                    (2, 9, 0, 0, "— 👩‍💻", "… ", 2, "… ", 1, 3),
                    (3, 9, 0, 0, " 👩‍💻", "… —", 3, "… —", 2, 4),
                    (4, 9, 0, 0, "👩‍💻", "… — ", 4, "… — ", 3, 9),
                    (9, 9, 0, 0, "", "… — 👩‍💻", 9, "… — 👩‍💻", 4, 9),
                ],
            ),
            (
                "中文abc def",
                &[
                    (0, 2, 0, 0, "中文abc def", "", 0, "abc def", 0, 1),
                    (1, 2, 0, 0, "文abc def", "中", 1, "中abc def", 0, 2),
                    (2, 6, 0, 0, "abc def", "中文", 2, "中文def", 1, 3),
                    (3, 6, 2, 2, "中文bc def", "a", 3, "中文adef", 2, 4),
                    (4, 6, 2, 2, "中文c def", "ab", 4, "中文abdef", 3, 5),
                    (5, 6, 2, 2, "中文 def", "abc", 5, "中文abcdef", 4, 6),
                    (6, 9, 2, 2, "中文def", "abc ", 6, "中文abc ", 5, 7),
                    (7, 9, 6, 6, "中文abc ef", "d", 7, "中文abc d", 6, 8),
                    (8, 9, 6, 6, "中文abc f", "de", 8, "中文abc de", 7, 9),
                    (9, 9, 6, 6, "中文abc ", "def", 9, "中文abc def", 8, 9),
                ],
            ),
            (
                "กาแฟสวัสดี",
                &[
                    (0, 4, 0, 0, "กาแฟสวัสดี", "", 0, "สวัสดี", 0, 1),
                    (1, 4, 0, 0, "าแฟสวัสดี", "ก", 1, "กสวัสดี", 0, 2),
                    (2, 4, 0, 0, "แฟสวัสดี", "กา", 2, "กาสวัสดี", 1, 3),
                    (3, 4, 0, 0, "ฟสวัสดี", "กาแ", 3, "กาแสวัสดี", 2, 4),
                    (4, 10, 0, 0, "สวัสดี", "กาแฟ", 4, "กาแฟ", 3, 5),
                    (5, 10, 4, 4, "กาแฟวัสดี", "ส", 5, "กาแฟส", 4, 7),
                    (7, 10, 4, 4, "กาแฟสดี", "สวั", 7, "กาแฟสวั", 5, 8),
                    (8, 10, 4, 4, "กาแฟดี", "สวัส", 8, "กาแฟสวัส", 7, 10),
                    (10, 10, 4, 4, "กาแฟ", "สวัสดี", 10, "กาแฟสวัสดี", 8, 10),
                ],
            ),
        ];
        let mut differences = Vec::new();
        for (text, operations) in cases {
            for &(
                offset,
                next,
                previous,
                before_offset,
                before_text,
                killed,
                after_offset,
                after_text,
                left,
                right,
            ) in *operations
            {
                let cursor = Cursor::from_text_utf16(*text, 80, offset);
                let before = cursor.delete_word_before();
                let after = cursor.delete_word_after();
                let actual = (
                    cursor.next_word().offset_utf16(),
                    cursor.prev_word().offset_utf16(),
                    cursor.left().offset_utf16(),
                    cursor.right().offset_utf16(),
                    (
                        before.cursor.text(),
                        before.cursor.offset_utf16(),
                        before.killed.as_str(),
                    ),
                    (after.text(), after.offset_utf16()),
                );
                let expected = (
                    next,
                    previous,
                    left,
                    right,
                    (before_text, before_offset, killed),
                    (after_text, after_offset),
                );
                if actual != expected {
                    differences.push(format!(
                        "{text:?}@{offset} [next,prev,left,right,delete-before,delete-after]: actual={actual:?}, Bun oracle / accepted ICU78 expectation={expected:?}"
                    ));
                }
            }
        }
        assert!(differences.is_empty(), "{}", differences.join("\n"));
    }

    #[test]
    fn utf16_constructor_and_modify_text_preserve_source_nfc_number_semantics() {
        let cursor = Cursor::from_text_utf16("e\u{301}lan", 80, 2);
        assert_eq!(
            (cursor.text(), cursor.offset(), cursor.offset_utf16()),
            ("élan", 3, 2)
        );
        let cursor = Cursor::from_text_utf16("ᄀ x", 80, 1).insert("ᅡ");
        assert_eq!(
            (cursor.text(), cursor.offset(), cursor.offset_utf16()),
            ("가 x", 4, 2)
        );
        let cursor = Cursor::from_text_utf16("e x", 80, 1).insert("\u{301}");
        assert_eq!(
            (cursor.text(), cursor.offset(), cursor.offset_utf16()),
            ("é x", 3, 2)
        );
        let cursor = Cursor::from_text_utf16("👩‍💻x", 80, 2);
        assert_eq!(cursor.offset(), 4); // source constructor does not grapheme-snap
        let cursor = cursor.insert("!");
        assert_eq!((cursor.text(), cursor.offset_utf16()), ("👩!‍💻x", 3));
    }

    #[test]
    fn yank_ring_preserves_original_raw_utf16_lengths_across_nfc() {
        // Source useTextInput.ts:198-222 records raw text.length even though
        // Cursor.insert normalizes. The subsequent slice therefore also removes
        // the space after é: do not silently replace the source length with NFC.
        clear_kill_ring_for_tests();
        push_to_kill_ring("FIRST", KillDirection::Append);
        kill_ring::reset_kill_accumulation();
        push_to_kill_ring("e\u{301}", KillDirection::Append);
        let cursor = Cursor::from_text_utf16("🙂 x", 80, 2).yank();
        assert_eq!((cursor.text(), cursor.offset_utf16()), ("🙂é x", 3));
        let cursor = cursor.yank_pop();
        assert_eq!((cursor.text(), cursor.offset_utf16()), ("🙂FIRSTx", 7));
        clear_kill_ring_for_tests();
    }

    #[test]
    fn nfc_seam_matches_official_surrogate_internal_numeric_navigation() {
        // Cursor.ts:845-859,301-319; actual TS shared-intl-surrogate-oracle.json.
        // A scalar-only input reaches this position after NFC; do not snap it.
        let cursor = Cursor::from_text_utf16("e🙂", 80, 1).insert("\u{0301}");
        assert_eq!(
            (cursor.text(), cursor.offset_utf16(), cursor.offset()),
            ("é🙂", 2, 2)
        );
        assert_eq!(cursor.left().offset_utf16(), 1);
        assert_eq!(cursor.right().offset_utf16(), 3);
        assert_eq!(cursor.prev_word().offset_utf16(), 0);
        assert_eq!(cursor.next_word().offset_utf16(), 3);
        assert_eq!(cursor.insert("").offset_utf16(), 2);
        assert_eq!(cursor.insert("").text(), "é🙂");
        // Source del emits [00E9,D83D] and backspace [00E9,DE42]. The final
        // unpaired code unit is explicitly lossy at Rust String's boundary;
        // these assert the source UTF-16 edit projected through that boundary.
        let forward = cursor.del();
        assert_eq!(forward.text(), String::from_utf16_lossy(&[0x00e9, 0xd83d]));
        assert_eq!(forward.offset_utf16(), 2);
        let backward = cursor.backspace();
        assert_eq!(backward.text(), String::from_utf16_lossy(&[0x00e9, 0xde42]));
        assert_eq!(backward.offset_utf16(), 1);
    }

    #[test]
    fn surrogate_internal_offset_matches_official_start_end_guards() {
        // Actual Cursor.ts constructor, isAtStart/isAtEnd and del/backspace:
        // Cursor.fromText("🙂",80,1) is neither endpoint although native byte=0.
        let cursor = Cursor::from_text_utf16("🙂", 80, 1);
        assert_eq!(cursor.offset(), 0);
        assert_eq!(cursor.offset_utf16(), 1);
        assert!(!cursor.is_at_start());
        assert!(!cursor.is_at_end());
        assert_eq!(cursor.left().offset_utf16(), 0);
        assert_eq!(cursor.right().offset_utf16(), 2);
        // Source keeps D83D/DE42 respectively; String projects either to U+FFFD.
        let forward = cursor.del();
        assert_eq!(forward.text(), String::from_utf16_lossy(&[0xd83d]));
        assert_eq!(forward.offset_utf16(), 1);
        let backward = cursor.backspace();
        assert_eq!(backward.text(), String::from_utf16_lossy(&[0xde42]));
        assert_eq!(backward.offset_utf16(), 0);
    }
}
