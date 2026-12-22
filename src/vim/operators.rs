//! Maps to: CC `vim/operators.ts`. Offsets are bytes here; CC's are the same
//! positions in UTF-16 units.

use super::motions::{is_inclusive_motion, is_linewise_motion, resolve_motion};
use super::text_objects::find_text_object;
use super::types::{
    FindType, IndentDirection, OpenLineDirection, Operator, PersistentState, RecordedChange,
    TextObjScope,
};
use crate::utils::cursor::{Cursor, SnapToward, utf16_offset_to_byte};
use crate::utils::intl::{first_grapheme, last_grapheme};
use crate::utils::string_utils::{JsTrim, is_js_whitespace};

/// What a command did to the input: CC's `setText`, `setOffset` and
/// `enterInsert`, which its hook carries out at once and
/// `hooks/use_vim_input` after the command, so that whoever hears of the new
/// text finds the cursor already moved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VimEdit {
    pub text: Option<String>,
    /// One past the end of the text stands for the end.
    pub offset: Option<usize>,
    pub enter_insert: bool,
}

/// Maps to: CC `OperatorContext` (`:26-37`).
pub struct OperatorContext {
    pub cursor: Cursor,
    /// `getRegister`, `setRegister`, `getLastFind`, `setLastFind` and
    /// `recordChange` work on it.
    pub persistent: PersistentState,
    /// A replayed change is not recorded (`useVimInput.ts:101-105`).
    pub is_replay: bool,
    pub edit: VimEdit,
}

impl OperatorContext {
    /// CC's `text` is the input's value. The cursor's is that text in NFC,
    /// which its offsets count in.
    fn text(&self) -> &str {
        self.cursor.text()
    }

    fn set_text(&mut self, text: String) {
        self.edit.text = Some(text);
    }

    pub fn set_offset(&mut self, offset: usize) {
        self.edit.offset = Some(offset);
    }

    pub fn enter_insert(&mut self, offset: usize) {
        self.set_offset(offset);
        self.edit.enter_insert = true;
    }

    fn record_change(&mut self, change: RecordedChange) {
        if !self.is_replay {
            self.persistent.last_change = Some(change);
        }
    }
}

/// Maps to: CC `executeOperatorMotion` (`:42-54`).
pub fn execute_operator_motion(
    op: Operator,
    motion: &str,
    count: usize,
    ctx: &mut OperatorContext,
) {
    let target = resolve_motion(motion, &ctx.cursor, count);
    execute_operator_to(op, &target, motion, count, ctx);
}

/// What `executeOperatorMotion`, `executeOperatorG` and `executeOperatorGg`
/// do once they have their target.
fn execute_operator_to(
    op: Operator,
    target: &Cursor,
    motion: &str,
    count: usize,
    ctx: &mut OperatorContext,
) {
    if *target == ctx.cursor {
        return;
    }
    let (from, to, linewise) = get_operator_range(&ctx.cursor, target, motion, op, count);
    apply_operator(op, from, to, ctx, linewise);
    ctx.record_change(RecordedChange::Operator {
        op,
        motion: motion.to_string(),
        count,
    });
}

/// Maps to: CC `executeOperatorFind` (`:59-75`).
pub fn execute_operator_find(
    op: Operator,
    find: FindType,
    character: &str,
    count: usize,
    ctx: &mut OperatorContext,
) {
    let Some(target) = ctx.cursor.find_character(character, find, count) else {
        return;
    };
    // `getOperatorRangeForFind` (`:482-491`): every find type takes the
    // character at the target, `findCharacter` having already stopped short
    // for t/T.
    let from = ctx.cursor.offset().min(target);
    let to = ctx.cursor.next_offset(ctx.cursor.offset().max(target));
    apply_operator(op, from, to, ctx, false);
    ctx.persistent.last_find = Some((find, character.to_string()));
    ctx.record_change(RecordedChange::OperatorFind {
        op,
        find,
        character: character.to_string(),
        count,
    });
}

/// Maps to: CC `executeOperatorTextObj` (`:80-97`).
pub fn execute_operator_text_obj(
    op: Operator,
    scope: TextObjScope,
    obj_type: &str,
    count: usize,
    ctx: &mut OperatorContext,
) {
    let Some(range) = find_text_object(
        ctx.text(),
        ctx.cursor.offset(),
        obj_type,
        scope == TextObjScope::Inner,
    ) else {
        return;
    };
    apply_operator(op, range.start, range.end, ctx, false);
    ctx.record_change(RecordedChange::OperatorTextObj {
        op,
        obj_type: obj_type.to_string(),
        scope,
        count,
    });
}

