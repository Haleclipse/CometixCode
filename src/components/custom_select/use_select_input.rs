//! Maps to: CC `components/CustomSelect/use-select-input.ts`.
//!
//! Two input layers, matching CC:
//! - `select:next` / `select:previous` / `select:accept` / `select:cancel`
//!   through the keybinding runtime in the Select context (inactive while
//!   the focused option is an input — CC :115 `if (!isInInput)`).
//! - Raw terminal events for number-key selection (full-width digits
//!   normalized, CC :175/:255-282), pageUp/pageDown (:233-239), and the
//!   multi-select space toggle (:241-253).
//!
//! Registers the `select` overlay while cancellable (CC :99-101
//! useRegisterOverlay) so the cancel-request handler leaves Escape alone.
//!
//! Tab reports the focused value for input-mode toggling (CC :181-184) when
//! the caller has an `onInputModeToggle`. Not yet wired (no consumer):
//! image selection mode (CC :185-231).
//!
//! Keybinding handlers must be Send + 'static, so accept/cancel surface as
//! take-able events the consumer maps onto its callbacks in the component
//! body (the same seam as PromptInput's take_pending_* pattern).
//!
//! Keys read together (CC `App.tsx:388-400` runs a read's keys in one
//! batch, no render between them) reach CC's handlers in arrival order, so
//! `[Esc, Enter]` calls `onCancel` and then `onChange`, and a resolve-once
//! consumer keeps the cancel. The four Select actions are one
//! `use_keybindings` set, as CC's, which sees a frame's keys in order; an
//! accept is stamped with its arrival and held back from
//! [`SelectInputEvents::take_accepted`] while a cancel that arrived before
//! it is untaken, so a consumer taking both meets them in that order. Each
//! slot keeps its earliest untaken event: the one a resolve-once consumer
//! answers with, where CC calls the callback again for a later one.
//! Deviation: the held-back accept comes a render later, after whatever
//! the cancel changed, or not at all if the cancel unmounted the Select;
//! CC calls `onChange` with the same render's closure either way.
//! Number keys come from the raw hook, which iocraft runs after the
//! keybinding hook has seen the whole frame (PORTING "一帧读到多个按键"):
//! a number before an Esc in one frame is ordered after it, the cancel.
//!
//! As in CC, accept takes the option focused when the Select last rendered
//! (its closure's `state.focusedValue`, `:136-147`), not one an arrow read
//! in the same batch moved to: navigation dispatches to a reducer, so
//! arrows add up, but accept and `selectFocusedOption` read the render's
//! value.

use super::use_select_state::SelectState;
use crate::context::overlay_context::OverlayRegistration;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::{KeybindingHandlers, use_keybindings};
use iocraft::prelude::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Maps to: CC `disableSelection?: boolean | 'numeric'`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisableSelection {
    #[default]
    No,
    Yes,
    Numeric,
}

/// Per-option facts the input layer needs (CC reads them off the options
/// array and the inputValues map).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectInputOptionMeta {
    pub value: String,
    pub disabled: bool,
    pub is_input: bool,
    /// CC: `inputValues.get(value)?.trim()` non-empty (pre-filled input).
    pub input_has_value: bool,
    pub allow_empty_submit_to_cancel: bool,
}

pub struct UseSelectInputOptions {
    pub is_disabled: bool,
    pub disable_selection: DisableSelection,
    pub is_multi_select: bool,
    /// CC: `!!state.onCancel` — gates select:cancel and overlay registration.
    pub has_on_cancel: bool,
    /// CC: `onUpFromFirstItem` provided — pressing up on the first item
    /// (with the viewport at the top) emits the edge event instead of
    /// wrapping (:126-135).
    pub has_on_up_from_first_item: bool,
    /// CC: `onDownFromLastItem` provided — pressing down on the last item
    /// emits the edge event instead of wrapping (:116-125).
    pub has_on_down_from_last_item: bool,
    /// CC: `onInputModeToggle` provided — Tab reports the focused value
    /// (:181-184).
    pub has_on_input_mode_toggle: bool,
    pub option_metas: Vec<SelectInputOptionMeta>,
}

