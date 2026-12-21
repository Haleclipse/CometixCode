//! Maps to: CC `components/design-system/FuzzyPicker.tsx`.
//!
//! The picker owns what CC's does: the focused row, the search input and the
//! keys. Callers hand it their items and CC's callbacks, and render their own
//! rows and preview through `render_item` / `render_preview`, which stand for
//! CC's `renderItem` / `renderPreview` node props (iocraft `Handler` returning
//! an element). Item handlers take the item by value, so `T` is `Clone`; the
//! focus effect holds the focused item, so it is `Unpin` too.

use super::byline::Byline;
use super::keyboard_shortcut_hint::{KeyboardShortcutHint, KeyboardShortcutHintStyleContext};
use super::list_item::ListItem;
use super::pane::Pane;
use crate::components::search_box::SearchBox;
use crate::hooks::use_search_input::{use_search_input, SearchInputOptions};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

const DEFAULT_VISIBLE: i64 = 8;
// CC `:66-68`: Pane (paddingTop + Divider) + title + 3 gaps + SearchBox
// (rounded border = 3 rows) + hints. matchLabel adds +1 when present,
// accounted for separately.
const CHROME_ROWS: i64 = 10;
const MIN_VISIBLE: i64 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FuzzyPickerDirection {
    #[default]
    Down,
    /// CC `:33-35`: items[0] at the bottom next to the input (atuin-style).
    /// Arrows always match screen direction.
    Up,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FuzzyPickerPreviewPosition {
    #[default]
    Bottom,
    /// CC `:29`: keeps hints stable (no bounce), but needs width.
    Right,
}

/// Maps to: CC `FuzzyPicker.tsx:14-18` `PickerAction<T>`.
pub struct PickerAction<T> {
    /// Hint label shown in the byline, e.g. "mention" → "Tab to mention".
    pub action: String,
    pub handler: Handler<T>,
}

impl<T> Clone for PickerAction<T> {
    fn clone(&self) -> Self {
        Self {
            action: self.action.clone(),
            handler: self.handler.clone(),
        }
    }
}

/// Maps to: CC `FuzzyPicker.tsx:55` `emptyMessage?: string | ((query) => string)`.
pub enum FuzzyPickerEmptyMessage {
    Text(String),
    FromQuery(Handler<String, String>),
}

/// Maps to: CC `FuzzyPicker.tsx:20-63` `Props<T>`.
#[derive(Props)]
pub struct FuzzyPickerProps<T: Send + Sync + 'static> {
    pub title: String,
    pub placeholder: Option<String>,
    pub initial_query: Option<String>,
    pub items: Vec<T>,
    pub get_key: Handler<T, String>,
    /// CC `:26-27`: keep to one line — preview handles overflow.
    #[iocraft(required)]
    pub render_item: Handler<(T, bool), AnyElement<'static>>,
    pub render_preview: Option<Handler<T, AnyElement<'static>>>,
    pub preview_position: FuzzyPickerPreviewPosition,
    pub visible_count: Option<i64>,
    pub direction: FuzzyPickerDirection,
    /// CC `:37-38`: caller owns filtering: re-filter on each call and pass
    /// new items.
    pub on_query_change: Handler<String>,
    /// CC `:39-40`: Enter key. Primary action.
    pub on_select: Handler<T>,
    /// CC `:41-45`: Tab key. If provided, Tab no longer aliases Enter.
    pub on_tab: Option<PickerAction<T>>,
    /// CC `:46-47`: Shift+Tab key. Gets its own hint.
    pub on_shift_tab: Option<PickerAction<T>>,
    /// CC `:48-52`: fires when the focused item changes.
    pub on_focus: Option<Handler<Option<T>>>,
    pub on_cancel: Handler<()>,
    pub empty_message: Option<FuzzyPickerEmptyMessage>,
    /// CC `:56-60`: status line below the list; `None` hides it.
    pub match_label: Option<String>,
    pub select_action: Option<String>,
    pub extra_hints: Option<AnyElement<'static>>,
}

/// Maps to: CC `ink/layout/geometry.ts:93-97` `clamp`: the lower bound is
/// checked first, so an empty list's `clamp(i, 0, -1)` is `-1`.
fn clamp(value: i64, min: i64, max: i64) -> i64 {
    if value < min {
        return min;
    }
    if value > max {
        return max;
    }
    value
}

/// `Array.prototype.slice(start, end)`: a negative bound counts from the end,
/// and both clamp to the length.
fn js_slice<T: Clone>(items: &[T], start: i64, end: i64) -> Vec<T> {
    let len = items.len() as i64;
    let resolve = |bound: i64| {
        if bound < 0 {
            (len + bound).max(0)
        } else {
            bound.min(len)
        }
    };
    let (start, end) = (resolve(start), resolve(end));
    if start >= end {
        return Vec::new();
    }
    items[start as usize..end as usize].to_vec()
}

