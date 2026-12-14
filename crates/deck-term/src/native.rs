//! A toolkit-neutral face of [`Terminal`] for native frontends that draw the grid and read
//! input themselves (no egui widget).
//!
//! The pieces reuse the egui widget's machinery instead of duplicating it:
//! [`Snapshot`] is the widget's own frame capture (colors resolved, selection, cursor, links),
//! [`procedural`] turns its box/block/braille/powerline drawing into plain primitives, and
//! [`Pointer`] ports the widget's pointer rules (mouse reports, selection gestures, wheel,
//! links) onto the same encoders in [`crate::input`]. [`Keyboard`] feeds toolkit key events
//! through [`Terminal::route_keyboard`], the shared, hold-aware path, so the caller never
//! touches egui types.
//!
//! Nothing in this module paints, allocates per cell or keeps a second copy of the terminal's
//! text: [`Snapshot`] reuses its buffers across frames.

use std::path::Path;

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{TermMode, viewport_to_point};
use alacritty_terminal::vte::ansi::CursorShape;
use egui::epaint::{Color32, Mesh};

use crate::core::Terminal;
use crate::input::{self, KeyRules, Mods, MouseAction, MouseButton};
use crate::links;
use crate::render::{CellPx, Frame, UrlSpan, draw_procedural};
use crate::widget::link_at;

/// Box drawing, block, braille and powerline glyphs, drawn as shapes by [`procedural`].
pub fn is_procedural(c: char) -> bool {
    crate::render::is_procedural(c)
}

/// Straight (unmultiplied) RGBA.
pub type Color = [u8; 4];

/// Bits of [`Cell::flags`].
pub mod style {
    pub const BOLD: u16 = 1 << 0;
    pub const ITALIC: u16 = 1 << 1;
    pub const UNDERLINE: u16 = 1 << 2;
    pub const DOUBLE_UNDERLINE: u16 = 1 << 3;
    pub const UNDERCURL: u16 = 1 << 4;
    pub const DOTTED_UNDERLINE: u16 = 1 << 5;
    pub const DASHED_UNDERLINE: u16 = 1 << 6;
    pub const STRIKEOUT: u16 = 1 << 7;
    /// The glyph spans this cell and the next one.
    pub const WIDE: u16 = 1 << 8;
    /// The second half of a wide glyph (or its line-end placeholder): draws nothing.
    pub const SPACER: u16 = 1 << 9;
}

/// One captured cell with every color resolved (inverse, dim, hidden and selection applied).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
    pub underline: Color,
    /// [`style`] bits.
    pub flags: u16,
    /// 0 = no hyperlink; equal non-zero values are the same link within one snapshot.
    pub link: u16,
}

impl Cell {
    const BLANK: Cell = Cell {
        ch: ' ',
        fg: [255; 4],
        bg: [0, 0, 0, 255],
        underline: [255; 4],
        flags: 0,
        link: 0,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorKind {
    Block,
    Underline,
    Beam,
    HollowBlock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub row: usize,
    pub col: usize,
    pub kind: CursorKind,
    /// On the first half of a wide glyph: two cells wide.
    pub wide: bool,
}

fn color(c: Color32) -> Color {
    c.to_array()
}

fn style_bits(flags: Flags) -> u16 {
    const MAP: [(Flags, u16); 10] = [
        (Flags::BOLD, style::BOLD),
        (Flags::ITALIC, style::ITALIC),
        (Flags::UNDERLINE, style::UNDERLINE),
        (Flags::DOUBLE_UNDERLINE, style::DOUBLE_UNDERLINE),
        (Flags::UNDERCURL, style::UNDERCURL),
        (Flags::DOTTED_UNDERLINE, style::DOTTED_UNDERLINE),
        (Flags::DASHED_UNDERLINE, style::DASHED_UNDERLINE),
        (Flags::STRIKEOUT, style::STRIKEOUT),
        (Flags::WIDE_CHAR, style::WIDE),
        (
            Flags::WIDE_CHAR_SPACER.union(Flags::LEADING_WIDE_CHAR_SPACER),
            style::SPACER,
        ),
    ];
    let mut bits = 0;
    for (flag, bit) in MAP {
        if flags.intersects(flag) {
            bits |= bit;
        }
    }
    bits
}

/// A reusable copy of the visible grid, taken under the terminal's lock and read without it.
///
/// Placeholder cells are blank in the text layer. [`Snapshot::images`] supplies their pixels.
#[derive(Default)]
pub struct Snapshot {
    frame: Frame,
    history: usize,
}

/// A contiguous visible portion of a kitty image, in physical pixels relative to the grid.
pub struct ImageRun {
    pub key: (u32, u64),
    pub image: [f32; 4],
    pub clip: [f32; 4],
    pixels: std::sync::Arc<egui::ColorImage>,
}
impl ImageRun {
    pub fn size(&self) -> [usize; 2] {
        self.pixels.size
    }
    pub fn bgra(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.pixels.len() * 4);
        for c in &self.pixels.pixels {
            let [r, g, b, a] = c.to_srgba_unmultiplied();
            out.extend_from_slice(&[b, g, r, a]);
        }
        out
    }
}

impl Snapshot {
    /// Replaces the contents with the terminal's visible cells at its current scroll position.
    pub fn capture(&mut self, term: &Terminal) {
        let guard = term.term.lock();
        self.frame.capture(&guard, term.palette());
        self.history = guard.history_size();
    }

