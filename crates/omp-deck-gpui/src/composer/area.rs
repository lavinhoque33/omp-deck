//! The composer's text surface: wrapped multiline shaping, hit testing, selection geometry
//! and the element that paints it and registers the IME input handler.

use std::ops::Range;

use gpui::{prelude::*, *};

use super::Composer;
use crate::chrome::ink as rgb;
use crate::chrome::{BLUE, INK, MUTED};
use crate::scrollbar::Overlay;

/// Width added to a selection rectangle that also covers the line break after its row.
const BREAK_PAD: Pixels = px(6.);
const CARET_WIDTH: Pixels = px(1.5);

#[derive(Clone, Copy)]
struct Metrics {
    font_size: Pixels,
    line_height: Pixels,
    min_rows: usize,
    max_rows: usize,
}

impl Metrics {
    fn for_composer(composer: &Composer, window: &Window) -> Self {
        let font_size = window.rem_size();
        let compact = window.viewport_size().height / font_size < 35.;
        let (min_rows, max_rows) = if composer.field {
            (1, 10)
        } else if composer.expanded {
            (6, 12)
        } else if compact {
            (1, 3)
        } else {
            (3, 8)
        };
        Self {
            font_size,
            line_height: font_size * (20. / 14.),
            min_rows,
            max_rows,
        }
    }
}

/// One visual row: a wrapped slice of a logical line.
pub(super) struct Row {
    /// Global byte range of the row. For a wrapped row the end is the next row's start.
    pub start: usize,
    pub end: usize,
    pub line: usize,
    /// The unwrapped x of the row's first glyph.
    x0: Pixels,
}

/// Shaped text plus the geometry of the last paint.
pub(super) struct Layout {
    /// The shaped string: the draft, or the placeholder when the draft is empty.
    pub text: SharedString,
    pub placeholder: bool,
    lines: Vec<WrappedLine>,
    line_starts: Vec<usize>,
    /// First row of each logical line.
    line_rows: Vec<usize>,
    pub rows: Vec<Row>,
    pub line_height: Pixels,
    /// Top-left of the content, scroll applied.
    pub origin: Point<Pixels>,
    pub bounds: Bounds<Pixels>,
    pub scroll: Pixels,
}

