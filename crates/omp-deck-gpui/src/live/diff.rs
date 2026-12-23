//! Split previews share a flex row for each change. Equal context lines can
//! wrap together in one layout; offsets always refer to the unwrapped column.
use super::{
    cards::{MONO_SIZE, Pass, more_lines, wash},
    text::{DiffRow, Highlights, Links, Shown, edit_diff_limit, full_text},
    *,
};
use desktop::DiffKind;
use std::ops::Range;

struct Line {
    row: DiffRow,
    source: Range<usize>,
}

struct Projection {
    row: DiffRow,
    start: usize,
    source: Option<Range<usize>>,
}

pub(super) struct DiffColumn {
    pub shown: Shown,
    lines: Vec<Projection>,
}

impl DiffColumn {
    fn new() -> Self {
        Self {
            shown: Shown {
                text: String::new(),
                spans: Highlights::new(),
                links: Links::new(),
                hidden: 0,
            },
            lines: Vec::new(),
        }
    }

    fn push(&mut self, canonical: &str, line: Option<Line>, old: bool, paint: bool) {
        if !self.lines.is_empty() {
            self.shown.text.push('\n');
        }
        let start = self.shown.text.len();
        let (row, source) = if let Some(Line { mut row, source }) = line {
            if old {
                row.number = row.old_number;
            }
            self.shown.text.push_str(&canonical[source.clone()]);
            if paint
                && let Some(color) = row.accent()
                && start != self.shown.text.len()
            {
                self.shown.spans.push((
                    start..self.shown.text.len(),
                    HighlightStyle {
                        color: Some(rgb(color).into()),
                        ..Default::default()
                    },
                ));
            }
            (row, Some(source))
        } else {
            // A real layout line for the missing side; not part of either file's text.
            self.shown.text.push(' ');
            (
                DiffRow {
                    kind: DiffKind::Ctx,
                    number: None,
                    old_number: None,
                },
                None,
            )
        };
        self.lines.push(Projection { row, start, source });
    }

    fn position(&self, at: usize) -> Option<usize> {
        self.lines.iter().find_map(|line| {
            let source = line.source.as_ref()?;
            source.contains(&at).then(|| line.start + at - source.start)
        })
    }

    fn highlights(&self, highlights: &Highlights) -> Highlights {
        let mut projected = Vec::new();
        for line in &self.lines {
            let Some(source) = &line.source else { continue };
            projected.extend(
                highlights[highlights.partition_point(|(r, _)| r.end <= source.start)..]
                    .iter()
                    .take_while(|(r, _)| r.start < source.end)
                    .filter_map(|(range, style)| {
                        let start = range.start.max(source.start);
                        let end = range.end.min(source.end);
                        (start < end).then(|| {
                            (
                                line.start + start - source.start..line.start + end - source.start,
                                *style,
                            )
                        })
                    }),
            );
        }
        projected
    }

    fn fragment(&self, rows: Range<usize>) -> (usize, Shown) {
        let start = self.lines[rows.start].start;
        let end = self
            .lines
            .get(rows.end)
            .map_or(self.shown.text.len(), |next| next.start - 1);
        let slice = &self.shown.text[start..end];
        let spans = &self.shown.spans;
        let spans = spans[spans.partition_point(|(r, _)| r.end <= start)..]
            .iter()
            .take_while(|(r, _)| r.start < end)
            .map(|(r, s)| (r.start.saturating_sub(start)..r.end.min(end) - start, *s))
            .collect();
        (
            start,
            Shown {
                text: slice.to_owned(),
                spans,
                links: Vec::new(),
                hidden: 0,
            },
        )
    }

    /// Where the lines that `selected` reaches start in the unified text.
    pub fn picked(&self, selected: Range<usize>) -> impl Iterator<Item = usize> {
        self.lines.iter().filter_map(move |line| {
            let source = line.source.as_ref()?;
            reaches(&selected, &(line.start..line.start + source.len()))
                .then(|| source.start - usize::from(line.row.marked()))
        })
    }

    pub fn copy(&self, selected: Range<usize>, mut append: impl FnMut(&str)) {
        // Group consecutive real rows, preserving their internal newlines, but
        // skip padding rather than putting phantom lines from the other side on the clipboard.
        let mut start = None;
        let mut end = 0;
        for line in &self.lines {
            if line.start > selected.end {
                break;
            }
            if let Some(source) = &line.source {
                let row_end = line.start + source.len();
                if row_end >= selected.start {
                    start.get_or_insert(line.start.max(selected.start));
                    end = row_end.min(selected.end);
                }
            } else if let Some(start) = start.take() {
                append(&self.shown.text[start..end]);
            }
        }
        if let Some(start) = start {
            append(&self.shown.text[start..end]);
        }
    }
}