impl Default for UseSelectInputOptions {
    fn default() -> Self {
        Self {
            is_disabled: false,
            disable_selection: DisableSelection::No,
            is_multi_select: false,
            has_on_cancel: false,
            has_on_up_from_first_item: false,
            has_on_down_from_last_item: false,
            has_on_input_mode_toggle: false,
            option_metas: Vec::new(),
        }
    }
}

/// Accept/cancel/toggle/edge events for the component body to map onto its
/// callbacks (CC calls onChange/onCancel/onUpFromFirstItem directly inside
/// the handlers).
#[derive(Clone, Copy)]
pub struct SelectInputEvents {
    /// The earliest untaken accept, with its arrival stamp.
    accepted: State<Option<(u64, String)>>,
    /// The earliest untaken cancel's arrival stamp.
    cancelled: State<Option<u64>>,
    toggled: State<Option<String>>,
    up_from_first: State<bool>,
    down_from_last: State<bool>,
    input_mode_toggled: State<Option<String>>,
}

impl SelectInputEvents {
    /// Tab on the focused option (CC onInputModeToggle, :181-184).
    pub fn take_input_mode_toggle(&self) -> Option<String> {
        let toggled = self.input_mode_toggled.read().clone();
        if toggled.is_some() {
            let mut state = self.input_mode_toggled;
            state.set(None);
        }
        toggled
    }

    /// The value committed via Enter or a number key (CC onChange). Held
    /// back while a cancel that arrived before it is untaken: CC calls
    /// `onCancel` first, and the accept comes once the cancel is taken.
    pub fn take_accepted(&self) -> Option<String> {
        let (arrived, value) = self.accepted.read().clone()?;
        if self
            .cancelled
            .get()
            .is_some_and(|cancelled| cancelled < arrived)
        {
            return None;
        }
        let mut state = self.accepted;
        state.set(None);
        Some(value)
    }

    /// Escape while cancellable (CC onCancel).
    pub fn take_cancelled(&self) -> bool {
        let cancelled = self.cancelled.get().is_some();
        if cancelled {
            let mut state = self.cancelled;
            state.set(None);
        }
        cancelled
    }

    /// Space toggle on the focused option (multi-select, CC :241-253).
    pub fn take_toggled(&self) -> Option<String> {
        let toggled = self.toggled.read().clone();
        if toggled.is_some() {
            let mut state = self.toggled;
            state.set(None);
        }
        toggled
    }

    /// Up pressed on the first item with the viewport at the top
    /// (CC onUpFromFirstItem).
    pub fn take_up_from_first_item(&self) -> bool {
        let fired = self.up_from_first.get();
        if fired {
            let mut state = self.up_from_first;
            state.set(false);
        }
        fired
    }

    /// Down pressed on the last item (CC onDownFromLastItem).
    pub fn take_down_from_last_item(&self) -> bool {
        let fired = self.down_from_last.get();
        if fired {
            let mut state = self.down_from_last;
            state.set(false);
        }
        fired
    }
}

fn focused_meta(
    state: &SelectState,
    metas: &[SelectInputOptionMeta],
) -> Option<SelectInputOptionMeta> {
    let focused = state.focused_value()?;
    metas.iter().find(|meta| meta.value == focused).cloned()
}

/// Maps to: CC digit normalization (`normalizeFullWidthDigits`).
fn normalize_digit(character: char) -> Option<u32> {
    match character {
        '0'..='9' => character.to_digit(10),
        '０'..='９' => Some(character as u32 - '０' as u32),
        _ => None,
    }
}

