//! Maps to: CC `components/CustomSelect/select.tsx` (rendering path).

use crate::components::custom_select::select_input_option::{
    SelectInputOption, image_attachment_ids,
};
use crate::components::custom_select::select_option::SelectOption;
use crate::components::prompt_input::input_paste::PastedContent;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::collections::BTreeMap;
use unicode_width::UnicodeWidthStr;

/// Maps to: CC `OptionWithDescription` `type: 'input'` display config plus
/// the per-option entry of Select's `inputValues` map (the committed value).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectInputOptionData {
    pub placeholder: Option<String>,
    pub value: String,
    /// Maps to: CC `initialValue?: string` (`select.tsx:42`), which Select
    /// shows while its map has no entry and syncs into the map when it
    /// changes, as long as the user has not edited (`:241-268`). `None` for
    /// the options CC gives none; `value` still seeds the map at mount.
    pub initial_value: Option<String>,
    pub show_label_with_value: bool,
    pub label_value_separator: Option<String>,
    /// Maps to: CC `resetCursorOnUpdate?: boolean` (`select.tsx:69`), passed
    /// to the option (`:805`; the other layouts' `:370`, `:508`).
    pub reset_cursor_on_update: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectOptionData {
    pub label: String,
    pub description: Option<String>,
    pub dim_description: bool,
    pub value: String,
    pub disabled: bool,
    /// Maps to: CC `type: 'input'` options (rendered via SelectInputOption).
    pub input: Option<SelectInputOptionData>,
}

impl Default for SelectOptionData {
    fn default() -> Self {
        Self {
            label: String::new(),
            description: None,
            dim_description: true,
            value: String::new(),
            disabled: false,
            input: None,
        }
    }
}

/// Maps to: CC `select.tsx#OptionWithDescription.label:29` ReactNode.
/// The verified Text/Fragment label subset uses the existing structured text
/// flow. Select owns the enclosing Text and can prepend its index in the same
/// flow; callers supply child-local styles only. Static getTextContent remains
/// the separate `SelectOptionData.label` projection (function components are
/// not executed there). This does not claim arbitrary layout ReactNode support.
pub type SelectOptionLabel = Vec<StyledSegment>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectLayout {
    #[default]
    Compact,
    Expanded,
    CompactVertical,
}

#[derive(Props)]
pub struct SelectProps {
    pub is_disabled: bool,
    pub hide_indexes: bool,
    pub visible_option_count: usize,
    pub options: Vec<SelectOptionData>,
    /// ReactNode labels keyed by option value. Absent entries use the exact
    /// existing String label path; this does not change selection/navigation.
    pub option_labels: BTreeMap<String, SelectOptionLabel>,
    pub focused_index: usize,
    pub selected_value: Option<String>,
    pub visible_from_index: usize,
    pub layout: SelectLayout,
    /// Maps to: CC `inlineDescriptions` (select.tsx:152): descriptions follow
    /// the label in the compact layout, no two-column layout, and input
    /// options show their label beside the input.
    pub inline_descriptions: bool,
    /// Maps to: CC Select's attachment props. Select owns the selection mode;
    /// the caller remains the pasted-content/removal owner.
    pub pasted_contents: BTreeMap<usize, PastedContent>,
    pub on_remove_image: Handler<usize>,
    /// CC `onOpenEditor(currentValue, setValue)`.
    pub on_open_editor: Handler<(String, Handler<String>)>,
    pub on_image_paste: Handler<crate::utils::image_paste::ClipboardImage>,
    pub clipboard_image_override: Option<crate::utils::image_paste::ClipboardImage>,
    /// CC input option onChange/onSubmit, keyed by the option value.
    pub on_input_change: Handler<(String, String)>,
    pub on_input_submit: Handler<(String, String)>,
    pub on_cancel: Handler<()>,
}

impl Default for SelectProps {
    fn default() -> Self {
        Self {
            is_disabled: false,
            hide_indexes: false,
            visible_option_count: 5,
            options: Vec::new(),
            option_labels: BTreeMap::new(),
            focused_index: 0,
            selected_value: None,
            visible_from_index: 0,
            layout: SelectLayout::Compact,
            inline_descriptions: false,
            pasted_contents: BTreeMap::new(),
            on_remove_image: Handler::default(),
            on_open_editor: Handler::default(),
            on_image_paste: Handler::default(),
            clipboard_image_override: None,
            on_input_change: Handler::default(),
            on_input_submit: Handler::default(),
            on_cancel: Handler::default(),
        }
    }
}

