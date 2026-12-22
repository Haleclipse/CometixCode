//! Maps to: CC `hooks/useVimInput.ts`.
//!
//! CC's hook wraps the `onInput` of the `useTextInput` it calls. Here the
//! [`VimInput`] this one returns goes to `use_text_input` as its `vim` option,
//! which hands it each key where CC's `onInput` gets it: past the paste
//! handler, before the text input's own editing.

use crate::hooks::use_text_input::{ctrl_j_inserts_newline, ink_input_for_key};
use crate::types::text_input_types::VimMode;
use crate::utils::cursor::Cursor;
use crate::utils::intl::last_grapheme;
use crate::vim::operators::{
    OperatorContext, VimEdit, execute_indent, execute_join, execute_open_line,
    execute_operator_find, execute_operator_motion, execute_operator_text_obj, execute_replace,
    execute_toggle_case, execute_x,
};
use crate::vim::transitions::{TransitionContext, transition};
use crate::vim::types::{CommandState, PersistentState, RecordedChange, VimState};
use iocraft::prelude::*;

/// CC's `vimStateRef` and `persistentRef` (`:35`, `:38-40`).
#[derive(Clone, Debug, Default)]
pub struct VimRefs {
    pub vim_state: VimState,
    pub persistent: PersistentState,
}

pub struct UseVimInputProps {
    /// CC's `mode` state, `initialMode` and `onModeChange` in one.
    pub mode: State<VimMode>,
    /// Where the refs live when they outlast the component; `None` keeps them
    /// here.
    pub refs: Option<Ref<VimRefs>>,
    /// Maps to: CC `onUndo`.
    pub on_undo: Handler<()>,
    /// CC's `props.onChange('?')` (`:288-294`), which PromptInput's
    /// `onChange` takes for the help's toggle (`PromptInput.tsx:1150-1154`).
    pub on_help_toggle: Handler<()>,
}

/// CC's `handleVimInput` and what it works on.
#[derive(Clone)]
pub struct VimInput {
    mode: State<VimMode>,
    refs: Ref<VimRefs>,
    cursor_kept: Ref<bool>,
    on_undo: Handler<()>,
    on_help_toggle: Handler<()>,
}

/// What becomes of a key.
pub enum VimKey {
    /// `textInput.onInput(input, key)`.
    ToTextInput,
    Done(VimEdit),
}

/// Maps to: CC `useVimInput` (`:34-316`).
pub fn use_vim_input(hooks: &mut Hooks, props: UseVimInputProps) -> VimInput {
    let local_refs = hooks.use_ref(VimRefs::default);
    let mut refs = props.refs.unwrap_or(local_refs);

    let mut cursor_kept = hooks.use_ref(|| false);
    cursor_kept.set(false);

    // CC `VimTextInput.tsx:53-57`: a mode set from outside starts afresh
    // (`setModeExternal`, `:297-308`).
    let mode = props.mode.get();
    let current_mode = refs.read().vim_state.mode();
    if current_mode != mode {
        refs.write().vim_state = VimState::at_start_of(mode);
    }

    VimInput {
        mode: props.mode,
        refs,
        cursor_kept,
        on_undo: props.on_undo,
        on_help_toggle: props.on_help_toggle,
    }
}

impl VimInput {
    fn set_vim_state(&self, vim_state: VimState) {
        let mut refs = self.refs;
        refs.write().vim_state = vim_state;
    }

    /// CC drops the refs with the component, when it unmounts.
    pub fn reset(&self) {
        let mut refs = self.refs;
        refs.set(VimRefs::default());
    }

    /// Has the Escape now being handled leave the cursor where it is. In CC
    /// whoever else acts on that Escape comes after the vim input, so the
    /// cursor it sets is the one that stays.
    pub fn keep_cursor(&self) {
        let mut cursor_kept = self.cursor_kept;
        cursor_kept.set(true);
    }

