//! Maps to: CC `vim/transitions.ts`: what a key does in each state of NORMAL
//! mode.

use super::motions::resolve_motion;
use super::operators::{
    OperatorContext, execute_indent, execute_join, execute_line_op, execute_open_line,
    execute_operator_find, execute_operator_g, execute_operator_gg, execute_operator_motion,
    execute_operator_text_obj, execute_paste, execute_replace, execute_toggle_case, execute_x,
};
use super::types::{
    CommandState, FindType, IndentDirection, MAX_VIM_COUNT, OpenLineDirection, Operator,
    TextObjScope, find_type_for_key, is_simple_motion, is_text_obj_type, operator_for_key,
    text_obj_scope_for_key,
};

/// Maps to: CC `TransitionContext` (`:43-46`). `onUndo` is called once the
/// command is done.
pub struct TransitionContext {
    pub operator: OperatorContext,
    pub undo: bool,
    /// CC `onDotRepeat`.
    pub on_dot_repeat: fn(&mut OperatorContext),
}

type Execute = Box<dyn FnOnce(&mut TransitionContext)>;

/// Maps to: CC `TransitionResult` (`:51-54`).
#[derive(Default)]
pub struct TransitionResult {
    pub next: Option<CommandState>,
    pub execute: Option<Execute>,
}

fn next(state: CommandState) -> TransitionResult {
    TransitionResult {
        next: Some(state),
        execute: None,
    }
}

fn execute(command: impl FnOnce(&mut TransitionContext) + 'static) -> TransitionResult {
    TransitionResult {
        next: None,
        execute: Some(Box::new(command)),
    }
}

/// `execute` of a command that needs the operator context alone.
fn operate(command: impl FnOnce(&mut OperatorContext) + 'static) -> TransitionResult {
    execute(move |ctx| command(&mut ctx.operator))
}

/// Maps to: CC `transition` (`:59-88`).
pub fn transition(state: &CommandState, input: &str) -> TransitionResult {
    match state {
        CommandState::Idle => from_idle(input),
        CommandState::Count { digits } => from_count(digits, input),
        CommandState::Operator { op, count } => from_operator(*op, *count, input),
        CommandState::OperatorCount { op, count, digits } => {
            from_operator_count(*op, *count, digits, input)
        }
        CommandState::OperatorFind { op, count, find } => {
            from_operator_find(*op, *count, *find, input)
        }
        CommandState::OperatorTextObj { op, count, scope } => {
            from_operator_text_obj(*op, *count, *scope, input)
        }
        CommandState::Find { find, count } => from_find(*find, *count, input),
        CommandState::G { count } => from_g(*count, input),
        CommandState::OperatorG { op, count } => from_operator_g(*op, *count, input),
        CommandState::Replace { count } => from_replace(*count, input),
        CommandState::Indent { dir, count } => from_indent(*dir, *count, input),
    }
}