#[component]
pub fn Select(props: &SelectProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let count = props.options.len();
    let editable_inputs =
        !props.on_input_change.is_default() || !props.on_input_submit.is_default();
    // Maps to CC select.tsx:229-240: this map belongs to the mounted Select,
    // separate from an option's caller-owned onChange feedback.
    let input_values = hooks.use_state(|| {
        props
            .options
            .iter()
            .filter_map(|option| {
                option
                    .input
                    .as_ref()
                    .map(|input| (option.value.clone(), input.value.clone()))
            })
            .collect::<BTreeMap<_, _>>()
    });
    // Maps to: CC select.tsx:241-268. `lastInitialValues` is a ref; the
    // effect that reads it runs here, in the render body (PORTING
    // `useEffect` on a changed value): an option's changed `initialValue`
    // replaces its value only while that value is still the last
    // `initialValue` synced, i.e. the user has not edited it.
    let mut last_initial_values = hooks.use_ref(BTreeMap::<String, String>::new);
    if editable_inputs {
        let mut input_values = input_values;
        for option in &props.options {
            let Some(new_initial) = option
                .input
                .as_ref()
                .and_then(|input| input.initial_value.as_ref())
            else {
                continue;
            };
            let last_initial = last_initial_values
                .read()
                .get(&option.value)
                .cloned()
                .unwrap_or_default();
            let current_value = input_values
                .read()
                .get(&option.value)
                .cloned()
                .unwrap_or_default();
            if *new_initial != last_initial && current_value == last_initial {
                input_values
                    .write()
                    .insert(option.value.clone(), new_initial.clone());
            }
            last_initial_values
                .write()
                .insert(option.value.clone(), new_initial.clone());
        }
    }
    // Maps to: CC select.tsx's shared image-selection state. It is shared by
    // input options and reset when the focused input disappears.
    let mut images_selected = hooks.use_state(|| false);
    let mut selected_image_index = hooks.use_state(|| 0usize);
    let image_count = image_attachment_ids(&props.pasted_contents).len();
    let focused_has_input = props
        .options
        .get(props.focused_index)
        .is_some_and(|option| option.input.is_some());
    if images_selected.get() && (image_count == 0 || !focused_has_input) {
        images_selected.set(false);
    }
    if image_count > 0 && selected_image_index.get() >= image_count {
        selected_image_index.set(image_count - 1);
    }
    let enter_image_selection =
        !props.is_disabled && focused_has_input && !images_selected.get() && image_count > 0;
    hooks.use_propagated_terminal_events(move |event| {
        if !enter_image_selection {
            return;
        }
        // If another queued event arrives before the retained rerender, honor
        // the mode entered by the preceding Down event and keep it away from
        // ancestor select/input owners.
        if images_selected.get() {
            event.stop_propagation();
            return;
        }
        let TerminalEvent::Key(KeyEvent {
            code: KeyCode::Down,
            kind,
            ..
        }) = event.event()
        else {
            return;
        };
        if *kind == KeyEventKind::Release {
            return;
        }
        images_selected.set(true);
        selected_image_index.set(image_count - 1);
        event.stop_propagation();
    });
    let images_selected_value = images_selected.get();
    let selected_image_index_value = selected_image_index.get();
    let on_images_selected_change = Handler::from(move |selected| {
        let mut state = images_selected;
        state.set(selected);
    });
    let on_selected_image_index_change = Handler::from(move |index| {
        let mut state = selected_image_index;
        state.set(index);
    });
    let pasted_contents = props.pasted_contents.clone();
    let on_remove_image = props.on_remove_image.clone();
    let on_open_editor = props.on_open_editor.clone();
    let on_image_paste = props.on_image_paste.clone();
    let clipboard_image_override = props.clipboard_image_override.clone();
    let visible_count = props.visible_option_count.max(1).min(count.max(1));
    let start = props
        .visible_from_index
        .min(count.saturating_sub(visible_count));
    let end = (start + visible_count).min(count);
    let max_index_width = if props.hide_indexes {
        0
    } else {
        count.max(1).to_string().len()
    };
    let layout = props.layout;
    // CC :607-611 — the two-column layout is skipped when any visible option
    // is an input option (not supported there, CC returns null for them).
    let has_input_options = props.options[start..end]
        .iter()
        .any(|option| option.input.is_some());
    let has_two_column_descriptions = layout == SelectLayout::Compact
        && !props.inline_descriptions
        && !has_input_options
        && props.options[start..end].iter().any(|option| {
            option
                .description
                .as_deref()
                .is_some_and(|desc| !desc.is_empty())
        });

    if has_two_column_descriptions {
        let max_label_width = props.options[start..end]
            .iter()
            .enumerate()
            .map(|(_, option)| {
                let is_selected = props.selected_value.as_ref() == Some(&option.value);
                let index_width = if props.hide_indexes {
                    0
                } else {
                    max_index_width + 2
                };
                // Indicator + gap + optional index + label + optional checkmark.
                2 + index_width
                    + UnicodeWidthStr::width(option.label.as_str())
                    + if is_selected { 2 } else { 0 }
            })
            .max()
            .unwrap_or(0);

        return element! {
            View(flex_direction: FlexDirection::Column) {
                #(props.options[start..end].iter().enumerate().map(|(visible_idx, option)| {
                    let option_index = start + visible_idx;
                    let is_first_visible_option = option_index == start;
                    let is_last_visible_option = option_index + 1 == end;
                    let are_more_options_below = end < count;
                    let are_more_options_above = start > 0;
                    let is_focused = !props.is_disabled && option_index == props.focused_index;
                    let is_selected = props.selected_value.as_ref() == Some(&option.value);
                    let option_color = if option.disabled {
                        Some(theme.inactive)
                    } else if is_selected {
                        Some(theme.success)
                    } else if is_focused {
                        Some(theme.suggestion)
                    } else {
                        None
                    };
                    let index = if props.hide_indexes {
                        String::new()
                    } else {
                        format!("{}.", option_index + 1)
                    };
                    let padded_index = if props.hide_indexes {
                        String::new()
                    } else {
                        format!("{index:<width$}", width = max_index_width + 2)
                    };
                    let current_label_width = 2
                        + if props.hide_indexes { 0 } else { max_index_width + 2 }
                        + UnicodeWidthStr::width(option.label.as_str())
                        + if is_selected { 2 } else { 0 };
                    let padding = max_label_width.saturating_sub(current_label_width);
                    let description = option.description.clone().unwrap_or_else(|| " ".to_string());
                    // CC ThemedText dimColor resolves to inactive, overriding
                    // the selected/focused color; it is not Ink ANSI dim.
                    let dim_description = option.disabled || option.dim_description;
                    let desc_color = if dim_description {
                        Some(theme.inactive)
                    } else {
                        option_color
                    };

                    let mut label_segments = props.option_labels.get(&option.value).cloned()
                        .unwrap_or_else(|| vec![StyledSegment::new(option.label.clone())]);
                    if !props.hide_indexes {
                        let mut index_segment = StyledSegment::new(padded_index.clone());
                        index_segment.styles.color = Some(theme.inactive);
                        label_segments.insert(0, index_segment);
                    }
                    element! {
                        View(key: option.value.clone(), flex_direction: FlexDirection::Row) {
                          View(flex_direction: FlexDirection::Row, flex_shrink: 0.0f32) {
                            #(if is_focused {
                                Some(element! { Text(content: "❯".to_string(), color: theme.suggestion, wrap: TextWrap::Wrap) }.into_any())
                            } else if are_more_options_below && is_last_visible_option {
                                Some(element! { Text(content: "↓".to_string(), color: theme.inactive, wrap: TextWrap::Wrap) }.into_any())
                            } else if are_more_options_above && is_first_visible_option {
                                Some(element! { Text(content: "↑".to_string(), color: theme.inactive, wrap: TextWrap::Wrap) }.into_any())
                            } else {
                                Some(element! { Text(content: " ".to_string(), wrap: TextWrap::Wrap) }.into_any())
                            })
                            Text(content: " ".to_string(), wrap: TextWrap::Wrap)
                            Text(segments: Some(label_segments), color: option_color, wrap: TextWrap::Wrap)
                            #(if is_selected {
                                Some(element! { Text(content: " ✔".to_string(), color: theme.success, wrap: TextWrap::Wrap) })
                            } else { None })
                            #(if padding > 0 {
                                Some(element! { Text(content: " ".repeat(padding), wrap: TextWrap::Wrap) })
                            } else { None })
                          }
                            View(flex_grow: 1.0f32, margin_left: 2u32) {
                                Ansi(content: description, color: desc_color, wrap: TextWrap::Wrap)
                            }
                        }
                    }
                }))
            }
        };
    }

    element! {
        View(flex_direction: FlexDirection::Column) {
            #(props.options[start..end].iter().enumerate().map(|(visible_idx, option)| {
                let option_index = start + visible_idx;
                let is_first_visible_option = option_index == start;
                let is_last_visible_option = option_index + 1 == end;
                let are_more_options_below = end < count;
                let are_more_options_above = start > 0;
                let is_focused = !props.is_disabled && option_index == props.focused_index;
                let is_selected = props.selected_value.as_ref() == Some(&option.value);

                // CC :754-815 — input options render via SelectInputOption in
                // every layout (the two-column branch is already skipped when
                // inputs are present).
                if let Some(input) = option.input.clone() {
                    return element! {
                        View(key: option.value.clone(), flex_direction: FlexDirection::Column, flex_shrink: 0.0f32) {
                            SelectInputOption(
                                label: option.label.clone(),
                                index: option_index + 1,
                                max_index_width: max_index_width,
                                is_focused: is_focused,
                                is_selected: is_selected,
                                show_scroll_down: are_more_options_below && is_last_visible_option,
                                show_scroll_up: are_more_options_above && is_first_visible_option,
                                // CC :755-757 (the other layouts' :330-332, :468-470)
                                // `inputValues.has(value) ? … : option.initialValue || ''`.
                                // The sync above runs in this frame, so the map already
                                // holds any non-empty initial value; the fallback is CC's
                                // shape, for the frame CC renders before its effect.
                                input_value: if editable_inputs { input_values.read().get(&option.value).cloned().or(input.initial_value).unwrap_or_default() } else { input.value },
                                on_input_change: if editable_inputs { let change = props.on_input_change.clone(); let key = option.value.clone(); Handler::from(move |text: String| { let mut values = input_values; values.write().insert(key.clone(), text.clone()); change((key.clone(), text)); }) } else { Handler::default() },
                                on_submit: if editable_inputs { let submit = props.on_input_submit.clone(); let key = option.value.clone(); Handler::from(move |text| submit((key.clone(), text))) } else { Handler::default() },
                                on_exit: props.on_cancel.clone(),
                                placeholder: input.placeholder,
                                // CC select-input-option.tsx:119 `showLabelProp
                                // || option.showLabelWithValue`; Select passes
                                // `inlineDescriptions` as showLabel.
                                show_label_with_value: input.show_label_with_value || props.inline_descriptions,
                                label_value_separator: input.label_value_separator,
                                reset_cursor_on_update: input.reset_cursor_on_update,
                                description: option.description.clone(),
                                dim_description: option.disabled || option.dim_description,
                                layout_expanded: layout == SelectLayout::Expanded,
                                pasted_contents: pasted_contents.clone(),
                                on_remove_image: on_remove_image.clone(),
                                images_selected: images_selected_value,
                                selected_image_index: selected_image_index_value,
                                on_images_selected_change: on_images_selected_change.clone(),
                                on_selected_image_index_change: on_selected_image_index_change.clone(),
                                on_open_editor: on_open_editor.clone(),
                                on_image_paste: on_image_paste.clone(),
                                clipboard_image_override: clipboard_image_override.clone(),
                            )
                        }
                    }.into_any();
                }

                let option_color = if option.disabled {
                    Some(theme.inactive)
                } else if is_selected {
                    Some(theme.success)
                } else if is_focused {
                    Some(theme.suggestion)
                } else {
                    None
                };
                // CC :858-860 / :556-558 — the numeric index is its own dim
                // Text; only the label carries the focus/selected color.
                let padded_index = (!props.hide_indexes
                    && matches!(layout, SelectLayout::Compact | SelectLayout::CompactVertical))
                    .then(|| format!(
                        "{:<width$}",
                        format!("{}.", option_index + 1),
                        width = max_index_width + if layout == SelectLayout::CompactVertical { 1 } else { 2 },
                    ));
                let label_segments = props.option_labels.get(&option.value).cloned()
                    .unwrap_or_else(|| vec![StyledSegment::new(option.label.clone())]);
                let description = option.description.clone();
                let dim_description = option.disabled || option.dim_description;
                let desc_color = if dim_description {
                    Some(theme.inactive)
                } else {
                    option_color
                };

                match layout {
                    SelectLayout::Expanded => element! {
                        View(key: option.value.clone(), flex_direction: FlexDirection::Column, flex_shrink: 0.0f32) {
                            SelectOption(
                                is_focused: is_focused,
                                is_selected: is_selected,
                                show_scroll_down: are_more_options_below && is_last_visible_option,
                                show_scroll_up: are_more_options_above && is_first_visible_option,
                            ) {
                                Text(segments: Some(label_segments.clone()), color: option_color, wrap: TextWrap::Wrap)
                            }
                            #(description.filter(|s| !s.is_empty()).map(|desc| element! {
                                View(padding_left: 2u32) {
                                    Ansi(content: desc, color: desc_color, wrap: TextWrap::Wrap)
                                }
                            }))
                            Text(content: " ", wrap: TextWrap::NoWrap)
                        }
                    }.into_any(),
                    // CC select.tsx:849-906: the ordinary Compact branch
                    // returns SelectOption directly; Expanded and Vertical
                    // retain their non-shrinking per-option columns. With
                    // `inlineDescriptions` the description follows the label
                    // inside its Text (:874-884).
                    //
                    // Deliberate deviation from `:857`
                    // `<Box flexDirection="row" flexShrink={0}>`. Yoga sizes
                    // that box at most the row's whole width, so a long label
                    // wraps inside it and the option grows by the wrapped
                    // rows. Taffy sizes a row item at its unwrapped width;
                    // kept from shrinking, the label is laid out as one row
                    // and its wrapped rows are drawn over the next option.
                    // So the box gives way here, ahead of ListItem's
                    // indicator and tick (CC's own `flexShrink={99}`,
                    // `:887`), and inside it only the label shrinks: the
                    // label takes the width left in the row and wraps in
                    // layout. Where Yoga's box overflows (its widest wrapped
                    // line plus indicator, gap and index exceeds the row),
                    // CC squeezes the indicator and the index's padding and
                    // can keep a label on one row that this wraps; that
                    // squeeze is not reproduced. PORTING.md `Ink row box
                    // holding wrapping text`.
                    SelectLayout::Compact => element! {
                        SelectOption(
                            key: option.value.clone(),
                            is_focused: is_focused,
                            is_selected: is_selected,
                            show_scroll_down: are_more_options_below && is_last_visible_option,
                            show_scroll_up: are_more_options_above && is_first_visible_option,
                        ) {
                            View(flex_direction: FlexDirection::Row, flex_shrink: 99.0f32) {
                                #(padded_index.clone().map(|index| element! {
                                    View(flex_shrink: 0.0f32) {
                                        Text(content: index, color: theme.inactive, wrap: TextWrap::Wrap)
                                    }
                                }))
                                Text(
                                    segments: Some({
                                        let mut segments = label_segments.clone();
                                        if let Some(desc) = description.clone().filter(|desc| props.inline_descriptions && !desc.is_empty()) {
                                            let mut segment = StyledSegment::new(format!(" {desc}"));
                                            segment.styles.color = desc_color;
                                            segments.push(segment);
                                        }
                                        segments
                                    }),
                                    color: option_color,
                                    wrap: TextWrap::Wrap,
                                )
                            }
                        }
                    }.into_any(),
                    SelectLayout::CompactVertical => element! {
                        View(key: option.value.clone(), flex_direction: FlexDirection::Column, flex_shrink: 0.0f32) {
                            SelectOption(
                                is_focused: is_focused,
                                is_selected: is_selected,
                                show_scroll_down: are_more_options_below && is_last_visible_option,
                                show_scroll_up: are_more_options_above && is_first_visible_option,
                            ) {
                                #(padded_index.clone().map(|index| element! {
                                    Text(content: index, color: theme.inactive, wrap: TextWrap::Wrap)
                                }))
                                Text(segments: Some(label_segments.clone()), color: option_color, wrap: TextWrap::Wrap)
                            }
                            #(description.filter(|s| !s.is_empty()).map(|desc| element! {
                                    View(padding_left: if props.hide_indexes { 4u32 } else { (max_index_width + 4) as u32 }) {
                                        Ansi(content: desc, color: desc_color, wrap: TextWrap::Wrap)
                                    }
                            }))
                        }
                    }.into_any(),
                }
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;

    #[derive(Default, Props)]
    struct InputValueHostProps {
        /// The input option's values, F5 stepping to the next.
        values: Vec<String>,
        /// Whether a value is the option's `initial_value` too, or only the
        /// `value` that seeds the map at mount.
        as_initial_value: bool,
        reset_cursor_on_update: bool,
    }

    /// A Select whose editable input option (focused at first; Down and Up
    /// move the focus) takes its value from the host, as the permission
    /// dialogs give it theirs.
    #[component]
    fn InputValueHost(
        props: &InputValueHostProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let mut step = hooks.use_state(|| 0usize);
        let mut focused = hooks.use_state(|| 0usize);
        hooks.use_terminal_events(move |event| {
            if let TerminalEvent::Key(KeyEvent {
                code,
                kind: KeyEventKind::Press,
                ..
            }) = event
            {
                match code {
                    KeyCode::F(5) => step.set(step.get() + 1),
                    KeyCode::Down => focused.set(1),
                    KeyCode::Up => focused.set(0),
                    _ => {}
                }
            }
        });
        let value = props.values[step.get()].clone();
        let options = vec![
            SelectOptionData {
                label: "Prefix".to_string(),
                value: "prefix".to_string(),
                input: Some(SelectInputOptionData {
                    value: value.clone(),
                    initial_value: props.as_initial_value.then_some(value),
                    show_label_with_value: true,
                    label_value_separator: Some(": ".to_string()),
                    reset_cursor_on_update: props.reset_cursor_on_update,
                    ..Default::default()
                }),
                ..Default::default()
            },
            SelectOptionData {
                label: "No".to_string(),
                value: "no".to_string(),
                ..Default::default()
            },
        ];
        // The editable input's environment, as the application gives it
        // (CC useTextInput.ts:105-106 reads the store).
        let store = hooks.use_const(|| {
            crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            )
        });
        let runtime = hooks.use_const(
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings,
        );
        element! {
            ContextProvider(value: Context::owned(store.clone())) {
                ContextProvider(value: Context::owned(runtime.clone())) {
                    FocusScope(handle_keys: false) {
                        ContextProvider(value: Context::owned(*theme::current())) {
                            Select(
                                options: options,
                                focused_index: focused.get(),
                                visible_option_count: 5usize,
                                on_input_change: Handler::from(|_: (String, String)| {}),
                            )
                        }
                    }
                }
            }
        }
    }

    fn play_input_value_host(
        values: &[&str],
        as_initial_value: bool,
        reset_cursor_on_update: bool,
        batches: Vec<KeyBatch>,
    ) -> crate::utils::test_render::Played {
        let values = values
            .iter()
            .map(|value| value.to_string())
            .collect::<Vec<_>>();
        play_keys(
            element! {
                InputValueHost(
                    values: values,
                    as_initial_value: as_initial_value,
                    reset_cursor_on_update: reset_cursor_on_update,
                )
            }
            .into_any(),
            (80, 10),
            batches,
        )
    }

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    /// CC select.tsx:241-268: a changed `initialValue` replaces a value the
    /// user has not edited.
    #[test]
    fn a_changed_initial_value_replaces_an_unedited_value() {
        let played = play_input_value_host(
            &["ab", "abcd"],
            true,
            false,
            vec![KeyBatch::new(vec![key(KeyCode::F(5))])],
        );
        let last = played.settled.last().unwrap().to_string();
        assert!(last.contains("Prefix: abcd"), "{last}");
    }

    /// CC select.tsx:255: once the user has edited the value, a changed
    /// `initialValue` leaves it alone.
    #[test]
    fn a_changed_initial_value_leaves_an_edited_value() {
        let played = play_input_value_host(
            &["ab", "abcd"],
            true,
            false,
            vec![
                KeyBatch::after("Prefix: ab", vec![key(KeyCode::Char('X'))]),
                KeyBatch::new(vec![key(KeyCode::F(5))]),
            ],
        );
        let last = played.settled.last().unwrap().to_string();
        assert!(last.contains("Prefix: abX"), "{last}");
        assert!(
            played
                .frames
                .iter()
                .all(|frame| !frame.to_string().contains("abcd")),
            "{:#?}",
            played
                .frames
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        );
    }

    /// CC select.tsx:247: an option without `initialValue` is not synced; the
    /// `value` that seeds the map at mount does not count as one.
    #[test]
    fn an_option_without_initial_value_is_not_synced() {
        let played = play_input_value_host(
            &["ab", "abcd"],
            false,
            false,
            vec![KeyBatch::new(vec![key(KeyCode::F(5))])],
        );
        let last = played.settled.last().unwrap().to_string();
        assert!(last.contains("Prefix: ab"), "{last}");
        assert!(
            played
                .frames
                .iter()
                .all(|frame| !frame.to_string().contains("abcd")),
            "{:#?}",
            played
                .frames
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        );
    }

    /// CC select-input-option.tsx:122-139: with `resetCursorOnUpdate`, a
    /// value changed from outside puts the cursor at its end, so typing
    /// appends; without it the cursor stays where it was.
    #[test]
    fn reset_cursor_on_update_moves_the_cursor_after_an_outside_change() {
        for (reset_cursor_on_update, typed) in [(true, "Prefix: abcdX"), (false, "Prefix: abXcd")] {
            let played = play_input_value_host(
                &["ab", "abcd"],
                true,
                reset_cursor_on_update,
                vec![
                    KeyBatch::new(vec![key(KeyCode::F(5))]),
                    KeyBatch::after("Prefix: abcd", vec![key(KeyCode::Char('X'))]),
                ],
            );
            let last = played.settled.last().unwrap().to_string();
            assert!(
                last.contains(typed),
                "reset_cursor_on_update={reset_cursor_on_update}: {last}"
            );
        }
    }

    /// CC select-input-option.tsx:133-135: the user's own typing changes the
    /// value without moving the cursor to the end (`isUserEditing`).
    #[test]
    fn reset_cursor_on_update_leaves_the_cursor_after_the_users_typing() {
        let played = play_input_value_host(
            &["abcd"],
            true,
            true,
            vec![
                KeyBatch::new(vec![key(KeyCode::Left), key(KeyCode::Left)]),
                KeyBatch::new(vec![key(KeyCode::Char('X'))]),
                KeyBatch::new(vec![key(KeyCode::Char('Y'))]),
            ],
        );
        let last = played.settled.last().unwrap().to_string();
        assert!(last.contains("Prefix: abXYcd"), "{last}");
    }

    /// CC select-input-option.tsx:132, :139: with `resetCursorOnUpdate` the
    /// cursor goes to the end when the option regains focus.
    #[test]
    fn reset_cursor_on_update_moves_the_cursor_when_focused_again() {
        let played = play_input_value_host(
            &["abcd"],
            true,
            true,
            vec![
                KeyBatch::new(vec![key(KeyCode::Left), key(KeyCode::Left)]),
                KeyBatch::new(vec![key(KeyCode::Down)]),
                KeyBatch::new(vec![key(KeyCode::Up)]),
                KeyBatch::new(vec![key(KeyCode::Char('X'))]),
            ],
        );
        let last = played.settled.last().unwrap().to_string();
        assert!(last.contains("Prefix: abcdX"), "{last}");
    }

    fn canvas_lines(canvas: &Canvas) -> Vec<String> {
        (0..canvas.height())
            .map(|y| {
                let mut line = String::new();
                for x in 0..canvas.width() {
                    if let Some(text) = canvas.cell(x, y).and_then(|cell| cell.text()) {
                        line.push_str(text);
                    } else {
                        line.push(' ');
                    }
                }
                line.trim_end().to_string()
            })
            .collect()
    }

    fn find_text_cell(canvas: &Canvas, needle: &str) -> Option<(usize, usize)> {
        canvas_lines(canvas)
            .iter()
            .enumerate()
            .find_map(|(row, line)| {
                line.find(needle)
                    .map(|offset| (UnicodeWidthStr::width(&line[..offset]), row))
            })
    }

    // Narrow Expanded/CompactVertical/Compact geometry and overflow remain
    // different from Bun. User deferred layout research on 2026-09-13;
    // preserve every original oracle assertion for an explicit ignored run.
    #[test]
    #[ignore = "Deferred Bun/Yoga vs Taffy narrow-column layout; see research/layout-regressions-deferred-0913.md"]
    fn select_matches_original_kitty_narrow_label_flows() {
        // CC CustomSelect/select.tsx:412-441,540-594,653-755 (two-column
        // Compact enabled at :604-612), rendered by Bun 1.3.14
        // in Kitty: .test/failed11-recheck-0912/select-bun-fresh.txt.
        // Preserve the source's spacing/overflow. The former Compact DESC
        // vertical spelling came from Node and is not the Bun oracle.
        let current_theme = *theme::current();
        let mut differences = Vec::new();
        for (layout, expected) in [
            (
                SelectLayout::Expanded,
                vec![
                    "❯first-token second-token",
                    " third-token fourth-token",
                    "",
                    "  description-token",
                    "  another-token",
                    "  final-token",
                ],
            ),
            (
                SelectLayout::CompactVertical,
                vec![
                    "❯1. first-token",
                    "    second-token",
                    "    third-token",
                    "    fourth-token",
                    "     description-token",
                    "     another-token",
                    "     final-token",
                ],
            ),
            (
                SelectLayout::Compact,
                vec![
                    " 1. first-token             DESC",
                    " second-token third-token",
                    " fourth-token",
                ],
            ),
        ] {
            let canvas = element! {
                ContextProvider(value: Context::owned(current_theme)) {
                    View(width: 26u32, flex_direction: FlexDirection::Column) {
                        Select(
                            options: vec![SelectOptionData {
                                label: "first-token second-token third-token fourth-token".to_string(),
                                description: Some(if layout == SelectLayout::Compact { "DESC" } else { "description-token another-token final-token" }.to_string()),
                                dim_description: true,
                                value: "long".to_string(),
                                ..Default::default()
                            }],
                            visible_option_count: 1usize,
                            layout,
                        )
                    }
                }
            }.render(Some(80));
            let mut actual = canvas_lines(&canvas);
            while actual.last().is_some_and(String::is_empty) {
                actual.pop();
            }
            if actual != expected {
                differences.push(format!(
                    "{layout:?}: actual={actual:?}, Bun source={expected:?}"
                ));
            }
        }
        // Exercise every layout even when the first differs; retain the exact
        // source comparison for each rather than hiding the later cases.
        assert!(differences.is_empty(), "{}", differences.join("\n"));
    }

    /// A Compact select as the permission prompt mounts it, `width` columns
    /// wide: "Yes", a long always-allow label, "No". The label has no break
    /// opportunity other than its spaces, so the rows do not depend on how
    /// words are split (UI-013).
    fn compact_rows_with_a_long_middle_label(width: u32, selected: Option<&str>) -> Vec<String> {
        let canvas = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                View(width: width, flex_direction: FlexDirection::Column) {
                    Select(
                        options: vec![
                            SelectOptionData { label: "Yes".to_string(), value: "yes".to_string(), ..Default::default() },
                            SelectOptionData {
                                label: "Yes, and don't ask again for SendMessage commands in a directory with a long name".to_string(),
                                value: "always".to_string(),
                                ..Default::default()
                            },
                            SelectOptionData { label: "No".to_string(), value: "no".to_string(), ..Default::default() },
                        ],
                        selected_value: selected.map(str::to_string),
                        inline_descriptions: true,
                        visible_option_count: 5usize,
                        layout: SelectLayout::Compact,
                    )
                }
            }
        }
        .render(Some(width as usize));
        let mut lines = canvas_lines(&canvas);
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
    }

    /// CC `select.tsx:857`: a Compact label too long for its row wraps inside
    /// its own option, and the option below starts under the wrapped rows
    /// (kitty capture of CC's FallbackPermissionRequest,
    /// docs/research/yoga-flex-basis-2026-11-16.md). The wrapped rows used to
    /// be drawn over the next option: the label was laid out as one row.
    #[test]
    fn compact_long_label_wraps_inside_its_own_option() {
        assert_eq!(
            compact_rows_with_a_long_middle_label(60, None),
            [
                "❯ 1. Yes",
                "  2. Yes, and don't ask again for SendMessage commands in a",
                "     directory with a long name",
                "  3. No",
            ]
        );
    }

    /// The label alone gives way: however many rows it wraps onto, the
    /// indicator keeps its column, the index its width, and a selected
    /// option's tick its cell at the end of the row. This pins the
    /// deviation, not CC: at these widths Yoga's box overflows and CC
    /// squeezes the indicator (and at 60 columns, selected, the tick).
    #[test]
    fn compact_long_label_leaves_the_indicator_index_and_tick_their_columns() {
        assert_eq!(
            compact_rows_with_a_long_middle_label(30, None),
            [
                "❯ 1. Yes",
                "  2. Yes, and don't ask again",
                "     for SendMessage commands",
                "     in a directory with a",
                "     long name",
                "  3. No",
            ]
        );
        assert_eq!(
            compact_rows_with_a_long_middle_label(60, Some("always")),
            [
                "❯ 1. Yes".to_string(),
                format!(
                    "{:<59}✔",
                    "  2. Yes, and don't ask again for SendMessage commands in"
                ),
                "     a directory with a long name".to_string(),
                "  3. No".to_string(),
            ]
        );
    }

    fn compact_rows_with_a_long_input_value(
        width: u32,
        focused_index: usize,
        editable: bool,
    ) -> Vec<String> {
        // The editable input's TextInput reads the store and keybindings.
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let canvas = element! {
            ContextProvider(value: Context::owned(store)) {
            ContextProvider(value: Context::owned(crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings())) {
            ContextProvider(value: Context::owned(*theme::current())) {
                View(width: width, flex_direction: FlexDirection::Column) {
                    Select(
                        options: vec![
                            SelectOptionData { label: "First".to_string(), value: "x".to_string(), ..Default::default() },
                            SelectOptionData {
                                label: "Yes".to_string(),
                                value: "in".to_string(),
                                input: Some(SelectInputOptionData {
                                    value: "and tell Claude to do something quite different next time around".to_string(),
                                    show_label_with_value: true,
                                    ..Default::default()
                                }),
                                ..Default::default()
                            },
                            SelectOptionData { label: "No".to_string(), value: "no".to_string(), ..Default::default() },
                        ],
                        focused_index: focused_index,
                        inline_descriptions: true,
                        visible_option_count: 5usize,
                        layout: SelectLayout::Compact,
                        on_input_change: if editable { Handler::from(|_: (String, String)| {}) } else { Handler::default() },
                    )
                }
            }
            }
            }
        }
        .render(Some(width as usize));
        let mut lines = canvas_lines(&canvas);
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
    }

    /// CC `select-input-option.tsx:257-307`: an unfocused input option's
    /// value is its own Text beside the label, so a value too long for the
    /// row wraps under itself and the next option starts below it. It used
    /// to run off the screen edge on one row.
    #[test]
    fn compact_input_value_wraps_under_itself_inside_its_own_option() {
        assert_eq!(
            compact_rows_with_a_long_input_value(40, 0, false),
            [
                "❯ 1. First",
                "  2. Yes, and tell Claude to do",
                "        something quite different next",
                "        time around",
                "  3. No",
            ]
        );
    }

    /// CC's focused input is a TextInput whose rows are `truncate-end`
    /// (BaseTextInput.tsx:144): it ends at the row's edge instead of wrapping.
    #[test]
    fn compact_focused_input_value_stops_at_the_row_edge() {
        assert_eq!(
            compact_rows_with_a_long_input_value(40, 1, true),
            [
                "  1. First",
                "❯ 2. Yes, and tell Claude to do somethin",
                "  3. No",
            ]
        );
        assert_eq!(
            compact_rows_with_a_long_input_value(40, 1, false),
            [
                "  1. First",
                "❯ 2. Yes, and tell Claude to do somethi…",
                "  3. No",
            ]
        );
    }

    #[test]
    fn select_matches_original_kitty_react_node_two_column_projection() {
        let current_theme = *theme::current();
        let mut icon = StyledSegment::new("✘ ");
        icon.styles.color = Some(current_theme.error);
        let mut suffix = StyledSegment::new(" (retry)");
        suffix.styles.color = Some(current_theme.inactive);
        let canvas = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                Select(
                    options: vec![
                        SelectOptionData { label: "abc (retry)".to_string(), description: Some("D1".to_string()), dim_description: true, value: "node".to_string(), ..Default::default() },
                        SelectOptionData { label: "abcdefghijkl".to_string(), description: Some("D2".to_string()), dim_description: true, value: "plain".to_string(), ..Default::default() },
                    ],
                    option_labels: BTreeMap::from([("node".to_string(), vec![icon, StyledSegment::new("abc"), suffix])]),
                    visible_option_count: 2usize,
                )
            }
        }.render(Some(80));
        let lines = canvas_lines(&canvas);
        assert_eq!(lines[0], "❯ 1. ✘ abc (retry)   D1");
        assert_eq!(lines[1], "  2. abcdefghijkl  D2");
        let (x, y) = find_text_cell(&canvas, "abc (retry)").unwrap();
        assert_eq!(
            canvas.resolved_text_style(x, y).unwrap().color,
            Some(current_theme.suggestion)
        );
        let (x, y) = find_text_cell(&canvas, "(retry)").unwrap();
        let style = canvas.resolved_text_style(x, y).unwrap();
        assert_eq!(style.color, Some(current_theme.inactive));
        assert_eq!(style.weight, Weight::Normal);
        assert!(!style.dim);
    }

    #[test]
    fn select_matches_original_kitty_themed_inactive_and_expanded_plain_weight() {
        // Source oracle: .test/shared-select/original-80.ansi, captured from
        // actual select.tsx + ThemedText in Kitty with the real settings.
        // ThemedText dimColor resolves inactive RGB; it never sets Ink dim.
        let current_theme = *theme::current();
        for layout in [
            SelectLayout::Expanded,
            SelectLayout::CompactVertical,
            SelectLayout::Compact,
        ] {
            let canvas = element! {
                ContextProvider(value: Context::owned(current_theme)) {
                    Select(
                        options: vec![SelectOptionData {
                            label: "Focused plain label".to_string(),
                            description: Some("Description default dim".to_string()),
                            dim_description: true,
                            value: "one".to_string(),
                            ..Default::default()
                        }],
                        visible_option_count: 1usize,
                        layout,
                    )
                }
            }
            .render(Some(80));
            let (label_x, label_y) = find_text_cell(&canvas, "Focused").expect("focused label");
            let label_style = canvas.resolved_text_style(label_x, label_y).unwrap();
            assert_eq!(
                label_style.color,
                Some(current_theme.suggestion),
                "{layout:?}"
            );
            assert_eq!(
                label_style.weight,
                Weight::Normal,
                "{layout:?}: source does not bold focused labels"
            );
            assert!(!label_style.dim, "{layout:?}");
            let (desc_x, desc_y) = find_text_cell(&canvas, "Description").expect("description");
            let desc_style = canvas.resolved_text_style(desc_x, desc_y).unwrap();
            assert_eq!(
                desc_style.color,
                Some(current_theme.inactive),
                "{layout:?}: ThemedText color"
            );
            assert_eq!(desc_style.weight, Weight::Normal, "{layout:?}");
            assert!(!desc_style.dim, "{layout:?}: theme inactive is not SGR dim");
            if layout != SelectLayout::Expanded {
                let (index_x, index_y) = find_text_cell(&canvas, "1.").expect("index");
                let style = canvas.resolved_text_style(index_x, index_y).unwrap();
                assert_eq!(style.color, Some(current_theme.inactive), "{layout:?}");
                assert_eq!(style.weight, Weight::Normal, "{layout:?}");
                assert!(!style.dim, "{layout:?}");
            }
        }
    }

    // Description line breaking in the 26-column styled-text fixture remains
    // different from Bun. User deferred research on 2026-09-13; retain
    // the source text/style assertions, not a claim that rendering is fixed.
    #[test]
    #[ignore = "Deferred Bun vs iocraft description wrapping; see research/layout-regressions-deferred-0913.md"]
    fn select_matches_original_kitty_ansi_description_and_wrapping() {
        // Actual source Select oracle: original-extended.ansi includes an
        // inactive description with nested bold/red, and a 26-column wrap.
        let current_theme = *theme::current();
        for layout in [
            SelectLayout::Expanded,
            SelectLayout::CompactVertical,
            SelectLayout::Compact,
        ] {
            let canvas = element! {
                ContextProvider(value: Context::owned(current_theme)) {
                    Select(
                        options: vec![SelectOptionData {
                            label: "Ansi label".to_string(),
                            description: Some("normal \x1b[1mbold\x1b[22m \x1b[31mred\x1b[39m".to_string()),
                            dim_description: true,
                            value: "one".to_string(),
                            ..Default::default()
                        }],
                        visible_option_count: 1usize,
                        layout,
                    )
                }
            }.render(Some(80));
            let (x, y) = find_text_cell(&canvas, "bold").expect("bold span");
            let style = canvas.resolved_text_style(x, y).unwrap();
            assert_eq!(style.weight, Weight::Bold, "{layout:?}");
            assert_eq!(style.color, Some(current_theme.inactive), "{layout:?}");
            assert!(!style.dim, "{layout:?}");
            let (x, y) = find_text_cell(&canvas, "red").expect("red span");
            assert_eq!(
                canvas.resolved_text_style(x, y).unwrap().color,
                Some(Color::DarkRed),
                "{layout:?}"
            );
        }
        let canvas = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                View(width: 26u32, flex_direction: FlexDirection::Column) {
                    Select(
                        options: vec![SelectOptionData {
                            label: "Short".to_string(),
                            description: Some("description-token another-token final-token".to_string()),
                            dim_description: true,
                            value: "one".to_string(),
                            ..Default::default()
                        }],
                        visible_option_count: 1usize,
                        layout: SelectLayout::Expanded,
                    )
                }
            }
        }.render(Some(80));
        let lines = canvas_lines(&canvas);
        for token in ["description-token", "another-token", "final-token"] {
            assert!(
                lines.iter().any(|line| line.trim() == token),
                "source wraps each description token: {lines:?}"
            );
        }
    }

    #[test]
    fn compact_vertical_focus_uses_pointer_color_without_cursor_background() {
        let current_theme = *theme::current();
        let canvas = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                Select(
                    options: vec![SelectOptionData {
                        label: "/clear".to_string(),
                        description: Some("Clear conversation history".to_string()),
                        dim_description: true,
                        value: "clear".to_string(),
                        disabled: false,
                        input: None,
                    }],
                    focused_index: 0usize,
                    visible_option_count: 1usize,
                    layout: SelectLayout::CompactVertical,
                    hide_indexes: true,
                )
            }
        }
        .render(Some(80));
        let text = canvas_lines(&canvas).join("\n");
        let pointer = canvas.cell(0, 0).expect("pointer cell");
        let style = pointer.text_style().expect("pointer style");

        assert_eq!(pointer.text(), Some("❯"), "canvas=\n{text}");
        assert_eq!(
            style.color,
            Some(current_theme.suggestion),
            "canvas=\n{text}"
        );
        assert_eq!(pointer.background_color, None, "canvas=\n{text}");
        assert_eq!(canvas.cursor_declaration(), None, "canvas=\n{text}");
    }

    #[test]
    fn compact_vertical_dim_description_does_not_inherit_focused_color() {
        let current_theme = *theme::current();
        let canvas = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                Select(
                    options: vec![SelectOptionData {
                        label: "/clear".to_string(),
                        description: Some("Clear conversation history".to_string()),
                        dim_description: true,
                        value: "clear".to_string(),
                        disabled: false,
                        input: None,
                    }],
                    focused_index: 0usize,
                    visible_option_count: 1usize,
                    layout: SelectLayout::CompactVertical,
                    hide_indexes: true,
                )
            }
        }
        .render(Some(80));
        let text = canvas_lines(&canvas).join("\n");
        let (column, row) =
            find_text_cell(&canvas, "Clear conversation history").expect("description cell");
        let style = canvas
            .cell(column, row)
            .and_then(|cell| cell.text_style())
            .expect("description style");

        assert_eq!(style.color, Some(current_theme.inactive), "canvas=\n{text}");
        assert_eq!(style.weight, Weight::Normal, "canvas=\n{text}");
        assert!(!style.dim, "canvas=\n{text}");
    }

    #[test]
    fn compact_with_descriptions_uses_official_two_column_shape() {
        let current_theme = *theme::current();
        let canvas = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                Select(
                    options: vec![
                        SelectOptionData {
                            label: "Default".to_string(),
                            description: Some("Claude completes coding tasks efficiently".to_string()),
                            dim_description: true,
                            value: "default".to_string(),
                            disabled: false,
                            input: None,
                        },
                        SelectOptionData {
                            label: "Learning".to_string(),
                            description: Some("Claude asks for hands-on practice".to_string()),
                            dim_description: true,
                            value: "Learning".to_string(),
                            disabled: false,
                            input: None,
                        },
                    ],
                    focused_index: 0usize,
                    selected_value: Some("default".to_string()),
                    visible_option_count: 2usize,
                    layout: SelectLayout::Compact,
                )
            }
        }
        .render(Some(100));
        let text = canvas_lines(&canvas).join("\n");
        let first_row = canvas_lines(&canvas)
            .into_iter()
            .find(|line| line.contains("Default"))
            .expect("Default row should render");
        let (pointer_column, pointer_row) = find_text_cell(&canvas, "❯").expect("pointer cell");
        let pointer = canvas
            .cell(pointer_column, pointer_row)
            .expect("pointer cell");
        let (desc_column, desc_row) = find_text_cell(&canvas, "Claude completes")
            .expect("description should render in the same two-column row");
        let desc_style = canvas
            .cell(desc_column, desc_row)
            .and_then(|cell| cell.text_style())
            .expect("description style");

        assert!(
            first_row.contains("Default") && first_row.contains("Claude completes"),
            "compact Select descriptions should render in the official two-column row; canvas=\n{text}"
        );
        assert!(
            first_row.contains("✔"),
            "selected option should show official checkmark; canvas=\n{text}"
        );
        assert_eq!(pointer.background_color, None, "canvas=\n{text}");
        assert_eq!(
            pointer.text_style().and_then(|style| style.color),
            Some(current_theme.suggestion),
            "canvas=\n{text}"
        );
        assert_eq!(
            desc_style.color,
            Some(current_theme.inactive),
            "ThemedText dimColor overrides selected success color; canvas=\n{text}"
        );
        assert_eq!(desc_style.weight, Weight::Normal, "canvas=\n{text}");
        assert!(!desc_style.dim, "canvas=\n{text}");
    }
}