/// Maps to: CC `executeLineOp` (`:102-166`): `dd`, `cc` and `yy`.
pub fn execute_line_op(op: Operator, count: usize, ctx: &mut OperatorContext) {
    let text = ctx.text().to_string();
    let lines = text.split('\n').collect::<Vec<_>>();
    // The logical line, counted by the newlines before the cursor
    // (`cursor.getPosition()` returns the wrapped row, which is wrong for
    // this)
    let current_line = text[..ctx.cursor.offset()].matches('\n').count();
    let lines_to_affect = count.min(lines.len() - current_line);
    let line_start = ctx.cursor.start_of_logical_line().offset();
    let mut line_end = line_start;
    for _ in 0..lines_to_affect {
        line_end = text[line_end..]
            .find('\n')
            .map_or(text.len(), |newline| line_end + newline + 1);
    }

    ctx.persistent.register = linewise_register(&text[line_start..line_end]);

    match op {
        Operator::Yank => ctx.set_offset(line_start),
        Operator::Delete => {
            // If deleting to end of file and there's a preceding newline,
            // include it: deleting the last line doesn't leave a trailing
            // newline
            let delete_start = if line_end == text.len() && text[..line_start].ends_with('\n') {
                line_start - 1
            } else {
                line_start
            };
            delete_range(delete_start, line_end, ctx);
        }
        Operator::Change if lines.len() == 1 => {
            // For single line, just clear it
            ctx.set_text(String::new());
            ctx.enter_insert(0);
        }
        Operator::Change => {
            // Delete all affected lines, replace with single empty line,
            // enter insert
            let mut new_lines = lines[..current_line].to_vec();
            new_lines.push("");
            new_lines.extend(&lines[current_line + lines_to_affect..]);
            ctx.set_text(new_lines.join("\n"));
            ctx.enter_insert(line_start);
        }
    }

    ctx.record_change(RecordedChange::Operator {
        op,
        motion: op.key().to_string(),
        count,
    });
}

/// Maps to: CC `executeX` (`:171-194`).
pub fn execute_x(count: usize, ctx: &mut OperatorContext) {
    if ctx.cursor.is_at_end() {
        return;
    }
    // Advance by graphemes, not code units
    let mut end_cursor = ctx.cursor.clone();
    for _ in 0..count {
        if end_cursor.is_at_end() {
            break;
        }
        end_cursor = end_cursor.right();
    }
    let (from, to) = (ctx.cursor.offset(), end_cursor.offset());
    ctx.persistent.register = ctx.text()[from..to].to_string();
    delete_range(from, to, ctx);
    ctx.record_change(RecordedChange::X { count });
}

/// Maps to: CC `executeReplace` (`:199-217`).
pub fn execute_replace(character: &str, count: usize, ctx: &mut OperatorContext) {
    let mut offset = ctx.cursor.offset();
    let mut new_text = ctx.text().to_string();
    for _ in 0..count {
        if offset >= new_text.len() {
            break;
        }
        let grapheme_len = first_grapheme(&new_text[offset..]).len();
        new_text.replace_range(offset..offset + grapheme_len, character);
        offset += character.len();
    }
    // Back by the character's UTF-16 length: past the end of the text, where
    // nothing was replaced, that is what CC steps over.
    let units = new_text[..offset].encode_utf16().count();
    let back = units.saturating_sub(character.encode_utf16().count());
    let offset = utf16_offset_to_byte(&new_text, back);
    ctx.set_text(new_text);
    ctx.set_offset(offset);
    ctx.record_change(RecordedChange::Replace {
        character: character.to_string(),
        count,
    });
}

/// Maps to: CC `executeToggleCase` (`:222-253`).
pub fn execute_toggle_case(count: usize, ctx: &mut OperatorContext) {
    if ctx.cursor.is_at_end() {
        return;
    }
    let mut new_text = ctx.text().to_string();
    let mut offset = ctx.cursor.offset();
    for _ in 0..count {
        if offset >= new_text.len() {
            break;
        }
        let grapheme = first_grapheme(&new_text[offset..]);
        let grapheme_len = grapheme.len();
        let toggled_grapheme = if grapheme == grapheme.to_uppercase() {
            grapheme.to_lowercase()
        } else {
            grapheme.to_uppercase()
        };
        new_text.replace_range(offset..offset + grapheme_len, &toggled_grapheme);
        offset += toggled_grapheme.len();
    }
    ctx.set_text(new_text);
    // Cursor moves to position after the last toggled character. At end of
    // line, cursor can be at the "end" position
    ctx.set_offset(offset);
    ctx.record_change(RecordedChange::ToggleCase { count });
}

/// `ctx.cursor.getPosition().line`, which the commands below take for the
/// line of the text. It is the wrapped row, so below a line that wraps they
/// work on a later line than the cursor's, as in CC.
fn current_line(ctx: &OperatorContext) -> usize {
    ctx.cursor.get_position().line
}

