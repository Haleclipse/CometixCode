//! Maps to: CC `hooks/useTextInput.ts`.
//! This hook owns terminal input handling for controlled prompt text:
//! readline-style cursor movement, kill/yank, multiline submit/newline,
//! paste normalization, double Ctrl-C/D exit, and double-Esc clear.

use crate::hooks::use_double_press::{DoublePressState, use_double_press};
use crate::hooks::use_vim_input::{VimInput, VimKey};
use crate::keybindings::types::{ChordResolveResult, ContextName};
use crate::utils::cursor::{Cursor, RenderedLine, clamp_cursor};
use crate::utils::kill_ring::{reset_kill_accumulation, reset_yank_state};
use crate::utils::modifiers::{ModifierKey, is_modifier_pressed, prewarm_modifiers};
use crate::utils::string_utils::JsTrim;
use crate::utils::strip_ansi::strip_ansi;
use iocraft::prelude::*;
use std::collections::HashSet;

/// `useTextInput`'s two exit double presses, `handleCtrlC` and
/// `handleEmptyCtrlD` (`useTextInput.ts:108-120`, `:155-168`), and their
/// `onExit`: CC calls `onExit` from the double press, a callback this hook's
/// key handler cannot hold here, so the second press sets `should_exit` and
/// the input component takes it in its render body. CC has no type for it.
#[derive(Clone, Copy)]
pub struct TextInputExit {
    pub ctrl_c: DoublePressState,
    pub ctrl_d: DoublePressState,
    should_exit: State<bool>,
}

impl TextInputExit {
    pub fn should_exit(self) -> bool {
        self.should_exit.get()
    }

    /// `should_exit`, reset as it is read: CC `useDoublePress` calls its exit
    /// callback once per completed double press, not on every later render.
    pub fn take_should_exit(mut self) -> bool {
        let should_exit = self.should_exit.get();
        if should_exit {
            self.should_exit.set(false);
        }
        should_exit
    }

    pub fn clear(self) {
        self.ctrl_c.clear();
        self.ctrl_d.clear();
    }
}

fn use_text_input_exit(hooks: &mut Hooks) -> TextInputExit {
    let ctrl_c = use_double_press(hooks);
    let ctrl_d = use_double_press(hooks);
    let mut should_exit = hooks.use_state(|| false);

    if ctrl_c.take_triggered() || ctrl_d.take_triggered() {
        should_exit.set(true);
    }

    TextInputExit {
        ctrl_c,
        ctrl_d,
        should_exit,
    }
}

#[derive(Clone)]
pub struct UseTextInputOptions {
    pub value: State<String>,
    /// Source callbacks retained for the input event, before ancestor dispatch.
    pub on_change: Handler<String>,
    pub on_clear_input: Handler<()>,
    pub on_history_reset: Handler<()>,
    /// Maps to CC `useTextInput`'s `onSubmit`, called with the value at the
    /// key (`handleEnter`, `useTextInput.ts:247-267`, the call at `:266`);
    /// the key goes on to later listeners, as Ink's `useInput` does not stop
    /// them. `None` keeps
    /// the Enter for `take_pending_submit`, for callers whose submit handler
    /// is a render-time prop.
    pub on_submit: Option<Handler<String>>,
    /// Maps to CC BaseTextInput's `onPaste` / `onImagePaste` props
    /// (`textInputTypes.ts:123-139`), handed to its `usePasteHandler`
    /// (`BaseTextInput.tsx:48-58`). BaseTextInput's input listener is this
    /// hook's here, so the paste handler is mounted here.
    pub on_paste: Option<Handler<String>>,
    pub on_image_paste: Option<Handler<crate::hooks::use_paste_handler::PastedImage>>,
    pub cursor_offset: State<usize>,
    /// Maps to CC `useTextInput`'s `inlineGhostText` option. This is a
    /// render-only carrier; accepting it remains owned by useTypeahead.
    pub inline_ghost_text: Option<crate::hooks::use_typeahead::InlineGhostText>,
    pub focus: bool,
    pub multiline: bool,
    pub columns: usize,
    pub max_visible_lines: Option<usize>,
    /// Maps to CC `useTextInput`'s `mask` option (`mask = ''`), handed to
    /// `Cursor.render`; empty renders the text as is.
    pub mask: String,
    /// Maps to CC `useTextInput`'s `cursorChar` option, handed to
    /// `Cursor.render`: `' '` while the input shows its cursor, `''` otherwise.
    pub cursor_char: String,
    pub disable_cursor_movement_for_up_down_keys: bool,
    pub disable_escape_double_press: bool,
    /// Maps to: CC event-order parity for `useCancelRequest`. Ink delivers
    /// events parents-first, so CC's CancelRequestHandler wins Escape and an
    /// interrupting Ctrl+C. iocraft bubbles children-first, so when set,
    /// Escape — and Ctrl+C while it resolves to `app:interrupt`, which Cometix
    /// only does under a user binding — is left unconsumed for the ancestor.
    pub cancel_passthrough: bool,
    /// Native BaseTextInput event transport: retain text-level Escape processing
    /// but let the same event continue to a source parent cancel listener.
    pub escape_event_passthrough: bool,
    /// L1 Ink parent-before-input dispatch for CustomSelect navigation: ↑, ↓,
    /// Ctrl+P and Ctrl+N.
    pub select_navigation_passthrough: bool,
    /// The same for a parent that takes ↑ and ↓ only (the MCP form,
    /// `ElicitationDialog.tsx:798-807`): Ctrl+P and Ctrl+N stay the input's
    /// own (`useTextInput.ts:233-234`).
    pub arrow_navigation_passthrough: bool,
    /// Native transport for CC listener registration order. Ink dispatches
    /// input to listeners in the order they registered and stops at
    /// `stopImmediatePropagation` (`ink/events/emitter.ts:29-34`); handlers in
    /// these keybinding contexts registered before this input mounted — e.g.
    /// useHistorySearch's, registered with PromptInput, ahead of the
    /// HistorySearchInput TextInput that mounts when a search starts — so a
    /// key one of them takes never reaches the input. iocraft polls children
    /// first, so the input leaves such a key for them.
    pub preceding_keybinding_contexts: Vec<ContextName>,
    /// Maps to CC `useTextInput`'s `inputFilter`: what a key's input becomes
    /// before it is typed. CC's one filter keeps state in a ref; this one is
    /// given the cursor the key finds.
    pub input_filter: Option<fn(&str, &KeyModifiers, &Cursor) -> String>,
    /// CC's `useVimInput`, whose `onInput` calls this hook's for the keys
    /// that are not vim's.
    pub vim: Option<VimInput>,
}