/// Maps to: CC `handleNormalInput` (`:98-200`): the keys idle and count
/// share. `None` for a key they do not know.
fn handle_normal_input(input: &str, count: usize) -> Option<TransitionResult> {
    if let Some(op) = operator_for_key(input) {
        return Some(next(CommandState::Operator { op, count }));
    }
    if is_simple_motion(input) {
        let motion = input.to_string();
        return Some(operate(move |ctx| {
            let target = resolve_motion(&motion, &ctx.cursor, count);
            ctx.set_offset(target.offset());
        }));
    }
    if let Some(find) = find_type_for_key(input) {
        return Some(next(CommandState::Find { find, count }));
    }

    Some(match input {
        "g" => next(CommandState::G { count }),
        "r" => next(CommandState::Replace { count }),
        ">" => next(CommandState::Indent {
            dir: IndentDirection::Right,
            count,
        }),
        "<" => next(CommandState::Indent {
            dir: IndentDirection::Left,
            count,
        }),
        "~" => operate(move |ctx| execute_toggle_case(count, ctx)),
        "x" => operate(move |ctx| execute_x(count, ctx)),
        "J" => operate(move |ctx| execute_join(count, ctx)),
        "p" => operate(move |ctx| execute_paste(true, count, ctx)),
        "P" => operate(move |ctx| execute_paste(false, count, ctx)),
        "D" => operate(|ctx| execute_operator_motion(Operator::Delete, "$", 1, ctx)),
        "C" => operate(|ctx| execute_operator_motion(Operator::Change, "$", 1, ctx)),
        "Y" => operate(move |ctx| execute_line_op(Operator::Yank, count, ctx)),
        "G" => operate(move |ctx| {
            // count=1 means no count given, go to last line; otherwise go to
            // line N
            let target = if count == 1 {
                ctx.cursor.start_of_last_line()
            } else {
                ctx.cursor.go_to_line(count)
            };
            ctx.set_offset(target.offset());
        }),
        "." => execute(|ctx| (ctx.on_dot_repeat)(&mut ctx.operator)),
        ";" => operate(move |ctx| execute_repeat_find(false, count, ctx)),
        "," => operate(move |ctx| execute_repeat_find(true, count, ctx)),
        "u" => execute(|ctx| ctx.undo = true),
        "i" => operate(|ctx| ctx.enter_insert(ctx.cursor.offset())),
        "I" => operate(|ctx| {
            ctx.enter_insert(ctx.cursor.first_non_blank_in_logical_line().offset());
        }),
        "a" => operate(|ctx| ctx.enter_insert(ctx.cursor.right().offset())),
        "A" => operate(|ctx| ctx.enter_insert(ctx.cursor.end_of_logical_line().offset())),
        "o" => operate(|ctx| execute_open_line(OpenLineDirection::Below, ctx)),
        "O" => operate(|ctx| execute_open_line(OpenLineDirection::Above, ctx)),
        _ => return None,
    })
}

/// Maps to: CC `handleOperatorInput` (`:206-242`): what follows an operator.
/// `None` for a key it does not know.
fn handle_operator_input(op: Operator, count: usize, input: &str) -> Option<TransitionResult> {
    if let Some(scope) = text_obj_scope_for_key(input) {
        return Some(next(CommandState::OperatorTextObj { op, count, scope }));
    }
    if let Some(find) = find_type_for_key(input) {
        return Some(next(CommandState::OperatorFind { op, count, find }));
    }
    if is_simple_motion(input) {
        let motion = input.to_string();
        return Some(operate(move |ctx| {
            execute_operator_motion(op, &motion, count, ctx);
        }));
    }
    match input {
        "G" => Some(operate(move |ctx| execute_operator_g(op, count, ctx))),
        "g" => Some(next(CommandState::OperatorG { op, count })),
        _ => None,
    }
}

fn is_digit(input: &str) -> bool {
    input.contains(|ch: char| ch.is_ascii_digit())
}

/// Maps to: CC `fromIdle` (`:248-263`). `0` is the line-start motion here,
/// not a count.
fn from_idle(input: &str) -> TransitionResult {
    if is_digit(input) && input != "0" {
        return next(CommandState::Count {
            digits: input.to_string(),
        });
    }
    handle_normal_input(input, 1).unwrap_or_default()
}

/// `digits` with the digit typed, at most `MAX_VIM_COUNT`.
fn extend_count(digits: &str, input: &str) -> String {
    parse_count(&format!("{digits}{input}"))
        .min(MAX_VIM_COUNT)
        .to_string()
}

fn parse_count(digits: &str) -> usize {
    digits.parse().unwrap_or(MAX_VIM_COUNT)
}

/// Maps to: CC `fromCount` (`:265-281`).
fn from_count(digits: &str, input: &str) -> TransitionResult {
    if is_digit(input) {
        return next(CommandState::Count {
            digits: extend_count(digits, input),
        });
    }
    handle_normal_input(input, parse_count(digits)).unwrap_or_else(|| next(CommandState::Idle))
}

/// Maps to: CC `fromOperator` (`:283-308`). `dd`, `cc` and `yy` take lines.
fn from_operator(op: Operator, count: usize, input: &str) -> TransitionResult {
    if input == op.key() {
        return operate(move |ctx| execute_line_op(op, count, ctx));
    }
    if is_digit(input) {
        return next(CommandState::OperatorCount {
            op,
            count,
            digits: input.to_string(),
        });
    }
    handle_operator_input(op, count, input).unwrap_or_else(|| next(CommandState::Idle))
}

