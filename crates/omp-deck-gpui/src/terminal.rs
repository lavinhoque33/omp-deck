//! The native terminal view over the desktop's own [`Terminal`] (the gateway frontend): a GPUI
//! grid with keyboard, IME, pointer, selection, links and a context menu.
//!
//! Everything about the terminal itself stays in deck-term: [`native::Snapshot`] captures what
//! to draw, [`native::Keyboard`] and [`native::Pointer`] apply input through the same encoders
//! and hold checks as the egui widget, and the terminal keeps its own link to the owner. This
//! module only draws that state and queues GPUI's input for the next frame.

mod grid;
mod input;
mod menu;
mod state;

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use deck_term::{
    Terminal,
    input::MouseButton,
    native::{self, Edge},
};
use gpui::{
    AnyElement, ClipboardItem, Context, ExternalPaths, FocusHandle, Font, FontFeatures, FontStyle,
    FontWeight, SharedString, Task, Window, div, prelude::*, px,
};

use crate::Deck;
use grid::GridElement;
use menu::{Menu, Pick};
use state::{Metrics, Ptr, Queued, Shared, State};

const BLINK_HALF_PERIOD: Duration = Duration::from_millis(500);
/// How often a selection drag held outside the view scrolls one line.
const DRAG_SCROLL_EVERY: Duration = Duration::from_millis(40);
/// A view whose tab has not been shown for this long is dropped (buffers and all); the
/// terminal itself keeps its selection and scrollback.
const IDLE_DROP: Duration = Duration::from_secs(30);

/// Only the schemes the legacy terminal opens.
fn openable(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    !rest.is_empty()
        && ["http", "https", "mailto"]
            .iter()
            .any(|s| scheme.eq_ignore_ascii_case(s))
}

fn measure(window: &Window, size: f32, scale: f32) -> Metrics {
    let family = SharedString::from("JetBrains Mono");
    let font = |bold: bool, italic: bool| Font {
        family: family.clone(),
        features: FontFeatures::disable_ligatures(),
        fallbacks: Some(crate::chrome::symbol_fallbacks()),
        weight: if bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        },
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
    };
    let fonts = [
        font(false, false),
        font(true, false),
        font(false, true),
        font(true, true),
    ];
    let text = window.text_system();
    let id = text.resolve_font(&fonts[0]);
    let em = px(size);
    let advance = text
        .advance(id, em, 'M')
        .map_or(size * 0.6, |a| f32::from(a.width));
    let height = f32::from(text.ascent(id, em)).abs() + f32::from(text.descent(id, em)).abs();
    let cell_w_px = (advance * scale).round().max(1.0);
    let cell_h_px = (height * scale).ceil().max(1.0);
    Metrics {
        size,
        scale,
        cell_w_px,
        cell_h_px,
        cell_w: px(cell_w_px / scale),
        cell_h: px(cell_h_px / scale),
        fonts,
    }
}

struct View {
    focus: FocusHandle,
    shared: Shared,
    pointer: native::Pointer,
    keyboard: native::Keyboard,
    menu: Option<Menu>,
    last_scroll: Instant,
    last_used: Instant,
    blink_due: Option<Instant>,
    blink_task: Option<Task<()>>,
}

impl View {
    fn new(cx: &mut Context<Deck>) -> Self {
        View {
            focus: cx.focus_handle(),
            shared: Rc::new(RefCell::new(State::new())),
            pointer: native::Pointer::default(),
            keyboard: native::Keyboard::default(),
            menu: None,
            last_scroll: Instant::now(),
            last_used: Instant::now(),
            blink_due: None,
            blink_task: None,
        }
    }
}

/// The terminal views of the shown tabs, by tab uid.
#[derive(Default)]
pub(crate) struct TerminalPane {
    views: HashMap<u64, View>,
}

