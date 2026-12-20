//! Maps to: CC `components/BaseTextInput.tsx`.
//!
//! Base text input render boundary. Event routing and readline editing remain in
//! `hooks/use_text_input.rs` (the Rust equivalent of CC `useTextInput`); this
//! component renders the hook output, declares the native terminal cursor, owns
//! placeholder rendering via `hooks/renderPlaceholder.ts`, and appends command
//! argument hints using the official gate.

use crate::components::prompt_input::shimmered_input::{
    HighlightedInput, TextHighlight, resolve_highlights,
};
use crate::hooks::render_placeholder::{PlaceholderRenderOptions, render_placeholder};
use crate::hooks::use_text_input::TextInputState;
use crate::utils::cursor::RenderedLine;
use iocraft::prelude::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BaseInputState {
    pub rendered_lines: Vec<RenderedLine>,
    pub cursor_line: usize,
    pub cursor_column: usize,
    pub viewport_char_offset: usize,
    pub viewport_char_end: usize,
    /// Maps to CC `useTextInput`'s inline ghost render carrier. The ghost is
    /// shown only when its insertion offset equals the live cursor offset.
    pub inline_ghost_text: Option<crate::hooks::use_typeahead::InlineGhostText>,
}

impl From<&TextInputState> for BaseInputState {
    fn from(state: &TextInputState) -> Self {
        Self {
            rendered_lines: state.rendered_lines.clone(),
            cursor_line: state.cursor_line,
            cursor_column: state.cursor_column,
            viewport_char_offset: state.viewport_char_offset,
            viewport_char_end: state.viewport_char_end,
            inline_ghost_text: state.inline_ghost_text.clone(),
        }
    }
}

#[derive(Default, Props)]
pub struct BaseTextInputProps {
    pub input_state: BaseInputState,
    pub value: String,
    pub placeholder: Option<String>,
    pub focus: bool,
    pub show_cursor: bool,
    pub terminal_focus: bool,
    pub cursor_offset: usize,
    pub argument_hint: Option<String>,
    pub dim_color: bool,
    pub hide_placeholder_text: bool,
    pub highlights: Vec<TextHighlight>,
}

/// Maps to: CC `BaseTextInput.tsx` `commandWithoutArgs` +
/// `showArgumentHint` branch.
pub fn base_text_input_show_argument_hint(
    value: &str,
    argument_hint: Option<&str>,
) -> Option<String> {
    let hint = argument_hint?;
    if value.is_empty() || !value.starts_with('/') {
        return None;
    }
    let command_without_args = value.trim().find(' ').is_none() || value.ends_with(' ');
    command_without_args.then(|| format!("{}{}", if value.ends_with(' ') { "" } else { " " }, hint))
}

fn local_highlights(highlights: &[TextHighlight], start: usize, end: usize) -> Vec<TextHighlight> {
    highlights
        .iter()
        .filter_map(|highlight| {
            let overlap_start = highlight.start.max(start);
            let overlap_end = highlight.end.min(end);
            (overlap_start < overlap_end).then(|| TextHighlight {
                start: overlap_start - start,
                end: overlap_end - start,
                color: highlight.color,
                dim_color: highlight.dim_color,
                inverse: highlight.inverse,
                shimmer_color: highlight.shimmer_color,
                priority: highlight.priority,
            })
        })
        .collect()
}