pub struct TextInputState {
    pub value: State<String>,
    pub cursor_offset: State<usize>,
    pub pending_submit: State<Option<String>>,
    pub pending_history: State<Option<HistoryDirection>>,
    pub exit: TextInputExit,
    pub escape: DoublePressState,
    pub rendered_lines: Vec<RenderedLine>,
    pub cursor_line: usize,
    pub cursor_column: usize,
    pub viewport_char_offset: usize,
    pub viewport_char_end: usize,
    pub inline_ghost_text: Option<crate::hooks::use_typeahead::InlineGhostText>,
    /// CC `usePasteHandler`'s `isPasting`, which BaseTextInput reports
    /// through `onIsPastingChange` (`BaseTextInput.tsx:60-66`).
    pub is_pasting: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryDirection {
    Up,
    Down,
}

impl TextInputState {
    pub fn take_pending_submit(&mut self) -> Option<String> {
        let value = self.pending_submit.read().clone();
        if value.is_some() {
            self.pending_submit.set(None);
        }
        value
    }

    pub fn take_pending_history(&mut self) -> Option<HistoryDirection> {
        let value = self.pending_history.get();
        if value.is_some() {
            self.pending_history.set(None);
        }
        value
    }

    pub fn exit_hint(&self) -> Option<&'static str> {
        if self.exit.ctrl_c.is_pending() {
            Some("Press Ctrl-C again to exit")
        } else if self.exit.ctrl_d.is_pending() {
            Some("Press Ctrl-D again to exit")
        } else {
            None
        }
    }
}