/// `items[i]`: out of range (including a negative index) is `undefined`.
/// CC's `if (selected)` / `if (!selected)` are JS truthiness; a generic `T` has
/// no falsy value here, and every caller's item is a string or a record.
fn item_at<T: Clone>(items: &[T], index: i64) -> Option<T> {
    usize::try_from(index)
        .ok()
        .and_then(|index| items.get(index))
        .cloned()
}

/// Maps to: CC `FuzzyPicker.tsx:347-350` `firstWord`.
fn first_word(s: &str) -> &str {
    s.split_once(' ').map(|(first, _)| first).unwrap_or(s)
}

/// Maps to: CC `FuzzyPicker.tsx:71-285` `FuzzyPicker`.
#[component]
pub fn FuzzyPicker<T: Clone + Send + Sync + Unpin + 'static>(
    props: &mut FuzzyPickerProps<T>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    let is_terminal_focused = hooks.use_terminal_focus();
    let (columns, rows) = hooks.use_terminal_size();
    let mut focused_index = hooks.use_state(|| 0i64);
    // CC `:102/:224/:228` read `matchLabel` for truthiness: an empty string
    // reserves no row and renders nothing.
    let match_label = props.match_label.clone().filter(|label| !label.is_empty());

    // CC `:97-103`: cap visibleCount so the picker never exceeds the terminal
    // height.
    let requested_visible = props.visible_count.unwrap_or(DEFAULT_VISIBLE);
    let visible_count = MIN_VISIBLE.max(
        requested_visible.min(i64::from(rows) - CHROME_ROWS - i64::from(match_label.is_some())),
    );

    // CC `:105-107`: compact mode drops shift+tab and shortens labels.
    let compact = columns < 120;
    let items_len = props.items.len() as i64;

    // CC `:113-123`: onExit is a no-op — return/downArrow are handled by the
    // Box's onKeyDown below. onCancel still covers escape/ctrl+c/ctrl+d.
    // Backspace-on-empty is disabled so a held backspace doesn't eject the
    // user from the dialog. CC reaches useSearchInput through its useInput
    // bridge (`useSearchInput.ts:352-361`), a listener apart from the Box's
    // onKeyDown, which `use_terminal_events` is here; neither one's
    // preventDefault reaches the other, and the keys each acts on are
    // disjoint, so their relative order is not observable.
    let initial_query = props.initial_query.clone().unwrap_or_default();
    let search = use_search_input(&mut hooks, &initial_query);
    hooks.use_terminal_events({
        let mut search = search;
        let on_cancel = props.on_cancel.clone();
        move |event| match event {
            // CC `useSearchInput.ts:341-349`: the useInput bridge receives a
            // bracketed paste as one multi-character input and inserts the
            // whole chunk (after the kill/yank reset every non-kill key does).
            // iocraft delivers it as its own event, as the other ports of this
            // bridge do (`settings/config.rs`, `log_selector.rs`).
            TerminalEvent::Paste(text) => {
                let mut search = search;
                search.reset_key_state(&KeyCode::Char(' '), &KeyModifiers::empty());
                search.insert_text(&text);
            }
            TerminalEvent::Key(KeyEvent {
                code,
                kind,
                modifiers,
                ..
            }) => {
                if kind == KeyEventKind::Release {
                    return;
                }
                search.handle_key_down(
                    &code,
                    &modifiers,
                    SearchInputOptions {
                        is_active: true,
                        on_exit: &mut || {},
                        on_cancel: Some(&mut || on_cancel(())),
                        on_exit_up: None,
                        passthrough_ctrl_keys: &[],
                        backspace_exits_on_empty: false,
                    },
                );
            }
            _ => {}
        }
    });
    let query = search.text();

    // CC `:125-157` `handleKeyDown`. `step` updates from the latest index
    // (`setFocusedIndex(i => …)`); Enter and Tab read the rendered index, as
    // CC's closure does.
    let rendered_focused_index = focused_index.get();
    let handle_key_down = {
        let items = props.items.clone();
        let on_select = props.on_select.clone();
        let on_tab = props.on_tab.clone();
        let on_shift_tab = props.on_shift_tab.clone();
        let direction = props.direction;
        move |event: ViewKeyboardEvent| {
            let mut step = |delta: i64| {
                focused_index.set(clamp(focused_index.get() + delta, 0, items_len - 1));
            };
            let key = event.key.as_str();
            if key == "up" || (event.ctrl && key == "p") {
                event.prevent_default();
                event.stop_immediate_propagation();
                step(if direction == FuzzyPickerDirection::Up {
                    1
                } else {
                    -1
                });
                return;
            }
            if key == "down" || (event.ctrl && key == "n") {
                event.prevent_default();
                event.stop_immediate_propagation();
                step(if direction == FuzzyPickerDirection::Up {
                    -1
                } else {
                    1
                });
                return;
            }
            if key == "return" {
                event.prevent_default();
                event.stop_immediate_propagation();
                if let Some(selected) = item_at(&items, rendered_focused_index) {
                    on_select(selected);
                }
                return;
            }
            if key == "tab" {
                event.prevent_default();
                event.stop_immediate_propagation();
                let Some(selected) = item_at(&items, rendered_focused_index) else {
                    return;
                };
                // Ink reports Shift+Tab as `tab` with `shift`; crossterm can
                // deliver it as `BackTab` alone.
                let shift = event.shift || event.code == KeyCode::BackTab;
                let tab_action = if shift {
                    on_shift_tab.as_ref().or(on_tab.as_ref())
                } else {
                    on_tab.as_ref()
                };
                match tab_action {
                    Some(action) => (action.handler)(selected),
                    None => on_select(selected),
                }
            }
        }
    };

    // CC `:159-163`.
    hooks.use_effect(
        {
            let on_query_change = props.on_query_change.clone();
            let query = query.clone();
            move || {
                on_query_change(query);
                focused_index.set(0);
            }
        },
        query.clone(),
    );

    // CC `:165-167`.
    hooks.use_effect(
        move || focused_index.set(clamp(focused_index.get(), 0, items_len - 1)),
        items_len,
    );

    // CC `:169-173`. React compares the focused item by identity; its key
    // stands in for that here.
    let focused = item_at(&props.items, focused_index.get());
    let focused_key = focused.clone().map(|item| (props.get_key)(item));
    hooks.use_effect(
        {
            let on_focus = props.on_focus.clone();
            let focused = focused.clone();
            move || {
                if let Some(on_focus) = on_focus {
                    on_focus(focused);
                }
            }
        },
        focused_key,
    );

    // CC `:175-180`.
    let window_start = clamp(
        focused_index.get() - visible_count + 1,
        0,
        items_len - visible_count,
    );
    let visible = js_slice(&props.items, window_start, window_start + visible_count);

    // CC `:182-183`.
    let empty_text = match props.empty_message.as_ref() {
        Some(FuzzyPickerEmptyMessage::Text(text)) => text.clone(),
        Some(FuzzyPickerEmptyMessage::FromQuery(message)) => message(query.clone()),
        None => "No results".to_string(),
    };

    // CC `:185-193`.
    let placeholder = props
        .placeholder
        .clone()
        .unwrap_or_else(|| "Type to search…".to_string());
    let search_box = || {
        element! {
            SearchBox(
                query: query.clone(),
                cursor_offset: Some(search.offset()),
                placeholder: Some(placeholder.clone()),
                is_focused: true,
                is_terminal_focused: is_terminal_focused,
            )
        }
        .into_any()
    };

    // CC `:195-207`.
    let list_block = list(
        &visible,
        window_start,
        visible_count,
        items_len,
        focused_index.get(),
        props.direction,
        &props.get_key,
        &props.render_item,
        empty_text,
        theme.inactive,
    );

    // CC `:209-214`.
    let preview = match (props.render_preview.as_ref(), focused.clone()) {
        (Some(render_preview), Some(focused)) => Some(
            element! {
                View(flex_direction: FlexDirection::Column, flex_grow: 1.0f32) {
                    #(Some(render_preview(focused)))
                }
            }
            .into_any(),
        ),
        _ => None,
    };

    let match_label_row = || {
        match_label
            .clone()
            .map(|label| element! { Text(content: label, color: theme.inactive) }.into_any())
    };

    // CC `:216-241`: structure must not depend on preview truthiness.
    let list_group = if props.render_preview.is_some()
        && props.preview_position == FuzzyPickerPreviewPosition::Right
    {
        let row_height = (visible_count + i64::from(match_label.is_some())).max(0) as u32;
        let preview = preview.unwrap_or_else(|| element! { View(flex_grow: 1.0f32) }.into_any());
        element! {
            View(flex_direction: FlexDirection::Row, column_gap: 2u32, height: row_height) {
                View(flex_direction: FlexDirection::Column, flex_shrink: 0.0f32) {
                    #(Some(list_block))
                    #(match_label_row())
                }
                #(Some(preview))
            }
        }
        .into_any()
    } else {
        // CC `:233-235`: a Box (not a fragment) so the outer gap={1} doesn't
        // insert a blank line between list/matchLabel/preview.
        element! {
            View(flex_direction: FlexDirection::Column) {
                #(Some(list_block))
                #(match_label_row())
                #(preview)
            }
        }
        .into_any()
    };

    // CC `:243-284`.
    let input_above = props.direction != FuzzyPickerDirection::Up;
    let select_action = props
        .select_action
        .clone()
        .unwrap_or_else(|| "select".to_string());
    let enter_action = if compact {
        first_word(&select_action).to_string()
    } else {
        select_action
    };
    let tab_hint = props.on_tab.as_ref().map(|on_tab| {
        element! {
            KeyboardShortcutHint(shortcut: "Tab".to_string(), action: on_tab.action.clone())
        }
        .into_any()
    });
    let shift_tab_hint = props
        .on_shift_tab
        .as_ref()
        .filter(|_| !compact)
        .map(|on_shift_tab| {
            element! {
                KeyboardShortcutHint(shortcut: "shift+tab".to_string(), action: on_shift_tab.action.clone())
            }
            .into_any()
        });
    let extra_hints = props.extra_hints.take();
    // CC `:259` `<Text dimColor>` around the Byline: ThemedText's `inactive`,
    // which the hints inherit.
    let hint_style = KeyboardShortcutHintStyleContext {
        color: Some(theme.inactive),
        ..Default::default()
    };

    element! {
        Pane(color: Some(theme.permission)) {
            FocusScope(handle_keys: Some(false)) {
                View(
                    flex_direction: FlexDirection::Column,
                    row_gap: 1u32,
                    tab_index: Some(0),
                    auto_focus: true,
                    on_key_down: handle_key_down,
                ) {
                    Text(content: props.title.clone(), color: theme.permission, weight: Weight::Bold)
                    #(input_above.then(search_box))
                    #(Some(list_group))
                    #((!input_above).then(search_box))
                    ContextProvider(value: Context::owned(hint_style)) {
                        Byline {
                            KeyboardShortcutHint(shortcut: "↑/↓".to_string(), action: if compact { "nav".to_string() } else { "navigate".to_string() })
                            KeyboardShortcutHint(shortcut: "Enter".to_string(), action: enter_action)
                            #(tab_hint)
                            #(shift_tab_hint)
                            KeyboardShortcutHint(shortcut: "Esc".to_string(), action: "cancel".to_string())
                            #(extra_hints)
                        }
                    }
                }
            }
        }
    }
}

