//! The command palette (Ctrl+Shift+K), the quick switcher (Ctrl+Shift+E) and the notification
//! inbox, drawn natively. The rows, their ranking and recents, the gates and what a pick does
//! all come from [`desktop::Desktop`]; this module owns the search box, the highlight, the
//! overlay and the keys.

mod inbox;
mod palette;

use super::{
    Deck, NativeAction,
    controls::command_overlay,
    search::{Changed, Search},
};
use desktop::PaletteRun;
use gpui::{prelude::*, *};
use palette::Palette;

/// What an open overlay shows.
enum View {
    /// The palette or the switcher: the desktop's ranked rows under a search box.
    Palette(Box<Palette>),
    Inbox(std::collections::HashSet<desktop::InboxGroup>),
}

/// The open overlay. `Deck::commands` is `Some` while it is up and then owns the keyboard.
pub(super) struct Commands {
    action: NativeAction,
    view: View,
}

impl Deck {
    /// Opens the overlay for `action` (`Palette`, `Switcher` or `Notifications`); the shortcut or
    /// button of the overlay already up closes it, the other overlay's replaces it.
    pub(super) fn open_commands(&mut self, action: NativeAction, cx: &mut Context<Self>) {
        if self.commands.as_ref().is_some_and(|c| c.action == action) {
            self.close_commands(cx);
            return;
        }
        let view = match action {
            NativeAction::Notifications => View::Inbox(Default::default()),
            _ => {
                // None while a modal holds the keyboard: the shortcut does nothing then either.
                let Some(list) = self.desktop.command_palette(action) else {
                    return;
                };
                let search = cx.new(|cx| Search::new(list.placeholder(), cx));
                cx.subscribe(&search, |d, search, _: &Changed, cx| {
                    let Some(Commands {
                        view: View::Palette(palette),
                        ..
                    }) = &mut d.commands
                    else {
                        return;
                    };
                    if search.entity_id() != palette.search.entity_id() {
                        return;
                    }
                    palette.set_query(search.read(cx).value());
                    d.refresh_palette_preview(cx);
                    cx.notify();
                })
                .detach();
                View::Palette(Box::new(Palette::new(list, search)))
            }
        };
        self.tools = None;
        self.picker = None;
        // The composer must not take the focus back from the search box in the next frame.
        self.request_focus = false;
        self.commands = Some(Commands { action, view });
        self.refresh_palette_preview(cx);
        if let Some(window) = cx.active_window() {
            let deck = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| {
                    // The overlay may have closed or switched before a frame was painted.
                    let Some(deck) = deck.upgrade() else { return };
                    let deck = deck.read(cx);
                    let Some(open) = deck.commands.as_ref().filter(|c| c.action == action) else {
                        return;
                    };
                    match &open.view {
                        View::Palette(palette) => {
                            let search = palette.search.clone();
                            search.update(cx, |s, cx| s.focus(window, cx));
                        }
                        View::Inbox(_) => {
                            // Replacing the palette unmounts its focused input.
                            let workspace = deck.workspace_focus.clone();
                            workspace.focus(window, cx);
                        }
                    }
                });
            });
        }
        cx.notify();
    }

    pub(super) fn close_commands(&mut self, cx: &mut Context<Self>) {
        self.commands = None;
        self.request_focus = true;
        cx.notify();
    }

    /// Every key while the overlay is up (the parent hands them all here, before anything else).
    /// Typing and the search box's own editing keys are left to the search box.
    pub(super) fn command_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.commands else {
            return;
        };
        let k = &event.keystroke;
        if matches!(&open.view, View::Palette(palette) if palette.search.read(cx).composing()) {
            return;
        }
        if let Some(action) = command_overlay(event) {
            if !event.is_held {
                self.open_commands(action, cx);
            }
            cx.stop_propagation();
            return;
        }
        let plain = !k.modifiers.modified() && !event.prefer_character_input;
        if plain && k.key == "escape" {
            self.close_commands(cx);
            cx.stop_propagation();
            return;
        }
        let View::Palette(palette) = &mut open.view else {
            return;
        };
        if !palette.search.read(cx).focused(window) {
            palette.search.update(cx, |s, cx| s.focus(window, cx));
        }
        if !plain {
            return;
        }
        let step = match k.key.as_str() {
            "down" => 1,
            "up" => -1,
            "pagedown" => 8,
            "pageup" => -8,
            "enter" => {
                if !event.is_held {
                    let pos = palette.list.selected();
                    self.run_row(pos, cx);
                }
                cx.stop_propagation();
                return;
            }
            "f1" => {
                if !event.is_held {
                    self.toggle_palette_preview(cx);
                }
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        if palette.step(step) {
            self.refresh_palette_preview(cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The overlay: a dimmed backdrop that closes it, and the palette or the inbox on it.
    pub(super) fn commands_panel(&self, viewport: Size<Pixels>, cx: &Context<Self>) -> Div {
        let Some(open) = &self.commands else {
            return div();
        };
        let (content, inbox) = match &open.view {
            View::Palette(palette) => (
                self.palette_panel(open.action, palette, viewport, cx),
                false,
            ),
            View::Inbox(folded) => (self.inbox_panel(folded, cx), true),
        };
        let backdrop = div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_start()
            .p_4()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| d.close_commands(cx)),
            );
        let content = content.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if inbox {
            backdrop
                .bg(rgba(0x030813bb))
                .justify_end()
                .pt(px(52.))
                .child(content)
        } else {
            backdrop
                .bg(super::chrome::ink(0x09111d).alpha(0.76))
                .justify_center()
                .pt(px(44.))
                .child(content)
        }
    }

    /// Runs palette row `pos` as the legacy palette would and closes the overlay with it (a
    /// disabled row does nothing and stays).
    fn run_row(&mut self, pos: usize, cx: &mut Context<Self>) {
        let Some(Commands {
            view: View::Palette(palette),
            ..
        }) = &self.commands
        else {
            return;
        };
        let Some(run) = self.desktop.run_palette(&palette.list, pos) else {
            return;
        };
        self.commands = None;
        self.request_focus = true;
        match run {
            PaletteRun::Done => {}
            PaletteRun::Screen(NativeAction::Notifications) => {
                self.open_commands(NativeAction::Notifications, cx);
            }
            PaletteRun::Screen(action) => self.command(action, cx),
            PaletteRun::Follow(path) => self.nav.follow(&path, cx),
        }
        cx.notify();
    }
}