/// Maps to: `useTextInput({...})`.
pub fn use_text_input(hooks: &mut Hooks, options: UseTextInputOptions) -> TextInputState {
    // CC `:98-101`.
    let is_apple_terminal = crate::utils::env::get().terminal.as_deref() == Some("Apple_Terminal");
    if is_apple_terminal {
        prewarm_modifiers();
    }
    let mut notifications = crate::context::notifications::use_notifications(hooks);
    let exit = use_text_input_exit(hooks);
    let escape = use_double_press(hooks);
    let keybinding_runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    let mut pending_submit = hooks.use_state(|| Option::<String>::None);
    let mut pending_history = hooks.use_state(|| Option::<HistoryDirection>::None);

    // Native controlled props expose byte offsets. Keep this hook's canonical
    // Cursor across their lossy projection: source UTF-16 can lie inside a
    // surrogate pair after a valid NFC insertion. External text/byte changes
    // invalidate the carrier; all editing remains in utils/Cursor's owner.
    let retained_cursor = hooks.use_ref(|| None::<(String, usize, Cursor)>);
    let _ = cursor_from_options(options.clone(), retained_cursor);
    let current_text = options.value.read().clone();

    // No `app:exit` registration here. CC's useTextInput registers no
    // keybinding: empty-input Ctrl-D is its hardcoded `handleEmptyCtrlD`
    // (useTextInput.ts:155-175, below), and `app:exit` belongs to the screen
    // that mounts useExitOnCtrlCD (Settings, dialogs, pickers). While such a
    // handler is active the registered-handler check below leaves the key to
    // it, whatever the mount order. In CC that is exact when the screen's
    // listener registered first (/config's language field mounts after the
    // pane). When both mount in one commit, Ink's child-first effects put the
    // input's listener first; it never stops propagation, so the screen's hook
    // still takes the key, and only the input's own onExit/onExitMessage also
    // fire there — which this port does not reproduce.

    // CC useTextInput.ts:126-153 owns only clear-input double Escape.
    // Preserve the render's originalValue in the event callback, as Ink does.
    // Do not classify a pending double press using a later render's text:
    // following keys in the same input batch may already have changed it.
    // PromptInput owns an independent counter for empty-input rewind.
    //
    // CC BaseTextInput `:48-58`: `usePasteHandler` wraps the input listener,
    // and `:50-56` reads the render's `isPasting`.
    let paste_handler = crate::hooks::use_paste_handler::use_paste_handler(
        hooks,
        crate::hooks::use_paste_handler::PasteHandlerProps {
            on_paste: options.on_paste.clone(),
            on_image_paste: options.on_image_paste.clone(),
        },
    );
    let is_pasting = paste_handler.is_pasting();
    hooks.use_propagated_terminal_events({
        let mut options = options.clone();
        move |event| {
            if !options.focus {
                return;
            }

            match event.event() {
                TerminalEvent::Paste(text) => {
                    // An empty paste nothing takes is left to others.
                    let mut consumed = true;
                    paste_handler.wrapped_on_input(text, true, || {
                        exit.clear();
                        reset_kill_accumulation();
                        reset_yank_state();

                        let inserted = normalize_paste(text);
                        if inserted.is_empty() {
                            consumed = false;
                            return;
                        }
                        let cursor =
                            cursor_from_options(options.clone(), retained_cursor).insert(&inserted);
                        set_from_cursor(options.clone(), retained_cursor, cursor);
                    });
                    if consumed {
                        event.stop_propagation();
                    }
                }
                TerminalEvent::Key(
                    key_event @ KeyEvent {
                        code,
                        kind,
                        modifiers,
                        ..
                    },
                ) if *kind != KeyEventKind::Release => {
                    // CC's input handler keeps the suspending Ctrl+Z
                    // (`ink/components/App.tsx:610-612`).
                    if crate::main::is_suspend_key(key_event) {
                        return;
                    }
                    let left_to_parent = match code {
                        KeyCode::Up | KeyCode::Down => {
                            options.select_navigation_passthrough
                                || options.arrow_navigation_passthrough
                        }
                        KeyCode::Char('p' | 'n') => {
                            options.select_navigation_passthrough
                                && modifiers.contains(KeyModifiers::CONTROL)
                        }
                        _ => false,
                    };
                    if left_to_parent {
                        return;
                    }
                    // Configurable actions mounted above TextInput must win
                    // over readline editing keys (notably dynamic command:*).
                    // Maps to: CC REPL handler mount order, where
                    // CommandKeybindingHandlers precedes PromptInput.
                    if let Some(runtime) = keybinding_runtime.as_ref().filter(|_| !matches!(code, KeyCode::Esc) || !options.escape_event_passthrough) {
                        if runtime.chord_pending() {
                            event.stop_propagation();
                            return;
                        }
                        // The vim input's Escape is its own, not to be
                        // configured (`useVimInput.ts:189-195`). In CC it
                        // comes before the prompt's keybindings; here one of
                        // those bound to Escape by the user still takes it.
                        let is_vim_escape = matches!(code, KeyCode::Esc) && options.vim.is_some();
                        if let Some(keystroke) =
                            crate::keybindings::matcher::key_event_to_keystroke(key_event)
                                .filter(|_| !is_vim_escape)
                        {
                            // A listener that registered before this input
                            // resolves the key in its own context, as its
                            // `useKeybinding` does (`[...activeContexts,
                            // context, 'Global']`, useKeybinding.ts:54-62).
                            for preceding in &options.preceding_keybinding_contexts {
                                let mut contexts: HashSet<ContextName> = runtime.active_contexts();
                                contexts.insert(preceding.clone());
                                contexts.insert(ContextName::Global);
                                if let ChordResolveResult::Match { action } =
                                    crate::keybindings::resolver::resolve_key_with_chord_state(
                                        Some(&keystroke),
                                        keystroke.key == "escape",
                                        &contexts,
                                        runtime.bindings().as_slice(),
                                        None,
                                    )
                                {
                                    if runtime.has_registered_handler(
                                        &action,
                                        &HashSet::from([preceding.clone()]),
                                    ) {
                                        return;
                                    }
                                }
                            }
                            let mut contexts: HashSet<ContextName> = runtime.active_contexts();
                            contexts.insert(ContextName::Chat);
                            contexts.insert(ContextName::Global);
                            match crate::keybindings::resolver::resolve_key_with_chord_state(
                                Some(&keystroke),
                                keystroke.key == "escape",
                                &contexts,
                                runtime.bindings().as_slice(),
                                None,
                            ) {
                                ChordResolveResult::Match { action }
                                    if runtime.has_registered_handler(&action, &contexts) =>
                                {
                                    return;
                                }
                                ChordResolveResult::Unbound => {
                                    event.stop_propagation();
                                    return;
                                }
                                _ => {}
                            }
                        }
                    }

                    // CC BaseTextInput `:48-58`: the paste handler sees the
                    // key first. Inside a paste's window the key joins the
                    // paste (Enter's input is empty) and the event is left
                    // to others, as CC returns without stopping it.
                    let input = ink_input_for_key(code, modifiers);
                    let mut joined_paste = true;
                    paste_handler.wrapped_on_input(&input, false, || joined_paste = false);
                    if joined_paste {
                        return;
                    }
                    // `:50-56`: while pasting, Enter does nothing here. It
                    // stops where this hook's own Enter would (an input with
                    // no `on_submit` keeps the key for `take_pending_submit`).
                    if is_pasting && matches!(code, KeyCode::Enter) {
                        if options.on_submit.is_none() {
                            event.stop_propagation();
                        }
                        return;
                    }

                    let cursor = cursor_from_options(options.clone(), retained_cursor);
                    // CC `:434-435`, and for vim `useVimInput.ts:177-181`.
                    let input = match options.input_filter {
                        Some(filter) => filter(&input, modifiers, &cursor),
                        None => input,
                    };

                    if let Some(vim) = options.vim.clone() {
                        if let VimKey::Done(edit) =
                            vim.handle_vim_input(code, modifiers, &input, &cursor)
                        {
                            // Cursor first, and the cursor's own (NFC) text
                            // where the key changed none, as
                            // `set_from_cursor` does.
                            if let Some(offset) = edit.offset {
                                let text =
                                    edit.text.unwrap_or_else(|| cursor.text().to_string());
                                options.cursor_offset.set(clamp_cursor(&text, offset));
                                let changed = *options.value.read() != text;
                                if changed {
                                    options.value.set(text.clone());
                                    (options.on_change)(text);
                                }
                                let mut retained_cursor = retained_cursor;
                                retained_cursor.set(None);
                            }
                            // As with the text input's own Escape below.
                            if matches!(code, KeyCode::Esc) && !options.escape_event_passthrough {
                                event.stop_propagation();
                            }
                            return;
                        }
                    }

                    let ctrl = modifiers.contains(KeyModifiers::CONTROL);
                    let alt = modifiers.contains(KeyModifiers::ALT);
                    let shift = modifiers.contains(KeyModifiers::SHIFT);
                    let is_plain_ctrl = *modifiers == KeyModifiers::CONTROL;

                    // Ctrl-C — CC useTextInput `handleCtrlC` (:108-120): clear
                    // the input, then double-press exit. With Ctrl+C bound to
                    // `app:exit` (default_bindings.rs, 2.0.x semantics) that
                    // holds in a running turn too; a screen's exit hook that
                    // owns `app:exit` was left the key above. Only when a user
                    // binds Ctrl+C back to `app:interrupt` does
                    // `cancel_passthrough` leave it to the interrupt's owner,
                    // which may sit in a context the check above does not see
                    // (PermissionRequest's Confirmation).
                    if is_plain_ctrl && matches!(code, KeyCode::Char('c') | KeyCode::Char('C')) {
                        let interrupt_bound = keybinding_runtime.as_ref().is_some_and(|runtime| {
                            crate::keybindings::matcher::key_event_to_keystroke(key_event)
                                .is_some_and(|keystroke| {
                                    let mut contexts = runtime.active_contexts();
                                    contexts.insert(ContextName::Global);
                                    matches!(
                                        crate::keybindings::resolver::resolve_key_with_chord_state(
                                            Some(&keystroke),
                                            false,
                                            &contexts,
                                            runtime.bindings().as_slice(),
                                            None,
                                        ),
                                        ChordResolveResult::Match { action } if action == "app:interrupt"
                                    )
                                })
                        });
                        if options.cancel_passthrough && interrupt_bound {
                            return;
                        }
                        reset_kill_accumulation();
                        reset_yank_state();
                        if !options.value.read().is_empty() {
                            options.value.set(String::new());
                            (options.on_change)(String::new());
                            options.cursor_offset.set(0);
                        }
                        exit.ctrl_c.press();
                        event.stop_propagation();
                        return;
                    }

                    // Ctrl-D — maps to useTextInput handleCtrlD: empty input
                    // uses double-press exit; non-empty deletes forward below.
                    if is_plain_ctrl
                        && matches!(code, KeyCode::Char('d') | KeyCode::Char('D'))
                        && options.value.read().is_empty()
                    {
                        reset_kill_accumulation();
                        reset_yank_state();
                        exit.ctrl_d.press();
                        event.stop_propagation();
                        return;
                    }

                    let mut next = None;
                    let mut submit = None;
                    let mut history = None;

                    update_ring_state_for_key(code, modifiers);

                    match code {
                        KeyCode::Esc => {
                            if options.cancel_passthrough {
                                // Leave the event for the ancestor cancel
                                // handler; do not count a double-press.
                                exit.clear();
                                return;
                            }
                            exit.clear();
                            if !options.disable_escape_double_press {
                                escape.press();
                                if escape.take_triggered() {
                                    // CC :138-150: all source effects run in this
                                    // event before a later ancestor can cancel.
                                    notifications.remove_notification("escape-again-to-clear");
                                    (options.on_clear_input)(());
                                    if !current_text.is_empty() {
                                        if !current_text.js_trim().is_empty() {
                                            crate::utils::prompt_history::add_to_history(&current_text);
                                        }
                                        options.value.set(String::new());
                                        (options.on_change)(String::new());
                                        options.cursor_offset.set(0);
                                        (options.on_history_reset)(());
                                    }
                                } else if !current_text.is_empty() {
                                    notifications.add_notification(crate::context::notifications::Notification::text(
                                        "escape-again-to-clear", "Esc again to clear", crate::context::notifications::NotificationPriority::Immediate,
                                    ).with_timeout_ms(1000));
                                }
                            }
                            if !options.escape_event_passthrough {
                                event.stop_propagation();
                            }
                            return;
                        }
                        // CC `mapKey` tests `key.ctrl` (`useTextInput.ts:342`)
                        // before `key.return` (`:366`): Ctrl+Enter goes to
                        // `handleCtrl`, which maps no return and does nothing.
                        KeyCode::Enter if ctrl => {
                            exit.clear();
                        }
                        KeyCode::Enter => {
                            exit.clear();
                            if options.multiline
                                && options.cursor_offset.get() > 0
                                && options
                                    .value
                                    .read()
                                    .as_bytes()
                                    .get(options.cursor_offset.get().saturating_sub(1))
                                    == Some(&b'\\')
                            {
                                // Track that the user has used backslash+return
                                // (`useTextInput.ts:253-254`), which turns the
                                // help's newline hint into `\⏎ for newline`.
                                let _ = crate::commands::terminal_setup::terminal_setup::mark_backslash_return_used();
                                next = Some(cursor.backspace().insert("\n"));
                            } else if modified_enter_inserts_newline(modifiers)
                                // Apple Terminal doesn't support custom
                                // Shift+Enter keybindings, so macOS is asked
                                // whether Shift is held (`:261-265`)
                                || (is_apple_terminal && is_modifier_pressed(ModifierKey::Shift))
                            {
                                next = Some(cursor.insert("\n"));
                            } else {
                                submit = Some(options.value.read().clone());
                            }
                        }
                        KeyCode::Backspace => {
                            exit.clear();
                            next = Some(if ctrl || alt {
                                cursor.kill_word_before()
                            } else {
                                cursor
                                    .delete_token_before()
                                    .unwrap_or_else(|| cursor.backspace())
                            });
                        }
                        KeyCode::Delete => {
                            exit.clear();
                            next = Some(if alt {
                                cursor.kill_to_line_end()
                            } else {
                                cursor.del()
                            });
                        }
                        KeyCode::Home => {
                            exit.clear();
                            next = Some(cursor.start_of_line());
                        }
                        KeyCode::End => {
                            exit.clear();
                            next = Some(cursor.end_of_line());
                        }
                        KeyCode::PageUp => {
                            exit.clear();
                            next = Some(cursor.start_of_line());
                        }
                        KeyCode::PageDown => {
                            exit.clear();
                            next = Some(cursor.end_of_line());
                        }
                        KeyCode::Left if ctrl || alt => {
                            exit.clear();
                            next = Some(cursor.prev_word());
                        }
                        KeyCode::Right if ctrl || alt => {
                            exit.clear();
                            next = Some(cursor.next_word());
                        }
                        KeyCode::Left => {
                            exit.clear();
                            next = Some(cursor.left());
                        }
                        KeyCode::Right => {
                            exit.clear();
                            next = Some(cursor.right());
                        }
                        KeyCode::Up if !shift => {
                            exit.clear();
                            if options.disable_cursor_movement_for_up_down_keys {
                                history = Some(HistoryDirection::Up);
                            } else {
                                let moved = cursor.up();
                                if moved.offset() == cursor.offset() && options.multiline {
                                    let logical = cursor.up_logical_line();
                                    if logical.offset() == cursor.offset() {
                                        history = Some(HistoryDirection::Up);
                                    } else {
                                        next = Some(logical);
                                    }
                                } else if moved.offset() == cursor.offset() {
                                    history = Some(HistoryDirection::Up);
                                } else {
                                    next = Some(moved);
                                }
                            }
                        }
                        KeyCode::Down if !shift => {
                            exit.clear();
                            if options.disable_cursor_movement_for_up_down_keys {
                                history = Some(HistoryDirection::Down);
                            } else {
                                let moved = cursor.down();
                                if moved.offset() == cursor.offset() && options.multiline {
                                    let logical = cursor.down_logical_line();
                                    if logical.offset() == cursor.offset() {
                                        history = Some(HistoryDirection::Down);
                                    } else {
                                        next = Some(logical);
                                    }
                                } else if moved.offset() == cursor.offset() {
                                    history = Some(HistoryDirection::Down);
                                } else {
                                    next = Some(moved);
                                }
                            }
                        }
                        KeyCode::Tab => {
                            exit.clear();
                            // Tab is owned by autocomplete/typeahead. If it reaches
                            // here, keep parity with CC: no text edit.
                        }
                        KeyCode::Char(c)
                            if ctrl_j_inserts_newline(*c, modifiers) =>
                        {
                            exit.clear();
                            next = Some(cursor.insert("\n"));
                        }
                        KeyCode::Char(c) if ctrl && matches!(c.to_ascii_lowercase(), 'n' | 'p') => {
                            exit.clear();
                            let is_down = c.to_ascii_lowercase() == 'n';
                            if options.disable_cursor_movement_for_up_down_keys {
                                history = Some(if is_down {
                                    HistoryDirection::Down
                                } else {
                                    HistoryDirection::Up
                                });
                            } else {
                                let moved = if is_down { cursor.down() } else { cursor.up() };
                                if moved.offset() == cursor.offset() && options.multiline {
                                    let logical = if is_down {
                                        cursor.down_logical_line()
                                    } else {
                                        cursor.up_logical_line()
                                    };
                                    if logical.offset() == cursor.offset() {
                                        history = Some(if is_down {
                                            HistoryDirection::Down
                                        } else {
                                            HistoryDirection::Up
                                        });
                                    } else {
                                        next = Some(logical);
                                    }
                                } else if moved.offset() == cursor.offset() {
                                    history = Some(if is_down {
                                        HistoryDirection::Down
                                    } else {
                                        HistoryDirection::Up
                                    });
                                } else {
                                    next = Some(moved);
                                }
                            }
                        }
                        KeyCode::Char(c) if ctrl => {
                            exit.clear();
                            next = ctrl_action(cursor, *c, options.clone());
                        }
                        KeyCode::Char(c) if alt => {
                            exit.clear();
                            next = meta_action(cursor, *c);
                        }
                        KeyCode::Char(_) => {
                            exit.clear();
                            next = Some(cursor.insert(&input));
                        }
                        _ => {
                            exit.clear();
                            reset_kill_accumulation();
                            reset_yank_state();
                        }
                    }

                    if let Some(text) = submit {
                        if let Some(on_submit) = options.on_submit.as_ref() {
                            on_submit(text);
                            return;
                        }
                        pending_submit.set(Some(text));
                        event.stop_propagation();
                        return;
                    }
                    if let Some(direction) = history {
                        pending_history.set(Some(direction));
                        event.stop_propagation();
                        return;
                    }
                    if let Some(cursor) = next {
                        set_from_cursor(options.clone(), retained_cursor, cursor);
                        // CC useTextInput.ts:477-485 edits without consuming
                        // the event. Later listeners (including the prompt's
                        // SessionBackgroundHint) must still receive Ctrl+B.
                    }
                }
                _ => {}
            }
        }
    });

    let cursor = cursor_from_options(options.clone(), retained_cursor);
    let pos = cursor.get_position();
    let viewport_start_line = cursor.get_viewport_start_line(options.max_visible_lines);
    let rendered_lines = cursor.render_lines(
        &options.cursor_char,
        options.max_visible_lines,
        &options.mask,
    );
    let viewport_char_offset = cursor.get_viewport_char_offset(options.max_visible_lines);
    let viewport_char_end = cursor.get_viewport_char_end(options.max_visible_lines);

    TextInputState {
        value: options.value,
        cursor_offset: options.cursor_offset,
        pending_submit,
        pending_history,
        exit,
        escape,
        rendered_lines,
        cursor_line: pos.line.saturating_sub(viewport_start_line),
        cursor_column: pos.column,
        viewport_char_offset,
        viewport_char_end,
        inline_ghost_text: options.inline_ghost_text,
        is_pasting,
    }
}