fn runs(text: &SharedString, marked: Option<&Range<usize>>, placeholder: bool) -> Vec<TextRun> {
    let run = TextRun {
        len: text.len(),
        font: font(crate::chrome::family()),
        color: rgb(if placeholder { MUTED } else { INK }).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    match marked {
        Some(marked) if !placeholder && marked.start < marked.end && marked.end <= text.len() => [
            (marked.start, None),
            (
                marked.end - marked.start,
                Some(UnderlineStyle {
                    color: Some(rgb(BLUE).into()),
                    thickness: px(1.),
                    wavy: false,
                }),
            ),
            (text.len() - marked.end, None),
        ]
        .into_iter()
        .filter(|(len, _)| *len > 0)
        .map(|(len, underline)| TextRun {
            len,
            underline,
            ..run.clone()
        })
        .collect(),
        _ => vec![run],
    }
}

fn wrap(
    text: &SharedString,
    marked: Option<&Range<usize>>,
    placeholder: bool,
    font_size: Pixels,
    width: Option<Pixels>,
    window: &Window,
) -> Vec<WrappedLine> {
    match window.text_system().shape_text(
        text.clone(),
        font_size,
        &runs(text, marked, placeholder),
        width,
        None,
    ) {
        Ok(lines) => lines.into_iter().collect(),
        Err(error) => {
            eprintln!("Shaping composer text: {error}");
            Vec::new()
        }
    }
}

/// Up recalls a tall prompt at its top so the next Up can keep browsing. The last
/// measured width also detects a single logical line that wraps visually.
pub(super) fn is_multiline(composer: &Composer, text: &SharedString, window: &Window) -> bool {
    text.contains('\n')
        || composer.layout.as_ref().is_some_and(|layout| {
            rows_in(&wrap(
                text,
                None,
                false,
                Metrics::for_composer(composer, window).font_size,
                Some(layout.bounds.size.width.max(px(1.))),
                window,
            )) > 1
        })
}

fn rows_in(lines: &[WrappedLine]) -> usize {
    lines
        .iter()
        .map(|line| line.wrap_boundaries.len() + 1)
        .sum()
}

impl Layout {
    fn shape(
        text: &SharedString,
        marked: Option<&Range<usize>>,
        placeholder: bool,
        metrics: Metrics,
        width: Pixels,
        window: &Window,
    ) -> Self {
        let lines = wrap(
            text,
            marked,
            placeholder,
            metrics.font_size,
            Some(width),
            window,
        );
        let mut line_starts = Vec::with_capacity(lines.len());
        let mut line_rows = Vec::with_capacity(lines.len());
        let mut rows = Vec::with_capacity(rows_in(&lines));
        let mut start = 0;
        for (line_ix, line) in lines.iter().enumerate() {
            line_starts.push(start);
            line_rows.push(rows.len());
            let mut firsts = vec![(0, px(0.))];
            for boundary in &line.wrap_boundaries {
                let glyph = &line.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix];
                firsts.push((glyph.index, glyph.position.x));
            }
            for (ix, &(first, x0)) in firsts.iter().enumerate() {
                rows.push(Row {
                    start: start + first,
                    end: start + firsts.get(ix + 1).map_or(line.len(), |next| next.0),
                    line: line_ix,
                    x0,
                });
            }
            start += line.len() + 1;
        }
        Self {
            text: text.clone(),
            placeholder,
            lines,
            line_starts,
            line_rows,
            rows,
            line_height: metrics.line_height,
            origin: Point::default(),
            bounds: Bounds::default(),
            scroll: px(0.),
        }
    }

    pub fn height(&self) -> Pixels {
        self.line_height * self.rows.len().max(1)
    }

    /// The visual row holding `index`. At a soft wrap the index is both the end of one row and
    /// the start of the next: `downstream` picks the next row.
    pub fn row_of(&self, index: usize, downstream: bool) -> usize {
        let row = self
            .rows
            .partition_point(|row| row.start <= index)
            .saturating_sub(1);
        if !downstream
            && row > 0
            && self.rows[row].start == index
            && self.rows[row - 1].line == self.rows[row].line
        {
            row - 1
        } else {
            row
        }
    }

    fn is_last(&self, row: usize) -> bool {
        self.rows
            .get(row + 1)
            .is_none_or(|next| next.line != self.rows[row].line)
    }

    pub fn x_in_row(&self, row: usize, index: usize) -> Pixels {
        let Some(info) = self.rows.get(row).filter(|_| !self.placeholder) else {
            return px(0.);
        };
        if index <= info.start {
            return px(0.);
        }
        let line_start = self.line_starts[info.line];
        let x = self.lines[info.line]
            .unwrapped_layout
            .x_for_index(index.min(info.end) - line_start);
        (x - info.x0).max(px(0.))
    }

    /// Content-relative position of the caret at `index`.
    pub fn point_for(&self, index: usize, downstream: bool) -> Point<Pixels> {
        if self.placeholder || self.rows.is_empty() {
            return Point::default();
        }
        let row = self.row_of(index, downstream);
        point(self.x_in_row(row, index), self.line_height * row)
    }

    /// The index nearest a content-relative position, and whether it sits at the start of a
    /// soft-wrapped row rather than the end of the row above.
    pub fn index_for(&self, position: Point<Pixels>) -> (usize, bool) {
        if self.placeholder || self.rows.is_empty() {
            return (0, false);
        }
        let row =
            ((position.y / self.line_height).floor().max(0.) as usize).min(self.rows.len() - 1);
        let info = &self.rows[row];
        if position.x <= px(0.) {
            return (info.start, true);
        }
        let line_start = self.line_starts[info.line];
        let local = self.lines[info.line]
            .unwrapped_layout
            .closest_index_for_x(position.x + info.x0)
            .clamp(info.start - line_start, info.end - line_start);
        let index = line_start + local;
        (index, index != info.end || self.is_last(row))
    }

    /// Content-relative rectangles covering `range`, one per row.
    pub fn selection_rects(&self, range: Range<usize>) -> Vec<Bounds<Pixels>> {
        let mut rects = Vec::new();
        if self.placeholder || range.is_empty() {
            return rects;
        }
        let first = self.rows.partition_point(|row| row.end < range.start);
        for (row, info) in self.rows.iter().enumerate().skip(first) {
            if info.start > range.end {
                break;
            }
            let covers_break = self.is_last(row) && range.start <= info.end && range.end > info.end;
            let (from, to) = (range.start.max(info.start), range.end.min(info.end));
            if from >= to && !covers_break {
                continue;
            }
            let left = self.x_in_row(row, from);
            let mut right = self.x_in_row(row, to);
            if covers_break {
                right += BREAK_PAD;
            }
            rects.push(Bounds::new(
                point(left, self.line_height * row),
                size(right - left, self.line_height),
            ));
        }
        rects
    }

    pub fn absolute(&self, relative: Bounds<Pixels>) -> Bounds<Pixels> {
        Bounds::new(self.origin + relative.origin, relative.size)
    }
}