/// Maps to: CC `useSelectInput`.
pub fn use_select_input(
    hooks: &mut Hooks,
    state: SelectState,
    options: UseSelectInputOptions,
) -> SelectInputEvents {
    let accepted = hooks.use_state(|| Option::<(u64, String)>::None);
    let cancelled = hooks.use_state(|| Option::<u64>::None);
    // Arrival stamps for accept and cancel, across both input layers.
    let arrivals = hooks.use_const(|| Arc::new(AtomicU64::new(0)));
    let toggled = hooks.use_state(|| Option::<String>::None);
    let up_from_first = hooks.use_state(|| false);
    let down_from_last = hooks.use_state(|| false);
    let input_mode_toggled = hooks.use_state(|| Option::<String>::None);
    let events = SelectInputEvents {
        accepted,
        cancelled,
        toggled,
        up_from_first,
        down_from_last,
        input_mode_toggled,
    };
    let has_on_input_mode_toggle = options.has_on_input_mode_toggle;

    // CC :99-101 — register the 'select' overlay while cancellable so the
    // cancel-request handler won't intercept Escape.
    let mut overlay = hooks.use_state(|| Option::<OverlayRegistration>::None);
    let app_store = hooks.try_use_context::<crate::state::store::AppStore>();
    if options.has_on_cancel {
        if overlay.read().is_none() {
            if let Some(store) = app_store.as_deref() {
                let registration = OverlayRegistration::register(store.clone(), "select");
                overlay.set(Some(registration));
            }
        }
    } else if overlay.read().is_some() {
        overlay.set(None);
    }

    let keybinding_runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());

    let is_disabled = options.is_disabled;
    let disable_selection = options.disable_selection;
    let is_multi_select = options.is_multi_select;
    let has_on_cancel = options.has_on_cancel;
    let has_on_up_from_first_item = options.has_on_up_from_first_item;
    let has_on_down_from_last_item = options.has_on_down_from_last_item;
    let metas = options.option_metas;

    // CC :112-173 — one handler set in the Select context, active while not
    // disabled: navigation and accept while the focused option is not an
    // input (CC :115), cancel while cancellable (:150-154).
    let mut handlers: KeybindingHandlers = Vec::new();
    if !focused_meta(&state, &metas).is_some_and(|meta| meta.is_input) {
        let metas_for_next = metas.clone();
        let mut down_from_last = down_from_last;
        handlers.push((
            "select:next".to_string(),
            Box::new(move || {
                // CC :116-125 — with onDownFromLastItem, the last item emits
                // the edge event instead of wrapping.
                if has_on_down_from_last_item {
                    let last = metas_for_next.last().map(|meta| meta.value.clone());
                    if last.is_some() && state.focused_value() == last {
                        down_from_last.set(true);
                        return true;
                    }
                }
                state.navigation.focus_next_option();
                true
            }),
        ));
        let metas_for_previous = metas.clone();
        let mut up_from_first = up_from_first;
        handlers.push((
            "select:previous".to_string(),
            Box::new(move || {
                // CC :126-135 — with onUpFromFirstItem and the viewport at
                // the top, the first item emits the edge event instead of
                // wrapping.
                if has_on_up_from_first_item && state.navigation.snapshot().visible_from_index == 0
                {
                    let first = metas_for_previous.first().map(|meta| meta.value.clone());
                    if first.is_some() && state.focused_value() == first {
                        up_from_first.set(true);
                        return true;
                    }
                }
                state.navigation.focus_previous_option();
                true
            }),
        ));
        let metas_for_accept = metas.clone();
        let mut accepted = accepted;
        let arrivals = Arc::clone(&arrivals);
        // The render's focused option, which CC's closure reads.
        let focused_at_render = state.focused_value();
        handlers.push((
            "select:accept".to_string(),
            Box::new(move || {
                // CC :136-147.
                if disable_selection == DisableSelection::Yes {
                    return true;
                }
                let Some(focused) = focused_at_render.clone() else {
                    return true;
                };
                if metas_for_accept
                    .iter()
                    .any(|meta| meta.value == focused && meta.disabled)
                {
                    return true;
                }
                // `selectFocusedOption`: `setValue(navigation.focusedValue)`
                // of the same render (use-select-state.ts:146-148).
                let mut value = state.value;
                value.set(Some(focused.clone()));
                if accepted.read().is_none() {
                    accepted.set(Some((arrivals.fetch_add(1, Ordering::SeqCst), focused)));
                }
                true
            }),
        ));
    }
    if has_on_cancel {
        let mut cancelled = cancelled;
        let arrivals = Arc::clone(&arrivals);
        handlers.push((
            "select:cancel".to_string(),
            Box::new(move || {
                if cancelled.get().is_none() {
                    cancelled.set(Some(arrivals.fetch_add(1, Ordering::SeqCst)));
                }
                true
            }),
        ));
    }
    use_keybindings(
        hooks,
        keybinding_runtime,
        handlers,
        ContextName::Select,
        move || !is_disabled,
    );

    // CC :173-286 — remaining raw keys: numbers, pageUp/pageDown, space.
    hooks.use_propagated_terminal_events({
        let metas = metas;
        let mut accepted = accepted;
        let mut toggled = toggled;
        let mut accept = move |value: String| {
            if accepted.read().is_none() {
                accepted.set(Some((arrivals.fetch_add(1, Ordering::SeqCst), value)));
            }
        };
        move |event| {
            if is_disabled {
                return;
            }
            let TerminalEvent::Key(key_event) = event.event() else {
                return;
            };
            if key_event.kind == KeyEventKind::Release {
                return;
            }
            // CC :181-184: Tab (shift or not) toggles the focused option's
            // input mode; the key is not stopped.
            if has_on_input_mode_toggle && matches!(key_event.code, KeyCode::Tab | KeyCode::BackTab)
            {
                if let Some(value) = state.focused_value() {
                    let mut toggled = input_mode_toggled;
                    toggled.set(Some(value));
                    return;
                }
            }
            let in_input = focused_meta(&state, &metas).is_some_and(|meta| meta.is_input);
            // CC use-select-input.ts:197-225: raw arrows/Ctrl-N/P still
            // navigate while an input option has focus. Other keys, including
            // digits and j/k, belong to that option's text editor.
            if in_input {
                let down = key_event.code == KeyCode::Down
                    || (key_event.code == KeyCode::Char('n')
                        && key_event.modifiers.contains(KeyModifiers::CONTROL));
                let up = key_event.code == KeyCode::Up
                    || (key_event.code == KeyCode::Char('p')
                        && key_event.modifiers.contains(KeyModifiers::CONTROL));
                if down {
                    if has_on_down_from_last_item
                        && metas
                            .last()
                            .is_some_and(|meta| Some(meta.value.clone()) == state.focused_value())
                    {
                        let mut edge = down_from_last;
                        edge.set(true);
                    } else {
                        state.navigation.focus_next_option();
                    }
                    event.stop_propagation();
                    return;
                }
                if up {
                    if has_on_up_from_first_item
                        && state.navigation.snapshot().visible_from_index == 0
                        && metas
                            .first()
                            .is_some_and(|meta| Some(meta.value.clone()) == state.focused_value())
                    {
                        let mut edge = up_from_first;
                        edge.set(true);
                    } else {
                        state.navigation.focus_previous_option();
                    }
                    event.stop_propagation();
                    return;
                }
            }
            match key_event.code {
                KeyCode::PageDown if !in_input => {
                    state.navigation.focus_next_page();
                    event.stop_propagation();
                }
                KeyCode::PageUp if !in_input => {
                    state.navigation.focus_previous_page();
                    event.stop_propagation();
                }
                // CC :243-253 — space toggles the focused option in
                // multi-select (full-width space normalized).
                KeyCode::Char(' ') | KeyCode::Char('\u{3000}')
                    if !in_input
                        && is_multi_select
                        && disable_selection != DisableSelection::Yes =>
                {
                    if let Some(meta) = focused_meta(&state, &metas) {
                        if !meta.disabled {
                            state.select_focused_option();
                            toggled.set(Some(meta.value));
                        }
                    }
                    event.stop_propagation();
                }
                // CC :255-282 — number keys select 1-based options. Digits
                // pass through to the TextInput while in an input option
                // (CC :226-230).
                KeyCode::Char(character) if !in_input => {
                    let Some(digit) = normalize_digit(character) else {
                        return;
                    };
                    if key_event.modifiers != KeyModifiers::NONE
                        && key_event.modifiers != KeyModifiers::SHIFT
                    {
                        return;
                    }
                    if matches!(
                        disable_selection,
                        DisableSelection::Yes | DisableSelection::Numeric
                    ) {
                        return;
                    }
                    let Some(index) = (digit as usize).checked_sub(1) else {
                        return;
                    };
                    let Some(meta) = metas.get(index) else {
                        return;
                    };
                    if meta.disabled {
                        event.stop_propagation();
                        return;
                    }
                    if meta.is_input {
                        // CC :265-277 — pre-filled or allow-empty inputs
                        // auto-submit; empty ones just take focus.
                        if meta.input_has_value || meta.allow_empty_submit_to_cancel {
                            accept(meta.value.clone());
                        } else {
                            state.navigation.focus_option(&meta.value);
                        }
                        event.stop_propagation();
                        return;
                    }
                    accept(meta.value.clone());
                    event.stop_propagation();
                }
                _ => {}
            }
        }
    });

    events
}

