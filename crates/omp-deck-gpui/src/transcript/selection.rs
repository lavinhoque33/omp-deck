use gpui::*;
use std::ops::Range;

/// Coordinates in document order, independent of which rows GPUI has mounted.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Mark {
    pub row: usize,
    pub block: usize,
    pub piece: usize,
    pub byte: usize,
}

impl Mark {
    pub fn edge(row: usize, end: bool) -> Self {
        let edge = if end { usize::MAX } else { 0 };
        Self {
            row,
            block: edge,
            piece: edge,
            byte: edge,
        }
    }

    fn piece(self) -> (usize, usize, usize) {
        (self.row, self.block, self.piece)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Selection(pub Mark, pub Mark);

impl Selection {
    pub fn sorted(self) -> [Mark; 2] {
        [self.0.min(self.1), self.0.max(self.1)]
    }

    pub fn range(self, at: Mark, text: &str) -> Option<Range<usize>> {
        let [first, last] = self.sorted();
        let piece = at.piece();
        if first == last || !(first.piece()..=last.piece()).contains(&piece) {
            return None;
        }
        let start = if piece == first.piece() {
            first.byte
        } else {
            0
        };
        let end = if piece == last.piece() {
            last.byte
        } else {
            text.len()
        };
        let start = text.floor_char_boundary(start);
        let end = text.floor_char_boundary(end);
        // An empty boundary contributes nothing. Empty interior table cells still
        // carry their separator, preserving the table's column alignment in TSV.
        (start < end || (piece != first.piece() && piece != last.piece())).then_some(start..end)
    }
}

pub(super) struct CopyText {
    selection: Selection,
    value: String,
    last: Option<Mark>,
}

impl CopyText {
    pub fn new(selection: Selection) -> Self {
        Self {
            selection,
            value: String::new(),
            last: None,
        }
    }

    pub fn push(&mut self, at: Mark, text: &str, separator: &str) {
        self.push_separated(at, text, separator, "\n\n");
    }

    pub fn push_separated(&mut self, at: Mark, text: &str, separator: &str, row_separator: &str) {
        let Some(range) = self.selection.range(at, text) else {
            return;
        };
        self.append(at, &text[range], separator, row_separator);
    }

    /// Copy the visible parts of one selectable Markdown piece without changing its coordinates.
    pub fn push_visible(&mut self, at: Mark, text: &str, hidden: &[Range<usize>]) {
        let Some(mut range) = self.selection.range(at, text) else {
            return;
        };
        let mut separator = "\n\n";
        let first = hidden.partition_point(|hole| hole.end <= range.start);
        for hole in &hidden[first..] {
            if hole.start >= range.end {
                break;
            }
            if range.start < hole.start {
                self.append(at, &text[range.start..hole.start], separator, separator);
                separator = "";
            }
            range.start = hole.end;
        }
        if !range.is_empty() {
            self.append(at, &text[range], separator, separator);
        }
    }

    fn append(&mut self, at: Mark, text: &str, separator: &str, row_separator: &str) {
        if let Some(last) = self.last {
            self.value.push_str(if last.row == at.row {
                separator
            } else {
                row_separator
            });
        }
        self.value.push_str(text);
        self.last = Some(at);
    }

    pub fn finish(self) -> Option<String> {
        (!self.value.is_empty()).then_some(self.value)
    }
}

#[derive(Default)]
pub(crate) struct SelectionState {
    pub(super) range: Option<Selection>,
    pub(crate) dragging: bool,
    pub(crate) autoscroll: bool,
}

impl SelectionState {
    pub(crate) fn selected(&self) -> bool {
        self.range.is_some_and(|s| s.0 != s.1)
    }

    pub(crate) fn clear(&mut self) -> bool {
        self.dragging = false;
        self.range.take().is_some()
    }

    pub(crate) fn all(&mut self, list: &ListState) -> bool {
        let Some(last) = list.item_count().checked_sub(1) else {
            return false;
        };
        self.range = Some(Selection(Mark::edge(0, false), Mark::edge(last, true)));
        self.dragging = false;
        true
    }

    pub(super) fn begin(&mut self, list: &ListState, at: Mark, len: usize, e: &MouseDownEvent) {
        list.pause_following_tail();
        self.dragging = true;
        if e.modifiers.shift
            && let Some(selection) = &mut self.range
        {
            selection.1 = at;
        } else if e.click_count >= 2 {
            self.range = Some(Selection(Mark { byte: 0, ..at }, Mark { byte: len, ..at }));
        } else {
            self.range = Some(Selection(at, at));
        }
    }

    pub(super) fn extend(&mut self, at: Mark) -> bool {
        if self.dragging
            && let Some(selection) = &mut self.range
            && selection.1 != at
        {
            selection.1 = at;
            return true;
        }
        false
    }

    pub(super) fn plain_click(&self, at: Mark) -> bool {
        self.range.is_some_and(|s| s.0 == at && s.1 == at)
    }

    pub(crate) fn scroll(&mut self, list: &ListState, y: Pixels) -> bool {
        self.autoscroll = false;
        let bounds = list.viewport_bounds();
        if !self.dragging || bounds.size.height <= px(0.) || list.item_count() == 0 {
            return false;
        }
        let down = y > bounds.bottom();
        if !down && y >= bounds.top() {
            return false;
        }
        let spill = if down {
            y - bounds.bottom()
        } else {
            bounds.top() - y
        };
        let step = (px(12.) + spill * 0.30).min(px(48.));
        let before = list.scroll_px_offset_for_scrollbar();
        list.set_offset_from_scrollbar(point(px(0.), before.y + if down { -step } else { step }));
        let mut row = list.logical_scroll_top().item_ix.min(list.item_count() - 1);
        if down {
            while row + 1 < list.item_count()
                && list
                    .bounds_for_item(row + 1)
                    .is_some_and(|b| b.top() < bounds.bottom())
            {
                row += 1;
            }
        }
        self.extend(Mark::edge(row, down));
        self.autoscroll = before != list.scroll_px_offset_for_scrollbar();
        true
    }
}