/// Maps to: CC `FuzzyPicker.tsx:298-345` `List`.
#[allow(clippy::too_many_arguments)]
fn list<T: Clone + Send + Sync + 'static>(
    visible: &[T],
    window_start: i64,
    visible_count: i64,
    total: i64,
    focused_index: i64,
    direction: FuzzyPickerDirection,
    get_key: &Handler<T, String>,
    render_item: &Handler<(T, bool), AnyElement<'static>>,
    empty_text: String,
    inactive: Color,
) -> AnyElement<'static> {
    let height = visible_count.max(0) as u32;
    // CC `:309-315`.
    if visible.is_empty() {
        return element! {
            View(height: height, flex_shrink: 0.0f32) {
                Text(content: empty_text, color: inactive)
            }
        }
        .into_any();
    }

    // CC `:317-334`.
    let last = visible.len() - 1;
    let rows = visible
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let actual_index = window_start + i as i64;
            let is_focused = actual_index == focused_index;
            let at_low_edge = i == 0 && window_start > 0;
            let at_high_edge = i == last && window_start + visible_count < total;
            let (show_scroll_up, show_scroll_down) = if direction == FuzzyPickerDirection::Up {
                (at_high_edge, at_low_edge)
            } else {
                (at_low_edge, at_high_edge)
            };
            element! {
                ListItem(
                    key: get_key(item.clone()),
                    is_focused: is_focused,
                    show_scroll_up: show_scroll_up,
                    show_scroll_down: show_scroll_down,
                    styled: Some(false),
                ) {
                    #(Some(render_item((item.clone(), is_focused))))
                }
            }
            .into_any()
        })
        .collect::<Vec<_>>();

    // CC `:336-344`.
    element! {
        View(
            height: height,
            flex_shrink: 0.0f32,
            flex_direction: if direction == FuzzyPickerDirection::Up {
                FlexDirection::ColumnReverse
            } else {
                FlexDirection::Column
            },
        ) {
            #(rows)
        }
    }
    .into_any()
}