    pub fn history_size(&self) -> usize {
        self.history
    }

    /// Resolve only visible runs. Conversion and GPU upload occur after releasing the store.
    pub fn images(&self, term: &Terminal, cell: [f32; 2], out: &mut Vec<ImageRun>) {
        out.clear();
        if self.frame.placeholders.is_empty() {
            return;
        }
        let mut store = term.graphics.paint_lock();
        let mut cells = self.frame.placeholders.iter().peekable();
        while let Some(p) = cells.next() {
            let mut len = 1;
            while cells
                .next_if(|q| {
                    q.id == p.id
                        && q.pid == p.pid
                        && q.row == p.row
                        && q.col == p.col + len
                        && q.img_row == p.img_row
                        && q.img_col == p.img_col + len as u32
                })
                .is_some()
            {
                len += 1;
            }
            let Some((generation, pixels, placement)) = store.decoded(p.id, p.pid) else {
                continue;
            };
            let [cols, rows] = crate::graphics::resolve_box(placement, pixels.size, cell);
            if p.img_col >= cols || p.img_row >= rows {
                continue;
            }
            let [cw, ch] = cell;
            let [w, h] = pixels.size.map(|n| n as f32);
            let (bw, bh) = (cols as f32 * cw, rows as f32 * ch);
            let factor = (bw / w).min(bh / h);
            let (width, height) = ((w * factor).round().max(1.), (h * factor).round().max(1.));
            let (x, y) = (p.col as f32 * cw, p.row as f32 * ch);
            let image = [
                x - p.img_col as f32 * cw + ((bw - width) / 2.).round(),
                y - p.img_row as f32 * ch + ((bh - height) / 2.).round(),
                width,
                height,
            ];
            let run_width = len.min((cols - p.img_col) as usize) as f32 * cw;
            if let Some(prev) = out.last_mut()
                && prev.key == (p.id, generation)
                && prev.image == image
                && prev.clip[0] == x
                && prev.clip[2] == run_width
                && prev.clip[1] + prev.clip[3] == y
            {
                prev.clip[3] += ch;
            } else {
                out.push(ImageRun {
                    key: (p.id, generation),
                    image,
                    clip: [x, y, run_width, ch],
                    pixels,
                });
            }
        }
    }

    pub fn cols(&self) -> usize {
        self.frame.cols
    }

    pub fn rows(&self) -> usize {
        self.frame.rows
    }

    /// Default background of the grid.
    pub fn background(&self) -> Color {
        color(self.frame.bg)
    }

    pub fn cursor_color(&self) -> Color {
        color(self.frame.cursor_color)
    }

    /// Lines the view is scrolled above the bottom.
    pub fn display_offset(&self) -> usize {
        self.frame.display_offset
    }

    /// The cursor's style asks to blink.
    pub fn blinking(&self) -> bool {
        self.frame.blinking
    }

    /// The cursor inside the viewport, unless the program hid it.
    pub fn cursor(&self) -> Option<Cursor> {
        self.frame.cursor.map(|c| Cursor {
            row: c.row,
            col: c.col,
            kind: match c.shape {
                CursorShape::Underline => CursorKind::Underline,
                CursorShape::Beam => CursorKind::Beam,
                CursorShape::HollowBlock => CursorKind::HollowBlock,
                CursorShape::Block | CursorShape::Hidden => CursorKind::Block,
            },
            wide: c.wide,
        })
    }

    /// The cell at viewport (`row`, `col`); a blank outside the grid.
    pub fn cell(&self, row: usize, col: usize) -> Cell {
        match self.frame.cell(row, col) {
            Some(c) => Cell {
                ch: c.c,
                fg: color(c.fg),
                bg: color(c.bg),
                underline: color(c.underline),
                flags: style_bits(c.flags),
                link: c.link,
            },
            None => Cell::BLANK,
        }
    }