/// Whether `selected` holds some of `line`, which is without its line break. An empty line is
/// selected along with its break.
pub(super) fn reaches(selected: &Range<usize>, line: &Range<usize>) -> bool {
    selected.start < line.end.max(line.start + 1) && selected.end > line.start
}

fn columns(text: &str, rows: impl IntoIterator<Item = DiffRow>, paint: bool) -> [DiffColumn; 2] {
    let (mut old, mut new) = (DiffColumn::new(), DiffColumn::new());
    let mut offset = 0;
    let mut lines = text
        .split('\n')
        .zip(rows)
        .map(|(raw, row)| {
            let start = offset;
            offset += raw.len() + 1;
            Line {
                row,
                source: start + usize::from(row.marked())..offset - 1,
            }
        })
        .peekable();
    let (mut dels, mut adds) = (Vec::new(), Vec::new());
    let changed = |line: &Line| {
        matches!(
            line.row.kind,
            DiffKind::Del | DiffKind::Add | DiffKind::NoEol
        )
    };
    while lines.peek().is_some() {
        while let Some(line) = lines.next_if(changed) {
            match line.row.kind {
                DiffKind::Del => dels.push(line),
                DiffKind::Add => adds.push(line),
                _ => {}
            }
        }
        let count = dels.len().max(adds.len());
        let (mut a, mut b) = (dels.drain(..), adds.drain(..));
        for _ in 0..count {
            old.push(text, a.next(), true, paint);
            new.push(text, b.next(), false, paint);
        }
        if let Some(line) = lines.next() {
            let other = (line.row.kind == DiffKind::Ctx).then(|| Line {
                row: line.row,
                source: line.source.clone(),
            });
            old.push(text, Some(line), true, paint);
            new.push(text, other, false, paint);
        }
    }
    [old, new]
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Auto,
    Unified,
    Split,
}

impl Mode {
    fn split(self, wide: bool, streaming: bool) -> bool {
        !streaming && (self == Self::Split || self == Self::Auto && wide)
    }
}

impl Conversation {
    fn diff_mode(&self, n: &SNode) -> Mode {
        self.diff_modes
            .get(&n.id)
            .copied()
            .unwrap_or_else(|| match n.str("mode") {
                Some("split") => Mode::Split,
                Some("unified") => Mode::Unified,
                _ => Mode::Auto,
            })
    }

    pub(super) fn split_diff(&self, n: &SNode) -> bool {
        self.diff_mode(n)
            .split(self.wide_diff.get(), n.flag("stream"))
    }

    pub(super) fn diff_columns(&self, n: &SNode) -> [DiffColumn; 2] {
        let (canonical, rows) = self.shown_diff(n, true);
        columns(&canonical.text, rows, false)
    }