/// `lines.slice(0, at)` and `lines.slice(at)`, `at` past the end included.
fn split_lines<'a, 'b>(lines: &'b [&'a str], at: usize) -> (&'b [&'a str], &'b [&'a str]) {
    lines.split_at(at.min(lines.len()))
}

/// Maps to: CC `executeJoin` (`:258-289`).
pub fn execute_join(count: usize, ctx: &mut OperatorContext) {
    let text = ctx.text().to_string();
    let lines = text.split('\n').collect::<Vec<_>>();
    let current_line = current_line(ctx);
    if current_line >= lines.len() - 1 {
        return;
    }

    let lines_to_join = count.min(lines.len() - current_line - 1);
    let mut joined_line = lines[current_line].to_string();
    let cursor_pos = joined_line.len();
    for line in &lines[current_line + 1..=current_line + lines_to_join] {
        let next_line = line.js_trim_start();
        if !next_line.is_empty() {
            if !joined_line.ends_with(' ') && !joined_line.is_empty() {
                joined_line.push(' ');
            }
            joined_line.push_str(next_line);
        }
    }

    let mut new_lines = lines[..current_line].to_vec();
    new_lines.push(&joined_line);
    new_lines.extend(&lines[current_line + lines_to_join + 1..]);

    ctx.set_text(new_lines.join("\n"));
    ctx.set_offset(get_line_start_offset(&new_lines, current_line) + cursor_pos);
    ctx.record_change(RecordedChange::Join { count });
}

/// Maps to: CC `executePaste` (`:294-343`): `p` and `P`.
pub fn execute_paste(after: bool, count: usize, ctx: &mut OperatorContext) {
    let register = ctx.persistent.register.clone();
    if register.is_empty() {
        return;
    }
    let text = ctx.text().to_string();

    if let Some(content) = register.strip_suffix('\n') {
        // Linewise
        let lines = text.split('\n').collect::<Vec<_>>();
        let insert_line = current_line(ctx) + usize::from(after);
        let (before, rest) = split_lines(&lines, insert_line);
        let mut new_lines = before.to_vec();
        for _ in 0..count {
            new_lines.extend(content.split('\n'));
        }
        new_lines.extend(rest);
        ctx.set_text(new_lines.join("\n"));
        ctx.set_offset(get_line_start_offset(&new_lines, insert_line));
    } else {
        let text_to_insert = register.repeat(count);
        let insert_point = if after && !ctx.cursor.is_at_end() {
            ctx.cursor.next_offset(ctx.cursor.offset())
        } else {
            ctx.cursor.offset()
        };
        let last = last_grapheme(&text_to_insert).len();
        let mut new_text = text;
        new_text.insert_str(insert_point, &text_to_insert);
        ctx.set_text(new_text);
        ctx.set_offset(insert_point + text_to_insert.len() - last);
    }
}

/// Maps to: CC `executeIndent` (`:348-392`): `>>` and `<<`.
pub fn execute_indent(dir: IndentDirection, count: usize, ctx: &mut OperatorContext) {
    // Two spaces
    const INDENT: &str = "  ";
    let mut lines = ctx
        .text()
        .split('\n')
        .map(str::to_string)
        .collect::<Vec<_>>();
    let current_line = current_line(ctx);
    for line in lines.iter_mut().skip(current_line).take(count) {
        match dir {
            IndentDirection::Right => line.insert_str(0, INDENT),
            IndentDirection::Left => {
                // Remove as much leading whitespace as possible up to indent
                // length; a tab stands for all of it
                let removed = if line.starts_with(INDENT) {
                    INDENT.len()
                } else if line.starts_with('\t') {
                    1
                } else {
                    line.chars()
                        .take(INDENT.len())
                        .take_while(|ch| is_js_whitespace(*ch))
                        .map(char::len_utf8)
                        .sum::<usize>()
                };
                line.replace_range(..removed, "");
            }
        }
    }

    let lines = lines.iter().map(String::as_str).collect::<Vec<_>>();
    let first_non_blank = lines
        .get(current_line)
        .map_or(0, |line| line.len() - line.js_trim_start().len());
    ctx.set_text(lines.join("\n"));
    ctx.set_offset(get_line_start_offset(&lines, current_line) + first_non_blank);
    ctx.record_change(RecordedChange::Indent { dir, count });
}

