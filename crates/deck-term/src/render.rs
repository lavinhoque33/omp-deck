//! Toolkit-neutral viewport capture and procedural glyph geometry.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::cell::{Flags, Hyperlink};
use alacritty_terminal::term::{Term, point_to_viewport};
use alacritty_terminal::vte::ansi::{CursorShape, NamedColor, Rgb};

use crate::core::Listener;
use crate::graphics::{self, PLACEHOLDER, Placeholder};
use crate::native::{Color, Prim};
use crate::theme::{self, Palette};

fn rgba(c: Rgb) -> Color {
    [c.r, c.g, c.b, 255]
}

/// One captured cell; colors resolved (inverse/hidden/dim/selection applied).
#[derive(Clone, Copy, Debug)]
pub(crate) struct FCell {
    pub c: char,
    pub fg: Color,
    pub bg: Color,
    pub underline: Color,
    pub flags: Flags,
    /// Range into `Frame::zerowidth`.
    pub zw_start: u32,
    pub zw_len: u16,
    /// 0 = none, else index + 1 into `Frame::links`.
    pub link: u16,
}

impl Default for FCell {
    fn default() -> Self {
        FCell {
            c: ' ',
            fg: [255; 4],
            bg: [0, 0, 0, 255],
            underline: [255; 4],
            flags: Flags::empty(),
            zw_start: 0,
            zw_len: 0,
            link: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameCursor {
    pub row: usize,
    pub col: usize,
    pub shape: CursorShape,
    pub wide: bool,
}

/// Reusable snapshot of the visible grid.
#[derive(Default)]
pub(crate) struct Frame {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<FCell>,
    pub zerowidth: Vec<char>,
    pub links: Vec<Hyperlink>,
    pub cursor: Option<FrameCursor>,
    pub cursor_color: Color,
    pub blinking: bool,
    pub display_offset: usize,
    pub bg: Color,
    /// Kitty graphics placeholder cells (drawn blank, image painted over them).
    pub placeholders: Vec<Placeholder>,
}

impl Frame {
    pub fn capture(&mut self, term: &Term<Listener>, palette: &Palette) {
        let cols = term.columns();
        let rows = term.screen_lines();
        let content = term.renderable_content();
        let colors = content.colors;
        let offset = content.display_offset;
        self.cols = cols;
        self.rows = rows;
        self.cells.clear();
        self.cells.resize(cols * rows, FCell::default());
        self.zerowidth.clear();
        self.links.clear();
        self.placeholders.clear();
        self.display_offset = offset;
        self.bg = rgba(theme::indexed(
            colors,
            palette,
            NamedColor::Background as usize,
        ));
        self.cursor_color = rgba(theme::indexed(colors, palette, NamedColor::Cursor as usize));
        let selection_bg = rgba(palette.selection_bg);
        let selection = content.selection;

        for indexed in content.display_iter {
            let line = indexed.point.line.0 + offset as i32;
            if line < 0 || line as usize >= rows {
                continue;
            }
            let (row, col) = (line as usize, indexed.point.column.0);
            if col >= cols {
                continue;
            }
            let cell = indexed.cell;
            let flags = cell.flags;
            let mut fg = theme::resolve(cell.fg, colors, palette, flags.contains(Flags::DIM));
            let mut bg = theme::resolve(cell.bg, colors, palette, false);
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            let underline = match cell.underline_color() {
                Some(u) => rgba(theme::resolve(
                    u,
                    colors,
                    palette,
                    flags.contains(Flags::DIM),
                )),
                None => rgba(fg),
            };
            let mut out = FCell {
                c: cell.c,
                fg: rgba(fg),
                bg: rgba(bg),
                underline,
                flags,
                zw_start: 0,
                zw_len: 0,
                link: 0,
            };
            if flags.contains(Flags::HIDDEN) {
                out.fg = out.bg;
                out.underline = out.bg;
                out.c = ' ';
            }
            if selection.is_some_and(|s| s.contains(indexed.point)) {
                out.bg = selection_bg;
            }
            if cell.c == PLACEHOLDER {
                // Raw colors carry the image/placement ids; the glyph itself is never drawn.
                out.c = ' ';
                let zw = cell.zerowidth().unwrap_or(&[]);
                let left = self.placeholders.last();
                let ul = cell.underline_color();
                if let Some(ph) = graphics::placeholder(row, col, cell.fg, ul, zw, left) {
                    self.placeholders.push(ph);
                }
            } else if cell.extra.is_some() {
                if let Some(zw) = cell.zerowidth() {
                    out.zw_start = self.zerowidth.len() as u32;
                    out.zw_len = zw.len().min(usize::from(u16::MAX)) as u16;
                    self.zerowidth
                        .extend_from_slice(&zw[..usize::from(out.zw_len)]);
                }
                if let Some(link) = cell.hyperlink() {
                    let idx = match self.links.iter().rposition(|l| *l == link) {
                        Some(i) => i,
                        None => {
                            self.links.push(link);
                            self.links.len() - 1
                        }
                    };
                    out.link = u16::try_from(idx + 1).unwrap_or(0);
                }
            }
            self.cells[row * cols + col] = out;
        }

        let cursor = content.cursor;
        self.cursor = match cursor.shape {
            CursorShape::Hidden => None,
            shape => point_to_viewport(offset, cursor.point).and_then(|p| {
                (p.line < rows && p.column.0 < cols).then(|| FrameCursor {
                    row: p.line,
                    col: p.column.0,
                    shape,
                    wide: self.cells[p.line * cols + p.column.0]
                        .flags
                        .contains(Flags::WIDE_CHAR),
                })
            }),
        };
        self.blinking = term.cursor_style().blinking;
    }

    pub fn cell(&self, row: usize, col: usize) -> Option<&FCell> {
        (row < self.rows && col < self.cols).then(|| &self.cells[row * self.cols + col])
    }
}

pub(crate) fn is_procedural(c: char) -> bool {
    matches!(c as u32, 0x2500..=0x259F | 0x2801..=0x28FF | 0xE0B0..=0xE0B3)
}

pub(crate) fn procedural(c: char, w: f32, h: f32, out: &mut Vec<Prim>) {
    if is_procedural(c) {
        draw_procedural(
            &mut CellPx {
                out,
                w,
                h,
                alpha: 255,
            },
            c,
        );
    }
}

struct CellPx<'a> {
    out: &'a mut Vec<Prim>,
    w: f32,
    h: f32,
    alpha: u8,
}

impl CellPx<'_> {
    fn rect(&mut self, l: f32, t: f32, r: f32, b: f32) {
        if r > l && b > t {
            self.out.push(Prim {
                points: [[l, t], [r, t], [r, b], [l, b]],
                corners: 4,
                rect: true,
                alpha: self.alpha,
            });
        }
    }

    fn tri(&mut self, (ax, ay): (f32, f32), (bx, by): (f32, f32), (cx, cy): (f32, f32)) {
        self.out.push(Prim {
            points: [[ax, ay], [bx, by], [cx, cy], [0., 0.]],
            corners: 3,
            rect: false,
            alpha: self.alpha,
        });
    }

    fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = (dx * dx + dy * dy).sqrt();
        if len <= f32::EPSILON {
            return;
        }
        let (nx, ny) = (-dy / len * width / 2.0, dx / len * width / 2.0);
        self.out.push(Prim {
            points: [
                [a.0 + nx, a.1 + ny],
                [a.0 - nx, a.1 - ny],
                [b.0 - nx, b.1 - ny],
                [b.0 + nx, b.1 + ny],
            ],
            corners: 4,
            rect: nx == 0. || ny == 0.,
            alpha: self.alpha,
        });
    }
}