/// Maps to: CC `fromOperatorCount` (`:310-332`).
fn from_operator_count(op: Operator, count: usize, digits: &str, input: &str) -> TransitionResult {
    if is_digit(input) {
        return next(CommandState::OperatorCount {
            op,
            count,
            digits: extend_count(digits, input),
        });
    }
    handle_operator_input(op, count * parse_count(digits), input)
        .unwrap_or_else(|| next(CommandState::Idle))
}

/// Maps to: CC `fromOperatorFind` (`:334-348`).
fn from_operator_find(op: Operator, count: usize, find: FindType, input: &str) -> TransitionResult {
    let character = input.to_string();
    operate(move |ctx| execute_operator_find(op, find, &character, count, ctx))
}

/// Maps to: CC `fromOperatorTextObj` (`:350-367`).
fn from_operator_text_obj(
    op: Operator,
    count: usize,
    scope: TextObjScope,
    input: &str,
) -> TransitionResult {
    if !is_text_obj_type(input) {
        return next(CommandState::Idle);
    }
    let obj_type = input.to_string();
    operate(move |ctx| execute_operator_text_obj(op, scope, &obj_type, count, ctx))
}

/// Maps to: CC `fromFind` (`:369-383`).
fn from_find(find: FindType, count: usize, input: &str) -> TransitionResult {
    let character = input.to_string();
    operate(move |ctx| {
        if let Some(offset) = ctx.cursor.find_character(&character, find, count) {
            ctx.set_offset(offset);
            ctx.persistent.last_find = Some((find, character));
        }
    })
}

/// Maps to: CC `fromG` (`:385-418`).
fn from_g(count: usize, input: &str) -> TransitionResult {
    match input {
        "j" | "k" => {
            let motion = format!("g{input}");
            operate(move |ctx| {
                let target = resolve_motion(&motion, &ctx.cursor, count);
                ctx.set_offset(target.offset());
            })
        }
        // If count provided (e.g., 5gg), go to that line. Otherwise go to
        // first line.
        "g" => operate(move |ctx| ctx.set_offset(ctx.cursor.go_to_line(count).offset())),
        _ => next(CommandState::Idle),
    }
}

/// Maps to: CC `fromOperatorG` (`:420-436`). Any other key cancels the
/// operator.
fn from_operator_g(op: Operator, count: usize, input: &str) -> TransitionResult {
    match input {
        "j" | "k" => {
            let motion = format!("g{input}");
            operate(move |ctx| execute_operator_motion(op, &motion, count, ctx))
        }
        "g" => operate(move |ctx| execute_operator_gg(op, count, ctx)),
        _ => next(CommandState::Idle),
    }
}

/// Maps to: CC `fromReplace` (`:438-448`). Backspace and Delete come as an
/// empty input here and cancel, as vim's `r<BS>` does.
fn from_replace(count: usize, input: &str) -> TransitionResult {
    if input.is_empty() {
        return next(CommandState::Idle);
    }
    let character = input.to_string();
    operate(move |ctx| execute_replace(&character, count, ctx))
}

/// Maps to: CC `fromIndent` (`:450-459`).
fn from_indent(dir: IndentDirection, count: usize, input: &str) -> TransitionResult {
    let key = match dir {
        IndentDirection::Right => ">",
        IndentDirection::Left => "<",
    };
    if input != key {
        return next(CommandState::Idle);
    }
    operate(move |ctx| execute_indent(dir, count, ctx))
}

/// Maps to: CC `executeRepeatFind` (`:465-490`): `;`, and `,` the other way.
fn execute_repeat_find(reverse: bool, count: usize, ctx: &mut OperatorContext) {
    let Some((find, character)) = ctx.persistent.last_find.clone() else {
        return;
    };
    let find = match (find, reverse) {
        (find, false) => find,
        (FindType::Forward, true) => FindType::Backward,
        (FindType::Backward, true) => FindType::Forward,
        (FindType::ForwardTill, true) => FindType::BackwardTill,
        (FindType::BackwardTill, true) => FindType::ForwardTill,
    };
    if let Some(offset) = ctx.cursor.find_character(&character, find, count) {
        ctx.set_offset(offset);
    }
}