/// Maps to: CC `components/BaseTextInput.tsx#BaseTextInput`.
#[component]
pub fn BaseTextInput(
    props: &BaseTextInputProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // CC `BaseTextInput.tsx:144` `<Text dimColor={props.dimColor}>` is
    // ThemedText (`ink.ts:37`), whose dimColor is the `inactive` foreground,
    // not SGR dim (PORTING.md dimColor contract).
    let theme = hooks
        .try_use_context::<crate::utils::theme::Theme>()
        .map(|theme| *theme)
        .unwrap_or_else(|| *crate::utils::theme::current());
    let dim_color = theme.inactive;
    let text_color = props.dim_color.then_some(dim_color);
    // Maps to CC `useDeclaredCursor({ line, column, active })`: park the
    // physical terminal cursor for IME/accessibility coordinates, but keep it
    // hidden in the normal synthetic-cursor path. CC hides the native cursor at
    // the App boundary; the visible caret is the inverted cell rendered below,
    // whose background is the cell's foreground: the terminal's, or the
    // `inactive` of a dim input.
    hooks.use_declared_cursor_with_visibility(
        props.input_state.cursor_line as isize,
        props.input_state.cursor_column as isize,
        props.focus && props.show_cursor && props.terminal_focus,
        false,
    );

    let placeholder = render_placeholder(PlaceholderRenderOptions {
        placeholder: props.placeholder.clone(),
        value: props.value.clone(),
        show_cursor: props.show_cursor,
        focus: props.focus,
        terminal_focus: props.terminal_focus,
        hide_placeholder_text: props.hide_placeholder_text,
    });
    let argument_hint =
        base_text_input_show_argument_hint(&props.value, props.argument_hint.as_deref());
    // CC `Cursor.ts:275-293`: with the cursor at the end of the text, on its
    // last line, the ghost's first grapheme takes the cursor cell (inverted
    // while the cursor shows) and the rest follows it `chalk.dim`
    // (`TextInput.tsx:133`), ahead of the argument hint.
    let cursor_at_end =
        crate::utils::cursor::clamp_cursor(&props.value, props.cursor_offset) == props.value.len();
    let ghost_text = props
        .input_state
        .inline_ghost_text
        .as_ref()
        .filter(|ghost| {
            cursor_at_end && ghost.insert_position == props.cursor_offset && !ghost.text.is_empty()
        })
        .map(|ghost| {
            let first = crate::utils::intl::first_grapheme(&ghost.text);
            (first.to_string(), ghost.text[first.len()..].to_string())
        });

    if placeholder.show_placeholder {
        let rendered_placeholder = placeholder.rendered_placeholder.unwrap_or_default();
        return element! {
            View(flex_direction: FlexDirection::Row, overflow: Overflow::Hidden) {
                Ansi(content: rendered_placeholder, wrap: TextWrap::Truncate)
            }
        }
        .into_any();
    }

    let lines = if props.input_state.rendered_lines.is_empty() {
        vec![RenderedLine {
            before: String::new(),
            cursor: String::new(),
            after: String::new(),
            start: 0,
            is_preceded_by_newline: true,
        }]
    } else {
        props.input_state.rendered_lines.clone()
    };
    let last_idx = lines.len().saturating_sub(1);
    let argument_hint_for_render = argument_hint.clone();

    // Highlight offsets are UTF-16 units; the cursor and viewport offsets here
    // are UTF-8 byte offsets into the value.
    let utf16_offset = |offset: usize| {
        props.value[..crate::utils::cursor::clamp_cursor(&props.value, offset)]
            .encode_utf16()
            .count()
    };
    // CC `:97-105`: while the cursor shows, a highlight containing it is
    // dropped unless it only dims.
    let cursor_utf16 = utf16_offset(props.cursor_offset);
    let cursor_filtered = props
        .highlights
        .iter()
        .filter(|highlight| {
            !props.show_cursor
                || highlight.dim_color
                || cursor_utf16 < highlight.start
                || cursor_utf16 >= highlight.end
        })
        .cloned()
        .collect::<Vec<_>>();
    // CC `:107-119`: with the viewport scrolled, the highlights reaching into
    // it, clipped at its start. Positions stay text offsets here (CC moves
    // them to the windowed value's); the first visible line starts at its
    // own offset below. Any highlight puts the whole value through
    // `HighlightedInput`, none through one `<Text dimColor>` (`:121-144`).
    let viewport_char_offset = utf16_offset(props.input_state.viewport_char_offset);
    let viewport_char_end = utf16_offset(props.input_state.viewport_char_end);
    let filtered_highlights = cursor_filtered
        .iter()
        .filter(|highlight| {
            viewport_char_offset == 0
                || (highlight.end > viewport_char_offset && highlight.start < viewport_char_end)
        })
        .map(|highlight| TextHighlight {
            start: highlight.start.max(viewport_char_offset),
            ..highlight.clone()
        })
        .collect::<Vec<_>>();
    let plain_color = if filtered_highlights.is_empty() {
        text_color
    } else {
        None
    };
    // `HighlightedInput` resolves overlaps once over the whole value
    // (`textHighlighting.ts:35-57`); the parts below are split from that, so a
    // highlight dropped there cannot win inside one part.
    let highlights = resolve_highlights(&filtered_highlights);
    // Placement. CC finds a highlight's characters in `renderedValue`, the
    // lines `Cursor.render` joins with '\n' (`Cursor.ts:219-298`). After a
    // newline the lines are the same here, so such a line starts where CC's
    // does: one past the previous rendered line. CC's word wrap
    // (`MeasuredText`, `wrapAnsi` with trimmed line ends) makes a soft break
    // at a space cost nothing; this port wraps by character (UI-106), where
    // counting that join would move the line's highlights one cell left, so a
    // soft-wrapped line advances by the text it follows instead — CC's result
    // for a break at a space.
    let mut previous_line: Option<(usize, usize, usize)> = None;
    let rendered_lines = lines
        .into_iter()
        .map(|line| {
            let before_len = line.before.encode_utf16().count();
            let cursor_len = line.cursor.encode_utf16().count();
            let after_len = line.after.encode_utf16().count();
            let line_position = match previous_line {
                None => line.start,
                Some((position, _, rendered_len)) if line.is_preceded_by_newline => {
                    position + rendered_len + 1
                }
                Some((position, start, _)) => position + (line.start - start),
            };
            previous_line = Some((
                line_position,
                line.start,
                before_len + cursor_len + after_len,
            ));
            let cursor_start = line_position + before_len;
            let after_start = cursor_start + cursor_len;
            let before_highlights = local_highlights(&highlights, line_position, cursor_start);
            let cursor_highlight = local_highlights(&highlights, cursor_start, after_start)
                .into_iter()
                .next();
            let after_highlights =
                local_highlights(&highlights, after_start, after_start + after_len);
            (line, before_highlights, cursor_highlight, after_highlights)
        })
        .collect::<Vec<_>>();

    element! {
        View(flex_direction: FlexDirection::Column, overflow: Overflow::Hidden) {
            #(rendered_lines.into_iter().enumerate().map(|(idx, (line, before_highlights, cursor_highlight, after_highlights))| {
                let show_hint_here = idx == last_idx;
                let hint = argument_hint_for_render.clone();
                let ghost = ghost_text.as_ref().filter(|_| idx == last_idx);
                // CC TextInput hands `useTextInput` an identity `invert` when
                // the terminal is blurred (or accessibility is on), so the
                // cursor cell keeps its width but loses its inversion;
                // `terminal_focus` is that gate here (TextInput folds
                // accessibility into it; PromptInput and VimTextInput pass the
                // terminal's focus alone). A ghost's first grapheme is inverted
                // exactly when `cursorChar` is set, i.e. while the cursor shows.
                let (cursor_content, cursor_invert) = match ghost {
                    Some((first, _)) => (first.clone(), props.show_cursor && props.terminal_focus),
                    None => (
                        line.cursor.clone(),
                        props.show_cursor && props.terminal_focus && !line.cursor.is_empty(),
                    ),
                };
                let ghost_rest = ghost
                    .filter(|(_, rest)| !rest.is_empty())
                    .map(|(_, rest)| rest.clone());
                // CC lays the highlight over the inverted cursor text like any
                // other (`HighlightedInput`'s `Text` around `chalk.inverse`),
                // so a highlight covering the cell keeps its color there. A
                // shimmer highlight's sweep does not pass over this cell. A
                // `dimColor` highlight is ThemedText's: the `inactive`
                // foreground in place of its color (`ThemedText.tsx:107-113`).
                let cursor_cell = match cursor_highlight {
                    Some(highlight) => element! {
                        Ansi(
                            content: cursor_content,
                            color: if highlight.dim_color {
                                Some(theme.inactive)
                            } else {
                                highlight.color.map(|key| theme.color(key))
                            },
                            invert: cursor_invert || highlight.inverse,
                            wrap: TextWrap::NoWrap,
                        )
                    }
                    .into_any(),
                    None => element! {
                        Text(content: cursor_content, color: plain_color, invert: cursor_invert, wrap: TextWrap::NoWrap)
                    }
                    .into_any(),
                };
                // Inside the value's `<Text dimColor>` when it has no
                // highlights, so the dimmed rest takes `inactive` there too.
                let ghost_rest = ghost_rest.map(|rest| element! {
                    Text(content: rest, color: plain_color, dim: true, wrap: TextWrap::NoWrap)
                });
                element! {
                    View(flex_direction: FlexDirection::Row, height: 1u32, overflow: Overflow::Hidden) {
                        #(if before_highlights.is_empty() {
                            element! { Text(content: line.before, color: plain_color, wrap: TextWrap::NoWrap) }.into_any()
                        } else {
                            element! { HighlightedInput(text: line.before, highlights: before_highlights) }.into_any()
                        })
                        #(cursor_cell)
                        #(ghost_rest)
                        #(if after_highlights.is_empty() {
                            element! { Text(content: line.after, color: plain_color, wrap: TextWrap::NoWrap) }.into_any()
                        } else {
                            element! { HighlightedInput(text: line.after, highlights: after_highlights) }.into_any()
                        })
                        #(if show_hint_here {
                            // CC :152-156 `<Text dimColor>` (ThemedText →
                            // inactive), after the rendered value.
                            hint.map(|hint| element! {
                                Text(content: hint, color: dim_color, wrap: TextWrap::NoWrap)
                            })
                        } else {
                            None
                        })
                    }
                }
            }))
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::theme;

    fn state(lines: Vec<RenderedLine>) -> BaseInputState {
        BaseInputState {
            rendered_lines: lines,
            cursor_line: 0,
            cursor_column: 0,
            viewport_char_offset: 0,
            viewport_char_end: 0,
            inline_ghost_text: None,
        }
    }

    #[test]
    fn base_text_input_cursor_uses_hidden_declared_cursor_and_inverted_cell() {
        let canvas = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                BaseTextInput(
                    input_state: state(vec![RenderedLine {
                        before: "abc".to_string(),
                        cursor: "d".to_string(),
                        after: "ef".to_string(),
                        start: 0,
                        is_preceded_by_newline: true,
                    }]),
                    value: "abcdef".to_string(),
                    focus: true,
                    show_cursor: true,
                    terminal_focus: true,
                    dim_color: true,
                )
            }
        }
        .render(Some(80));

        let declaration = canvas.cursor_declaration().expect("cursor declaration");
        assert!(
            !declaration.visible,
            "normal text input should park but hide the physical cursor so the visible caret is the synthetic inverted cell"
        );
        let cursor_style = canvas.resolved_text_style(3, 0).expect("cursor style");
        assert!(cursor_style.invert, "cursor cell should be inverted");
        // CC `:144` wraps the whole rendered value, `chalk.inverse` cursor
        // included, in `<Text dimColor>`: the inverted cell takes the
        // `inactive` foreground too.
        assert_eq!(
            cursor_style.color,
            Some(crate::utils::theme::current().inactive),
            "a dim input's cursor cell inverts over the inactive foreground"
        );
        assert_eq!(
            cursor_style.weight,
            Weight::Normal,
            "cursor cell is not SGR-dimmed"
        );
        // CC `BaseTextInput.tsx:144` `<Text dimColor>` is ThemedText: the
        // `inactive` foreground, not SGR dim.
        let before_style = canvas.resolved_text_style(0, 0).expect("before style");
        assert_eq!(
            before_style.color,
            Some(crate::utils::theme::current().inactive),
            "non-cursor input text honors dim_color as the inactive foreground"
        );
        assert_eq!(before_style.weight, Weight::Normal);
    }
}