/// Maps to: CC `executeOpenLine` (`:397-416`): `o` and `O`.
pub fn execute_open_line(direction: OpenLineDirection, ctx: &mut OperatorContext) {
    let text = ctx.text().to_string();
    let lines = text.split('\n').collect::<Vec<_>>();
    let insert_line = current_line(ctx) + usize::from(direction == OpenLineDirection::Below);
    let (before, rest) = split_lines(&lines, insert_line);
    let new_lines = [before, &[""][..], rest].concat();
    ctx.set_text(new_lines.join("\n"));
    ctx.enter_insert(get_line_start_offset(&new_lines, insert_line));
    ctx.record_change(RecordedChange::OpenLine { direction });
}

/// Maps to: CC `getLineStartOffset` (`:425-427`).
fn get_line_start_offset(lines: &[&str], line_index: usize) -> usize {
    let before = split_lines(lines, line_index).0;
    before.join("\n").len() + usize::from(line_index > 0)
}

/// Maps to: CC `getOperatorRange` (`:429-475`): `from`, `to` and whether
/// they are whole lines.
fn get_operator_range(
    cursor: &Cursor,
    target: &Cursor,
    motion: &str,
    op: Operator,
    count: usize,
) -> (usize, usize, bool) {
    let mut from = cursor.offset().min(target.offset());
    let mut to = cursor.offset().max(target.offset());
    let mut linewise = false;

    if op == Operator::Change && matches!(motion, "w" | "W") {
        // Special case: cw/cW changes to end of word, not start of next word.
        // For cw with count, move forward (count-1) words, then find end of
        // that word
        let mut word_cursor = cursor.clone();
        for _ in 1..count {
            if word_cursor.is_at_end() {
                break;
            }
            word_cursor = if motion == "w" {
                word_cursor.next_vim_word()
            } else {
                word_cursor.next_WORD()
            };
        }
        let word_end = if motion == "w" {
            word_cursor.end_of_vim_word()
        } else {
            word_cursor.end_of_WORD()
        };
        to = cursor.next_offset(word_end.offset());
    } else if is_linewise_motion(motion) {
        // Linewise motions extend to include entire lines
        linewise = true;
        let text = cursor.text();
        match text[to..].find('\n') {
            Some(newline) => to += newline + 1,
            None => {
                // Deleting to end of file - include the preceding newline if
                // exists
                to = text.len();
                if text[..from].ends_with('\n') {
                    from -= 1;
                }
            }
        }
    } else if is_inclusive_motion(motion) && cursor.offset() <= target.offset() {
        to = cursor.next_offset(to);
    }

    // Word motions can land inside an [Image #N] chip; extend the range to
    // cover the whole chip so dw/cw/yw never leave a partial placeholder.
    (
        cursor.snap_out_of_image_ref(from, SnapToward::Start),
        cursor.snap_out_of_image_ref(to, SnapToward::End),
        linewise,
    )
}

/// Linewise content ends with a newline, for paste detection.
fn linewise_register(content: &str) -> String {
    let newline = if content.ends_with('\n') { "" } else { "\n" };
    format!("{content}{newline}")
}

/// `setText` without `from..to`, and the cursor on what follows, or on the
/// last grapheme left.
fn delete_range(from: usize, to: usize, ctx: &mut OperatorContext) {
    let new_text = format!("{}{}", &ctx.text()[..from], &ctx.text()[to..]);
    let max_offset = new_text.len() - last_grapheme(&new_text).len();
    ctx.set_text(new_text);
    ctx.set_offset(from.min(max_offset));
}

/// Maps to: CC `applyOperator` (`:493-522`).
fn apply_operator(op: Operator, from: usize, to: usize, ctx: &mut OperatorContext, linewise: bool) {
    let content = &ctx.text()[from..to];
    ctx.persistent.register = if linewise {
        linewise_register(content)
    } else {
        content.to_string()
    };
    match op {
        Operator::Yank => ctx.set_offset(from),
        Operator::Delete => delete_range(from, to, ctx),
        Operator::Change => {
            let new_text = format!("{}{}", &ctx.text()[..from], &ctx.text()[to..]);
            ctx.set_text(new_text);
            ctx.enter_insert(from);
        }
    }
}

/// Maps to: CC `executeOperatorG` (`:524-539`). A count of 1 is no count:
/// the end of the text; any other is a line number.
pub fn execute_operator_g(op: Operator, count: usize, ctx: &mut OperatorContext) {
    let target = if count == 1 {
        ctx.cursor.start_of_last_line()
    } else {
        ctx.cursor.go_to_line(count)
    };
    execute_operator_to(op, &target, "G", count, ctx);
}

/// Maps to: CC `executeOperatorGg` (`:541-556`).
pub fn execute_operator_gg(op: Operator, count: usize, ctx: &mut OperatorContext) {
    let target = if count == 1 {
        ctx.cursor.start_of_first_line()
    } else {
        ctx.cursor.go_to_line(count)
    };
    execute_operator_to(op, &target, "gg", count, ctx);
}
