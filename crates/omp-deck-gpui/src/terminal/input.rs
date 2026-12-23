//! GPUI input into the view's queue: key listeners, pointer listeners and the window's text
//! input (IME). Nothing here touches the terminal.

use std::{ops::Range, time::Instant};

use deck_term::input::{Mods, MouseButton as TermButton};
use gpui::{
    App, Bounds, DispatchPhase, EntityId, FocusHandle, Hitbox, InputHandler, KeyDownEvent,
    KeyUpEvent, Modifiers, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, ScrollDelta, ScrollEvent, ScrollSource, UTF16Selection, Window,
};

use super::state::{HeldKey, Marked, Ptr, Queued, Shared, State};

pub(super) fn mods_of(m: &Modifiers) -> Mods {
    Mods {
        shift: m.shift,
        alt: m.alt,
        ctrl: m.control,
    }
}

fn button(b: MouseButton) -> Option<TermButton> {
    match b {
        MouseButton::Left => Some(TermButton::Left),
        MouseButton::Middle => Some(TermButton::Middle),
        MouseButton::Right => Some(TermButton::Right),
        MouseButton::Navigate(_) => None,
    }
}

/// GPUI exposes a layout key, not a scan code. XKB also folds Shift into symbols.
/// Recover the US punctuation base as a fallback for modified keys, while
/// retaining the layout symbol and typed text separately.
pub(crate) fn punctuation_base(key: &str) -> Option<&'static str> {
    Some(match key {
        "~" => "`",
        "!" => "1",
        "@" => "2",
        "#" => "3",
        "$" => "4",
        "%" => "5",
        "^" => "6",
        "&" => "7",
        "*" => "8",
        "(" => "9",
        ")" => "0",
        "_" => "-",
        "+" => "=",
        "{" => "[",
        "}" => "]",
        "|" => "\\",
        ":" => ";",
        "\"" => "'",
        "<" => ",",
        ">" => ".",
        "?" => "/",
        _ => return None,
    })
}

fn key_matches(held: &HeldKey, name: &str, physical: Option<&str>) -> bool {
    held.name == name || held.physical.unwrap_or(&held.name) == physical.unwrap_or(name)
}

fn key_mods(window: &Window, event: &Modifiers) -> Mods {
    let mut mods = mods_of(event);
    // The window tracks the actual modifier state independently of XKB's keybinding spelling.
    mods.shift |= window.modifiers().shift;
    mods
}

fn without_altgr(mut mods: Mods, altgr: bool) -> Mods {
    if altgr {
        mods.ctrl = false;
        mods.alt = false;
    }
    mods
}

pub(super) fn keyboard_mods(st: &State) -> Mods {
    without_altgr(st.mods, st.altgr)
}

fn update_key_mods(st: &mut State, mods: Mods) {
    st.mods = mods;
    st.altgr &= mods.ctrl && mods.alt;
}

/// On Windows GPUI's line deltas already include the OS preference. Undo that
/// scaling for mouse reports, while honoring the preference for local scrolling.
#[cfg(target_os = "windows")]
fn lines_per_detent(shift: bool) -> f32 {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, out: *mut u32, flags: u32) -> i32;
    }
    const SPI_GETWHEELSCROLLLINES: u32 = 0x0068;
    const SPI_GETWHEELSCROLLCHARS: u32 = 0x006c;
    let action = if shift {
        SPI_GETWHEELSCROLLCHARS
    } else {
        SPI_GETWHEELSCROLLLINES
    };
    let mut value = 3;
    // SAFETY: Both query actions write a UINT to the valid out pointer.
    unsafe { SystemParametersInfoW(action, 0, &mut value, 0) };
    value as f32
}

#[cfg(not(target_os = "windows"))]
fn lines_per_detent(_: bool) -> f32 {
    3.0
}

fn vertical_delta(x: f32, y: f32, shifted_pointer: bool) -> f32 {
    // GPUI presents Shift+vertical wheels and trackpad axes as horizontal on the
    // native backends. Only undo it with Shift, and never for touchscreen pans.
    if y == 0.0 && shifted_pointer { x } else { y }
}

