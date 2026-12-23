//! The native terminal view over the desktop's own [`Terminal`] (the gateway frontend): a GPUI
//! grid with keyboard, IME, pointer, selection, links and a context menu.
//!
//! Everything about the terminal itself stays in deck-term: [`native::Snapshot`] captures what
//! to draw, [`native::Keyboard`] and [`native::Pointer`] apply input through its encoders
//! and input holds, and the terminal keeps its own link to the owner. This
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
    input::{Mods, MouseButton},
    native::{self, Edge, KeyEvent},
};
use gpui::{
    AnyElement, ClipboardItem, Context, ExternalPaths, FocusHandle, Font, FontFeatures, FontStyle,
    FontWeight, SharedString, Task, Window, div, prelude::*, px,
};

use crate::{
    Deck,
    chrome::{BLUE, GOLD, INK, LINE, MUTED, PANEL, SELECT, button, ink as rgb},
    context_menu::Popup,
};
use grid::GridElement;
pub(crate) use input::punctuation_base;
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

fn release_keys(term: &mut Terminal, keyboard: &mut native::Keyboard, st: &mut State) {
    if !st.input_enabled && st.marked.is_none() && st.held_keys.is_empty() {
        return;
    }
    let mut events = Vec::with_capacity(st.held_keys.len() + 1);
    if term.accepts_input() && !term.is_exited() {
        events.extend(st.held_keys.iter().map(|k| KeyEvent::Key {
            name: &k.name,
            physical: k.physical,
            pressed: false,
            repeat: false,
            mods: Mods::NONE,
            text: None,
        }));
    }
    events.push(KeyEvent::Preedit(""));
    keyboard.route(term, &events, Mods::NONE);
    st.held_keys.clear();
    st.input_enabled = false;
    st.altgr = false;
    st.marked = None;
}

/// The terminal views of the shown tabs, by tab uid.
#[derive(Default)]
pub(crate) struct TerminalPane {
    views: HashMap<u64, View>,
}

impl TerminalPane {
    pub(super) fn blur(&mut self, uid: u64, desktop: &mut desktop::Desktop, w: &mut Window) {
        desktop.blur_terminal(uid, |term| {
            let Some(v) = self.views.get_mut(&uid) else {
                return;
            };
            let mut st = v.shared.borrow_mut();
            v.pointer.cancel(term);
            st.cancel_drag(w);
            st.keys.clear();
            st.pointer.clear();
            st.focused = false;
            v.menu = None;
            st.menu_open = false;
            v.blink_task = None;
            v.blink_due = None;
            release_keys(term, &mut v.keyboard, &mut st);
        });
    }

    pub(super) fn sweep(&mut self, desktop: &mut desktop::Desktop, w: &mut Window, hidden: bool) {
        let now = Instant::now();
        let mut next = None;
        self.views.retain(|uid, v| {
            if !hidden
                && (desktop.active() == Some(*uid)
                    || desktop.split().is_some_and(|s| s.slot_of(*uid).is_some())
                    || desktop.shell_on_screen() == Some(Some(*uid)))
                && desktop.tsp(*uid).is_none_or(|handle| !handle.live())
            {
                return true;
            }
            let age = now.duration_since(v.last_used);
            if age < IDLE_DROP {
                next = Some(next.map_or(IDLE_DROP - age, |other: Duration| {
                    other.min(IDLE_DROP - age)
                }));
                return true;
            }
            for (_, image) in v.shared.borrow_mut().textures.drain() {
                let _ = w.drop_image(image);
            }
            false
        });
        if let Some(delay) = next {
            desktop.wake_after(delay);
        }
    }

    /// Whether a tab's terminal has the keyboard (a shell's is not one).
    pub(crate) fn focused(&self, window: &Window) -> bool {
        self.views.iter().any(|(uid, v)| {
            !desktop::is_shell_view(*uid)
                && (v.focus.is_focused(window)
                    || v.menu
                        .as_ref()
                        .is_some_and(|menu| menu.popup.is_focused(window)))
        })
    }