/// Maps to: Ink `InputEvent`'s `input` for a key (`ink/events/input-event.ts:
/// 58-185`): the character typed, the key's name under Ctrl (its letter;
/// `space` becomes ' '), and '' for the keys Ink names (Enter, Tab, Escape,
/// the arrows and the rest of `nonAlphanumericKeys`).
pub(crate) fn ink_input_for_key(code: &KeyCode, modifiers: &KeyModifiers) -> String {
    match code {
        KeyCode::Char(character) if modifiers.contains(KeyModifiers::CONTROL) => {
            character.to_ascii_lowercase().to_string()
        }
        // Ctrl+Space arrives as NUL (`input-event.ts:67-69`).
        KeyCode::Null if modifiers.contains(KeyModifiers::CONTROL) => " ".to_string(),
        KeyCode::Char(character) => character.to_string(),
        _ => String::new(),
    }
}

fn cursor_from_options(
    mut options: UseTextInputOptions,
    mut retained: Ref<Option<(String, usize, Cursor)>>,
) -> Cursor {
    let text = options.value.read().clone();
    let byte_offset = options.cursor_offset.get();
    let previous = retained.read().clone();
    let cursor = if let Some((_, _, cursor)) =
        previous.filter(|(external_text, external_offset, _)| {
            external_text == &text && *external_offset == byte_offset
        }) {
        Cursor::from_text_utf16(text.clone(), options.columns, cursor.offset_utf16())
    } else {
        // Preserve the existing external-byte API's clamp. It cannot represent
        // a surrogate-internal source position; internally produced positions
        // take the canonical branch above instead of being clamped again.
        let clamped = clamp_cursor(&text, byte_offset);
        if clamped != byte_offset {
            options.cursor_offset.set(clamped);
        }
        Cursor::from_text(text.clone(), options.columns, clamped)
    };
    *retained.write() = Some((text, options.cursor_offset.get(), cursor.clone()));
    cursor
}

