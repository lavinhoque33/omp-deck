//! The terminal grid as a GPUI element: backgrounds and images, cached text, cell-aligned
//! decorations, procedural glyphs, cursor and IME composition.

use deck_term::native::{self, Color, CursorKind, style};
use gpui::{
    App, Bounds, ContentMask, CursorStyle, Element, ElementId, EntityId, FocusHandle,
    GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId, PathBuilder,
    Pixels, Point, Rgba, SharedString, Style, TextAlign, TextRun, Window, fill, point, px,
    relative, size,
};

use super::{
    input::{self, TextInput},
    state::{CachedRow, Metrics, Scratch, Shared, State},
};

/// The grid, filling its container.
pub(super) struct GridElement {
    pub state: Shared,
    pub focus: FocusHandle,
    /// The entity to redraw when input arrives.
    pub view: EntityId,
}

impl Element for GridElement {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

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
        let mut style = Style {
            flex_grow: 1.0,
            ..Default::default()
        };
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        window.set_focus_handle(&self.focus, cx);
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (link, text_input) = {
            let mut st = self.state.borrow_mut();
            st.bounds = bounds;
            st.painted = true;
            // The grid the terminal was last asked for no longer fits: draw again with the
            // new size (the next frame resizes it).
            if st.metrics.is_some() && st.wanted() != st.applied {
                cx.notify(self.view);
            }
            (st.hover.is_link(), st.input_enabled && !st.menu_open)
        };

        window.set_cursor_style(
            if link {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            },
            hitbox,
        );
        if text_input {
            window.handle_input(
                &self.focus,
                TextInput {
                    state: self.state.clone(),
                    bounds,
                    focus: self.focus.clone(),
                    view: self.view,
                },
                cx,
            );
        }
        input::listen(&self.state, self.view, &self.focus, hitbox, window);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            paint_grid(&self.state, bounds, window, cx);
        });
    }
}

fn hsla(c: Color) -> Hsla {
    Rgba {
        r: f32::from(c[0]) / 255.0,
        g: f32::from(c[1]) / 255.0,
        b: f32::from(c[2]) / 255.0,
        a: f32::from(c[3]) / 255.0,
    }
    .into()
}

/// Blank or control: nothing to draw (controls would render as tofu).
fn needs_glyph(c: char) -> bool {
    c != ' ' && c != '\u{a0}' && !c.is_control()
}

/// Small multiplicative hash: cheap enough to run over every cell every frame.
struct Fx(u64);