    /// Fills in the text to mark in a view just drawn with [`TerminalPane::view`].
    pub(crate) fn mark(&self, uid: u64, fill: impl FnOnce(&mut Vec<deck_term::Span>)) {
        if let Some(v) = self.views.get(&uid) {
            fill(&mut v.shared.borrow_mut().marks);
        }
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
        let entity = cx.entity_id();
        let view = self.views.entry(uid).or_insert_with(|| View::new(cx));
        view.last_used = now;
        let active = window.is_window_active();
        if view
            .menu
            .as_ref()
            .is_some_and(|menu| !active || !menu.popup.is_focused(window))
            && let Some(menu) = view.menu.take()
        {
            view.shared.borrow_mut().menu_open = false;
            menu.popup.restore_focus(window, cx);
        }
        if focus && view.menu.is_none() {
            window.focus(&view.focus, cx);
        }
        let mut focused = active && view.focus.is_focused(window);
        term.set_focused(focused);
        let writable = term.accepts_input() && !term.is_exited();

        let shared = view.shared.clone();
        let mut st = shared.borrow_mut();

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
        if writable && focused && (!st.keys.is_empty() || st.mods_dirty || !st.input_enabled) {
            let mods = if st.input_enabled {
                input::keyboard_mods(&st)
            } else {
                input::mods_of(&window.modifiers())
            };
            let events: Vec<_> = st.keys.iter().map(Queued::event).collect();
            view.keyboard.route(term, &events, mods);
        }
        st.keys.clear();
        st.mods_dirty = false;

        // A closed window or a different focus owner can end a gesture without a mouse-up.
        if (st.focused && !focused) || (!active && st.down.is_some()) {
            view.pointer.cancel(term);
            st.cancel_drag(window);
            st.hover_pos = None;
            st.pointer.retain(|e| matches!(e, Ptr::Wheel { .. }));
        }
        if !active {
            st.pointer.clear();
        }
        let mut open_menu = None;
        let mut queue = std::mem::take(&mut st.pointer);
        for event in queue.drain(..) {
            match event {
                Ptr::Down {
                    hit,
                    pos,
                    button,
                    mods,
                    clicks,
                } => {
                    if button == MouseButton::Right {
                        view.pointer.cancel(term);
                        st.cancel_drag(window);
                    }
                    if let Some(url) = view.pointer.press(term, button, mods, hit, clicks)
                        && openable(&url)
                    {
                        cx.defer_in(window, move |deck, _, cx| {
                            deck.desktop.open_terminal_link(&url);
                            cx.notify();
                        });
                    }
                    if button == MouseButton::Right {
                        open_menu = Some(pos);
                        focused = false;
                    }
                    st.drag = None;
                }
                Ptr::Up { hit, button, mods } => {
                    view.pointer.release(term, button, mods, hit);
                    st.drag = None;
                }
                Ptr::Move {
                    hit,
                    edge,
                    over,
                    mods,
                } => {
                    st.drag = st.down.is_some().then_some((hit, edge));
                    view.pointer.motion(term, mods, hit, edge, over);
                }
                Ptr::Wheel {
                    hit,
                    lines,
                    detents,
                    mods,
                } => {
                    view.pointer.wheel(term, lines, detents, mods, hit);
                }
            }
        }
        st.pointer = queue;
        let input_enabled = writable && focused;
        if !input_enabled {
            release_keys(term, &mut view.keyboard, &mut st);
        }
        st.input_enabled = input_enabled;
        st.menu_open = open_menu.is_some() || view.menu.is_some();
        if focused != st.focused {
            st.focused = focused;
            st.mods = input::mods_of(&window.modifiers());
            st.blink_epoch = now;
            term.set_focused(focused);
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
        st.hover = native::Hover::default();
        if active
            && !st.menu_open
            && st.mods.ctrl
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

        let offset = st.snap.display_offset();
        let history = st.snap.history_size();
        drop(st);

        if let Some(pos) = open_menu {
            let popup = Popup::open(
                pos,
                Some(view.focus.clone()),
                window,
                cx,
                move |deck, _, w, cx| {
                    if deck
                        .terminal
                        .views
                        .get(&uid)
                        .and_then(|v| v.menu.as_ref())
                        .is_some_and(|m| !m.popup.is_focused(w))
                    {
                        deck.terminal.dismiss_menu(uid, w, cx);
                        cx.notify();
                    }
                },
            );
            view.menu = Some(Menu {
                popup,
                link: view.pointer.menu_link().map(str::to_owned),
            });
        }
        let status = term
            .native_banner()
            .map(|s| s.trim_matches(['[', ']']))
            .or_else(|| {
                if term.is_stale() || (!term.is_read_only() && !writable) {
                    Some("Disconnected")
                } else if term.is_read_only() {
                    Some("Read-only")
                } else {
                    None
                }
            })
            // The shell panel says these itself, with the way out.
            .filter(|_| !(desktop::is_shell_view(uid) && (term.is_displaced() || term.is_lost())));

        let mut root = div()
            .id(("terminal", uid))
            .relative()
            .flex()
            .flex_1()
            .size_full()
            .min_w_0()
            .min_h_0()
            .when(writable, |d| {
                d.drag_over::<ExternalPaths>(|s, _, _, _| s.border_1().border_color(rgb(BLUE)))
                    .on_drop(cx.listener(move |deck, paths: &ExternalPaths, w, cx| {
                        deck.drop_paths(uid, paths, w, cx);
                    }))
            })
            .child(GridElement {
                state: shared,
                focus: view.focus.clone(),
                view: entity,
            });
        if offset != 0 || status.is_some() {
            root = root.child(indicators(uid, offset, history, status, cx));
        }
        if let Some(menu) = &view.menu {
            root = root.child(menu.render(term.has_selection(), writable, offset != 0, window, cx));
        }
        root.into_any_element()
    }

    fn dismiss_menu(
        &mut self,
        uid: u64,
        window: &mut Window,
        cx: &mut Context<Deck>,
    ) -> Option<Menu> {
        let view = self.views.get_mut(&uid)?;
        let menu = view.menu.take()?;
        view.shared.borrow_mut().menu_open = false;
        menu.popup.restore_focus(window, cx);
        Some(menu)
    }
}

impl Deck {
    fn shown_terminal(&mut self, uid: u64) -> Option<&mut Terminal> {
        if desktop::is_shell_view(uid) {
            self.desktop.shell_terminal(uid)
        } else if self.desktop.split().is_some() {
            self.desktop.pane_terminal(uid)
        } else {
            self.desktop.terminal_mut(uid)
        }
    }