    /// Combining marks that follow the cell's character.
    pub fn zerowidth(&self, row: usize, col: usize) -> &[char] {
        match self.frame.cell(row, col) {
            Some(c) if c.zw_len > 0 => {
                let start = c.zw_start as usize;
                &self.frame.zerowidth[start..start + usize::from(c.zw_len)]
            }
            _ => &[],
        }
    }
}

/// One keyboard or text-input event of the native toolkit.
#[derive(Clone, Copy, Debug)]
pub enum KeyEvent<'a> {
    /// A key went down (`pressed`) or up. `name` is the toolkit's lower-case key name
    /// (`enter`, `pageup`, `f5`, `a`, `;`, ...); `text` is what the press types, if anything.
    Key {
        name: &'a str,
        physical: Option<&'a str>,
        pressed: bool,
        repeat: bool,
        mods: Mods,
        text: Option<&'a str>,
    },
    /// Text typed without a key the encoders know.
    Text(&'a str),
    /// An IME composition in progress (empty clears it).
    Preedit(&'a str),
    /// An IME composition ended with this text.
    Commit(&'a str),
}

fn egui_mods(m: Mods) -> egui::Modifiers {
    egui::Modifiers {
        alt: m.alt,
        ctrl: m.ctrl,
        shift: m.shift,
        mac_cmd: false,
        command: m.ctrl,
    }
}

fn key_of_char(c: char) -> Option<egui::Key> {
    use egui::Key as K;
    Some(match c {
        'a' => K::A,
        'b' => K::B,
        'c' => K::C,
        'd' => K::D,
        'e' => K::E,
        'f' => K::F,
        'g' => K::G,
        'h' => K::H,
        'i' => K::I,
        'j' => K::J,
        'k' => K::K,
        'l' => K::L,
        'm' => K::M,
        'n' => K::N,
        'o' => K::O,
        'p' => K::P,
        'q' => K::Q,
        'r' => K::R,
        's' => K::S,
        't' => K::T,
        'u' => K::U,
        'v' => K::V,
        'w' => K::W,
        'x' => K::X,
        'y' => K::Y,
        'z' => K::Z,
        '0' => K::Num0,
        '1' => K::Num1,
        '2' => K::Num2,
        '3' => K::Num3,
        '4' => K::Num4,
        '5' => K::Num5,
        '6' => K::Num6,
        '7' => K::Num7,
        '8' => K::Num8,
        '9' => K::Num9,
        ':' => K::Colon,
        ',' => K::Comma,
        '\\' => K::Backslash,
        '/' => K::Slash,
        '|' => K::Pipe,
        '?' => K::Questionmark,
        '!' => K::Exclamationmark,
        '[' => K::OpenBracket,
        ']' => K::CloseBracket,
        '{' => K::OpenCurlyBracket,
        '}' => K::CloseCurlyBracket,
        '`' => K::Backtick,
        '-' => K::Minus,
        '.' => K::Period,
        '+' => K::Plus,
        '=' => K::Equals,
        ';' => K::Semicolon,
        '\'' => K::Quote,
        _ => return None,
    })
}

fn egui_key(name: &str) -> Option<egui::Key> {
    use egui::Key as K;
    Some(match name {
        "enter" => K::Enter,
        "escape" => K::Escape,
        "tab" => K::Tab,
        "backspace" => K::Backspace,
        "delete" => K::Delete,
        "insert" => K::Insert,
        "home" => K::Home,
        "end" => K::End,
        "pageup" => K::PageUp,
        "pagedown" => K::PageDown,
        "left" => K::ArrowLeft,
        "right" => K::ArrowRight,
        "up" => K::ArrowUp,
        "down" => K::ArrowDown,
        "space" => K::Space,
        _ => {
            if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
                return K::from_name(&format!("F{n}"));
            }
            let mut chars = name.chars();
            return match (chars.next(), chars.next()) {
                (Some(c), None) => key_of_char(c),
                _ => None,
            };
        }
    })
}

/// Routes toolkit key events into a [`Terminal`] exactly as the egui widget does while
/// focused: held input, win32 modifier records, kitty press/repeat/release, the Ctrl+Shift+C/V
/// and Shift+Insert clipboard shortcuts, IME preedit and commits.
#[derive(Default)]
pub struct Keyboard {
    scratch: Vec<egui::Event>,
    held_chars: Vec<char>,
}

impl Keyboard {
    /// `mods` is the modifier state after the last of `events` (it drives win32-input-mode's
    /// modifier records); an empty `events` just syncs it.
    pub fn route(&mut self, term: &mut Terminal, events: &[KeyEvent<'_>], mods: Mods) {
        for event in events {
            match *event {
                KeyEvent::Key {
                    name,
                    physical,
                    pressed,
                    repeat,
                    mods,
                    text,
                } => {
                    let modifiers = egui_mods(mods);
                    // XF86 clipboard keys act as the terminal's own Ctrl+Shift shortcuts.
                    let shortcut = match name {
                        "copy" => Some(egui::Key::C),
                        "paste" => Some(egui::Key::V),
                        _ => None,
                    };
                    if let Some(key) = shortcut {
                        if pressed {
                            let modifiers = egui::Modifiers {
                                ctrl: true,
                                shift: true,
                                alt: false,
                                mac_cmd: false,
                                command: true,
                            };
                            for pressed in [true, false] {
                                self.scratch.push(egui::Event::Key {
                                    key,
                                    physical_key: None,
                                    pressed,
                                    repeat: false,
                                    modifiers,
                                });
                            }
                        }
                        continue;
                    }
                    let text = text.filter(|t| pressed && !mods.ctrl && !t.is_empty());
                    let physical_key = physical.and_then(egui_key);
                    match egui_key(name).or(physical_key) {
                        Some(key) => {
                            self.scratch.push(egui::Event::Key {
                                key,
                                physical_key,
                                pressed,
                                repeat,
                                modifiers,
                            });
                            if let Some(t) = text {
                                self.scratch.push(egui::Event::Text(t.to_owned()));
                            }
                        }
                        None => {
                            let mut chars = name.chars();
                            if let (Some(c), None) = (chars.next(), chars.next()) {
                                // Unicode keys not in egui's finite Key enum still have a
                                // release and a repeat in Kitty and Win32 input modes.
                                term.route_keyboard(&self.scratch, modifiers);
                                self.scratch.clear();
                                if let Some(i) = self.held_chars.iter().position(|ch| *ch == c) {
                                    if !pressed {
                                        self.held_chars.swap_remove(i);
                                    }
                                    continue;
                                }
                                if term.input_held() {
                                    if pressed && !repeat {
                                        self.held_chars.push(c);
                                    }
                                    continue;
                                }
                                let action = match (pressed, repeat) {
                                    (false, _) => input::KeyAction::Release,
                                    (true, true) => input::KeyAction::Repeat,
                                    (true, false) => input::KeyAction::Press,
                                };
                                let bytes = input::encode_key(
                                    &input::KeyInput {
                                        key: input::Key::Char(c),
                                        mods,
                                        text,
                                        action,
                                    },
                                    term.mode(),
                                    term.key_rules(),
                                );
                                if !bytes.is_empty() {
                                    term.write(&bytes);
                                    crate::widget::after_input(term);
                                }
                            } else if let Some(t) = text {
                                self.scratch.push(egui::Event::Text(t.to_owned()));
                            }
                        }
                    }
                }
                KeyEvent::Text(t) => self.scratch.push(egui::Event::Text(t.to_owned())),
                KeyEvent::Preedit(t) => {
                    self.scratch.push(egui::Event::Ime(egui::ImeEvent::Preedit {
                        text: t.to_owned(),
                        active_range_chars: None,
                    }))
                }
                KeyEvent::Commit(t) => self
                    .scratch
                    .push(egui::Event::Ime(egui::ImeEvent::Commit(t.to_owned()))),
            }
        }
        term.route_keyboard(&self.scratch, egui_mods(mods));
        self.scratch.clear();
    }
}

/// A cell under the pointer: viewport coordinates plus which half of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub row: usize,
    pub col: usize,
    /// The pointer is in the right half (selection edges snap to the nearer side).
    pub right: bool,
}

impl Hit {
    /// The cell at (`x`, `y`) measured from the grid's top-left, clamped to the grid.
    pub fn at(x: f32, y: f32, cell_w: f32, cell_h: f32, cols: usize, rows: usize) -> Hit {
        let fx = (x / cell_w).max(0.0);
        let fy = (y / cell_h).max(0.0);
        let col = (fx as usize).min(cols.saturating_sub(1));
        let row = (fy as usize).min(rows.saturating_sub(1));
        Hit {
            row,
            col,
            right: !(fx.fract() < 0.5 || fx as usize >= cols),
        }
    }

    fn side(self) -> Side {
        if self.right { Side::Right } else { Side::Left }
    }
}

/// Where the pointer is relative to the grid while a selection drag is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Inside,
    /// Above the grid: the drag scrolls back into history.
    Above,
    /// Below the grid: the drag scrolls towards the live screen.
    Below,
}

/// A hovered link to underline (Ctrl held over it).
#[derive(Clone, Copy, Default)]
pub struct Hover {
    link: u16,
    url: Option<UrlSpan>,
}

impl Hover {
    pub fn is_link(&self) -> bool {
        self.link != 0 || self.url.is_some()
    }