fn set_from_cursor(
    mut options: UseTextInputOptions,
    mut retained: Ref<Option<(String, usize, Cursor)>>,
    cursor: Cursor,
) {
    // Cursor first: `on_change` observers report the edit's full state (text
    // and caret) to their owner, and must not see the previous caret.
    options.cursor_offset.set(cursor.offset());
    if options.value.read().as_str() != cursor.text() {
        options.value.set(cursor.text().to_string());
        (options.on_change)(cursor.text().to_string());
    }
    *retained.write() = Some((cursor.text().to_string(), cursor.offset(), cursor));
}

fn modified_enter_inserts_newline(modifiers: &KeyModifiers) -> bool {
    modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT)
}

/// A bare LF — legacy Ctrl+J, or a terminal sending LF for Ctrl+Enter — is
/// CC's key name `enter` (not `return`), whose input `"\n"` the default
/// branch inserts in any text input (`ink/parse-keypress.ts:701-705`,
/// `useTextInput.ts:380-407`). The crossterm input stream reads LF in raw
/// mode as Ctrl+J, the same event a Kitty-encoded Ctrl+J gives, so both
/// insert the newline here; CC does nothing for the Kitty one (`handleCtrl`
/// has no `j`) — UI-112.
pub(crate) fn ctrl_j_inserts_newline(c: char, modifiers: &KeyModifiers) -> bool {
    c.to_ascii_lowercase() == 'j'
        && modifiers.contains(KeyModifiers::CONTROL)
        && !modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT)
}