fn normalize_wheel(event: &ScrollEvent, st: &State) -> Option<(f32, f32)> {
    let shifted_pointer = event.modifiers.shift && event.source == ScrollSource::Pointer;
    let (lines, detents) = match event.delta {
        ScrollDelta::Lines(delta) => {
            let raw = vertical_delta(delta.x, delta.y, shifted_pointer);
            let per_detent = lines_per_detent(shifted_pointer);
            if raw == 0.0 || per_detent == 0.0 {
                return None;
            }
            let detents = raw / per_detent;
            // Shift+vertical was scaled by the horizontal character preference
            // on Windows. Use the vertical preference for terminal history.
            let vertical = if cfg!(target_os = "windows") && shifted_pointer {
                lines_per_detent(false)
            } else {
                per_detent
            };
            // WHEEL_PAGESCROLL is reported as UINT_MAX lines by GPUI.
            let lines = if vertical == u32::MAX as f32 {
                detents * st.snap.rows().max(1) as f32
            } else if vertical == per_detent {
                raw
            } else {
                detents * vertical
            };
            (lines, detents)
        }
        ScrollDelta::Pixels(delta) => {
            let height = f32::from(st.metrics.as_ref()?.cell_h);
            let lines =
                vertical_delta(f32::from(delta.x), f32::from(delta.y), shifted_pointer) / height;
            (lines, lines / 3.0)
        }
    };
    ((lines != 0.0 || detents != 0.0) && lines.is_finite() && detents.is_finite())
        .then_some((lines, detents))
}