/// Line weights (up, right, down, left) for U+2500..=U+257F: 0 none, 1 light, 2 heavy,
/// 3 double. Arcs/diagonals (U+256D..=U+2573) are handled separately.
const BOX: [[u8; 4]; 128] = [
    [0, 1, 0, 1],
    [0, 2, 0, 2],
    [1, 0, 1, 0],
    [2, 0, 2, 0], // 2500 ─ ━ │ ┃
    [0, 1, 0, 1],
    [0, 2, 0, 2],
    [1, 0, 1, 0],
    [2, 0, 2, 0], // 2504 ┄ ┅ ┆ ┇
    [0, 1, 0, 1],
    [0, 2, 0, 2],
    [1, 0, 1, 0],
    [2, 0, 2, 0], // 2508 ┈ ┉ ┊ ┋
    [0, 1, 1, 0],
    [0, 2, 1, 0],
    [0, 1, 2, 0],
    [0, 2, 2, 0], // 250C ┌ ┍ ┎ ┏
    [0, 0, 1, 1],
    [0, 0, 1, 2],
    [0, 0, 2, 1],
    [0, 0, 2, 2], // 2510 ┐ ┑ ┒ ┓
    [1, 1, 0, 0],
    [1, 2, 0, 0],
    [2, 1, 0, 0],
    [2, 2, 0, 0], // 2514 └ ┕ ┖ ┗
    [1, 0, 0, 1],
    [1, 0, 0, 2],
    [2, 0, 0, 1],
    [2, 0, 0, 2], // 2518 ┘ ┙ ┚ ┛
    [1, 1, 1, 0],
    [1, 2, 1, 0],
    [2, 1, 1, 0],
    [1, 1, 2, 0], // 251C ├ ┝ ┞ ┟
    [2, 1, 2, 0],
    [2, 2, 1, 0],
    [1, 2, 2, 0],
    [2, 2, 2, 0], // 2520 ┠ ┡ ┢ ┣
    [1, 0, 1, 1],
    [1, 0, 1, 2],
    [2, 0, 1, 1],
    [1, 0, 2, 1], // 2524 ┤ ┥ ┦ ┧
    [2, 0, 2, 1],
    [2, 0, 1, 2],
    [1, 0, 2, 2],
    [2, 0, 2, 2], // 2528 ┨ ┩ ┪ ┫
    [0, 1, 1, 1],
    [0, 1, 1, 2],
    [0, 2, 1, 1],
    [0, 2, 1, 2], // 252C ┬ ┭ ┮ ┯
    [0, 1, 2, 1],
    [0, 1, 2, 2],
    [0, 2, 2, 1],
    [0, 2, 2, 2], // 2530 ┰ ┱ ┲ ┳
    [1, 1, 0, 1],
    [1, 1, 0, 2],
    [1, 2, 0, 1],
    [1, 2, 0, 2], // 2534 ┴ ┵ ┶ ┷
    [2, 1, 0, 1],
    [2, 1, 0, 2],
    [2, 2, 0, 1],
    [2, 2, 0, 2], // 2538 ┸ ┹ ┺ ┻
    [1, 1, 1, 1],
    [1, 1, 1, 2],
    [1, 2, 1, 1],
    [1, 2, 1, 2], // 253C ┼ ┽ ┾ ┿
    [2, 1, 1, 1],
    [1, 1, 2, 1],
    [2, 1, 2, 1],
    [2, 1, 1, 2], // 2540 ╀ ╁ ╂ ╃
    [2, 2, 1, 1],
    [1, 1, 2, 2],
    [1, 2, 2, 1],
    [2, 2, 1, 2], // 2544 ╄ ╅ ╆ ╇
    [1, 2, 2, 2],
    [2, 1, 2, 2],
    [2, 2, 2, 1],
    [2, 2, 2, 2], // 2548 ╈ ╉ ╊ ╋
    [0, 1, 0, 1],
    [0, 2, 0, 2],
    [1, 0, 1, 0],
    [2, 0, 2, 0], // 254C ╌ ╍ ╎ ╏
    [0, 3, 0, 3],
    [3, 0, 3, 0],
    [0, 3, 1, 0],
    [0, 1, 3, 0], // 2550 ═ ║ ╒ ╓
    [0, 3, 3, 0],
    [0, 0, 1, 3],
    [0, 0, 3, 1],
    [0, 0, 3, 3], // 2554 ╔ ╕ ╖ ╗
    [1, 3, 0, 0],
    [3, 1, 0, 0],
    [3, 3, 0, 0],
    [1, 0, 0, 3], // 2558 ╘ ╙ ╚ ╛
    [3, 0, 0, 1],
    [3, 0, 0, 3],
    [1, 3, 1, 0],
    [3, 1, 3, 0], // 255C ╜ ╝ ╞ ╟
    [3, 3, 3, 0],
    [1, 0, 1, 3],
    [3, 0, 3, 1],
    [3, 0, 3, 3], // 2560 ╠ ╡ ╢ ╣
    [0, 3, 1, 3],
    [0, 1, 3, 1],
    [0, 3, 3, 3],
    [1, 3, 0, 3], // 2564 ╤ ╥ ╦ ╧
    [3, 1, 0, 1],
    [3, 3, 0, 3],
    [1, 3, 1, 3],
    [3, 1, 3, 1], // 2568 ╨ ╩ ╪ ╫
    [3, 3, 3, 3],
    [0, 0, 0, 0],
    [0, 0, 0, 0],
    [0, 0, 0, 0], // 256C ╬ ╭ ╮ ╯
    [0, 0, 0, 0],
    [0, 0, 0, 0],
    [0, 0, 0, 0],
    [0, 0, 0, 0], // 2570 ╰ ╱ ╲ ╳
    [0, 0, 0, 1],
    [1, 0, 0, 0],
    [0, 1, 0, 0],
    [0, 0, 1, 0], // 2574 ╴ ╵ ╶ ╷
    [0, 0, 0, 2],
    [2, 0, 0, 0],
    [0, 2, 0, 0],
    [0, 0, 2, 0], // 2578 ╸ ╹ ╺ ╻
    [0, 2, 0, 1],
    [1, 0, 2, 0],
    [0, 1, 0, 2],
    [2, 0, 1, 0], // 257C ╼ ╽ ╾ ╿
];

