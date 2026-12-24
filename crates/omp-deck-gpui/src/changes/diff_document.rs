use super::*;
use desktop::{Source, Tok};
use std::ops::Range;

const SYNTAX_LIMIT: usize = 3000; // Matches the desktop syntax worker's input limit.

#[derive(Clone, Copy)]
pub(super) enum SplitRow {
    Shared(usize),
    Pair(Option<usize>, Option<usize>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    Unified,
    Before,
    After,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Mark {
    pub slot: usize,
    pub byte: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Selection {
    pub lane: Lane,
    pub anchor: Mark,
    pub head: Mark,
}

impl Selection {
    pub fn bounds(&self) -> (Mark, Mark) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }
    pub fn range(&self, slot: usize, text: &str) -> Option<Range<usize>> {
        let (a, b) = self.bounds();
        if !(a.slot..=b.slot).contains(&slot) || a == b {
            return None;
        }
        let start = if a.slot == slot {
            text.floor_char_boundary(a.byte)
        } else {
            0
        };
        let end = if b.slot == slot {
            text.floor_char_boundary(b.byte)
        } else {
            text.len()
        };
        Some(start..end)
    }
}

#[derive(Default)]
pub(super) struct Document {
    split: Vec<SplitRow>,
    slots: Vec<usize>,
    syntax: Vec<[u16; 2]>,
    pub widest: usize,
    pub digits: u32,
}

impl Document {
    /// `starts`: the rows at which another file begins, in order. Each file's syntax is its own.
    pub fn new<'a>(
        count: usize,
        limit: usize,
        starts: impl Iterator<Item = usize>,
        rows: impl Iterator<Item = (RowKind, Option<u32>, Option<u32>, &'a str)>,
    ) -> Self {
        let mut starts = starts.peekable();
        let mut doc = Self {
            split: Vec::with_capacity(count),
            slots: vec![0; count],
            syntax: Vec::with_capacity(count),
            ..Default::default()
        };
        let (mut old, mut new) = (Vec::new(), Vec::new());
        let mut syntax = [0; 2];
        let mut previous = RowKind::Meta;
        let mut biggest = 0;
        for (i, (kind, before, after, text)) in rows.enumerate() {
            if starts.next_if_eq(&i).is_some() {
                syntax = [0; 2];
            }
            let mut indices = [u16::MAX; 2];
            for (side, no) in [before, after].into_iter().enumerate() {
                if let Some(no) = no {
                    biggest = biggest.max(no);
                    if syntax[side] < SYNTAX_LIMIT {
                        indices[side] = syntax[side] as u16;
                        syntax[side] += 1;
                    }
                }
            }
            doc.syntax.push(indices);
            let source = line_content(kind, before.is_some() || after.is_some(), text);
            let mut cols = 0;
            let mut chars = source.chars();
            for c in chars.by_ref().take(limit) {
                cols += match c {
                    '\t' => 4,
                    c if c.is_ascii() => 1,
                    _ => 2,
                };
            }
            cols += usize::from(chars.next().is_some());
            doc.widest = doc.widest.max(cols);
            match kind {
                RowKind::Del => old.push(i),
                RowKind::Add => new.push(i),
                RowKind::NoNewline if previous == RowKind::Del => old.push(i),
                RowKind::NoNewline if previous == RowKind::Add => new.push(i),
                _ => {
                    doc.flush(&mut old, &mut new);
                    doc.slots[i] = doc.split.len();
                    doc.split.push(SplitRow::Shared(i));
                }
            }
            previous = kind;
        }
        doc.flush(&mut old, &mut new);
        doc.digits = biggest.max(1).ilog10() + 1;
        doc
    }

    fn flush(&mut self, old: &mut Vec<usize>, new: &mut Vec<usize>) {
        for i in 0..old.len().max(new.len()) {
            let (a, b) = (old.get(i).copied(), new.get(i).copied());
            let slot = self.split.len();
            if let Some(a) = a {
                self.slots[a] = slot;
            }
            if let Some(b) = b {
                self.slots[b] = slot;
            }
            self.split.push(SplitRow::Pair(a, b));
        }
        old.clear();
        new.clear();
    }

    pub fn len(&self, split: bool) -> usize {
        if split {
            self.split.len()
        } else {
            self.slots.len()
        }
    }
    pub fn pair(&self, slot: usize) -> Option<SplitRow> {
        self.split.get(slot).copied()
    }
    pub fn slot(&self, row: usize, split: bool) -> usize {
        if split { self.slots[row] } else { row }
    }
    pub fn row(&self, slot: usize, lane: Lane) -> Option<usize> {
        match lane {
            Lane::Unified => (slot < self.slots.len()).then_some(slot),
            Lane::Before | Lane::After => match self.pair(slot)? {
                SplitRow::Shared(row) => Some(row),
                SplitRow::Pair(before, after) => {
                    if lane == Lane::Before {
                        before
                    } else {
                        after
                    }
                }
            },
        }
    }
    pub fn syntax_index(&self, row: usize, lane: Lane, kind: RowKind) -> usize {
        self.syntax[row][syntax_side(lane, kind)] as usize
    }
}

pub(super) fn syntax_side(lane: Lane, kind: RowKind) -> usize {
    usize::from(lane == Lane::After || (lane == Lane::Unified && kind != RowKind::Del))
}

pub(super) fn line_content(kind: RowKind, numbered: bool, text: &str) -> &str {
    if numbered && matches!(kind, RowKind::Add | RowKind::Del | RowKind::Context) {
        text.get(1..).unwrap_or("")
    } else {
        text
    }
}

pub(super) fn syntax_source<'a>(
    path: &str,
    rows: impl Iterator<Item = (RowKind, bool, &'a str)>,
) -> Source {
    let mut lines = Vec::new();
    let mut resets = Vec::new();
    let mut restart = false;
    for (kind, present, raw) in rows {
        if present {
            if restart && !lines.is_empty() {
                resets.push(lines.len() as u32);
            }
            lines.push(line_content(kind, true, raw).to_owned());
            if lines.len() == SYNTAX_LIMIT {
                break;
            }
            restart = false;
        } else if matches!(kind, RowKind::Hunk | RowKind::Meta) {
            restart = true;
        }
    }
    Source {
        path: path.to_owned(),
        lang: String::new(),
        lines: desktop::SourceLines::Own(lines),
        resets,
    }
}

pub(crate) fn token_color(token: Tok) -> Option<u32> {
    match token {
        Tok::Comment | Tok::Punct => Some(MUTED),
        Tok::Keyword | Tok::Macro | Tok::Tag => Some(BLUE),
        Tok::Str | Tok::Escape | Tok::Func => Some(TEAL),
        Tok::Number | Tok::Const | Tok::Key | Tok::Type | Tok::Attr => Some(GOLD),
        Tok::Err => Some(RED),
        Tok::Plain | Tok::Operator => None,
    }
}

/// Byte offsets in the source survive tab expansion, escaped controls, and display truncation.
/// Normal lines don't need an offset table at all.
#[derive(Clone)]
pub(crate) struct Offsets {
    edits: Vec<(usize, usize, usize, usize)>,
    limit: usize,
    len: usize,
}

impl Offsets {
    pub fn show(text: &str, max: usize) -> (String, Self) {
        let mut displayed = String::with_capacity(text.len().min(max));
        let mut edits = Vec::new();
        let mut limit = text.len();
        for (n, (byte, c)) in text.char_indices().enumerate() {
            if n == max {
                limit = byte;
                break;
            }
            let from = displayed.len();
            match c {
                '\t' => displayed.push_str("    "),
                c if c.is_control() => displayed.push('·'),
                c => displayed.push(c),
            }
            if displayed.len() - from != c.len_utf8() {
                edits.push((byte, byte + c.len_utf8(), from, displayed.len()));
            }
        }
        if limit < text.len() {
            let from = displayed.len();
            displayed.push('…');
            edits.push((limit, text.len(), from, displayed.len()));
        }
        (
            displayed,
            Self {
                edits,
                limit,
                len: text.len(),
            },
        )
    }
    pub fn display(&self, i: usize) -> usize {
        if let Some(&(start, end, left, right)) =
            self.edits.iter().rev().find(|&&(a, _, _, _)| a <= i)
        {
            if i >= end {
                right + i.min(self.len) - end
            } else if i == start || i == self.limit {
                left
            } else {
                right
            }
        } else {
            i
        }
    }
    pub fn source(&self, i: usize) -> usize {
        if let Some(&(start, end, left, right)) =
            self.edits.iter().rev().find(|&&(_, _, a, _)| a <= i)
        {
            if i >= right {
                (end + i - right).min(self.len)
            } else if i - left < (right - left).div_ceil(2) {
                start
            } else {
                end
            }
        } else {
            i.min(self.len)
        }
    }
}

/// Where a drawn line is under the pointer, in bytes of its source.
pub(crate) struct Hit {
    layout: TextLayout,
    offsets: Offsets,
}

impl Hit {
    pub fn new(layout: TextLayout, offsets: Offsets) -> Self {
        Self { layout, offsets }
    }

    pub fn byte_at(&self, x: Pixels) -> usize {
        let byte = self
            .layout
            .index_for_position(point(x, self.layout.bounds().center().y))
            .unwrap_or_else(|i| i);
        self.offsets.source(byte)
    }
}

/// The word of `text` at byte `at`, as bytes.
pub(crate) fn word_bytes(text: &str, at: usize) -> (usize, usize) {
    let chars = text[..text.floor_char_boundary(at)].chars().count();
    let (a, b) = desktop::word_at(text, chars);
    let byte = |n| text.char_indices().nth(n).map_or(text.len(), |(at, _)| at);
    (byte(a), byte(b))
}

#[cfg(test)]
mod tests {
    use super::{Document, Lane, Offsets, RowKind};

    #[test]
    fn adjacent_replacements_pair_without_losing_before_and_after_rows() {
        let rows = [
            (RowKind::Hunk, None, None, "@@ -12,1 +12,2 @@"),
            (RowKind::Del, Some(12), None, "-old"),
            (
                RowKind::NoNewline,
                None,
                None,
                "\\ No newline at end of file",
            ),
            (RowKind::Add, None, Some(12), "+first"),
            (RowKind::Add, None, Some(13), "+second"),
            (RowKind::Hunk, None, None, "@@ -33 +34 @@"),
            (RowKind::Context, Some(33), Some(34), " shared"),
        ];
        let doc = Document::new(rows.len(), 100, [5].into_iter(), rows.into_iter());
        // The last hunk is of another file, whose syntax starts at its own first line.
        assert_eq!(doc.syntax_index(4, Lane::After, RowKind::Add), 1);
        assert_eq!(doc.syntax_index(6, Lane::After, RowKind::Context), 0);
        assert_eq!(doc.row(1, Lane::Before), Some(1));
        assert_eq!(doc.row(1, Lane::After), Some(3));
        assert_eq!(doc.slot(4, true), 2);
        assert_eq!(doc.row(2, Lane::Before), Some(2));
        assert_eq!(doc.row(3, Lane::After), Some(5));
        assert_eq!(doc.row(4, Lane::Before), Some(6));
        assert_eq!(doc.row(4, Lane::After), Some(6));
    }

    #[test]
    fn display_offsets_preserve_tabs_unicode_and_unshown_tail_in_copy() {
        let raw = "\téz\u{fffd}";
        let (visible, offsets) = Offsets::show(raw, 2);
        assert_eq!(visible, "    é…");
        let start = offsets.source(4);
        let end = offsets.source(visible.len());
        assert_eq!(&raw[start..end], "éz\u{fffd}");
        assert_eq!(offsets.display(start), 4);
        assert_eq!(offsets.display(end), visible.len());
    }
}