/// Key and pointer listeners of one painted view.
pub(super) fn listen(
    state: &Shared,
    view: EntityId,
    focus: &FocusHandle,
    hitbox: &Hitbox,
    window: &mut Window,
) {
    let s = state.clone();
    window.on_key_event(move |event: &KeyDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let k = &event.keystroke;
        let mut st = s.borrow_mut();
        if st.menu_open || crate::context_menu::keyboard_open(k) {
            window.prevent_default();
            cx.stop_propagation();
            if !st.menu_open && !event.is_held {
                let pos = st
                    .candidate_bounds
                    .map_or_else(|| st.bounds.center(), |b| b.center());
                if let Some((hit, _)) = st.locate(pos) {
                    st.menu_open = true;
                    st.pointer.push(Ptr::Down {
                        hit,
                        pos,
                        button: TermButton::Right,
                        mods: mods_of(&k.modifiers),
                        clicks: 1,
                    });
                    drop(st);
                    cx.notify(view);
                }
            }
            return;
        }
        // The platform key belongs to the app, never to the program in the terminal.
        if k.modifiers.platform {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
        if !st.input_enabled {
            return;
        }
        let mut mods = key_mods(window, &k.modifiers);
        let base = punctuation_base(&k.key);
        // If the platform reported a folded, modified symbol but not its Shift
        // state or any text, the punctuation itself is the remaining base-key hint.
        mods.shift |= base.is_some() && (mods.ctrl || mods.alt) && k.key_char.is_none();
        let physical = base.filter(|_| mods.shift);
        let held = st
            .held_keys
            .iter()
            .position(|held| key_matches(held, &k.key, physical));
        let altgr = if event.is_held {
            let Some(i) = held else { return };
            st.held_keys[i].altgr
        } else {
            event.prefer_character_input && mods.ctrl && mods.alt && k.key_char.is_some()
        };
        if !event.is_held {
            let held_key = HeldKey {
                name: k.key.clone(),
                physical,
                altgr,
            };
            if let Some(i) = held {
                st.held_keys[i] = held_key;
            } else {
                st.held_keys.push(held_key);
            }
        }
        update_key_mods(&mut st, mods);
        st.altgr |= altgr;
        // A finished compose sequence arrives as a key: its preedit is over.
        if k.key_char.is_some() && st.marked.take().is_some() {
            st.keys.push(Queued::Preedit(String::new()));
        }
        st.keys.push(Queued::Key {
            name: k.key.clone(),
            physical,
            pressed: true,
            repeat: event.is_held,
            mods: without_altgr(mods, altgr),
            text: k.key_char.clone(),
        });
        st.blink_epoch = Instant::now();
        drop(st);
        cx.notify(view);
    });

    let s = state.clone();
    window.on_key_event(move |event: &KeyUpEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let k = &event.keystroke;
        let mut st = s.borrow_mut();
        if st.menu_open {
            cx.stop_propagation();
            return;
        }
        let mods = key_mods(window, &k.modifiers);
        update_key_mods(&mut st, mods);
        let physical = punctuation_base(&k.key);
        // Do not leak releases from menu keys, a previous focus owner, or an
        // app shortcut whose press never reached the terminal.
        if let Some(i) = st
            .held_keys
            .iter()
            .position(|held| key_matches(held, &k.key, physical))
        {
            let held = st.held_keys.swap_remove(i);
            if st.input_enabled {
                st.keys.push(Queued::Key {
                    name: held.name,
                    physical: held.physical,
                    pressed: false,
                    repeat: false,
                    mods: without_altgr(mods, held.altgr),
                    text: None,
                });
            }
        } else if k.modifiers.platform {
            return;
        }
        drop(st);
        cx.stop_propagation();
        cx.notify(view);
    });

    let s = state.clone();
    window.on_modifiers_changed(move |event, _, cx| {
        let now = mods_of(&event.modifiers);
        let mut st = s.borrow_mut();
        if !st.menu_open && st.mods != now {
            update_key_mods(&mut st, now);
            st.mods_dirty = st.input_enabled;
            drop(st);
            cx.notify(view);
        }
    });

    let (s, hb, focus) = (state.clone(), hitbox.clone(), focus.clone());
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble || !hb.is_hovered(window) {
            return;
        }
        let Some(b) = button(event.button) else {
            return;
        };
        let mut st = s.borrow_mut();
        let Some((hit, _)) = st.locate(event.position) else {
            return;
        };
        if st.menu_open || (st.down.is_some() && b != TermButton::Right) {
            return;
        }
        if b == TermButton::Right {
            st.menu_open = true;
        } else {
            // Moves and the release belong to this press wherever the pointer goes.
            window.capture_pointer(hb.id);
            st.down = Some((b, hb.id));
        }
        let mods = mods_of(&event.modifiers);
        update_key_mods(&mut st, mods);
        st.blink_epoch = Instant::now();
        st.pointer.push(Ptr::Down {
            hit,
            pos: event.position,
            button: b,
            mods,
            clicks: event.click_count,
        });
        drop(st);
        focus.focus(window, cx);
        // The grid is a custom element. Don't let a focusable ancestor take
        // the same mouse press as a request to focus the workspace.
        window.prevent_default();
        cx.notify(view);
    });

    let s = state.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let Some(b) = button(event.button) else {
            return;
        };
        let mut st = s.borrow_mut();
        if !st.down.is_some_and(|(button, _)| button == b) {
            return;
        }
        let mods = mods_of(&event.modifiers);
        update_key_mods(&mut st, mods);
        st.down = None;
        if let Some((hit, _)) = st.locate(event.position) {
            st.pointer.push(Ptr::Up {
                hit,
                button: b,
                mods,
            });
        }
        drop(st);
        cx.notify(view);
    });

    let (s, hb) = (state.clone(), hitbox.clone());
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let mut st = s.borrow_mut();
        if st.menu_open {
            return;
        }
        let held = st.down.is_some();
        // Another drag (a tab, files of another application) is not ours.
        if cx.has_active_drag() && !held {
            return;
        }
        let over = hb.is_hovered(window) && st.bounds.contains(&event.position);
        if !held && !over {
            // Left the view: the hover underline and cursor go with it.
            if st.hover_pos.take().is_some() {
                drop(st);
                cx.notify(view);
            }
            return;
        }
        let Some((hit, edge)) = st.locate(event.position) else {
            return;
        };
        let mods = mods_of(&event.modifiers);
        update_key_mods(&mut st, mods);
        st.hover_pos = over.then_some(event.position);
        let motion = Ptr::Move {
            hit,
            edge,
            over,
            mods,
        };
        match st.pointer.last_mut() {
            Some(last @ Ptr::Move { .. }) => *last = motion,
            _ => st.pointer.push(motion),
        }
        drop(st);
        cx.notify(view);
    });

    let s = state.clone();
    window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let mut st = s.borrow_mut();
        if st.down.is_none() && st.hover_pos.take().is_some() {
            drop(st);
            cx.notify(view);
        }
    });

    let (s, hb) = (state.clone(), hitbox.clone());
    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble || !hb.should_handle_scroll(window) {
            return;
        }
        let mut st = s.borrow_mut();
        if st.menu_open || !st.bounds.contains(&event.position) {
            return;
        }
        let Some((lines, detents)) = normalize_wheel(event, &st) else {
            return;
        };
        let Some((hit, _)) = st.locate(event.position) else {
            return;
        };
        let mods = mods_of(&event.modifiers);
        update_key_mods(&mut st, mods);
        st.pointer.push(Ptr::Wheel {
            hit,
            lines,
            detents,
            mods,
        });
        drop(st);
        cx.stop_propagation();
        cx.notify(view);
    });
}