/// Draws U+2500–257F, U+2580–259F, braille and powerline glyphs into `cp`.
fn draw_procedural(cp: &mut CellPx<'_>, c: char) {
    let u = c as u32;
    let (w, h) = (cp.w, cp.h);
    let light = (w / 8.0).round().max(1.0);
    match u {
        0x256D..=0x2570 => {
            let (dx, dy) = match u {
                0x256D => (1.0, 1.0),
                0x256E => (-1.0, 1.0),
                0x256F => (-1.0, -1.0),
                _ => (1.0, -1.0),
            };
            draw_arc(cp, dx, dy, light);
        }
        0x2571 => cp.line((w, 0.0), (0.0, h), light),
        0x2572 => cp.line((0.0, 0.0), (w, h), light),
        0x2573 => {
            cp.line((w, 0.0), (0.0, h), light);
            cp.line((0.0, 0.0), (w, h), light);
        }
        0x2550..=0x256C => draw_double(cp, BOX[(u - 0x2500) as usize], light),
        0x2500..=0x257F => {
            let dashes = match u {
                0x2504..=0x2507 => 3,
                0x2508..=0x250B => 4,
                0x254C..=0x254F => 2,
                _ => 0,
            };
            draw_lines(cp, BOX[(u - 0x2500) as usize], light, dashes);
        }
        0x2580..=0x259F => draw_block(cp, u),
        0x2800..=0x28FF => draw_braille(cp, u - 0x2800),
        0xE0B0 => cp.tri((0.0, 0.0), (w, h / 2.0), (0.0, h)),
        0xE0B2 => cp.tri((w, 0.0), (0.0, h / 2.0), (w, h)),
        0xE0B1 => {
            cp.line((0.0, 0.0), (w, h / 2.0), light);
            cp.line((w, h / 2.0), (0.0, h), light);
        }
        0xE0B3 => {
            cp.line((w, 0.0), (0.0, h / 2.0), light);
            cp.line((0.0, h / 2.0), (w, h), light);
        }
        _ => {}
    }
}

