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