    /// Maps to: CC `handleVimInput` (`:175-295`). `typed` is what the text
    /// input's filter made of the key's input, which only INSERT takes
    /// (`:177-181`).
    pub fn handle_vim_input(
        &self,
        code: &KeyCode,
        modifiers: &KeyModifiers,
        typed: &str,
        cursor: &Cursor,
    ) -> VimKey {
        let is_newline =
            matches!(code, KeyCode::Char(ch) if ctrl_j_inserts_newline(*ch, modifiers));
        if modifiers.contains(KeyModifiers::CONTROL) && !is_newline {
            return VimKey::ToTextInput;
        }
        let (input, typed) = if is_newline {
            ("\n".to_string(), "\n")
        } else {
            (ink_input_for_key(code, modifiers), typed)
        };
        let vim_state = self.refs.read().vim_state.clone();
        let command = match vim_state {
            VimState::Insert { mut inserted_text } => {
                match code {
                    KeyCode::Esc => {
                        return VimKey::Done(self.switch_to_normal_mode(inserted_text, cursor));
                    }
                    KeyCode::Enter => return VimKey::ToTextInput,
                    // Track inserted text for dot-repeat
                    KeyCode::Backspace | KeyCode::Delete => {
                        let kept = inserted_text.len() - last_grapheme(&inserted_text).len();
                        inserted_text.truncate(kept);
                    }
                    _ => inserted_text.push_str(typed),
                }
                self.set_vim_state(VimState::Insert { inserted_text });
                return VimKey::ToTextInput;
            }
            VimState::Normal { command } => command,
        };

        match code {
            // Escape in NORMAL mode cancels any pending command (replace,
            // operator, etc.)
            KeyCode::Esc => {
                self.set_vim_state(VimState::at_start_of(VimMode::Normal));
                return VimKey::Done(VimEdit::default());
            }
            // Pass Enter to base handler regardless of mode (allows
            // submission from NORMAL)
            KeyCode::Enter => return VimKey::ToTextInput,
            // In idle state, delegate arrow keys to base handler for cursor
            // movement and history fallback
            KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right
                if command == CommandState::Idle =>
            {
                return VimKey::ToTextInput;
            }
            _ => {}
        }

        // Backspace/Delete are only mapped in motion-expecting states. In
        // literal-char states (replace, find, operatorFind), mapping would
        // turn r+Backspace into "replace with h" and df+Delete into "delete
        // to next x". Delete additionally skips count state: in vim, N<Del>
        // removes a count digit rather than executing Nx; we don't implement
        // digit removal but should at least not turn a cancel into a
        // destructive Nx.
        let expects_motion = matches!(
            command,
            CommandState::Idle
                | CommandState::Count { .. }
                | CommandState::Operator { .. }
                | CommandState::OperatorCount { .. }
        );
        let in_count = matches!(command, CommandState::Count { .. });
        let vim_input = match code {
            KeyCode::Left => "h",
            KeyCode::Right => "l",
            KeyCode::Up => "k",
            KeyCode::Down => "j",
            KeyCode::Backspace if expects_motion => "h",
            KeyCode::Delete if expects_motion && !in_count => "x",
            _ => input.as_str(),
        };

        let result = transition(&command, vim_input);
        let executes = result.execute.is_some();
        let mut ctx = TransitionContext {
            operator: OperatorContext {
                cursor: cursor.clone(),
                persistent: self.refs.read().persistent.clone(),
                is_replay: false,
                edit: VimEdit::default(),
            },
            undo: false,
            on_dot_repeat: replay_last_change,
        };
        if let Some(execute) = result.execute {
            execute(&mut ctx);
        }

        let OperatorContext {
            persistent, edit, ..
        } = ctx.operator;
        let mut refs = self.refs;
        refs.write().persistent = persistent;
        if edit.enter_insert {
            // `switchToInsertMode` (`:49-59`).
            self.set_vim_state(VimState::at_start_of(VimMode::Insert));
            let mut mode = self.mode;
            mode.set(VimMode::Insert);
        } else if let Some(command) = result.next {
            self.set_vim_state(VimState::Normal { command });
        } else if executes {
            self.set_vim_state(VimState::at_start_of(VimMode::Normal));
        }

        if ctx.undo {
            (self.on_undo)(());
        }
        if input == "?" && command == CommandState::Idle {
            (self.on_help_toggle)(());
        }
        VimKey::Done(edit)
    }

    /// Maps to: CC `switchToNormalMode` (`:61-80`).
    fn switch_to_normal_mode(&self, inserted_text: String, cursor: &Cursor) -> VimEdit {
        if !inserted_text.is_empty() {
            let mut refs = self.refs;
            refs.write().persistent.last_change = Some(RecordedChange::Insert {
                text: inserted_text,
            });
        }
        self.set_vim_state(VimState::at_start_of(VimMode::Normal));
        let mut mode = self.mode;
        mode.set(VimMode::Normal);

        // Vim behavior: move cursor left by 1 when exiting insert mode
        // (unless at beginning of line or at offset 0).
        // @cometix offset: by one grapheme. CC goes back one UTF-16 unit,
        // into the middle of an emoji, where `x` then deletes half of it.
        let offset = cursor.offset();
        let stays =
            self.cursor_kept.get() || offset == 0 || cursor.text()[..offset].ends_with('\n');
        VimEdit {
            offset: (!stays).then(|| cursor.prev_offset(offset)),
            ..VimEdit::default()
        }
    }
}

/// Maps to: CC `replayLastChange` (`:109-173`).
fn replay_last_change(ctx: &mut OperatorContext) {
    let Some(change) = ctx.persistent.last_change.clone() else {
        return;
    };
    ctx.is_replay = true;
    match change {
        RecordedChange::Insert { text } => {
            let new_cursor = ctx.cursor.insert(&text);
            ctx.edit.text = Some(new_cursor.text().to_string());
            ctx.set_offset(new_cursor.offset());
        }
        RecordedChange::X { count } => execute_x(count, ctx),
        RecordedChange::Replace { character, count } => execute_replace(&character, count, ctx),
        RecordedChange::ToggleCase { count } => execute_toggle_case(count, ctx),
        RecordedChange::Indent { dir, count } => execute_indent(dir, count, ctx),
        RecordedChange::Join { count } => execute_join(count, ctx),
        RecordedChange::OpenLine { direction } => execute_open_line(direction, ctx),
        RecordedChange::Operator { op, motion, count } => {
            execute_operator_motion(op, &motion, count, ctx);
        }
        RecordedChange::OperatorFind {
            op,
            find,
            character,
            count,
        } => execute_operator_find(op, find, &character, count, ctx),
        RecordedChange::OperatorTextObj {
            op,
            scope,
            obj_type,
            count,
        } => execute_operator_text_obj(op, scope, &obj_type, count, ctx),
    }
}