fn ctrl_action(cursor: Cursor, c: char, mut options: UseTextInputOptions) -> Option<Cursor> {
    match c.to_ascii_lowercase() {
        'a' => Some(cursor.start_of_line()),
        'b' => Some(cursor.left()),
        'd' => {
            if cursor.text().is_empty() {
                options.cursor_offset.set(0);
                None
            } else {
                Some(cursor.del())
            }
        }
        'e' => Some(cursor.end_of_line()),
        'f' => Some(cursor.right()),
        'h' => Some(
            cursor
                .delete_token_before()
                .unwrap_or_else(|| cursor.backspace()),
        ),
        'k' => Some(cursor.kill_to_line_end()),
        'n' => {
            // Handled by Up/Down paths in terminals that expose arrows; keep
            // readline parity when Ctrl-N arrives as a char event.
            Some(cursor.down())
        }
        'p' => Some(cursor.up()),
        'u' => Some(cursor.kill_to_line_start()),
        'w' => Some(cursor.kill_word_before()),
        'y' => Some(cursor.yank()),
        _ => None,
    }
}

fn meta_action(cursor: Cursor, c: char) -> Option<Cursor> {
    match c.to_ascii_lowercase() {
        'b' => Some(cursor.prev_word()),
        'd' => Some(cursor.delete_word_after()),
        'f' => Some(cursor.next_word()),
        'y' => Some(cursor.yank_pop()),
        _ => None,
    }
}

/// Maps to: CC `useTextInput.ts:391-407`, the text a paste inserts where no
/// `onPaste` takes it, in a single-line input too (`multiline` is only about
/// Enter and the arrows). Line breaks stay, each `\r` as `\n`, so a CRLF is
/// two. One `\r` at the end goes, unless it is all there is or a backslash or
/// another break is before it.
///
/// @cometix offset: where a last `\r` follows other text, is its only one and
/// has no backslash before it, CC also submits (`:485-500`), taking it for an
/// Enter that arrived with the text. Here a paste never submits.
///
/// CC's input event has cut a leading ESC off by then
/// (`ink/events/input-event.ts:96-98`), which leaves the rest of its escape
/// code in the text (`[31m`). Here the whole code is removed.
fn normalize_paste(text: &str) -> String {
    let text = strip_ansi(text);
    let text = match text.strip_suffix('\r') {
        Some(rest) if rest.ends_with(|last: char| !matches!(last, '\\' | '\r' | '\n')) => rest,
        _ => text.as_ref(),
    };
    text.replace('\r', "\n")
}

