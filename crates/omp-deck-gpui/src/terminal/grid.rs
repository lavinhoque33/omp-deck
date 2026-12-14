//! The terminal grid as a GPUI element: backgrounds, one shaped text line per row, decorations,
//! procedural glyphs, cursor, IME composition and the exit banner.

use deck_term::native::{self, Color, CursorKind, style};
use gpui::{
    App, Bounds, ContentMask, CursorStyle, Element, ElementId, EntityId, FocusHandle,
    GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId, PathBuilder,
    Pixels, Point, Rgba, SharedString, StrikethroughStyle, Style, TextAlign, TextRun,
    UnderlineStyle, Window, fill, point, px, relative, size,
};

use super::{
    input::{self, TextInput},
    state::{Metrics, Shared, State},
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
        let link = {
            let mut st = self.state.borrow_mut();
            st.bounds = bounds;
            st.painted = true;
            // The grid the terminal was last asked for no longer fits: draw again with the
            // new size (the next frame resizes it).
            if st.metrics.is_some() && st.wanted() != st.applied {
                cx.notify(self.view);
            }
            st.hover.is_link()
        };

        window.set_cursor_style(
            if link {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            },
            hitbox,
        );
        window.handle_input(
            &self.focus,
            TextInput {
                state: self.state.clone(),
                bounds,
                view: self.view,
            },
            cx,
        );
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
    /// 0 none, 1 straight, 2 wavy.
    under: u8,
    underline: Color,
    strike: bool,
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
        images,
        textures,
        hover,
        rows: cache,
        glyphs,
        scratch,
        preedit,
        banner,
        focused,
        cursor_visible,
        cursor_bounds,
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
    *cursor_bounds =
        raw_cursor.map(|c| Bounds::new(at(c.row, c.col), size(cw * cursor_span(c.wide), ch)));
    let cursor = raw_cursor.filter(|_| *cursor_visible);
    let block = cursor.filter(|c| *focused && c.kind == CursorKind::Block);
    let on_block = |row: usize, col: usize| block.is_some_and(|c| c.row == row && c.col == col);

    window.paint_quad(fill(bounds, hsla(bg_default)));

    // 1. Backgrounds: merged runs of non-default bg, then the block cursor.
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
    if let Some(c) = block {
        window.paint_quad(fill(
            Bounds::new(at(c.row, c.col), size(cw * cursor_span(c.wide), ch)),
            cursor_color,
        ));
    }

    // 2. Text: one shaped line per row, every cell forced onto the grid.
    let line_px = (cell_h_px / 18.0).round().max(1.0);
    let line = px(line_px / scale);
    cache.resize_with(rows, || None);
    for (row, cached) in cache.iter_mut().enumerate() {
        let sc = &mut *scratch;
        sc.text.clear();
        sc.runs.clear();
        let last = (0..cols).rev().find(|&col| {
            let c = snap.cell(row, col);
            c.flags & style::SPACER == 0
                && ((needs_glyph(c.ch) && !native::is_procedural(c.ch))
                    || c.flags & (style::UNDERLINE | style::UNDERCURL | style::STRIKEOUT) != 0)
        });
        let Some(last) = last else {
            *cached = None;
            continue;
        };
        let mut hash = Fx(0);
        let mut current: Option<RunKey> = None;
        for col in 0..=last {
            let cell = snap.cell(row, col);
            let blank = cell.flags & style::SPACER != 0
                || !needs_glyph(cell.ch)
                || native::is_procedural(cell.ch);
            let ch_out = if blank { ' ' } else { cell.ch };
            let fg = if on_block(row, col) { cell.bg } else { cell.fg };
            let under = if cell.flags & style::UNDERCURL != 0 {
                2
            } else {
                u8::from(cell.flags & style::UNDERLINE != 0)
            };
            let key = RunKey {
                fg,
                font: u8::from(cell.flags & style::BOLD != 0)
                    | (u8::from(cell.flags & style::ITALIC != 0) << 1),
                under,
                underline: if under != 0 { cell.underline } else { [0; 4] },
                strike: cell.flags & style::STRIKEOUT != 0,
            };
            let before = sc.text.len();
            sc.text.push(ch_out);
            hash.add(u64::from(ch_out));
            if !blank {
                for z in snap.zerowidth(row, col) {
                    sc.text.push(*z);
                    hash.add(u64::from(*z));
                }
            }
            hash.color(key.fg);
            hash.color(key.underline);
            hash.add(
                u64::from(key.font) | (u64::from(key.under) << 8) | (u64::from(key.strike) << 16),
            );
            let bytes = sc.text.len() - before;
            if current != Some(key) {
                current = Some(key);
                sc.runs.push(TextRun {
                    len: 0,
                    font: m.fonts[usize::from(key.font)].clone(),
                    color: hsla(key.fg),
                    background_color: None,
                    underline: (key.under != 0).then(|| UnderlineStyle {
                        thickness: line,
                        color: Some(hsla(key.underline)),
                        wavy: key.under == 2,
                    }),
                    strikethrough: key.strike.then(|| StrikethroughStyle {
                        thickness: line,
                        color: Some(hsla(key.fg)),
                    }),
                });
            }
            if let Some(run) = sc.runs.last_mut() {
                run.len += bytes;
            }
        }
        let hash = hash.0 ^ ((last as u64) << 48);
        if cached.as_ref().is_none_or(|(h, _)| *h != hash) {
            let shaped = window.text_system().shape_line(
                SharedString::from(sc.text.as_str()),
                px(m.size),
                &sc.runs,
                Some(cw),
            );
            *cached = Some((hash, shaped));
        }
        if let Some((_, shaped)) = cached.as_ref() {
            let _ = shaped.paint(at(row, 0), ch, TextAlign::Left, None, window, cx);
        }
    }

    // 3. Decorations text runs cannot draw, and the hovered link; then procedural glyphs.
    let underline_top = (cell_h_px * 0.86).round().min(cell_h_px - line_px);
    for row in 0..rows {
        for col in 0..cols {
            let cell = snap.cell(row, col);
            if cell.flags & style::SPACER != 0 {
                continue;
            }
            let o = at(row, col);
            let w = if cell.flags & style::WIDE != 0 {
                cell_w_px * 2.0
            } else {
                cell_w_px
            };
            let color = hsla(cell.underline);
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
            } else if cell.flags & style::DOTTED_UNDERLINE != 0 {
                let step = 2.0 * line_px;
                let mut x = 0.0;
                while x < w {
                    let r = [
                        x,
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
            } else if hover.covers(row, col, cell.link) {
                let r = [0.0, underline_top, w, underline_top + line_px];
                quad(window, (o.x, o.y), scale, r, color);
            }
            if native::is_procedural(cell.ch) {
                let prims = glyphs.entry(cell.ch).or_insert_with(|| {
                    let mut v = Vec::new();
                    native::procedural(cell.ch, cell_w_px, cell_h_px, &mut v);
                    v
                });
                let mut fg = hsla(if on_block(row, col) { cell.bg } else { cell.fg });
                for prim in prims.iter() {
                    fg.a = hsla(cell.fg).a * f32::from(prim.alpha) / 255.0;
                    paint_prim(window, (o.x, o.y), scale, prim, fg);
                }
            }
        }
    }

    for run in images {
        let rect = |[x, y, w, h]: [f32; 4]| {
            Bounds::new(
                point(origin.x + px(x / scale), origin.y + px(y / scale)),
                size(px(w / scale), px(h / scale)),
            )
        };
        if let Some(texture) = textures.get(&run.key) {
            let _ = window.paint_image(
                rect(run.clip),
                rect(run.image),
                Default::default(),
                texture.clone(),
                0,
                false,
            );
        }
    }

    // 4. Cursor shapes drawn over the text (the block went under it).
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

    // 5. IME composition at the cursor, 6. the banner over the bottom row.
    let bg = hsla(bg_default);
    let overlay = |window: &mut Window,
                   cx: &mut App,
                   text: &str,
                   bold: bool,
                   at: Point<Pixels>,
                   pad: Pixels,
                   underline: bool| {
        let run = TextRun {
            len: text.len(),
            font: m.fonts[usize::from(bold)].clone(),
            color: bg,
            background_color: None,
            underline: underline.then_some(UnderlineStyle {
                thickness: line,
                color: Some(bg),
                wavy: false,
            }),
            strikethrough: None,
        };
        let shaped =
            window
                .text_system()
                .shape_line(SharedString::from(text), px(m.size), &[run], Some(cw));
        let width = shaped.width + pad * 2.0;
        window.paint_quad(fill(Bounds::new(at, size(width, ch)), cursor_color));
        let _ = shaped.paint(
            point(at.x + pad, at.y),
            ch,
            TextAlign::Left,
            None,
            window,
            cx,
        );
    };
    if !preedit.is_empty()
        && let Some(c) = raw_cursor
    {
        overlay(window, cx, preedit, false, at(c.row, c.col), px(0.), true);
    }
    if let (Some(text), true) = (banner.as_deref(), rows > 0) {
        overlay(window, cx, text, true, at(rows - 1, 0), cw, false);
    }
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