    fn pick_terminal_menu(
        &mut self,
        pick: Option<Pick>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(uid) = self.terminal.views.iter().find_map(|(&uid, v)| {
            v.menu
                .as_ref()
                .is_some_and(|m| m.popup.is_focused(window))
                .then_some(uid)
        }) else {
            return;
        };
        let Some(menu) = self.terminal.dismiss_menu(uid, window, cx) else {
            return;
        };
        cx.notify();
        let (Some(pick), Some(term)) = (pick, self.shown_terminal(uid)) else {
            return;
        };
        match pick {
            Pick::Copy => {
                term.copy_selection();
            }
            Pick::Paste if term.accepts_input() && !term.is_exited() => term.paste_clipboard(),
            Pick::Paste => {}
            Pick::SelectAll => term.select_all(),
            Pick::ReturnToLive => term.return_to_live(),
            Pick::OpenLink => {
                if let Some(url) = menu.link.filter(|url| openable(url)) {
                    self.desktop.open_terminal_link(&url);
                }
            }
            Pick::CopyLink => {
                if let Some(url) = menu.link {
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                    self.desktop.terminal_link_copied();
                }
            }
        }
    }
}

fn indicators(
    uid: u64,
    offset: usize,
    history: usize,
    status: Option<&str>,
    cx: &Context<Deck>,
) -> gpui::Div {
    let badge = || {
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .shadow_sm()
            .text_size(gpui::rems(0.76))
            .text_color(rgb(MUTED))
    };
    div()
        .absolute()
        .left_2()
        .right_2()
        .bottom_2()
        .flex()
        .flex_wrap()
        .justify_end()
        .items_center()
        .gap_1p5()
        .children(status.map(|text| {
            badge()
                .border_color(rgb(GOLD))
                .text_color(rgb(GOLD))
                .child(text.to_owned())
        }))
        .when(offset != 0, |d| {
            d.child(
                badge()
                    .py_0()
                    .pr_0()
                    .child(format!("{offset} / {history} lines back"))
                    .child(
                        button(("terminal-return-live", uid))
                            .occlude()
                            .px_1p5()
                            .py_1()
                            .rounded_md()
                            .border_color(rgb(BLUE))
                            .bg(rgb(SELECT))
                            .text_color(rgb(INK))
                            .child("Return to live")
                            .on_click(cx.listener(move |deck, _, window, cx| {
                                if let Some(term) = deck.shown_terminal(uid) {
                                    term.return_to_live();
                                    if let Some(view) = deck.terminal.views.get(&uid) {
                                        window.focus(&view.focus, cx);
                                    }
                                    cx.notify();
                                }
                            })),
                    ),
            )
        })
}