#[cfg(test)]
mod tests {
    use super::super::use_select_state::{UseSelectStateProps, use_select_state};
    use super::*;
    use crate::utils::test_render::{KeyBatch, play_keys};

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    #[derive(Default, Props)]
    struct SelectCallsProps {
        /// `c` is an input option.
        last_is_input: bool,
    }

    /// The default bindings, for the Select below.
    #[component]
    fn CallsHarness(props: &SelectCallsProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let runtime = hooks.use_const(|| {
            KeybindingRuntime::new(crate::keybindings::default_bindings::default_bindings())
        });
        element! {
            ContextProvider(value: Context::owned(runtime.clone())) {
                SelectCalls(last_is_input: props.last_is_input)
            }
        }
    }

    /// A cancellable Select of `a`, `b`, `c` that shows its focus and lists
    /// the callbacks it made, in order, taking both events each render as
    /// the dialogs do.
    #[component]
    fn SelectCalls(props: &SelectCallsProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let values = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let state = use_select_state(
            &mut hooks,
            UseSelectStateProps {
                visible_option_count: None,
                values: values.clone(),
                default_value: None,
                focus_value: None,
            },
        );
        let events = use_select_input(
            &mut hooks,
            state,
            UseSelectInputOptions {
                has_on_cancel: true,
                option_metas: values
                    .iter()
                    .map(|value| SelectInputOptionMeta {
                        value: value.clone(),
                        is_input: props.last_is_input && value == "c",
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            },
        );
        let mut calls = hooks.use_state(Vec::<String>::new);
        let accepted = events.take_accepted();
        let cancelled = events.take_cancelled();
        if let Some(value) = accepted {
            calls.write().push(format!("change:{value}"));
        }
        if cancelled {
            calls.write().push("cancel".to_string());
        }
        let focused = state.focused_value().unwrap_or_default();
        element! {
            Text(content: format!("focused={focused} calls=[{}]", calls.read().join(",")))
        }
    }

    /// The callbacks once `batches` are played.
    fn calls_after(last_is_input: bool, batches: Vec<KeyBatch>) -> String {
        let played = play_keys(
            element!(CallsHarness(last_is_input)).into_any(),
            (60, 6),
            batches,
        );
        let last = played.settled.last().expect("a frame").to_string();
        let start = last.find("calls=[").expect("the calls line");
        last[start..]
            .lines()
            .next()
            .expect("the calls line")
            .to_string()
    }

    /// The callbacks once `keys` are read together (CC `App.tsx:388-400`:
    /// one batch, its keys to every handler in turn).
    fn calls_for_keys_read_together(keys: Vec<KeyCode>) -> String {
        calls_after(
            false,
            KeyBatch::all_at_once(keys.into_iter().map(key).collect()),
        )
    }

    /// CC calls a read's handlers in arrival order: `[Esc, Enter]` cancels
    /// before it accepts, which a resolve-once consumer — a permission
    /// dialog — answers as a rejection; `[Enter, Esc]` accepts first.
    #[test]
    fn keys_read_together_reach_cancel_and_accept_in_arrival_order() {
        assert_eq!(
            calls_for_keys_read_together(vec![KeyCode::Esc, KeyCode::Enter]),
            "calls=[cancel,change:a]"
        );
        assert_eq!(
            calls_for_keys_read_together(vec![KeyCode::Enter, KeyCode::Esc]),
            "calls=[change:a,cancel]"
        );
    }

    /// A second Esc in the read does not displace the first, so the accept
    /// between them still comes after a cancel: a rejection, as in CC.
    #[test]
    fn a_second_cancel_read_together_does_not_displace_the_first() {
        assert_eq!(
            calls_for_keys_read_together(vec![KeyCode::Esc, KeyCode::Enter, KeyCode::Esc]),
            "calls=[cancel,change:a]"
        );
    }

    /// A second Enter in the read does not displace the first, so the
    /// accept still comes before the cancel between them, as in CC.
    #[test]
    fn a_second_accept_read_together_does_not_displace_the_first() {
        assert_eq!(
            calls_for_keys_read_together(vec![KeyCode::Enter, KeyCode::Esc, KeyCode::Enter]),
            "calls=[change:a,cancel]"
        );
    }

    /// One handler set, as CC's, whose accept reads the render's focused
    /// option (CC `:136-147`): an Enter read with an arrow takes the option
    /// focused before it, whichever came first.
    #[test]
    fn an_accept_read_with_an_arrow_takes_the_option_focused_at_render() {
        assert_eq!(
            calls_for_keys_read_together(vec![KeyCode::Enter, KeyCode::Down]),
            "calls=[change:a]"
        );
        assert_eq!(
            calls_for_keys_read_together(vec![KeyCode::Down, KeyCode::Enter]),
            "calls=[change:a]"
        );
    }

    /// An arrow onto an input option read with an Enter: the Enter accepts
    /// the option focused at render (CC), not the input it moved onto.
    #[test]
    fn an_accept_read_with_an_arrow_onto_an_input_takes_the_rendered_option() {
        assert_eq!(
            calls_after(
                true,
                vec![
                    KeyBatch::new(vec![key(KeyCode::Down)]),
                    KeyBatch::after("focused=b", vec![key(KeyCode::Down), key(KeyCode::Enter)]),
                ],
            ),
            "calls=[change:b]"
        );
    }

    /// A number key after Esc in one read is answered after the cancel. One
    /// before it is too: the raw hook sees the frame after the keybinding
    /// hook (PORTING "一帧读到多个按键"), so a cancel comes first either way
    /// — the rejection, never an approval CC would not give.
    #[test]
    fn a_number_key_read_with_esc_is_answered_after_the_cancel() {
        assert_eq!(
            calls_for_keys_read_together(vec![KeyCode::Esc, KeyCode::Char('2')]),
            "calls=[cancel,change:b]"
        );
        assert_eq!(
            calls_for_keys_read_together(vec![KeyCode::Char('2'), KeyCode::Esc]),
            "calls=[cancel,change:b]"
        );
    }

    #[test]
    fn digit_normalization_matches_official_full_width_handling() {
        assert_eq!(normalize_digit('3'), Some(3));
        assert_eq!(normalize_digit('３'), Some(3));
        assert_eq!(normalize_digit('a'), None);
    }
}
