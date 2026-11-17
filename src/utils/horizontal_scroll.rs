//! Maps to: CC `utils/horizontalScroll.ts`.

/// Maps to: CC `HorizontalScrollWindow`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HorizontalScrollWindow {
    pub start_index: usize,
    pub end_index: usize,
    pub show_left_arrow: bool,
    pub show_right_arrow: bool,
}

/// Maps to: CC `calculateHorizontalScrollWindow(itemWidths, availableWidth,
/// arrowWidth, selectedIdx, firstItemHasSeparator = true)`: the items that
/// fit in `available_width` with the selected one always visible. The window
/// scrolls by its edges — only when the selection would leave it, and then
/// with the selection at the edge it left by, not centred.
///
/// Each width includes the item's separator; with `first_item_has_separator`
/// the first visible item past index 0 drops its separator. Widths are signed
/// as in CC, where the arrows can take more than the available width.
pub fn calculate_horizontal_scroll_window(
    item_widths: &[usize],
    available_width: usize,
    arrow_width: usize,
    selected_idx: usize,
    first_item_has_separator: bool,
) -> HorizontalScrollWindow {
    let total_items = item_widths.len();
    if total_items == 0 {
        return HorizontalScrollWindow {
            start_index: 0,
            end_index: 0,
            show_left_arrow: false,
            show_right_arrow: false,
        };
    }

    let clamped_selected = selected_idx.min(total_items - 1);

    // If all items fit, show them all.
    let total_width: usize = item_widths.iter().sum();
    if total_width <= available_width {
        return HorizontalScrollWindow {
            start_index: 0,
            end_index: total_items,
            show_left_arrow: false,
            show_right_arrow: false,
        };
    }

    let mut cumulative_widths = Vec::with_capacity(total_items + 1);
    cumulative_widths.push(0isize);
    for width in item_widths {
        let last = *cumulative_widths.last().expect("seeded with 0");
        cumulative_widths.push(last + *width as isize);
    }
    let available_width = available_width as isize;
    let arrow_width = arrow_width as isize;

    // Width of the range [start, end).
    let range_width = |start: usize, end: usize| -> isize {
        let base_width = cumulative_widths[end] - cumulative_widths[start];
        if first_item_has_separator && start > 0 {
            base_width - 1
        } else {
            base_width
        }
    };
    // The width left once the arrows the range needs are drawn.
    let effective_width = |start: usize, end: usize| -> isize {
        let mut width = available_width;
        if start > 0 {
            width -= arrow_width;
        }
        if end < total_items {
            width -= arrow_width;
        }
        width
    };

    // Expand from the start as far as possible.
    let mut start_index = 0;
    let mut end_index = 1;
    while end_index < total_items
        && range_width(start_index, end_index + 1) <= effective_width(start_index, end_index + 1)
    {
        end_index += 1;
    }

    if clamped_selected >= start_index && clamped_selected < end_index {
        return HorizontalScrollWindow {
            start_index,
            end_index,
            show_left_arrow: start_index > 0,
            show_right_arrow: end_index < total_items,
        };
    }

    if clamped_selected >= end_index {
        // Selected to the right: it sits at the right edge, the window
        // expands left.
        end_index = clamped_selected + 1;
        start_index = clamped_selected;
        while start_index > 0
            && range_width(start_index - 1, end_index)
                <= effective_width(start_index - 1, end_index)
        {
            start_index -= 1;
        }
    } else {
        // Selected to the left: it sits at the left edge, the window expands
        // right.
        start_index = clamped_selected;
        end_index = clamped_selected + 1;
        while end_index < total_items
            && range_width(start_index, end_index + 1)
                <= effective_width(start_index, end_index + 1)
        {
            end_index += 1;
        }
    }

    HorizontalScrollWindow {
        start_index,
        end_index,
        show_left_arrow: start_index > 0,
        show_right_arrow: end_index < total_items,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(widths: &[usize], available: usize, selected: usize) -> (usize, usize, bool, bool) {
        let window = calculate_horizontal_scroll_window(widths, available, 2, selected, true);
        (
            window.start_index,
            window.end_index,
            window.show_left_arrow,
            window.show_right_arrow,
        )
    }

    /// CC `:42-51`, `:78-100`: everything that fits is shown; otherwise the
    /// window fills from the start and stays there while the selection is in
    /// it.
    #[test]
    fn the_window_fills_from_the_start_like_official() {
        assert_eq!(window(&[], 10, 0), (0, 0, false, false));
        assert_eq!(window(&[5, 6, 6], 17, 2), (0, 3, false, false));
        // 5 + 6 = 11 fits in 18 - 2 (right arrow); 5 + 6 + 6 = 17 does not.
        assert_eq!(window(&[5, 6, 6, 6], 18, 1), (0, 2, false, true));
    }

    /// CC `:102-115`: a selection past the window sits at its right edge and
    /// the window expands left, the first visible item dropping its
    /// separator. (The window is computed afresh from index 0 each time, so
    /// CC's left-edge branch, `:116-129`, is never taken.)
    #[test]
    fn the_window_scrolls_by_its_right_edge_like_official() {
        // Selecting item 3: [2, 3] is 12 - 1 = 11, within 14 - 2 (left
        // arrow); [1, 2, 3] is 18 - 1 = 17 is not.
        assert_eq!(window(&[5, 6, 6, 6], 14, 3), (2, 4, true, false));
        // Selecting item 2 of five: [1, 2] is 12 - 1 = 11, past 14 - 4 (both
        // arrows), so item 2 shows alone.
        assert_eq!(window(&[5, 6, 6, 6, 6], 14, 2), (2, 3, true, true));
        // A selection past the end is clamped to the last item.
        assert_eq!(window(&[5, 6, 6, 6], 14, 9), (2, 4, true, false));
    }
}
