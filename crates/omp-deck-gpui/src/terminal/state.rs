//! What one terminal view shares between its element (layout facts, painting buffers) and the
//! window listeners (the input queue). Listeners only append; the next [`super::TerminalPane::view`]
//! drains the queue into the terminal, so keys, text and pointer events reach it in order.

use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Instant};

use deck_term::{
    input::{Mods, MouseButton},
    native::{self, Edge, Hit, KeyEvent},
};
use gpui::{Bounds, Font, Pixels, Point, ShapedLine, TextRun, px};

pub(super) type Shared = Rc<RefCell<State>>;

/// The monospace cell grid for one (font size, scale factor): whole physical pixels, so
/// neighbouring backgrounds never leave seams.
pub(super) struct Metrics {
    pub size: f32,
    pub scale: f32,
    pub cell_w_px: f32,
    pub cell_h_px: f32,
    pub cell_w: Pixels,
    pub cell_h: Pixels,
    /// Regular, bold, italic, bold italic (bit 0 bold, bit 1 italic).
    pub fonts: [Font; 4],
}

/// A key or text event waiting for the next frame.
pub(super) enum Queued {
    Key {
        name: String,
        pressed: bool,
        repeat: bool,
        mods: Mods,
        text: Option<String>,
    },
    Text(String),
    Preedit(String),
    Commit(String),
}

impl Queued {
    pub fn event(&self) -> KeyEvent<'_> {
        match self {
            Queued::Key {
                name,
                pressed,
                repeat,
                mods,
                text,
            } => KeyEvent::Key {
                name,
                pressed: *pressed,
                repeat: *repeat,
                mods: *mods,
                text: text.as_deref(),
            },
            Queued::Text(t) => KeyEvent::Text(t),
            Queued::Preedit(t) => KeyEvent::Preedit(t),
            Queued::Commit(t) => KeyEvent::Commit(t),
        }
    }
}

/// A pointer event waiting for the next frame (window coordinates).
pub(super) enum Ptr {
    Down {
        pos: Point<Pixels>,
        button: MouseButton,
        mods: Mods,
        clicks: usize,
    },
    Up {
        pos: Point<Pixels>,
        button: MouseButton,
        mods: Mods,
    },
    Move {
        pos: Point<Pixels>,
        mods: Mods,
    },
    Wheel {
        pos: Point<Pixels>,
        /// Positive scrolls up, towards history; 3 per wheel notch.
        lines: f32,
        mods: Mods,
    },
}

/// Reused buffers for building one row of text.
#[derive(Default)]
pub(super) struct Scratch {
    pub text: String,
    pub runs: Vec<TextRun>,
}

pub(super) struct State {
    // ---- input, appended by listeners
    pub keys: Vec<Queued>,
    pub pointer: Vec<Ptr>,
    pub mods: Mods,
    /// Modifiers changed without a key event: win32-input-mode still needs the records.
    pub mods_dirty: bool,
    /// An IME composition is in flight (UTF-16 length of its text).
    pub marked: Option<usize>,
    /// The context menu is open (Escape closes it instead of reaching the terminal).
    pub menu_open: bool,
    pub menu_close: bool,
    /// A pointer button is held on the view.
    pub down: bool,
    /// Last pointer position over the view while Ctrl-hover looks for links.
    pub hover_pos: Option<Point<Pixels>>,
    /// While a selection drag is held: the clamped cell under the pointer and where it is.
    pub drag: Option<(Hit, Edge)>,

    // ---- layout, written by paint
    pub bounds: Bounds<Pixels>,
    pub painted: bool,
    /// The grid size the last frame asked the terminal for.
    pub applied: Option<(usize, usize)>,
    pub metrics: Option<Rc<Metrics>>,
    pub focused: bool,
    pub cursor_bounds: Option<Bounds<Pixels>>,

    // ---- painting
    pub snap: native::Snapshot,
    pub images: Vec<native::ImageRun>,
    pub textures: HashMap<(u32, u64), std::sync::Arc<gpui::RenderImage>>,
    pub hover: native::Hover,
    pub blink_epoch: Instant,
    pub cursor_visible: bool,
    pub preedit: String,
    pub banner: Option<String>,
    /// Shaped text per row with the hash of what it was shaped from.
    pub rows: Vec<Option<(u64, ShapedLine)>>,
    pub glyphs: HashMap<char, Vec<native::Prim>>,
    pub scratch: Scratch,
}

impl State {
    pub fn new() -> Self {
        State {
            keys: Vec::new(),
            pointer: Vec::new(),
            mods: Mods::NONE,
            mods_dirty: false,
            marked: None,
            menu_open: false,
            menu_close: false,
            down: false,
            hover_pos: None,
            drag: None,
            bounds: Bounds::default(),
            painted: false,
            applied: None,
            metrics: None,
            focused: false,
            cursor_bounds: None,
            snap: native::Snapshot::default(),
            images: Vec::new(),
            textures: HashMap::new(),
            hover: native::Hover::default(),
            blink_epoch: Instant::now(),
            cursor_visible: true,
            preedit: String::new(),
            banner: None,
            rows: Vec::new(),
            glyphs: HashMap::new(),
            scratch: Scratch::default(),
        }
    }

    /// Top-left of cell (0, 0), snapped to a physical pixel.
    pub fn origin(&self) -> Point<Pixels> {
        let scale = self.metrics.as_ref().map_or(1.0, |m| m.scale);
        let snap = |v: Pixels| px((f32::from(v) * scale).round() / scale);
        Point::new(snap(self.bounds.origin.x), snap(self.bounds.origin.y))
    }

    /// The grid size (columns, rows) the view's bounds hold.
    pub fn wanted(&self) -> Option<(usize, usize)> {
        let m = self.metrics.as_ref()?;
        if !self.painted {
            return None;
        }
        let cols = (f32::from(self.bounds.size.width) * m.scale / m.cell_w_px).floor();
        let rows = (f32::from(self.bounds.size.height) * m.scale / m.cell_h_px).floor();
        Some((
            (cols as usize).clamp(2, 4096),
            (rows as usize).clamp(1, 4096),
        ))
    }

    /// The cell under a window position (clamped to the grid) and where the position lies
    /// relative to the view.
    pub fn locate(&self, pos: Point<Pixels>) -> Option<(Hit, Edge)> {
        let m = self.metrics.as_ref()?;
        let origin = self.origin();
        let hit = Hit::at(
            f32::from(pos.x - origin.x),
            f32::from(pos.y - origin.y),
            f32::from(m.cell_w),
            f32::from(m.cell_h),
            self.snap.cols().max(1),
            self.snap.rows().max(1),
        );
        let edge = if pos.y < self.bounds.top() {
            Edge::Above
        } else if pos.y > self.bounds.bottom() {
            Edge::Below
        } else {
            Edge::Inside
        };
        Some((hit, edge))
    }
}