fn update_ring_state_for_key(code: &KeyCode, modifiers: &KeyModifiers) {
    if !is_kill_key(code, modifiers) {
        reset_kill_accumulation();
    }
    if !is_yank_key(code, modifiers) {
        reset_yank_state();
    }
}

fn is_kill_key(code: &KeyCode, modifiers: &KeyModifiers) -> bool {
    let ctrl = modifiers.contains(KeyModifiers::CONTROL);
    let alt = modifiers.contains(KeyModifiers::ALT);
    match code {
        KeyCode::Char(c) if ctrl && matches!(c.to_ascii_lowercase(), 'k' | 'u' | 'w') => true,
        KeyCode::Backspace | KeyCode::Delete if alt => true,
        _ => false,
    }
}

fn is_yank_key(code: &KeyCode, modifiers: &KeyModifiers) -> bool {
    let ctrl_or_alt = modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    matches!(code, KeyCode::Char(c) if ctrl_or_alt && c.to_ascii_lowercase() == 'y')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_render::{KeyBatch, play_keys};

    fn input_test_store() -> crate::state::store::AppStore {
        crate::utils::process_runtime::initialize_test_process_runtime();
        crate::state::store::AppStore::new(crate::state::app_state_store::AppState::default(), None)
    }

    #[derive(Default, Props)]
    struct EscapeEditingProbeProps {
        disabled: bool,
        escape_event_passthrough: bool,
    }

    #[component]
    fn EscapeEditingProbe(
        props: &EscapeEditingProbeProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let value = hooks.use_state(|| "x".to_string());
        let cursor_offset = hooks.use_state(|| 1usize);
        let cleared = hooks.use_state(Vec::<String>::new);
        let original_value = value.read().clone();
        let _input = use_text_input(
            &mut hooks,
            UseTextInputOptions {
                on_change: Handler::default(),
                on_clear_input: Handler::from(move |_| {
                    let mut cleared = cleared;
                    let mut values = cleared.read().clone();
                    values.push(original_value.clone());
                    cleared.set(values);
                }),
                on_history_reset: Handler::default(),
                on_submit: None,
                on_paste: None,
                on_image_paste: None,
                value,
                cursor_offset,
                inline_ghost_text: None,
                focus: true,
                multiline: true,
                columns: 80,
                max_visible_lines: None,
                mask: String::new(),
                cursor_char: " ".to_string(),
                disable_cursor_movement_for_up_down_keys: false,
                disable_escape_double_press: props.disabled,
                cancel_passthrough: false,
                escape_event_passthrough: props.escape_event_passthrough,
                select_navigation_passthrough: false,
                arrow_navigation_passthrough: false,
                preceding_keybinding_contexts: Vec::new(),
                input_filter: None,
                vim: None,
            },
        );
        element! { Text(content: format!("value={:?} cleared={:?}", value.read().as_str(), cleared.read().as_slice())) }
    }

    #[test]
    fn escape_editing_matches_official_event_time_and_independent_timer() {
        // CC useTextInput.ts:126-153,320-330: clear in the callback, with
        // originalValue from this render. Other keys do not reset its timer.
        let press = |code| TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code));
        let esc = || press(KeyCode::Esc);
        for escape_event_passthrough in [false, true] {
            for (disabled, events, expected) in [
                (
                    false,
                    vec![esc(), press(KeyCode::Left), esc()],
                    "value=\"\" cleared=[\"x\"]",
                ),
                (
                    false,
                    vec![esc(), esc(), press(KeyCode::Backspace)],
                    "value=\"\" cleared=[\"x\"]",
                ),
                (
                    false,
                    vec![esc(), esc(), esc(), esc()],
                    "value=\"\" cleared=[\"x\", \"x\"]",
                ),
                (
                    false,
                    vec![
                        esc(),
                        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Release, KeyCode::Esc)),
                    ],
                    "value=\"x\" cleared=[]",
                ),
                (true, vec![esc(), esc()], "value=\"x\" cleared=[]"),
            ] {
                // One terminal read, inside the double-press window (800 ms,
                // product time: CC useDoublePress.ts:6). `cleared` is a count
                // and `cleared=[]` a negative, so they are read on the exit
                // frame, after every render the keys led to.
                let app = element! {
                    ContextProvider(value: Context::owned(input_test_store())) {
                        ContextProvider(value: Context::owned(crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings())) {
                            FocusScope(handle_keys: false) { EscapeEditingProbe(disabled, escape_event_passthrough) }
                        }
                    }
                }
                .into_any();
                let played = play_keys(app, (90, 3), KeyBatch::all_at_once(events));
                let text = played.frames.last().expect("a frame").to_string();
                assert!(
                    text.contains(expected),
                    "passthrough={escape_event_passthrough}; expected {expected}; frame={text}"
                );
            }
        }
    }

    #[derive(Default, Props)]
    struct CtrlCProbeProps {
        cancel_passthrough: bool,
    }

    #[component]
    fn CtrlCProbe(props: &CtrlCProbeProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let value = hooks.use_state(|| "x".to_string());
        let cursor_offset = hooks.use_state(|| 1usize);
        let input = use_text_input(
            &mut hooks,
            UseTextInputOptions {
                on_change: Handler::default(),
                on_clear_input: Handler::default(),
                on_history_reset: Handler::default(),
                on_submit: None,
                on_paste: None,
                on_image_paste: None,
                value,
                cursor_offset,
                inline_ghost_text: None,
                focus: true,
                multiline: true,
                columns: 80,
                max_visible_lines: None,
                mask: String::new(),
                cursor_char: " ".to_string(),
                disable_cursor_movement_for_up_down_keys: false,
                disable_escape_double_press: false,
                cancel_passthrough: props.cancel_passthrough,
                escape_event_passthrough: false,
                select_navigation_passthrough: false,
                arrow_navigation_passthrough: false,
                preceding_keybinding_contexts: Vec::new(),
                input_filter: None,
                vim: None,
            },
        );
        element! {
            Text(content: format!(
                "value={:?} hint={}",
                value.read().as_str(),
                input.exit_hint().unwrap_or("none"),
            ))
        }
    }

    #[test]
    fn ctrl_c_is_the_inputs_while_a_turn_runs() {
        // Cometix binds Ctrl+C to app:exit (2.0.x semantics), which nothing
        // above a bare input owns, so even with `cancel_passthrough` (a
        // running turn, a Select's input) the key is CC's handleCtrlC
        // (useTextInput.ts:108-120): clear, then arm the double press.
        let press = |code, modifiers| {
            let mut key = KeyEvent::new(KeyEventKind::Press, code);
            key.modifiers = modifiers;
            TerminalEvent::Key(key)
        };
        for cancel_passthrough in [false, true] {
            // The settled frame is read before the run's exit key, which
            // would clear the pending hint.
            let app = element! {
                ContextProvider(value: Context::owned(input_test_store())) {
                    ContextProvider(value: Context::owned(crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings())) {
                        FocusScope(handle_keys: false) { CtrlCProbe(cancel_passthrough) }
                    }
                }
            }
            .into_any();
            let played = play_keys(
                app,
                (90, 3),
                KeyBatch::all_at_once(vec![press(KeyCode::Char('c'), KeyModifiers::CONTROL)]),
            );
            let text = played.settled.last().expect("a frame").to_string();
            assert!(
                text.contains("value=\"\" hint=Press Ctrl-C again to exit"),
                "cancel_passthrough={cancel_passthrough}; frame={text}"
            );
        }
    }

    #[component]
    fn IdleExitActionChild(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let value = hooks.use_state(String::new);
        let cursor_offset = hooks.use_state(|| 0usize);
        let input = use_text_input(
            &mut hooks,
            UseTextInputOptions {
                on_change: Handler::default(),
                on_clear_input: Handler::default(),
                on_history_reset: Handler::default(),
                on_submit: None,
                on_paste: None,
                on_image_paste: None,
                value,
                cursor_offset,
                inline_ghost_text: None,
                focus: true,
                multiline: true,
                columns: 80,
                max_visible_lines: None,
                mask: String::new(),
                cursor_char: " ".to_string(),
                disable_cursor_movement_for_up_down_keys: false,
                disable_escape_double_press: false,
                cancel_passthrough: false,
                escape_event_passthrough: false,
                select_navigation_passthrough: false,
                arrow_navigation_passthrough: false,
                preceding_keybinding_contexts: Vec::new(),
                input_filter: None,
                vim: None,
            },
        );
        let status = if input.exit.should_exit() {
            "exited"
        } else {
            input.exit_hint().unwrap_or("waiting")
        };
        element! { Text(content: status.to_string()) }
    }

    #[component]
    fn IdleExitActionHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let runtime = hooks.use_const(|| {
            let mut bindings = crate::keybindings::default_bindings::default_bindings();
            bindings.push(crate::keybindings::types::ParsedBinding {
                chord: crate::keybindings::parser::parse_chord("f6"),
                action: Some("app:exit".to_string()),
                context: ContextName::Global,
            });
            crate::keybindings::keybinding_context::KeybindingRuntime::new(bindings)
        });
        let runtime = crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
            &mut hooks, runtime,
        );
        element! {
            ContextProvider(value: Context::owned(runtime)) {

                IdleExitActionChild
            }
        }
    }

    #[test]
    fn modified_enter_newline_matches_prompt_multiline_shortcuts() {
        assert!(modified_enter_inserts_newline(&KeyModifiers::SHIFT));
        assert!(modified_enter_inserts_newline(&KeyModifiers::ALT));
        assert!(!modified_enter_inserts_newline(&KeyModifiers::CONTROL));
        assert!(!modified_enter_inserts_newline(&KeyModifiers::empty()));
    }

    #[test]
    fn idle_text_input_exits_on_hardcoded_ctrl_d_not_on_an_app_exit_remap() {
        // CC useTextInput registers no keybinding: an `app:exit` remap (F6
        // here) reaches only a screen that mounts useExitOnCtrlCD, and a bare
        // input has none, while empty-input Ctrl-D is its hardcoded
        // `handleEmptyCtrlD` double press (useTextInput.ts:155-175). Each
        // pair is one terminal read, inside the double-press window (800 ms,
        // product time: CC useDoublePress.ts:6). The exit latches, so the
        // frame after the F6 pair shows any exit it caused although another
        // pair follows.
        crate::utils::process_runtime::initialize_test_process_runtime();
        let press = |code| TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code));
        let mut ctrl_d = KeyEvent::new(KeyEventKind::Press, KeyCode::Char('d'));
        ctrl_d.modifiers = KeyModifiers::CONTROL;
        let app = element! { ContextProvider(value: Context::owned(input_test_store())) { FocusScope(handle_keys: false) { IdleExitActionHarness } } }
            .into_any();
        let played = play_keys(
            app,
            (40, 5),
            vec![
                KeyBatch::new(vec![press(KeyCode::F(6)), press(KeyCode::F(6))]),
                KeyBatch::new(vec![
                    TerminalEvent::Key(ctrl_d.clone()),
                    TerminalEvent::Key(ctrl_d),
                ]),
            ],
        );
        let after_remap = played.settled[1].to_string();
        let after_ctrl_d = played.settled[2].to_string();

        assert!(
            !after_remap.contains("exited"),
            "two F6 presses must not exit a bare input; frame=\n{after_remap}"
        );
        assert!(
            after_ctrl_d.contains("exited"),
            "a double Ctrl-D in the empty input exits; canvas=\n{after_ctrl_d}"
        );
    }
}