    /// Whether the cell at (`row`, `col`), carrying hyperlink id `link`, is part of the link.
    pub fn covers(&self, row: usize, col: usize, link: u16) -> bool {
        if self.link != 0 && link == self.link {
            return true;
        }
        self.url.is_some_and(|u| {
            let p = (row as i32, col);
            u.start <= p && p <= u.end
        })
    }
}

/// The link under `hit` in `snapshot`'s view of `term`.
pub fn hover(term: &Terminal, snapshot: &Snapshot, hit: Hit) -> Hover {
    let link = snapshot.frame.cell(hit.row, hit.col).map_or(0, |c| c.link);
    if link != 0 {
        return Hover { link, url: None };
    }
    let t = term.term.lock();
    if hit.row >= t.screen_lines() || hit.col >= t.columns() {
        return Hover::default();
    }
    let offset = t.grid().display_offset();
    let point = viewport_to_point(offset, Point::new(hit.row, Column(hit.col)));
    let url = links::url_at(&*t, point).map(|found| {
        let vp = |p: Point| (p.line.0 + offset as i32, p.column.0);
        UrlSpan {
            start: vp(found.start),
            end: vp(found.end),
        }
    });
    Hover { link: 0, url }
}

#[derive(Clone, Copy)]
struct Pressed {
    button: MouseButton,
    /// Reported to the app (mouse mode) vs handled locally (selection / paste).
    reporting: bool,
}

/// The pointer gesture state of one native view: what is held, the selection being dragged,
/// the wheel remainder. The rules are the egui widget's.
#[derive(Default)]
pub struct Pointer {
    pressed: Option<Pressed>,
    /// Ctrl+click opened a link: the matching release is swallowed.
    link_press: bool,
    /// Link under the last right click: the context menu's Open/Copy link target.
    menu_link: Option<String>,
    /// Plain click waiting for a drag before it becomes a selection.
    pending_select: Option<(Point, Side)>,
    selecting: bool,
    last_report_cell: Option<(usize, usize)>,
    wheel_accum: f32,
    report_accum: f32,
}

impl Pointer {
    /// End a captured gesture before focus transfers to a different pane or menu.
    pub fn cancel(&mut self, term: &mut Terminal) {
        if let Some(Pressed {
            button,
            reporting: true,
        }) = self.pressed
            && let Some((row, col)) = self.last_report_cell
            && term.mode().intersects(TermMode::MOUSE_MODE)
        {
            term.write(&input::encode_mouse(
                button,
                MouseAction::Release,
                Mods::NONE,
                col,
                row,
                term.mode(),
            ));
        }
        self.pressed = None;
        self.pending_select = None;
        self.selecting = false;
        self.link_press = false;
        self.last_report_cell = None;
        self.wheel_accum = 0.;
        self.report_accum = 0.;
    }
    /// A local selection drag is in progress (the view keeps scrolling it while the pointer
    /// rests outside the grid).
    pub fn selecting(&self) -> bool {
        self.selecting && self.pressed.is_some_and(|p| !p.reporting)
    }