impl Fx {
    fn add(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    fn color(&mut self, c: Color) {
        self.add(u64::from(u32::from_le_bytes(c)));
    }
}

/// What makes consecutive cells one text run.
#[derive(Clone, Copy, PartialEq)]
struct RunKey {
    fg: Color,
    /// Bit 0 bold, bit 1 italic.
    font: u8,
}

fn cell_span(flags: u16) -> usize {
    if flags & style::WIDE != 0 { 2 } else { 1 }
}

fn glyph_cell(cell: &native::Cell, marks: &[char]) -> bool {
    cell.flags & style::SPACER == 0
        && !native::is_procedural(cell.ch)
        && (needs_glyph(cell.ch) || !marks.is_empty())
}

fn run_key(cell: &native::Cell, block: bool) -> RunKey {
    RunKey {
        fg: if block { cell.bg } else { cell.fg },
        font: u8::from(cell.flags & style::BOLD != 0)
            | (u8::from(cell.flags & style::ITALIC != 0) << 1),
    }
}

fn text_run(m: &Metrics, key: RunKey, len: usize) -> TextRun {
    TextRun {
        len,
        font: m.fonts[usize::from(key.font)].clone(),
        color: hsla(key.fg),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

fn update_row(
    row: usize,
    snap: &native::Snapshot,
    cached: &mut CachedRow,
    scratch: &mut Scratch,
    m: &Metrics,
    on_block: impl Fn(usize, usize) -> bool,
    window: &Window,
) {
    let mut hash = Fx(0);
    let mut last = None;
    for col in 0..snap.cols() {
        let cell = snap.cell(row, col);
        let marks = snap.zerowidth(row, col);
        if !glyph_cell(&cell, marks) {
            continue;
        }
        let key = run_key(&cell, on_block(row, col));
        hash.add(col as u64);
        hash.add(u64::from(cell.ch));
        hash.add(marks.len() as u64);
        for &mark in marks {
            hash.add(u64::from(mark));
        }
        hash.color(key.fg);
        hash.add(
            u64::from(key.font) | ((cell_span(cell.flags).min(snap.cols() - col) as u64) << 8),
        );
        last = Some(col);
    }
    let hash = last.map(|_| hash.0);
    if cached.hash == hash {
        return;
    }
    cached.hash = hash;
    cached.line = None;
    cached.cells.clear();
    let Some(last) = last else { return };

    scratch.text.clear();
    scratch.runs.clear();
    let mut current: Option<RunKey> = None;
    let mut first_simple = None;
    let mut last_simple_end = 0;
    let text = window.text_system();
    for col in 0..=last {
        let cell = snap.cell(row, col);
        let marks = snap.zerowidth(row, col);
        let key = run_key(&cell, on_block(row, col));
        let visible = glyph_cell(&cell, marks);
        let span = cell_span(cell.flags);
        // Runs of plain monospace ASCII still use one layout per row. Independent
        // clusters never reorder a terminal's columns or displace the next cell,
        // whatever fallback face the shaper picked.
        let simple = visible && cell.ch.is_ascii_graphic() && marks.is_empty() && span == 1;
        if visible && !simple {
            scratch.cluster.clear();
            scratch.cluster.push(cell.ch);
            scratch.cluster.extend(marks);
            let shaped = text.shape_line(
                SharedString::from(scratch.cluster.as_str()),
                px(m.size),
                &[text_run(m, key, scratch.cluster.len())],
                None,
            );
            cached
                .cells
                .push((col, span.min(snap.cols() - col), shaped));
        }
        if simple {
            if current != Some(key) {
                scratch.runs.push(text_run(m, key, 0));
                current = Some(key);
            }
            first_simple.get_or_insert(col);
            scratch.text.push(cell.ch);
            last_simple_end = scratch.text.len();
        } else {
            scratch.text.push(' ');
        }
        if let Some(run) = scratch.runs.last_mut() {
            run.len += 1;
        }
    }
    if let Some(first) = first_simple {
        scratch.runs[0].len += first;
        scratch.runs.last_mut().unwrap().len -= scratch.text.len() - last_simple_end;
        cached.line = Some(text.shape_line(
            SharedString::from(&scratch.text[..last_simple_end]),
            px(m.size),
            &scratch.runs,
            Some(m.cell_w),
        ));
    }
}

/// Fills a rectangle given in physical pixels relative to (`ox`, `oy`).
fn quad(
    window: &mut Window,
    (ox, oy): (Pixels, Pixels),
    scale: f32,
    [x0, y0, x1, y1]: [f32; 4],
    color: Hsla,
) {
    if x1 > x0 && y1 > y0 {
        window.paint_quad(fill(
            Bounds::new(
                point(ox + px(x0 / scale), oy + px(y0 / scale)),
                size(px((x1 - x0) / scale), px((y1 - y0) / scale)),
            ),
            color,
        ));
    }
}

fn paint_grid(shared: &Shared, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let mut guard = shared.borrow_mut();
    let Some(m) = guard.metrics.clone() else {
        return;
    };
    let origin = guard.origin();
    let State {
        snap,
        marks,
        images,
        textures,
        hover,
        rows: cache,
        glyphs,
        scratch,
        preedit,
        marked,
        focused,
        cursor_visible,
        candidate_bounds,
        ..
    } = &mut *guard;
    let (cols, rows) = (snap.cols(), snap.rows());
    let Metrics {
        scale,
        cell_w,
        cell_h,
        cell_w_px,
        cell_h_px,
        ..
    } = *m;
    let (cw, ch) = (cell_w, cell_h);
    let at = |row: usize, col: usize| -> Point<Pixels> {
        point(origin.x + cw * col as f32, origin.y + ch * row as f32)
    };
    let bg_default = snap.background();
    let cursor_color = hsla(snap.cursor_color());
    let raw_cursor = snap.cursor();
    let cursor_span = |wide: bool| if wide { 2.0 } else { 1.0 };
    let cursor = raw_cursor.filter(|_| *cursor_visible);
    let block = cursor.filter(|c| *focused && c.kind == CursorKind::Block);
    let on_block = |row: usize, col: usize| block.is_some_and(|c| c.row == row && c.col == col);

    window.paint_quad(fill(bounds, hsla(bg_default)));

    // 1. Backgrounds: merged runs of non-default bg.
    for row in 0..rows {
        let mut col = 0;
        while col < cols {
            let bg = snap.cell(row, col).bg;
            let start = col;
            while col < cols && snap.cell(row, col).bg == bg {
                col += 1;
            }
            if bg != bg_default {
                window.paint_quad(fill(
                    Bounds::new(at(row, start), size(cw * (col - start) as f32, ch)),
                    hsla(bg),
                ));
            }
        }
    }
    for span in marks.iter().filter(|s| s.row < rows) {
        let to = span.to.min(cols);
        window.paint_quad(fill(
            Bounds::new(
                at(span.row, span.from),
                size(cw * to.saturating_sub(span.from) as f32, ch),
            ),
            Hsla::from(crate::chrome::ink(crate::chrome::GOLD).alpha(0.34)),
        ));
    }
    // 2. Pixels belong above backgrounds but below cursor, glyphs and decorations.
    let image_rect = |[x, y, w, h]: [f32; 4]| {
        Bounds::new(
            point(origin.x + px(x / scale), origin.y + px(y / scale)),
            size(px(w / scale), px(h / scale)),
        )
    };
    for run in images {
        if let Some(texture) = textures.get(&run.key) {
            let _ = window.paint_image(
                image_rect(run.clip),
                image_rect(run.image),
                Default::default(),
                texture.clone(),
                0,
                false,
            );
        }
    }
    if let Some(c) = block {
        window.paint_quad(fill(
            Bounds::new(at(c.row, c.col), size(cw * cursor_span(c.wide), ch)),
            cursor_color,
        ));
    }

    // 3. Place exceptional clusters in their exact cell spans.
    let line_px = (cell_h_px / 18.0).round().max(1.0);
    cache.resize_with(rows, CachedRow::default);
    for (row, cached) in cache.iter_mut().enumerate() {
        update_row(row, snap, cached, scratch, &m, on_block, window);
        if let Some(shaped) = &cached.line {
            let _ = shaped.paint(at(row, 0), ch, TextAlign::Left, None, window, cx);
        }
        for (col, span, shaped) in &cached.cells {
            let o = at(row, *col);
            let w = cw * *span as f32;
            let offset = (f32::from(w - shaped.width) * scale / 2.0).round() / scale;
            let mask = ContentMask {
                bounds: Bounds::new(o, size(w, ch)),
            };
            window.with_content_mask(Some(mask), |window| {
                let _ = shaped.paint(
                    point(o.x + px(offset), o.y),
                    ch,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            });
        }
    }

    // 4. Cell decorations and procedural glyphs, independent of text layout.
    const DECORATIONS: u16 = style::UNDERLINE
        | style::UNDERCURL
        | style::DOUBLE_UNDERLINE
        | style::DOTTED_UNDERLINE
        | style::DASHED_UNDERLINE
        | style::STRIKEOUT;
    let underline_top = (cell_h_px * 0.86).round().min(cell_h_px - line_px);
    let strike_top = (cell_h_px * 0.52).round() - (line_px / 2.0).floor();
    for row in 0..rows {
        for col in 0..cols {
            let cell = snap.cell(row, col);
            if cell.flags & style::SPACER != 0 {
                continue;
            }
            let link = hover.covers(row, col, cell.link);
            let procedural = native::is_procedural(cell.ch);
            if cell.flags & DECORATIONS == 0 && !link && !procedural {
                continue;
            }
            let o = at(row, col);
            let w = cell_w_px * cell_span(cell.flags).min(cols - col) as f32;
            let inverted = on_block(row, col);
            let fg = hsla(if inverted { cell.bg } else { cell.fg });
            let color = if inverted && cell.underline == cell.fg {
                fg
            } else {
                hsla(cell.underline)
            };
            if cell.flags & style::DOUBLE_UNDERLINE != 0 {
                let top = (underline_top - 2.0 * line_px).max(0.0);
                quad(
                    window,
                    (o.x, o.y),
                    scale,
                    [0.0, top, w, top + line_px],
                    color,
                );
                quad(
                    window,
                    (o.x, o.y),
                    scale,
                    [0.0, underline_top, w, underline_top + line_px],
                    color,
                );
            } else if cell.flags & style::UNDERCURL != 0 {
                let mid = underline_top + line_px * 0.5;
                let amp = (line_px * 1.5)
                    .min(mid - line_px * 0.5)
                    .min(cell_h_px - mid - line_px * 0.5)
                    .max(0.);
                let point_at = |x: f32, y: f32| point(o.x + px(x / scale), o.y + px(y / scale));
                let mut path = PathBuilder::stroke(px(line_px / scale));
                path.move_to(point_at(0., mid));
                path.line_to(point_at(w * 0.25, mid - amp));
                path.line_to(point_at(w * 0.75, mid + amp));
                path.line_to(point_at(w, mid));
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            } else if cell.flags & style::DOTTED_UNDERLINE != 0 {
                let step = 2.0 * line_px;
                let phase = (col as f32 * cell_w_px) % step;
                let mut x = -phase;
                while x < w {
                    let r = [
                        x.max(0.),
                        underline_top,
                        (x + line_px).min(w),
                        underline_top + line_px,
                    ];
                    quad(window, (o.x, o.y), scale, r, color);
                    x += step;
                }
            } else if cell.flags & style::DASHED_UNDERLINE != 0 {
                let dash = (w * 0.6).round().max(1.0);
                let start = ((w - dash) / 2.0).floor();
                let r = [start, underline_top, start + dash, underline_top + line_px];
                quad(window, (o.x, o.y), scale, r, color);
            } else if cell.flags & style::UNDERLINE != 0 || link {
                let r = [0.0, underline_top, w, underline_top + line_px];
                quad(window, (o.x, o.y), scale, r, color);
            }
            if cell.flags & style::STRIKEOUT != 0 {
                quad(
                    window,
                    (o.x, o.y),
                    scale,
                    [0., strike_top, w, strike_top + line_px],
                    fg,
                );
            }
            if procedural {
                let prims = glyphs.entry(cell.ch).or_insert_with(|| {
                    let mut v = Vec::new();
                    native::procedural(cell.ch, cell_w_px, cell_h_px, &mut v);
                    v
                });
                for prim in prims.iter() {
                    let color = Hsla {
                        a: fg.a * f32::from(prim.alpha) / 255.0,
                        ..fg
                    };
                    paint_prim(window, (o.x, o.y), scale, prim, color);
                }
            }
        }
    }

    // 5. Cursor shapes drawn over the text (the block went under it).
    if let Some(c) = cursor {
        let w = cell_w_px * cursor_span(c.wide);
        let o = at(c.row, c.col);
        let thick = (cell_w_px / 8.0).round().max(1.0);
        let kind = if *focused {
            c.kind
        } else {
            CursorKind::HollowBlock
        };
        let rects: &[[f32; 4]] = match kind {
            CursorKind::Underline => &[[0.0, cell_h_px - thick, w, cell_h_px]],
            CursorKind::Beam => &[[0.0, 0.0, thick, cell_h_px]],
            CursorKind::HollowBlock => &[
                [0.0, 0.0, w, line_px],
                [0.0, cell_h_px - line_px, w, cell_h_px],
                [0.0, line_px, line_px, cell_h_px - line_px],
                [w - line_px, line_px, w, cell_h_px - line_px],
            ],
            CursorKind::Block => &[],
        };
        for r in rects {
            quad(window, (o.x, o.y), scale, *r, cursor_color);
        }
    }

    // 6. IME candidate anchor and preedit. Hidden or offscreen cursor does not
    // leave native text services with an empty candidate rectangle.
    let fallback = Bounds::new(
        point(
            origin.x.max(bounds.left()),
            (bounds.bottom() - ch).max(bounds.top()),
        ),
        size(cw, ch),
    );
    let anchor = raw_cursor
        .map(|c| Bounds::new(at(c.row, c.col), size(cw * cursor_span(c.wide), ch)))
        .filter(|cursor| cursor.intersects(&bounds))
        .unwrap_or(fallback)
        .intersect(&bounds);
    *candidate_bounds = Some(anchor);
    if !preedit.is_empty() {
        let bg = hsla(bg_default);
        let shaped = window.text_system().shape_line(
            SharedString::from(preedit.as_str()),
            px(m.size),
            &[text_run(
                &m,
                RunKey {
                    fg: bg_default,
                    font: 0,
                },
                preedit.len(),
            )],
            None,
        );
        let t = px(line_px / scale);
        let width = shaped.width.max(t).min(bounds.size.width);
        let o = point(
            anchor
                .origin
                .x
                .min(bounds.right() - width)
                .max(bounds.left()),
            anchor.origin.y,
        );
        let area = Bounds::new(o, size(width, ch));
        window.paint_quad(fill(area, cursor_color));
        window.paint_quad(fill(
            Bounds::new(point(o.x, o.y + ch - t), size(width, t)),
            bg,
        ));
        if let Some(mark) = marked {
            let x_for = |idx| {
                shaped
                    .x_for_index(utf8_index(preedit, idx))
                    .min((width - t).max(px(0.)))
            };
            let (a, b) = (x_for(mark.selection.start), x_for(mark.selection.end));
            let selection = Bounds::new(
                point(o.x + a.min(b), o.y),
                size((b - a).abs().max(t), ch - t),
            );
            let color = if a == b { bg } else { Hsla { a: 0.24, ..bg } };
            window.paint_quad(fill(selection, color));
            *candidate_bounds =
                Some(Bounds::new(point(o.x + b, o.y), size(t, ch)).intersect(&bounds));
        }
        let _ = shaped.paint(o, ch, TextAlign::Left, None, window, cx);
    }
}

/// Convert an IME index to the nearest preceding UTF-8 character boundary.
fn utf8_index(text: &str, index_utf16: usize) -> usize {
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        units += c.len_utf16();
        if units > index_utf16 {
            return byte;
        }
    }
    text.len()
}

/// One shape of a procedural glyph, in physical pixels relative to the cell.
fn paint_prim(
    window: &mut Window,
    (ox, oy): (Pixels, Pixels),
    scale: f32,
    prim: &native::Prim,
    color: Hsla,
) {
    let pts = &prim.points[..usize::from(prim.corners)];
    if prim.rect {
        let min = |axis: usize| pts.iter().map(|p| p[axis]).fold(f32::MAX, f32::min);
        let max = |axis: usize| pts.iter().map(|p| p[axis]).fold(f32::MIN, f32::max);
        quad(
            window,
            (ox, oy),
            scale,
            [min(0), min(1), max(0), max(1)],
            color,
        );
        return;
    }
    let mut path = PathBuilder::fill();
    for (i, p) in pts.iter().enumerate() {
        let at = point(ox + px(p[0] / scale), oy + px(p[1] / scale));
        if i == 0 {
            path.move_to(at);
        } else {
            path.line_to(at);
        }
    }
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ime_selection_after_surrogate_and_cjk_maps_to_the_utf8_cell() {
        let composition = "火🪟a";
        assert_eq!(
            &composition[utf8_index(composition, 1)..utf8_index(composition, 3)],
            "🪟"
        );
        assert_eq!(&composition[utf8_index(composition, 2)..], "🪟a");
        assert_eq!(&composition[utf8_index(composition, 3)..], "a");
    }
}