impl TerminalPane {
    pub(crate) fn focused(&self, window: &Window) -> bool {
        self.views.values().any(|v| v.focus.is_focused(window))
    }
    /// Applies the input queued since the last frame to `term` and returns the view of it.
    /// `focus` takes keyboard focus for the view (a tab was just shown or clicked).
    pub(crate) fn view(
        &mut self,
        term: &mut Terminal,
        uid: u64,
        font_size: f32,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Deck>,
    ) -> AnyElement {
        let now = Instant::now();
        self.views.retain(|id, v| {
            if *id == uid || now.duration_since(v.last_used) < IDLE_DROP {
                return true;
            }
            for (_, image) in v.shared.borrow_mut().textures.drain() {
                let _ = window.drop_image(image);
            }
            false
        });
        let entity = cx.entity_id();
        let view = self.views.entry(uid).or_insert_with(|| View::new(cx));
        view.last_used = now;
        if focus {
            window.focus(&view.focus, cx);
        }
        let focused = view.focus.is_focused(window);
        term.set_focused(focused);

        let shared = view.shared.clone();
        let mut st = shared.borrow_mut();
        if focused != st.focused {
            st.focused = focused;
            st.blink_epoch = now;
        }
        if std::mem::take(&mut st.menu_close) {
            view.menu = None;
        }

        let scale = window.scale_factor();
        let cached = st
            .metrics
            .clone()
            .filter(|m| m.size == font_size && m.scale == scale);
        let m = cached.unwrap_or_else(|| {
            let m = Rc::new(measure(window, font_size, scale));
            st.metrics = Some(m.clone());
            st.rows.clear();
            st.glyphs.clear();
            m
        });
        // The grid the last paint measured; the first frame has none yet.
        if let Some((cols, rows)) = st.wanted() {
            term.native_resize(cols, rows, m.cell_w_px as u16, m.cell_h_px as u16);
            st.applied = Some((cols, rows));
        }

        // Keys, text and IME, in arrival order, through the terminal's own hold-aware path.
        if !st.keys.is_empty() || st.mods_dirty {
            let mut queued = std::mem::take(&mut st.keys);
            let events: Vec<_> = queued.iter().map(Queued::event).collect();
            view.keyboard.route(term, &events, st.mods);
            drop(events);
            queued.clear();
            st.keys = queued;
            st.mods_dirty = false;
        }

        let mut open = None;
        let mut queue = std::mem::take(&mut st.pointer);
        for event in &queue {
            match event {
                Ptr::Down {
                    pos,
                    button,
                    mods,
                    clicks,
                } => {
                    let Some((hit, _)) = st.locate(*pos) else {
                        continue;
                    };
                    if let Some(url) = view.pointer.press(term, *button, *mods, hit, *clicks) {
                        open = Some(url);
                    }
                    view.menu = (*button == MouseButton::Right).then(|| Menu {
                        pos: *pos,
                        link: view.pointer.menu_link().map(str::to_owned),
                    });
                    st.drag = None;
                }
                Ptr::Up { pos, button, mods } => {
                    if let Some((hit, _)) = st.locate(*pos) {
                        view.pointer.release(term, *button, *mods, hit);
                    }
                    st.drag = None;
                }
                Ptr::Move { pos, mods } => {
                    if let Some((hit, edge)) = st.locate(*pos) {
                        st.drag = Some((hit, edge));
                        let over = st.bounds.contains(pos);
                        view.pointer.motion(term, *mods, hit, edge, over);
                    }
                }
                Ptr::Wheel { pos, lines, mods } => {
                    if let Some((hit, _)) = st.locate(*pos) {
                        view.pointer.wheel(term, *lines, *mods, hit);
                    }
                }
            }
        }
        queue.clear();
        st.pointer = queue;
        if let Some(url) = open
            && openable(&url)
        {
            cx.open_url(&url);
        }

        // A selection drag resting outside the view keeps scrolling.
        if view.pointer.selecting()
            && let Some((hit, edge)) = st.drag.filter(|(_, e)| *e != Edge::Inside)
        {
            if view.last_scroll.elapsed() >= DRAG_SCROLL_EVERY {
                view.last_scroll = now;
                view.pointer.motion(term, st.mods, hit, edge, true);
            }
            window.request_animation_frame();
        }

        // What to draw.
        st.snap.capture(term);
        {
            let state = &mut *st;
            state
                .snap
                .images(term, [m.cell_w_px, m.cell_h_px], &mut state.images);
            state.textures.retain(|key, img| {
                if state.images.iter().any(|r| r.key == *key) {
                    return true;
                }
                let _ = window.drop_image(img.clone());
                false
            });
            for run in &state.images {
                state.textures.entry(run.key).or_insert_with(|| {
                    let [width, height] = run.size();
                    // Each decoded pixel supplies exactly four bytes.
                    let data = image::RgbaImage::from_raw(width as u32, height as u32, run.bgra())
                        .expect("one BGRA quadruple per pixel");
                    std::sync::Arc::new(gpui::RenderImage::new(vec![image::Frame::new(data)]))
                });
            }
        }
        if term.preedit() != st.preedit {
            st.preedit.clear();
            st.preedit.push_str(term.preedit());
        }
        match (term.native_banner(), &mut st.banner) {
            (Some(text), Some(old)) => {
                if text != old {
                    old.clear();
                    old.push_str(text);
                }
            }
            (text, banner) => *banner = text.map(str::to_owned),
        }
        st.hover = native::Hover::default();
        if st.mods.ctrl
            && let Some(pos) = st.hover_pos
            && let Some((hit, _)) = st.locate(pos)
        {
            st.hover = native::hover(term, &st.snap, hit);
        }

        // Cursor blink: own timer, repaint only while focused and blinking.
        let blinking = focused && st.snap.blinking() && st.snap.cursor().is_some();
        st.cursor_visible = true;
        if blinking {
            let elapsed = st.blink_epoch.elapsed().as_millis();
            let half = BLINK_HALF_PERIOD.as_millis();
            st.cursor_visible = (elapsed / half).is_multiple_of(2);
            let due = st.blink_epoch + BLINK_HALF_PERIOD * (elapsed / half + 1) as u32;
            if view.blink_due != Some(due) {
                view.blink_due = Some(due);
                view.blink_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(due.saturating_duration_since(Instant::now()))
                        .await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                }));
            }
        } else {
            view.blink_due = None;
            view.blink_task = None;
        }

        st.menu_open = view.menu.is_some();
        let has_selection = view.menu.is_some() && term.has_selection();
        drop(st);

        let mut root = div()
            .id(("terminal", uid))
            .relative()
            .flex()
            .flex_1()
            .size_full()
            .min_w_0()
            .min_h_0()
            .drag_over::<ExternalPaths>(|style, _, _, _| {
                style
                    .border_1()
                    .border_color(crate::chrome::ink(crate::chrome::BLUE))
            })
            .on_drop(cx.listener(move |deck, paths: &ExternalPaths, w, cx| {
                deck.drop_paths(uid, paths, w, cx);
            }))
            .child(GridElement {
                state: shared,
                focus: view.focus.clone(),
                view: entity,
            });
        if let Some(menu) = &view.menu {
            root = root.child(menu::render(uid, menu, has_selection, cx));
        }
        root.into_any_element()
    }

    fn close_menu(&mut self, uid: u64) {
        if let Some(view) = self.views.get_mut(&uid) {
            view.menu = None;
        }
    }

    /// A menu entry was chosen; `term` is the tab's terminal while it is still shown.
    fn pick(
        &mut self,
        uid: u64,
        pick: Pick,
        term: Option<&mut Terminal>,
        window: &mut Window,
        cx: &mut Context<Deck>,
    ) {
        if let Some(view) = self.views.get_mut(&uid) {
            view.menu = None;
            window.focus(&view.focus, cx);
        }
        if let Some(term) = term {
            match &pick {
                Pick::Copy => {
                    term.copy_selection();
                }
                // The click lands while the desktop's modal hold may still be up: that hold
                // ends first, a hold the gateway publishes for an injected command stays.
                Pick::Paste => {
                    term.hold_input_until(Instant::now());
                    term.paste_clipboard();
                }
                Pick::SelectAll => term.select_all(),
                Pick::OpenLink(_) | Pick::CopyLink(_) => {}
            }
        }
        match pick {
            Pick::OpenLink(url) if openable(&url) => cx.open_url(&url),
            Pick::CopyLink(url) => cx.write_to_clipboard(ClipboardItem::new_string(url)),
            _ => {}
        }
        cx.notify();
    }
}