    /// Link (OSC 8 target or plain URL) under the last right click.
    pub fn menu_link(&self) -> Option<&str> {
        self.menu_link.as_deref()
    }

    /// A button went down on `hit`. `clicks` is the toolkit's click count (1, 2, 3, ...).
    /// Returns the link a Ctrl+click opens, for the app to open.
    pub fn press(
        &mut self,
        term: &mut Terminal,
        button: MouseButton,
        mods: Mods,
        hit: Hit,
        clicks: usize,
    ) -> Option<String> {
        let mode = pointer_mode(term);
        if button == MouseButton::Left
            && mods.ctrl
            && !mods.shift
            && let Some(uri) = link_at(term, hit.row, hit.col)
        {
            self.link_press = true;
            return Some(uri);
        }
        // Right click belongs to the app's context menu, never to the PTY: remember the link
        // under it for Open/Copy link.
        if button == MouseButton::Right {
            self.menu_link = link_at(term, hit.row, hit.col);
            return None;
        }
        if mode.intersects(TermMode::MOUSE_MODE) && !mods.shift {
            if !current_cell(term, hit) {
                return None;
            }
            self.pressed = Some(Pressed {
                button,
                reporting: true,
            });
            self.last_report_cell = Some((hit.row, hit.col));
            term.write(&input::encode_mouse(
                button,
                MouseAction::Press,
                mods,
                hit.col,
                hit.row,
                mode,
            ));
            return None;
        }
        self.pressed = Some(Pressed {
            button,
            reporting: false,
        });
        match button {
            MouseButton::Left => {
                let count = (clicks.max(1) - 1) % 3 + 1;
                let mut t = term.term.lock();
                if hit.row >= t.screen_lines() || hit.col >= t.columns() {
                    self.pressed = None;
                    return None;
                }
                let point = viewport_to_point(
                    t.grid().display_offset(),
                    Point::new(hit.row, Column(hit.col)),
                );
                self.selecting = true;
                match count {
                    // Shift+click extends the selection (it may reach beyond the viewport).
                    1 if mods.shift && t.selection.is_some() => {
                        if let Some(sel) = t.selection.as_mut() {
                            sel.update(point, hit.side());
                        }
                        self.pending_select = None;
                    }
                    1 => {
                        t.selection = None;
                        self.pending_select = Some((point, hit.side()));
                    }
                    2 => {
                        t.selection =
                            Some(Selection::new(SelectionType::Semantic, point, hit.side()));
                        self.pending_select = None;
                    }
                    _ => {
                        t.selection = Some(Selection::new(SelectionType::Lines, point, hit.side()));
                        self.pending_select = None;
                    }
                }
            }
            // A paste, held like keyboard input (no clipboard read either).
            MouseButton::Middle if !term.input_held() => {
                if let Some(text) = term.clipboard().get_primary() {
                    paste(term, &text);
                }
            }
            _ => {}
        }
        None
    }

