//! Maps to: CC `vim/motions.ts`.

use crate::utils::cursor::Cursor;

/// Maps to: CC `resolveMotion` (`:13-25`): where `count` steps of a motion
/// lead, or as many as move the cursor.
pub fn resolve_motion(key: &str, cursor: &Cursor, count: usize) -> Cursor {
    let mut result = cursor.clone();
    for _ in 0..count {
        let next = apply_single_motion(key, &result);
        if next == result {
            break;
        }
        result = next;
    }
    result
}

/// Maps to: CC `applySingleMotion` (`:30-67`).
fn apply_single_motion(key: &str, cursor: &Cursor) -> Cursor {
    match key {
        "h" => cursor.left(),
        "l" => cursor.right(),
        "j" => cursor.down_logical_line(),
        "k" => cursor.up_logical_line(),
        "gj" => cursor.down(),
        "gk" => cursor.up(),
        "w" => cursor.next_vim_word(),
        "b" => cursor.prev_vim_word(),
        "e" => cursor.end_of_vim_word(),
        "W" => cursor.next_WORD(),
        "B" => cursor.prev_WORD(),
        "E" => cursor.end_of_WORD(),
        "0" => cursor.start_of_logical_line(),
        "^" => cursor.first_non_blank_in_logical_line(),
        "$" => cursor.end_of_logical_line(),
        "G" => cursor.start_of_last_line(),
        _ => cursor.clone(),
    }
}

/// Maps to: CC `isInclusiveMotion` (`:72-74`): an operator takes the
/// character the motion lands on too.
pub fn is_inclusive_motion(key: &str) -> bool {
    matches!(key, "e" | "E" | "$")
}

/// Maps to: CC `isLinewiseMotion` (`:80-82`): an operator takes whole lines.
/// `gj` and `gk` are characterwise, per `:help gj`.
pub fn is_linewise_motion(key: &str) -> bool {
    matches!(key, "j" | "k" | "G" | "gg")
}