fn draw_lines(cp: &mut CellPx<'_>, [up, right, down, left]: [u8; 4], light: f32, dashes: u32) {
    let (w, h) = (cp.w, cp.h);
    let heavy = light * 2.0;
    let t = |v: u8| match v {
        1 => light,
        2 => heavy,
        _ => 0.0,
    };
    let (cx, cy) = ((w / 2.0).floor(), (h / 2.0).floor());
    let tv = t(up).max(t(down));
    let th = t(left).max(t(right));
    if dashes > 0 {
        let n = dashes as f32;
        if left > 0 {
            let tt = t(left);
            let y = cy - (tt / 2.0).floor();
            let seg = w / n;
            for i in 0..dashes {
                let x = i as f32 * seg;
                cp.rect(
                    x.round(),
                    y,
                    (x + seg * 0.6).round().max(x.round() + 1.0),
                    y + tt,
                );
            }
        } else {
            let tt = t(up);
            let x = cx - (tt / 2.0).floor();
            let seg = h / n;
            for i in 0..dashes {
                let y = i as f32 * seg;
                cp.rect(
                    x,
                    y.round(),
                    x + tt,
                    (y + seg * 0.6).round().max(y.round() + 1.0),
                );
            }
        }
        return;
    }
    if left > 0 {
        let tt = t(left);
        let y = cy - (tt / 2.0).floor();
        let end = (cx - (tt / 2.0).floor() + tt).max(cx - (tv / 2.0).floor() + tv);
        cp.rect(0.0, y, end, y + tt);
    }
    if right > 0 {
        let tt = t(right);
        let y = cy - (tt / 2.0).floor();
        let start = (cx - (tt / 2.0).floor()).min(cx - (tv / 2.0).floor());
        cp.rect(start, y, w, y + tt);
    }
    if up > 0 {
        let tt = t(up);
        let x = cx - (tt / 2.0).floor();
        let end = (cy - (tt / 2.0).floor() + tt).max(cy - (th / 2.0).floor() + th);
        cp.rect(x, 0.0, x + tt, end);
    }
    if down > 0 {
        let tt = t(down);
        let x = cx - (tt / 2.0).floor();
        let start = (cy - (tt / 2.0).floor()).min(cy - (th / 2.0).floor());
        cp.rect(x, start, x + tt, h);
    }
}