    /// A button went up.
    pub fn release(&mut self, term: &mut Terminal, button: MouseButton, mods: Mods, hit: Hit) {
        if button == MouseButton::Left && self.link_press {
            self.link_press = false;
            return;
        }
        let Some(pressed) = self.pressed.filter(|p| p.button == button) else {
            return;
        };
        self.pressed = None;
        if pressed.reporting {
            let mode = term.mode();
            if mode.intersects(TermMode::MOUSE_MODE) {
                term.write(&input::encode_mouse(
                    button,
                    MouseAction::Release,
                    mods,
                    hit.col,
                    hit.row,
                    mode,
                ));
            }
        } else if button == MouseButton::Left && self.selecting {
            self.selecting = false;
            self.pending_select = None;
            let text = term.term.lock().selection_to_string();
            if let Some(text) = text.filter(|t| !t.is_empty()) {
                term.clipboard().set_primary(&text);
            }
        }
    }

    /// The pointer moved to `hit` (clamped to the grid); `edge` says where it really is while
    /// a selection drag is held, `over` whether it is over the grid at all. Calling it again
    /// with the same arguments keeps scrolling a drag that rests outside.
    pub fn motion(&mut self, term: &mut Terminal, mods: Mods, hit: Hit, edge: Edge, over: bool) {
        let mode = pointer_mode(term);
        match self.pressed {
            Some(Pressed {
                button,
                reporting: true,
            }) => {
                if input::mouse_report_wanted(MouseAction::Motion, true, mode)
                    && self.last_report_cell != Some((hit.row, hit.col))
                    && current_cell(term, hit)
                {
                    self.last_report_cell = Some((hit.row, hit.col));
                    term.write(&input::encode_mouse(
                        button,
                        MouseAction::Motion,
                        mods,
                        hit.col,
                        hit.row,
                        mode,
                    ));
                }
            }
            Some(Pressed {
                button: MouseButton::Left,
                reporting: false,
            }) if self.selecting => {
                let mut t = term.term.lock();
                if hit.row >= t.screen_lines() || hit.col >= t.columns() {
                    return;
                }
                // Drag past the edges scrolls the local scrollback.
                match edge {
                    Edge::Above => {
                        term.scroll_keep.cancel();
                        t.scroll_display(Scroll::Delta(1));
                    }
                    Edge::Below => {
                        term.scroll_keep.cancel();
                        t.scroll_display(Scroll::Delta(-1));
                    }
                    Edge::Inside => {}
                }
                let point = viewport_to_point(
                    t.grid().display_offset(),
                    Point::new(hit.row, Column(hit.col)),
                );
                if let Some((start, start_side)) = self.pending_select.take() {
                    if start.column.0 >= t.columns()
                        || start.line < t.topmost_line()
                        || start.line > t.bottommost_line()
                    {
                        self.selecting = false;
                        return;
                    }
                    t.selection = Some(Selection::new(SelectionType::Simple, start, start_side));
                }
                if let Some(sel) = t.selection.as_mut() {
                    sel.update(point, hit.side());
                }
            }
            None if over
                && input::mouse_report_wanted(MouseAction::Motion, false, mode)
                && self.last_report_cell != Some((hit.row, hit.col))
                && current_cell(term, hit) =>
            {
                self.last_report_cell = Some((hit.row, hit.col));
                term.write(&input::encode_mouse(
                    MouseButton::NoButton,
                    MouseAction::Motion,
                    mods,
                    hit.col,
                    hit.row,
                    mode,
                ));
            }
            _ => {}
        }
    }

