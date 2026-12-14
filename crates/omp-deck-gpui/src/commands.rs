//! The command palette (Ctrl+Shift+K), the quick switcher (Ctrl+Shift+E) and the notification
//! inbox, drawn natively. The rows, their ranking and recents, the gates and what a pick does
//! all come from [`desktop::Desktop`]; this module owns the search box, the highlight, the
//! overlay and the keys.

mod inbox;
mod palette;

use super::{
    Deck, NativeAction,
    search::{Changed, Search},
};
use desktop::{NativePalette, PaletteRun};
use gpui::{prelude::*, *};

/// What an open overlay shows.
enum View {
    /// The palette or the switcher: the desktop's ranked rows under a search box.
    Palette {
        list: NativePalette,
        search: Entity<Search>,
        scroll: UniformListScrollHandle,
    },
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
        let (view, focus) = match action {
            NativeAction::Notifications => (View::Inbox(Default::default()), None),
            _ => {
                // None while a modal holds the keyboard: the shortcut does nothing then either.
                let Some(list) = self.desktop.command_palette(action) else {
                    return;
                };
                let search = cx.new(|cx| Search::new(list.placeholder(), cx));
                cx.subscribe(&search, |d, search, _: &Changed, cx| {
                    let query = search.read(cx).value().to_owned();
                    if let Some(Commands {
                        view: View::Palette { list, scroll, .. },
                        ..
                    }) = &mut d.commands
                    {
                        list.set_query(&query);
                        scroll.scroll_to_item(0, ScrollStrategy::Top);
                    }
                    cx.notify();
                })
                .detach();
                (
                    View::Palette {
                        list,
                        search: search.clone(),
                        scroll: UniformListScrollHandle::new(),
                    },
                    Some(search),
                )
            }
        };
        self.tools = false;
        self.picker = None;
        // The composer must not take the focus back from the search box in the next frame.
        self.request_focus = false;
        self.commands = Some(Commands { action, view });
        if let Some(window) = cx.active_window() {
            // Opening the inbox from the palette unmounts its focused search box.
            let workspace = self.workspace_focus.clone();
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| {
                    if let Some(search) = focus {
                        search.update(cx, |s, cx| s.focus(window, cx));
                    } else {
                        workspace.focus(window, cx);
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
        let m = k.modifiers;
        if m.control && m.shift && !m.alt && !m.platform {
            let action = match k.key.as_str() {
                "k" => Some(NativeAction::Palette),
                "e" => Some(NativeAction::Switcher),
                _ => None,
            };
            if let Some(action) = action {
                self.open_commands(action, cx);
                cx.stop_propagation();
                return;
            }
        }
        if k.key == "escape" {
            self.close_commands(cx);
            cx.stop_propagation();
            return;
        }
        let View::Palette {
            list,
            search,
            scroll,
        } = &mut open.view
        else {
            return;
        };
        if m.control || m.alt || m.platform || m.shift {
            search.update(cx, |s, cx| s.focus(window, cx));
            return;
        }
        let step = match k.key.as_str() {
            "down" => 1,
            "up" => -1,
            "pagedown" => 8,
            "pageup" => -8,
            "enter" => {
                let pos = list.selected();
                self.run_row(pos, cx);
                cx.stop_propagation();
                return;
            }
            _ => {
                // The first key after the focus went elsewhere: refocus so the next one types.
                search.update(cx, |s, cx| s.focus(window, cx));
                return;
            }
        };
        list.step(step);
        scroll.scroll_to_item(list.selected(), ScrollStrategy::Nearest);
        cx.stop_propagation();
        cx.notify();
    }

    /// The overlay: a dimmed backdrop that closes it, and the palette or the inbox on it.
    pub(super) fn commands_panel(&self, cx: &Context<Self>) -> Div {
        let Some(open) = &self.commands else {
            return div();
        };
        let (content, inbox) = match &open.view {
            View::Palette {
                list,
                search,
                scroll,
            } => (self.palette_panel(list, search, scroll, cx), false),
            View::Inbox(folded) => (self.inbox_panel(folded, cx), true),
        };
        let backdrop = div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_start()
            .p_4()
            .bg(rgba(0x030813bb))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| d.close_commands(cx)),
            );
        let content = content.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if inbox {
            backdrop.justify_end().pt(px(52.)).child(content)
        } else {
            backdrop.justify_center().pt(px(56.)).child(content)
        }
    }

    /// Runs palette row `pos` as the legacy palette would and closes the overlay with it (a
    /// disabled row does nothing and stays).
    fn run_row(&mut self, pos: usize, cx: &mut Context<Self>) {
        let Some(Commands {
            view: View::Palette { list, .. },
            ..
        }) = &self.commands
        else {
            return;
        };
        let Some(run) = self.desktop.run_palette(list, pos) else {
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
