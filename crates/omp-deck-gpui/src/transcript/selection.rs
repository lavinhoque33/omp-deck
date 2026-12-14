use std::ops::Range;

/// Coordinates in document order, independent of which rows GPUI has mounted.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Mark {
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
        Some(text.floor_char_boundary(start)..text.floor_char_boundary(end))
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
        let Some(range) = self.selection.range(at, text) else {
            return;
        };
        if let Some(last) = self.last {
            self.value.push_str(if last.row != at.row {
                "\n\n"
            } else {
                separator
            });
        }
        self.value.push_str(&text[range]);
        self.last = Some(at);
    }

    pub fn finish(self) -> Option<String> {
        (!self.value.is_empty()).then_some(self.value)
    }
}