    /// Mouse reporting counts physical notches independently of the local scroll speed.
    pub fn wheel(&mut self, term: &mut Terminal, lines: f32, detents: f32, mods: Mods, hit: Hit) {
        let mode = pointer_mode(term);
        if mode.intersects(TermMode::MOUSE_MODE) && !mods.shift {
            if !current_cell(term, hit) {
                return;
            }
            self.report_accum += detents;
            let reports = self.report_accum.trunc();
            self.report_accum -= reports;
            if reports == 0. {
                return;
            }
            let button = if reports > 0. {
                MouseButton::WheelUp
            } else {
                MouseButton::WheelDown
            };
            let report =
                input::encode_mouse(button, MouseAction::Press, mods, hit.col, hit.row, mode);
            for _ in 0..reports.abs() as u32 {
                term.write(&report);
            }
            return;
        }
        self.wheel_accum += lines;
        let steps = self.wheel_accum.trunc();
        self.wheel_accum -= steps;
        let steps = steps as i32;
        if steps == 0 {
            return;
        }
        if input::wants_alt_scroll(mode) && !mods.shift {
            term.write(&input::encode_alt_scroll(steps, mode));
        } else {
            term.scroll_keep.cancel();
            term.term.lock().scroll_display(Scroll::Delta(steps));
        }
    }
}

/// A resize can land between painting the hit target and dispatching input.
fn current_cell(term: &Terminal, hit: Hit) -> bool {
    let t = term.term.lock();
    hit.row < t.screen_lines() && hit.col < t.columns()
}

fn pointer_mode(term: &Terminal) -> TermMode {
    if term.accepts_input() && !term.is_exited() {
        term.mode()
    } else {
        TermMode::empty()
    }
}

/// The same input the widget's own paste sends: bracketed, filtered like ConPTY's paste
/// under win32-input-mode, held like keyboard input.
fn paste(term: &mut Terminal, text: &str) {
    if text.is_empty() || term.input_held() {
        return;
    }
    let mode = term.mode();
    let bytes = if term.key_rules() == KeyRules::Win32 {
        input::encode_paste_win32(text, mode)
    } else {
        input::encode_paste(text, mode)
    };
    if !bytes.is_empty() {
        term.write(&bytes);
        term.scroll_keep.cancel();
        let mut t = term.term.lock();
        if t.grid().display_offset() != 0 {
            t.scroll_display(Scroll::Bottom);
        }
    }
}

impl Terminal {
    /// Asks for a `cols` x `rows` grid of `cell_w` x `cell_h` pixel cells (as
    /// [`Terminal::resize`], with the widget's clamps) and returns the grid actually shown:
    /// an observer or frontend follows its owner's geometry, which may differ.
    pub fn native_resize(
        &mut self,
        cols: usize,
        rows: usize,
        cell_w: u16,
        cell_h: u16,
    ) -> (usize, usize) {
        let cols = cols.clamp(2, 4096);
        let rows = rows.clamp(1, 4096);
        self.resize(cols as u16, rows as u16, cell_w, cell_h);
        if self.follows_remote_geometry() {
            let t = self.term.lock();
            (t.columns(), t.screen_lines())
        } else {
            (cols, rows)
        }
    }

    /// The text shown over the bottom row once the session ended here.
    pub fn native_banner(&self) -> Option<&str> {
        self.banner.as_deref()
    }

    pub fn return_to_live(&mut self) {
        self.scroll_keep.cancel();
        self.term.lock().scroll_display(Scroll::Bottom);
    }