/// UTF-16 length of `text`.
fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Text that is a side effect of a command or a special key must not be inserted twice.
fn printable(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|c| {
            let private = ('\u{e000}'..='\u{f8ff}').contains(&c)
                || ('\u{f0000}'..='\u{ffffd}').contains(&c)
                || ('\u{100000}'..='\u{10fffd}').contains(&c);
            !private && !c.is_ascii_control()
        })
}

/// The window's text input while the terminal has focus: IME compositions and text that did
/// not arrive as a key. Typed keys are consumed by the key listener first.
pub(super) struct TextInput {
    pub state: Shared,
    pub bounds: Bounds<Pixels>,
    pub focus: FocusHandle,
    pub view: EntityId,
}

impl TextInput {
    fn enabled(&self, window: &Window) -> bool {
        let st = self.state.borrow();
        st.input_enabled
            && !st.menu_open
            && window.is_window_active()
            && self.focus.is_focused(window)
    }
}

impl InputHandler for TextInput {
    fn selected_text_range(
        &mut self,
        _: bool,
        window: &mut Window,
        _: &mut App,
    ) -> Option<UTF16Selection> {
        self.enabled(window).then(|| UTF16Selection {
            range: self
                .state
                .borrow()
                .marked
                .as_ref()
                .map_or(0..0, |m| m.selection.clone()),
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, window: &mut Window, _: &mut App) -> Option<Range<usize>> {
        if !self.enabled(window) {
            return None;
        }
        self.state.borrow().marked.as_ref().map(|m| 0..m.len)
    }

    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<String> {
        // The terminal's text is not an editable document.
        None
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.enabled(window) {
            return;
        }
        {
            let mut st = self.state.borrow_mut();
            let composing = st.marked.take().is_some() || range.is_some();
            if composing {
                st.keys.push(if text.is_empty() {
                    Queued::Preedit(String::new())
                } else {
                    Queued::Commit(text.to_owned())
                });
            } else if printable(text) {
                st.keys.push(Queued::Text(text.to_owned()));
            } else {
                return;
            }
            st.blink_epoch = Instant::now();
        }
        cx.notify(self.view);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        new_text: &str,
        selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.enabled(window) {
            return;
        }
        {
            let mut st = self.state.borrow_mut();
            let len = utf16_len(new_text);
            st.marked = (len != 0).then(|| {
                let selected = selected_range.unwrap_or(len..len);
                Marked {
                    len,
                    selection: selected.start.min(len)..selected.end.min(len),
                }
            });
            st.keys.push(Queued::Preedit(new_text.to_owned()));
        }
        cx.notify(self.view);
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        if !self.enabled(window) {
            return;
        }
        {
            let mut st = self.state.borrow_mut();
            if st.marked.take().is_none() {
                return;
            }
            st.keys.push(Queued::Preedit(String::new()));
        }
        cx.notify(self.view);
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        window: &mut Window,
        _: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.enabled(window)
            .then(|| self.state.borrow().candidate_bounds.unwrap_or(self.bounds))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        None
    }

    fn element_bounds(&mut self, _: &mut Window, _: &mut App) -> Option<Bounds<Pixels>> {
        Some(self.bounds)
    }

    fn accepts_text_input(&mut self, window: &mut Window, _: &mut App) -> bool {
        self.enabled(window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smooth_wheel_preserves_partial_lines_and_respects_the_shift_fold() {
        let mut st = State::new();
        st.metrics = Some(std::rc::Rc::new(super::super::state::Metrics {
            size: 12.,
            scale: 1.,
            cell_w_px: 8.,
            cell_h_px: 12.,
            cell_w: gpui::px(8.),
            cell_h: gpui::px(12.),
            fonts: std::array::from_fn(|_| gpui::font("JetBrains Mono")),
        }));
        let mut event = ScrollEvent {
            delta: ScrollDelta::Pixels(gpui::point(gpui::px(-6.), gpui::px(0.))),
            ..Default::default()
        };
        assert_eq!(normalize_wheel(&event, &st), None);
        event.modifiers.shift = true;
        assert_eq!(normalize_wheel(&event, &st), Some((-0.5, -0.5 / 3.)));
        event.source = ScrollSource::Touch;
        assert_eq!(normalize_wheel(&event, &st), None);
    }

    #[test]
    fn shifted_symbol_release_matches_even_after_shift_is_released() {
        let held = HeldKey {
            name: "^".into(),
            physical: punctuation_base("^"),
            altgr: false,
        };
        assert!(key_matches(&held, "6", punctuation_base("6")));
        assert!(!key_matches(&held, "7", punctuation_base("7")));
    }
}
