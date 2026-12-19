//! Variable-height row geometry: per-class row heights, prefix-sum offsets (rebuilt with
//! the layout), binary search for the visible range, and the graph/card coordinates of the mockup.

use crate::tree_layout::RowClass;

/// Card heights of the mockup: message/default rows 38 px, tool rows 28 px.
pub fn row_height(class: RowClass) -> f32 {
    match class {
        RowClass::Tool => 28.0,
        _ => 38.0,
    }
}

/// Slot a row occupies in the scroll content: its card plus the 5 px gap between cards.
pub fn row_slot(class: RowClass) -> f32 {
    row_height(class) + CARD_GAP
}

/// Gap between cards.
pub const CARD_GAP: f32 = 5.0;
pub const LANE_W: f32 = 18.0;
const FULL_LANES: usize = 7;
/// Left padding of the gutter, and the gap between the gutter and the cards.
pub const PAD_L: f32 = 14.0;
pub const CARD_PAD: f32 = 10.0;
/// Tool rows sit this much further right than message rows.
pub const TOOL_INDENT: f32 = 21.0;

/// Lane spacing and gutter width for `lanes` lanes: wide trees compress instead of growing.
pub fn gutter(lanes: u16) -> (f32, f32) {
    let n = usize::from(lanes.max(1));
    let step = if n <= FULL_LANES {
        LANE_W
    } else {
        (FULL_LANES as f32 * LANE_W / n as f32).max(6.0)
    };
    (step, n as f32 * step)
}

/// `[first, last)`: rows whose slots intersect the viewport `min..max`, by binary search over the
/// prefix sums (`offsets[r]` = top of row `r`; `offsets.len() == rows + 1`).
pub fn visible_range(offsets: &[f32], min: f32, max: f32) -> (usize, usize) {
    let n = offsets.len().saturating_sub(1);
    if n == 0 {
        return (0, 0);
    }
    // First row whose bottom is below the viewport top.
    let first = offsets[1..].partition_point(|&b| b <= min).min(n);
    // First row whose top is at/below the viewport bottom, plus one row of margin.
    let last = (offsets[..n].partition_point(|&t| t < max) + 1).min(n);
    (first.min(last), last)
}
