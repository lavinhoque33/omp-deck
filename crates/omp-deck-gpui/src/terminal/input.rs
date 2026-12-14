//! GPUI input into the view's queue: key listeners, pointer listeners and the window's text
//! input (IME). Nothing here touches the terminal.

use std::{ops::Range, time::Instant};

use deck_term::input::{Mods, MouseButton as TermButton};
use gpui::{
    App, Bounds, DispatchPhase, EntityId, FocusHandle, Hitbox, InputHandler, KeyDownEvent,
    KeyUpEvent, Modifiers, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, ScrollDelta, ScrollEvent, UTF16Selection, Window,
};

use super::state::{Ptr, Queued, Shared};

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

/// Key and pointer listeners of one painted view.
pub(super) fn listen(
    state: &Shared,
    view: EntityId,
    focus: &FocusHandle,
    hitbox: &Hitbox,
    window: &mut Window,
) {
    let s = state.clone();
    window.on_key_event(move |event: &KeyDownEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let k = &event.keystroke;
        // The platform key belongs to the app, never to the program in the terminal.
        if k.modifiers.platform {
            return;
        }
        let mut st = s.borrow_mut();
        st.mods = mods_of(&k.modifiers);
        if st.menu_open && k.key == "escape" {
            st.menu_close = true;
        } else {
            // AltGr (Windows) reports Ctrl+Alt with the character it types.
            let typed = event.prefer_character_input && k.key_char.is_some();
            let mut mods = st.mods;
            if typed {
                mods.ctrl = false;
                mods.alt = false;
            }
            // A finished compose sequence arrives as a key: its preedit is over.
            if k.key_char.is_some() && st.marked.take().is_some() {
                st.keys.push(Queued::Preedit(String::new()));
            }
            st.keys.push(Queued::Key {
                name: k.key.clone(),
                pressed: true,
                repeat: event.is_held,
                mods,
                text: k.key_char.clone(),
            });
            st.blink_epoch = Instant::now();
        }
        drop(st);
        cx.stop_propagation();
        cx.notify(view);
    });

    let s = state.clone();
    window.on_key_event(move |event: &KeyUpEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let k = &event.keystroke;
        if k.modifiers.platform {
            return;
        }
        let mut st = s.borrow_mut();
        let mods = mods_of(&k.modifiers);
        st.mods = mods;
        if !st.menu_open || k.key != "escape" {
            st.keys.push(Queued::Key {
                name: k.key.clone(),
                pressed: false,
                repeat: false,
                mods,
                text: None,
            });
        }
        drop(st);
        cx.stop_propagation();
        cx.notify(view);
    });

    let s = state.clone();
    window.on_modifiers_changed(move |event, _, cx| {
        let now = mods_of(&event.modifiers);
        let mut st = s.borrow_mut();
        if st.mods != now {
            st.mods = now;
            st.mods_dirty = true;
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
        focus.focus(window, cx);
        // Moves and the release belong to this press wherever the pointer goes.
        window.capture_pointer(hb.id);
        let mut st = s.borrow_mut();
        let mods = mods_of(&event.modifiers);
        st.mods = mods;
        st.down = true;
        st.blink_epoch = Instant::now();
        st.pointer.push(Ptr::Down {
            pos: event.position,
            button: b,
            mods,
            clicks: event.click_count,
        });
        drop(st);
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
        if !st.down {
            return;
        }
        let mods = mods_of(&event.modifiers);
        st.mods = mods;
        st.down = false;
        st.pointer.push(Ptr::Up {
            pos: event.position,
            button: b,
            mods,
        });
        drop(st);
        cx.notify(view);
    });

    let (s, hb) = (state.clone(), hitbox.clone());
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let mut st = s.borrow_mut();
        let held = st.down;
        // Another drag (a tab, files of another application) is not ours.
        if cx.has_active_drag() && !held {
            return;
        }
        let over = hb.is_hovered(window);
        if !held && !over {
            // Left the view: the hover underline and cursor go with it.
            if st.hover_pos.take().is_some() {
                drop(st);
                cx.notify(view);
            }
            return;
        }
        let mods = mods_of(&event.modifiers);
        st.mods = mods;
        st.hover_pos = over.then_some(event.position);
        match st.pointer.last_mut() {
            Some(Ptr::Move { pos, mods: m }) => {
                *pos = event.position;
                *m = mods;
            }
            _ => st.pointer.push(Ptr::Move {
                pos: event.position,
                mods,
            }),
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
        if !st.down && st.hover_pos.take().is_some() {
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
        if !st.bounds.contains(&event.position) {
            return;
        }
        let lines = match event.delta {
            ScrollDelta::Lines(l) => l.y,
            ScrollDelta::Pixels(p) => match &st.metrics {
                Some(m) => f32::from(p.y) / f32::from(m.cell_h),
                None => return,
            },
        };
        let mods = mods_of(&event.modifiers);
        st.mods = mods;
        st.pointer.push(Ptr::Wheel {
            pos: event.position,
            lines,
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

/// Text that is a side effect of a command or a special key is no text (like egui-winit).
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
    pub view: EntityId,
}

impl InputHandler for TextInput {
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut App,
    ) -> Option<UTF16Selection> {
        let at = self.state.borrow().marked.unwrap_or(0);
        Some(UTF16Selection {
            range: at..at,
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, _: &mut Window, _: &mut App) -> Option<Range<usize>> {
        self.state.borrow().marked.map(|len| 0..len)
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
        _: &mut Window,
        cx: &mut App,
    ) {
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
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) {
        {
            let mut st = self.state.borrow_mut();
            st.marked = (!new_text.is_empty()).then(|| utf16_len(new_text));
            st.keys.push(Queued::Preedit(new_text.to_owned()));
        }
        cx.notify(self.view);
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut App) {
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
        _: &mut Window,
        _: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.state.borrow().cursor_bounds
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

    fn accepts_text_input(&mut self, _: &mut Window, _: &mut App) -> bool {
        true
    }
}