    pub(super) fn diff_card(
        &self,
        n: &SNode,
        owner: Option<&SNode>,
        p: &Pass,
        line: Div,
        scroll: bool,
    ) -> AnyElement {
        let split = self.split_diff(n);
        let (shown, rows) = self.shown_diff(n, true);
        let hidden = shown.hidden;
        let footer = owner.filter(|owner| hidden > 0 && edit_diff_limit(owner).is_none());
        if rows.is_empty() {
            return footer.map_or_else(
                || div().absolute().into_any_element(),
                |owner| more_lines(p, n.ord, &owner.id, Some(hidden)),
            );
        }
        let (mut added, mut removed) = (0, 0);
        let mut count = |row: DiffRow| match row.kind {
            DiffKind::Add => added += 1,
            DiffKind::Del => removed += 1,
            _ => {}
        };
        if hidden == 0 {
            rows.iter().copied().for_each(count);
        } else {
            super::diff_rows(n, |row, _| count(row));
        }
        let deck = p.deck.clone();
        let uid = p.uid;
        let node: SharedString = n.id.clone().into();
        let generation = n.gen_;
        let reset = self.snap.resets;
        let streaming = n.flag("stream");
        let selected = if streaming {
            Mode::Unified
        } else {
            self.diff_mode(n)
        };
        let modes = [
            (Mode::Auto, "Auto"),
            (Mode::Unified, "Unified"),
            (Mode::Split, "Split"),
        ]
        .map(|(choice, title)| {
            let deck = deck.clone();
            let node = node.clone();
            crate::chrome::choice((title, n.ord as usize), selected == choice)
                .flex_shrink_0()
                .px_2()
                .py(px(2.))
                .text_size(px(11.5))
                .child(title)
                .when(streaming, |button| button.opacity(0.6).cursor_not_allowed())
                .when(!streaming, |button| {
                    button.on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        deck.update(cx, |d, cx| {
                            if uid.is_some()
                                && d.desktop.active() == uid
                                && d.live.snap.resets == reset
                                && d.live.snap.get(node.as_ref()).is_some_and(|n| {
                                    n.kind == "diff"
                                        && !n.flag("stream")
                                        && d.live.diff_mode(n) != choice
                                })
                            {
                                d.live.diff_modes.insert(node.to_string(), choice);
                                d.live.clear_selection();
                                d.live.remeasure(node.as_ref());
                                cx.notify();
                            }
                        });
                    })
                })
        });
        let copy = button(("copy-diff", n.ord as usize))
            .map(compact)
            .child(icon(desktop::chat_glyph("copy")).text_size(px(13.)))
            .tooltip(crate::inventory::tip("Copy diff"))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let d = deck.read(cx);
                if uid.is_some()
                    && d.desktop.active() == uid
                    && d.live.snap.resets == reset
                    && let Some(n) = d
                        .live
                        .snap
                        .get(node.as_ref())
                        .filter(|n| n.gen_ == generation)
                {
                    let patch = full_text(n).into_owned();
                    cx.write_to_clipboard(ClipboardItem::new_string(patch));
                }
            });
        let header = row()
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .px_2()
            .py(px(3.))
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(label(format!("+{added}")).text_color(tint(TEAL)))
            .child(label(format!("−{removed}")).text_color(tint(DANGER)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when_some(n.str("path").filter(|s| !s.is_empty()), |d, path| {
                        d.child(label(path.to_owned()).truncate())
                    }),
            )
            .child(row().gap(px(2.)).children(modes))
            .child(copy);
        let body = if split {
            let mut columns = columns(&shown.text, rows, true);
            let finder = self.finder.borrow();
            let part = finder.painting().then(|| self.place_of(n, 0)).flatten();
            let pending = part.and_then(|at| finder.pending(at));
            if let Some(at) = part {
                let clamp = self.clamp_of(n).is_some().then_some(shown.text.as_str());
                let highlights = finder.highlights(at, shown.text.len(), clamp);
                for column in &mut columns {
                    let projected = column.highlights(&highlights);
                    column.shown.spans =
                        combine_highlights(std::mem::take(&mut column.shown.spans), projected)
                            .collect();
                }
            }
            let gutter = gutter(columns.iter().flat_map(|c| c.lines.iter().map(|l| l.row)));
            let mut reveals = columns.each_ref().map(|col| {
                pending.and_then(|(stamp, mut at)| {
                    at.start = col.position(at.start)?;
                    Some((stamp, at))
                })
            });
            if reveals[0].is_some() {
                reveals[1] = None;
            }
            let mut split_body = column().gap_0().w_full().min_w_0();
            let mut start = 0;
            while start < columns[0].lines.len() {
                let context = |i: usize| {
                    columns[0].lines[i].source.is_some()
                        && columns[0].lines[i].source == columns[1].lines[i].source
                };
                let mut end = start + 1;
                if context(start) {
                    while end < columns[0].lines.len() && context(end) {
                        end += 1;
                    }
                }
                let mut pair = row()
                    .items_stretch()
                    .gap_0()
                    .w_full()
                    .min_w_0()
                    .min_h(px(19.));
                for (piece, col) in columns.iter().enumerate() {
                    let (offset, mut fragment) = col.fragment(start..end);
                    let pending = reveals[piece].and_then(|(stamp, mut at)| {
                        if !(offset..offset + fragment.text.len()).contains(&at.start) {
                            return None;
                        }
                        at.start -= offset;
                        Some((stamp, at))
                    });
                    fragment.spans = self.selection_highlight(
                        n,
                        (piece, offset),
                        &fragment.text,
                        fragment.spans,
                    );
                    let (line, layout) = self.select_fragment(
                        n,
                        div()
                            .pl(gutter)
                            .min_w_0()
                            .w_full()
                            .font_family(output_family())
                            .whitespace_normal()
                            .text_size(px(MONO_SIZE))
                            .line_height(px(19.)),
                        fragment,
                        (piece, offset),
                        pending,
                        p,
                    );
                    let rows = col.lines[start..end]
                        .iter()
                        .map(|l| l.row)
                        .collect::<Vec<_>>();
                    pair = pair.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(piece == 1, |d| d.border_l_1().border_color(rgb(LINE)))
                            .when(piece == 0, |d| d.pr(px(1.)))
                            .child(pane(line, layout, gutter, rows)),
                    );
                }
                split_body = split_body.child(pair);
                start = end;
            }
            split_body
        } else {
            let gutter = gutter(rows.iter().copied());
            let (line, layout) = self.select_shown(n, line.pl(gutter), shown, p);
            let body = pane(line, layout, gutter, rows);
            let pane = div()
                .id(("diff-scroll", n.ord as usize))
                .min_w_0()
                .child(body);
            let frame = div().w_full().min_w_0();
            if scroll {
                frame.child(crate::scrollbar::horizontal(pane))
            } else {
                frame.child(pane)
            }
        };
        column()
            .w_full()
            .min_w_0()
            .rounded_md()
            .overflow_hidden()
            .bg(rgb(0x09111d))
            .border_1()
            .border_color(wash(rgb(LINE), 0.8))
            .child(header)
            .child(body.py(px(4.)))
            .when_some(footer, |d, owner| {
                d.child(more_lines(p, n.ord, &owner.id, Some(hidden)))
            })
            .into_any_element()
    }
}