    /// Selects everything from the oldest scrollback line to the last screen line.
    pub fn select_all(&self) {
        let mut t = self.term.lock();
        let (top, bottom, last) = (t.topmost_line(), t.bottommost_line(), t.last_column());
        let mut sel = Selection::new(
            SelectionType::Simple,
            Point::new(top, Column(0)),
            Side::Left,
        );
        sel.update(Point::new(bottom, last), Side::Right);
        t.selection = Some(sel);
    }

    /// Pastes the paths of files dropped on the view like the widget does: escaped, space
    /// separated, bracketed like any paste, held like keyboard input.
    pub fn paste_dropped<'p>(&mut self, paths: impl IntoIterator<Item = &'p Path>) {
        let text = input::encode_dropped_paths(paths);
        paste(self, &text);
    }
}

/// One filled shape of a procedurally drawn glyph, in cell pixels (origin top-left).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Prim {
    /// Polygon corners in drawing order (a triangle uses the first three).
    pub points: [[f32; 2]; 4],
    pub corners: u8,
    /// The polygon is an axis-aligned rectangle spanning `points`' bounding box.
    pub rect: bool,
    /// Opacity of the glyph color (shade blocks).
    pub alpha: u8,
}

/// Appends the shapes of the box-drawing, block, braille or powerline glyph `c` for a cell of
/// `w` x `h` pixels (in the unit the caller paints in). Does nothing unless
/// [`is_procedural`].
pub fn procedural(c: char, w: f32, h: f32, out: &mut Vec<Prim>) {
    if !crate::render::is_procedural(c) {
        return;
    }
    let mut mesh = Mesh::default();
    let mut cp = CellPx {
        mesh: &mut mesh,
        x0: 0.0,
        y0: 0.0,
        w,
        h,
        ppp: 1.0,
        color: Color32::WHITE,
    };
    draw_procedural(&mut cp, c);
    let (v, idx) = (&mesh.vertices, &mesh.indices);
    let mut t = 0;
    while t + 3 <= idx.len() {
        let base = idx[t..t + 3].iter().copied().min().unwrap_or(0) as usize;
        // Rects and lines are two triangles over four vertices; a triangle has three.
        let quad = idx.get(t + 3..t + 6).is_some_and(|n| {
            let (lo, hi) = (
                n.iter().copied().min().unwrap_or(0) as usize,
                n.iter().copied().max().unwrap_or(0) as usize,
            );
            lo >= base && hi == base + 3
        });
        let corners = if quad { 4 } else { 3 };
        let mut points = [[0.0; 2]; 4];
        for (i, p) in points.iter_mut().enumerate().take(corners) {
            let pos = v[base + i].pos;
            *p = [pos.x, pos.y];
        }
        let (min_x, max_x) = bounds(&points[..corners], 0);
        let (min_y, max_y) = bounds(&points[..corners], 1);
        let rect = quad
            && points[..corners]
                .iter()
                .all(|p| (p[0] == min_x || p[0] == max_x) && (p[1] == min_y || p[1] == max_y))
            && points[0] != points[3]
            && points[1] != points[2];
        out.push(Prim {
            points,
            corners: corners as u8,
            rect,
            alpha: v[base].color.a(),
        });
        t += if quad { 6 } else { 3 };
    }
}

fn bounds(points: &[[f32; 2]], axis: usize) -> (f32, f32) {
    points.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| {
        (lo.min(p[axis]), hi.max(p[axis]))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::tests::connect;

    #[test]
    fn stale_link_gestures_do_not_target_new_cells() {
        let (mut term, _host, _log) = connect();
        let mut frame = Snapshot::default();
        frame.capture(&term);
        let mut pointer = Pointer::default();
        let hit = Hit::at(9999., 9999., 8., 16., frame.cols(), frame.rows());
        term.native_resize(3, 2, 8, 16);
        assert_eq!(link_at(&term, 0, hit.col), None);
        assert_eq!(link_at(&term, hit.row, 0), None);
        assert!(!hover(&term, &frame, hit).is_link());
        assert!(
            pointer
                .press(&mut term, MouseButton::Left, Mods::CTRL, hit, 1)
                .is_none()
        );
        assert!(!pointer.selecting());
        pointer.press(&mut term, MouseButton::Right, Mods::NONE, hit, 1);
        assert!(pointer.menu_link().is_none());
    }

    #[test]
    fn translucent_pixels_retain_straight_color() {
        let run = ImageRun {
            key: (1, 1),
            image: [0.; 4],
            clip: [0.; 4],
            pixels: std::sync::Arc::new(egui::ColorImage::filled(
                [1, 1],
                Color32::from_rgba_unmultiplied(255, 0, 0, 128),
            )),
        };
        assert_eq!(run.bgra(), [0, 0, 255, 128]);
    }
}