/// Double/single mixes (U+2550–256C): double arms are two `lt` lines separated by `lt`.
fn draw_double(cp: &mut CellPx<'_>, [up, right, down, left]: [u8; 4], lt: f32) {
    let (w, h) = (cp.w, cp.h);
    let (cx, cy) = ((w / 2.0).floor(), (h / 2.0).floor());
    // Pair origins: horizontal pair occupies rows [p, p+3lt), vertical pair columns [q, q+3lt).
    let p = cy - (1.5 * lt).floor();
    let q = cx - (1.5 * lt).floor();
    let single_y = cy - (lt / 2.0).floor();
    let single_x = cx - (lt / 2.0).floor();
    let vert_double = up == 3 || down == 3;
    let horz_double = left == 3 || right == 3;
    let vert_single = up == 1 || down == 1;
    let horz_single = left == 1 || right == 1;

    // Horizontal arms.
    for (arm, is_right) in [(left, false), (right, true)] {
        match arm {
            3 => {
                // (line y, the vertical arm on this line's side, the opposite one)
                for (y, side, other) in [(p, up, down), (p + 2.0 * lt, down, up)] {
                    let junction = if side == 3 {
                        if is_right { q + 2.0 * lt } else { q + lt }
                    } else if other == 3 {
                        if is_right { q } else { q + 3.0 * lt }
                    } else if vert_single {
                        if is_right { single_x } else { single_x + lt }
                    } else {
                        cx
                    };
                    if is_right {
                        cp.rect(junction, y, w, y + lt);
                    } else {
                        cp.rect(0.0, y, junction, y + lt);
                    }
                }
            }
            1 => {
                let (a, b) = if vert_double {
                    (q, q + 3.0 * lt)
                } else {
                    (single_x, single_x + lt)
                };
                if is_right {
                    cp.rect(a, single_y, w, single_y + lt);
                } else {
                    cp.rect(0.0, single_y, b, single_y + lt);
                }
            }
            _ => {}
        }
    }
    // Vertical arms.
    for (arm, is_down) in [(up, false), (down, true)] {
        match arm {
            3 => {
                for (x, side, other) in [(q, left, right), (q + 2.0 * lt, right, left)] {
                    let junction = if side == 3 {
                        if is_down { p + 2.0 * lt } else { p + lt }
                    } else if other == 3 {
                        if is_down { p } else { p + 3.0 * lt }
                    } else if horz_single {
                        if is_down { single_y } else { single_y + lt }
                    } else {
                        cy
                    };
                    if is_down {
                        cp.rect(x, junction, x + lt, h);
                    } else {
                        cp.rect(x, 0.0, x + lt, junction);
                    }
                }
            }
            1 => {
                let (a, b) = if horz_double {
                    (p, p + 3.0 * lt)
                } else {
                    (single_y, single_y + lt)
                };
                if is_down {
                    cp.rect(single_x, a, single_x + lt, h);
                } else {
                    cp.rect(single_x, 0.0, single_x + lt, b);
                }
            }
            _ => {}
        }
    }
}