fn gutter(rows: impl Iterator<Item = DiffRow>) -> Pixels {
    let digits = rows
        .filter_map(|r| r.number)
        .max()
        .map_or(0, |n| n.checked_ilog10().unwrap_or(0) + 1);
    px(if digits == 0 {
        8.
    } else {
        13. + digits as f32 * 8.
    })
}

fn pane(
    line: Div,
    layout: TextLayout,
    gutter: Pixels,
    rows: impl IntoIterator<Item = DiffRow> + 'static,
) -> Div {
    let art = canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            // The text is already laid out: use its wrapped heights, not character
            // counts, and paint numbers/backgrounds only for visible lines.
            let clip = window.content_mask().bounds;
            let mut y = layout.bounds().top();
            let height = layout.line_height();
            let face = gpui::font(output_family());
            for (row, wrap) in rows.into_iter().zip(layout.line_layouts()) {
                let h = wrap.size(height).height;
                let top = y;
                y += h;
                if top >= clip.bottom() {
                    break;
                }
                if y <= clip.top() {
                    continue;
                }
                let accent = row.accent().map(rgb);
                if let Some(color) = accent {
                    let from = point(bounds.left(), top);
                    window.paint_quad(fill(
                        Bounds::new(from, size(bounds.size.width, h)),
                        wash(color, 0.12),
                    ));
                    window.paint_quad(fill(Bounds::new(from, size(px(2.), h)), wash(color, 0.72)));
                }
                if let Some(number) = row.number {
                    let number = number.to_string();
                    let run = TextRun {
                        len: number.len(),
                        font: face.clone(),
                        color: accent.unwrap_or_else(|| rgb(MUTED)).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let shaped =
                        window
                            .text_system()
                            .shape_line(number.into(), px(MONO_SIZE), &[run], None);
                    let x = bounds.left() + gutter - px(6.) - shaped.width();
                    let _ = shaped.paint(point(x, top), height, TextAlign::Left, None, window, cx);
                }
            }
        },
    )
    .absolute()
    .inset_0();
    div().relative().min_w_0().child(art).child(line)
}

#[cfg(test)]
mod tests {
    use super::{Mode, columns};
    use crate::live::text::DiffInput;

    #[test]
    fn width_only_controls_auto_and_streaming_overrides_even_explicit_split() {
        assert!(!Mode::Auto.split(false, false));
        assert!(Mode::Auto.split(true, false));
        assert!(Mode::Split.split(false, false));
        assert!(!Mode::Unified.split(true, false));
        assert!(!Mode::Split.split(true, true));
        assert!(!Mode::Auto.split(true, true));
    }

    #[test]
    fn split_copies_one_side_without_markers_or_padding() {
        let patch = "@@ -10,3 +20,2 @@\n α\n-drop one\n-drop two\n+new 🦉";
        let mut rows = Vec::new();
        DiffInput::Unified(patch).visit(0..usize::MAX, |row, _| rows.push(row));
        let [old, new] = columns(patch, rows, true);
        assert_eq!(old.shown.text, "@@ -10,3 +20,2 @@\nα\ndrop one\ndrop two");
        assert_eq!(new.shown.text, " \nα\nnew 🦉\n ");
        assert_eq!(old.lines[1].row.number, Some(10));
        assert_eq!(new.lines[1].row.number, Some(20));
        let end = new.shown.text.len();
        let mut fragments = Vec::new();
        new.copy(0..end, |text| fragments.push(text.to_owned()));
        assert_eq!(fragments, ["α\nnew 🦉"]);
        let (base, row) = new.fragment(2..3);
        assert_eq!(row.text, "new 🦉");
        assert_eq!(&new.shown.text[base..base + row.text.len()], row.text);
        assert_eq!(row.spans[0].0, 0..row.text.len());
        let offset = patch.find('🦉').unwrap();
        assert_eq!(old.position(offset), None);
        assert_eq!(new.position(offset), new.shown.text.find('🦉'));
    }
}