/// Paints the composer's text and carries its measured height.
pub(super) struct Area {
    pub entity: Entity<Composer>,
}

impl Element for Area {
    type RequestLayoutState = ();
    type PrepaintState = Option<(Layout, Option<Overlay>)>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let composer = self.entity.read(cx);
        let (text, placeholder) = composer.display();
        let metrics = Metrics::for_composer(composer, window);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        // Short split panes may shrink the editor, but not the action row.
        style.min_size.height = metrics.line_height.into();
        let id = window.request_measured_layout(style, move |known, available, window, _| {
            let width = known.width.or(match available.width {
                AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let lines = wrap(&text, None, placeholder, metrics.font_size, width, window);
            let height =
                metrics.line_height * rows_in(&lines).clamp(metrics.min_rows, metrics.max_rows);
            let widest = lines
                .iter()
                .map(|line| line.width())
                .fold(px(0.), |most, width| most.max(width));
            size(width.unwrap_or(widest), known.height.unwrap_or(height))
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let composer = self.entity.read(cx);
        let (text, placeholder) = composer.display();
        let mut layout = Layout::shape(
            &text,
            composer.marked.as_ref(),
            placeholder,
            Metrics::for_composer(composer, window),
            bounds.size.width.max(px(1.)),
            window,
        );
        let visible = bounds.size.height;
        let most = (layout.height() - visible).max(px(0.));
        let mut scroll = composer.scroll.min(most);
        if (composer.reveal
            || composer
                .layout
                .as_ref()
                .is_some_and(|old| old.bounds.size != bounds.size))
            && !placeholder
        {
            let top = layout.point_for(composer.caret, composer.downstream).y;
            if top < scroll {
                scroll = top;
            } else if top + layout.line_height > scroll + visible {
                scroll = top + layout.line_height - visible;
            }
            scroll = scroll.max(px(0.)).min(most);
        }
        layout.scroll = scroll;
        layout.bounds = bounds;
        layout.origin = point(bounds.left(), bounds.top() - scroll);
        // Keep the thumb in the editor's right padding, clear of the caret.
        let rail = Bounds::new(bounds.origin + point(px(8.), px(0.)), bounds.size);
        Some((
            layout,
            Overlay::editor(rail, most, scroll, &self.entity, window, cx),
        ))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        layout: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some((layout, bar)) = layout.take() else {
            return;
        };
        let (focus, selection, caret, downstream) = {
            let composer = self.entity.read(cx);
            (
                composer.focus.clone(),
                composer.selection(),
                composer.caret,
                composer.downstream,
            )
        };
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.entity.clone()),
            cx,
        );
        // Selection drags continue outside the text surface.
        let entity = self.entity.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && entity.read(cx).dragging {
                entity.update(cx, |composer, cx| composer.drag(event, window, cx));
            }
        });
        let entity = self.entity.clone();
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble && entity.read(cx).dragging {
                entity.update(cx, |composer, _| composer.dragging = false);
            }
        });

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let accent = rgb(BLUE);
            let selection_fill = crate::chrome::selection_fill();
            for rect in layout.selection_rects(selection.clone()) {
                window.paint_quad(fill(layout.absolute(rect), selection_fill));
            }
            let line_height = layout.line_height;
            for (ix, line) in layout.lines.iter().enumerate() {
                let top = layout.origin.y + line_height * layout.line_rows[ix];
                let height = line_height * (line.wrap_boundaries.len() + 1);
                if top + height < bounds.top() {
                    continue;
                }
                if top > bounds.bottom() {
                    break;
                }
                if let Err(error) = line.paint(
                    point(layout.origin.x, top),
                    line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                ) {
                    eprintln!("Painting composer text: {error}");
                }
            }
            if selection.is_empty() && focus.is_focused(window) {
                let at = layout.point_for(caret, downstream);
                window.paint_quad(fill(
                    Bounds::new(layout.origin + at, size(CARET_WIDTH, line_height)),
                    accent,
                ));
            }
        });

        if let Some(bar) = bar {
            bar.paint(window, cx);
        }
        let scroll = layout.scroll;
        self.entity.update(cx, |composer, _| {
            composer.layout = Some(layout);
            composer.scroll = scroll;
            composer.reveal = false;
        });
    }
}