/// Rounded corner opening towards (dx, dy) (±1): straight stubs to the edges + quarter circle.
fn draw_arc(cp: &mut CellPx<'_>, dx: f32, dy: f32, lt: f32) {
    let (w, h) = (cp.w, cp.h);
    let ccx = (w / 2.0).floor() - (lt / 2.0).floor() + lt / 2.0;
    let ccy = (h / 2.0).floor() - (lt / 2.0).floor() + lt / 2.0;
    let r = (w / 2.0).min(h / 2.0).floor().max(1.0);
    let (center_x, center_y) = (ccx + dx * r, ccy + dy * r);
    const STEPS: usize = 8;
    let mut prev = (ccx, ccy + dy * r);
    for i in 1..=STEPS {
        let a = i as f32 / STEPS as f32 * std::f32::consts::FRAC_PI_2;
        let pt = (center_x - dx * r * a.cos(), center_y - dy * r * a.sin());
        cp.line(prev, pt, lt);
        prev = pt;
    }
    let half = lt / 2.0;
    // Vertical stub from the arc's start to the top/bottom edge.
    let y_arc = ccy + dy * r;
    if dy > 0.0 {
        cp.rect(ccx - half, y_arc, ccx + half, h);
    } else {
        cp.rect(ccx - half, 0.0, ccx + half, y_arc);
    }
    let x_arc = ccx + dx * r;
    if dx > 0.0 {
        cp.rect(x_arc, ccy - half, w, ccy + half);
    } else {
        cp.rect(0.0, ccy - half, x_arc, ccy + half);
    }
}

fn draw_block(cp: &mut CellPx<'_>, u: u32) {
    let (w, h) = (cp.w, cp.h);
    let eighth_h = |n: f32| (h * n / 8.0).round();
    let eighth_w = |n: f32| (w * n / 8.0).round();
    let (hx, hy) = ((w / 2.0).round(), (h / 2.0).round());
    match u {
        0x2580 => cp.rect(0.0, 0.0, w, hy),
        0x2581..=0x2588 => {
            let n = (u - 0x2580) as f32;
            cp.rect(0.0, h - eighth_h(n), w, h);
        }
        0x2589..=0x258F => {
            let n = (0x2590 - u) as f32;
            cp.rect(0.0, 0.0, eighth_w(n), h);
        }
        0x2590 => cp.rect(hx, 0.0, w, h),
        0x2591..=0x2593 => {
            cp.alpha = [64, 128, 191][(u - 0x2591) as usize];
            cp.rect(0.0, 0.0, w, h);
        }
        0x2594 => cp.rect(0.0, 0.0, w, eighth_h(1.0)),
        0x2595 => cp.rect(w - eighth_w(1.0), 0.0, w, h),
        _ => {
            // Quadrants: bit 0 UL, 1 UR, 2 LL, 3 LR.
            let quads: u8 = match u {
                0x2596 => 0b0100,
                0x2597 => 0b1000,
                0x2598 => 0b0001,
                0x2599 => 0b1101,
                0x259A => 0b1001,
                0x259B => 0b0111,
                0x259C => 0b1011,
                0x259D => 0b0010,
                0x259E => 0b0110,
                0x259F => 0b1110,
                _ => 0,
            };
            if quads & 1 != 0 {
                cp.rect(0.0, 0.0, hx, hy);
            }
            if quads & 2 != 0 {
                cp.rect(hx, 0.0, w, hy);
            }
            if quads & 4 != 0 {
                cp.rect(0.0, hy, hx, h);
            }
            if quads & 8 != 0 {
                cp.rect(hx, hy, w, h);
            }
        }
    }
}

fn draw_braille(cp: &mut CellPx<'_>, bits: u32) {
    let (w, h) = (cp.w, cp.h);
    let d = (w / 5.0).round().max(1.0);
    // (bit, column, row) per Unicode braille dot numbering.
    const DOTS: [(u32, f32, f32); 8] = [
        (0, 0.0, 0.0),
        (1, 0.0, 1.0),
        (2, 0.0, 2.0),
        (3, 1.0, 0.0),
        (4, 1.0, 1.0),
        (5, 1.0, 2.0),
        (6, 0.0, 3.0),
        (7, 1.0, 3.0),
    ];
    for (bit, col, row) in DOTS {
        if bits & (1 << bit) != 0 {
            let xc = w * (1.0 + 2.0 * col) / 4.0;
            let yc = h * (1.0 + 2.0 * row) / 8.0;
            let x = (xc - d / 2.0).round();
            let y = (yc - d / 2.0).round();
            cp.rect(x, y, x + d, y + d);
        }
    }
}
