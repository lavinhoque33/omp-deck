//! The user's own shell under the conversation. The shells themselves live in
//! `desktop`'s shell module and the session host; this is their panel: who has the keyboard, the
//! header, the search field and the height.

use std::time::{Duration, Instant};

use deck_core::sessions::abbreviate_home;
use deck_term::{Found, Step, Terminal};
use desktop::{ShellPanel, ShellState, ShellTab, ShellWish};
use gpui::{prelude::*, *};

use crate::{
    Deck,
    chrome::{ink as rgb, *},
    context_menu::{Item, Menu, Popup},
    inventory::tip,
    search::{Changed, Search},
};

const TERMINAL: &str = "\u{e181}";
const LOWEST: Pixels = px(130.);
/// How often the matches are counted again while output arrives.
const RECOUNT: Duration = Duration::from_millis(1000);

pub(super) struct ShellPane {
    /// Everything in the panel.
    focus: FocusHandle,
    /// It fills the center in place of the conversation.
    pub(super) expanded: bool,
    /// Where the drag of its top edge started, and the height then.
    resize: Option<(Pixels, Pixels)>,
    /// The view on screen, and the tab beside it.
    view: Option<u64>,
    tab: Option<u64>,
    /// It had the keyboard in the last frame.
    focused: bool,
    /// The view takes the keyboard when it is drawn.
    take: bool,
    /// A dialog took the keyboard from it while this tab was active.
    back: Option<Option<u64>>,
    find: Option<Find>,
}

struct Find {
    field: Entity<Search>,
    /// `None` while the field is blank.
    text: Option<deck_term::Search>,
    found: Found,
    /// The view `found` is about, and when it was counted.
    counted: Option<(u64, Instant)>,
    _typing: Subscription,
}

impl Find {
    /// Counts again when that is due; how long until it is otherwise.
    fn refresh(&mut self, view: u64, term: &Terminal) -> Option<Duration> {
        let text = self.text.as_mut()?;
        if let Some((_, at)) = self.counted.filter(|(of, _)| *of == view) {
            let age = at.elapsed();
            if age < RECOUNT {
                return Some(RECOUNT - age);
            }
        }
        self.found = text.count(term);
        self.counted = Some((view, Instant::now()));
        None
    }

    fn result(&self) -> String {
        match (&self.text, self.found) {
            (None, _) => String::new(),
            (_, Found { total: 0, .. }) => "No matches".to_owned(),
            (_, Found { current, total }) => match current {
                Some(n) => format!("{n} / {total}"),
                None => format!("{total} found"),
            },
        }
    }
}

impl ShellPane {
    pub(super) fn new(focus: FocusHandle) -> Self {
        ShellPane {
            focus,
            expanded: false,
            resize: None,
            view: None,
            tab: None,
            focused: false,
            take: false,
            back: None,
            find: None,
        }
    }

    /// Whether keys without an app command belong to the panel.
    pub(super) fn has_keys(&self, w: &Window, cx: &App) -> bool {
        self.focus.contains_focused(w, cx)
    }

    /// A dialog opens over the workspace: the keyboard comes back here after it. True when
    /// something in the panel still has it.
    pub(super) fn leave(&mut self, tab: Option<u64>, w: &Window, cx: &App) -> bool {
        if self.focused || self.expanded {
            self.back = Some(tab);
        }
        self.focused = false;
        self.take = false;
        self.resize = None;
        self.has_keys(w, cx)
    }

    pub(super) fn end_drag(&mut self) {
        self.resize = None;
    }

    pub(super) fn dragging(&self) -> bool {
        self.resize.is_some()
    }

    fn typing(&self, w: &Window, cx: &App) -> bool {
        self.find
            .as_ref()
            .is_some_and(|f| f.field.read(cx).focused(w))
    }
}

fn clamp(height: Pixels, window: Pixels) -> Pixels {
    // The conversation keeps room for its last lines and the whole message box.
    height.clamp(LOWEST, (window - px(430.)).max(LOWEST))
}

/// What a tab's tip says about its shell.
fn facts(tab: &ShellTab) -> String {
    let mut text = format!("{} · started in {}", tab.program, tab.dir);
    if let Some(now) = &tab.now {
        text.push_str(&format!("\nNow in {now}"));
    }
    if let Some(job) = &tab.job {
        let place = if job.background {
            " in the background"
        } else {
            ""
        };
        text.push_str(&format!("\nRunning{place}: {}", job.command));
    }
    text
}

impl Deck {
    /// Before a frame is built: brings the keyboard to the shell or back to the conversation and
    /// lets go of a view that left the screen.
    pub(super) fn sync_shell(&mut self, modal: bool, w: &mut Window, cx: &mut Context<Self>) {
        let shown = self.desktop.shell_on_screen();
        let view = shown.flatten().filter(|_| !self.desktop.detail_open());
        if self.shell.view != view
            && let Some(old) = std::mem::replace(&mut self.shell.view, view)
        {
            self.terminal.blur(old, &mut self.desktop, w);
        }
        if modal {
            return;
        }
        let open = shown.is_some();
        let tab = self.desktop.active();
        let wish = self.desktop.shell_wish();
        let ui = &mut self.shell;
        let inside = ui.has_keys(w, cx);
        let typing = ui.typing(w, cx);
        let returning = ui.back.take() == Some(tab);
        if !open {
            // The last shell of the folder ended, or the panel was hidden.
            self.request_focus |= inside || returning || ui.expanded;
            ui.expanded = false;
            ui.focused = false;
            ui.take = false;
            ui.resize = None;
            ui.find = None;
            ui.tab = tab;
            return;
        }
        if std::mem::replace(&mut ui.tab, tab) != tab && wish.is_none() {
            // Another conversation was asked for.
            ui.expanded = false;
        }
        if wish == Some(ShellWish::Search) {
            self.open_shell_find(w, cx);
            self.request_focus = false;
        } else if wish.is_some()
            || returning
            || (ui.expanded && self.request_focus)
            || (inside && !typing && !self.request_focus)
        {
            ui.take = true;
            self.request_focus = false;
            if view.is_none() {
                // Until its view is there, the keys must not land in the message.
                ui.focus.focus(w, cx);
            }
        }
        self.shell.focused = !self.request_focus && self.shell.has_keys(w, cx) || self.shell.take;
    }

    /// The shortcut: opens the panel, goes to it, and hides it from there.
    pub(super) fn toggle_shell(&mut self, cx: &mut Context<Self>) {
        if self.shell.focused {
            self.desktop.shell_hide();
        } else {
            self.desktop.shell_open();
        }
        cx.notify();
    }

    /// The buttons: open or hidden, wherever the keyboard is.
    pub(super) fn press_shell(&mut self, cx: &mut Context<Self>) {
        if self.desktop.shell_on_screen().is_some() {
            self.desktop.shell_hide();
        } else {
            self.desktop.shell_open();
        }
        cx.notify();
    }

    /// The panel's own keys; false for one that goes on to the shell or the field.
    pub(super) fn shell_key(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let k = &ev.keystroke;
        let m = k.modifiers;
        if m.control && m.shift && !m.alt && !m.platform && k.key == "f" {
            if !ev.is_held {
                self.open_shell_find(w, cx);
            }
        } else {
            let composing = self
                .shell
                .find
                .as_ref()
                .is_none_or(|f| f.field.read(cx).composing());
            if composing || !self.shell.typing(w, cx) || m.control || m.alt || m.platform {
                return false;
            }
            match k.key.as_str() {
                "enter" => self.shell_find(if m.shift { Step::Newer } else { Step::Older }, cx),
                "escape" => self.close_shell_find(cx),
                _ => return false,
            }
        }
        cx.stop_propagation();
        true
    }

    fn open_shell_find(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let find = self.shell.find.get_or_insert_with(|| {
            let field = cx.new(|cx| Search::new("Find in shell", cx));
            let typing = cx.subscribe(&field, |d, field, _: &Changed, cx| {
                let text = deck_term::Search::new(field.read(cx).value());
                if let Some(find) = &mut d.shell.find {
                    find.text = text;
                    find.found = Found::default();
                }
                d.shell_find(Step::Nearest, cx);
            });
            Find {
                field,
                text: None,
                found: Found::default(),
                counted: None,
                _typing: typing,
            }
        });
        find.field.update(cx, |f, cx| f.focus_and_select(w, cx));
        self.shell.take = false;
        cx.notify();
    }

    /// The text that was found stays selected.
    fn close_shell_find(&mut self, cx: &mut Context<Self>) {
        self.shell.find = None;
        self.shell.take = true;
        cx.notify();
    }

    fn shell_find(&mut self, step: Step, cx: &mut Context<Self>) {
        if let Some(view) = self.shell.view
            && let Some(find) = &mut self.shell.find
            && let Some(text) = &mut find.text
            && let Some(term) = self.desktop.shell_terminal(view)
        {
            find.found = text.go(term, step);
            find.counted = Some((view, Instant::now()));
        }
        cx.notify();
    }

    pub(super) fn drag_shell(&mut self, y: Pixels, window: Pixels) -> bool {
        if let Some((start, height)) = self.shell.resize {
            self.desktop
                .set_shell_height(clamp(height + start - y, window).into());
        }
        self.shell.resize.is_some()
    }

    fn shell_tab(tab: &ShellTab, i: usize, cx: &Context<Self>) -> Stateful<Div> {
        let name = tab.name.clone();
        let content = row()
            .gap(px(6.))
            .when(tab.job.is_some(), |r| {
                r.child(div().size(px(6.)).flex_none().rounded_full().bg(rgb(TEAL)))
            })
            .child(div().max_w(px(180.)).truncate().child(tab.label.clone()))
            .when(!tab.here, |r| {
                r.child(label(tab.dir.clone()).max_w(px(160.)).truncate())
            });
        page_tab(("shell-tab", i), tab.shown, content)
            .tooltip(tip(&facts(tab)))
            .on_click(cx.listener(move |d, _, _, cx| {
                d.desktop.shell_pick(&name);
                cx.notify();
            }))
    }

    fn shell_header(&self, panel: &ShellPanel, width: Pixels, cx: &Context<Self>) -> Div {
        let expanded = self.shell.expanded;
        let shown = panel.tabs.iter().find(|t| t.shown);
        let key = |id: &'static str, glyph, hint: &'static str| {
            icon_button(id, glyph).size(px(24.)).tooltip(tip(hint))
        };
        let elsewhere = panel.elsewhere.len();
        row()
            .flex_none()
            .h(px(36.))
            .px_2()
            .gap(px(5.))
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(icon(TERMINAL).flex_none().text_color(rgb(BLUE)))
            .child(
                row()
                    .id("shell-tabs")
                    .min_w_0()
                    .gap_0()
                    .self_end()
                    .map(crate::scrollbar::horizontal)
                    .children(
                        panel
                            .tabs
                            .iter()
                            .enumerate()
                            .map(|(i, tab)| Self::shell_tab(tab, i, cx)),
                    ),
            )
            .when(panel.tabs.is_empty(), |r| r.child(heading("Shell")))
            .child(
                key("shell-new", "\u{e13d}", "Another shell in this folder").on_click(cx.listener(
                    |d, _, _, cx| {
                        d.desktop.shell_new();
                        cx.notify();
                    },
                )),
            )
            .child(div().flex_1())
            .when_some(panel.folder.filter(|_| width >= px(620.)), |r, folder| {
                r.child(
                    label(abbreviate_home(folder))
                        .min_w_0()
                        .max_w(px(260.))
                        .truncate(),
                )
            })
            .when(elsewhere > 0, |r| {
                r.child(
                    raised_button("shell-elsewhere")
                        .px(px(6.))
                        .py(px(1.))
                        .gap_1()
                        .text_size(rems(0.86))
                        .child(if width >= px(470.) {
                            format!("{elsewhere} elsewhere")
                        } else {
                            elsewhere.to_string()
                        })
                        .child(icon("\u{e06d}").text_size(px(12.)))
                        .when(self.menu.is_none(), |b| {
                            b.tooltip(tip("Shells you left running in other folders"))
                        })
                        .on_click(cx.listener(Self::open_shell_list)),
                )
            })
            .when(shown.is_some(), |r| {
                r.child(
                    key(
                        "shell-find",
                        "\u{e151}",
                        "Find in the output (Ctrl+Shift+F)",
                    )
                    .on_click(cx.listener(|d, _, w, cx| d.open_shell_find(w, cx))),
                )
            })
            .child(
                key(
                    "shell-expand",
                    if expanded { "\u{e11b}" } else { "\u{e113}" },
                    if expanded {
                        "Show the conversation again"
                    } else {
                        "Fill the window with the shell"
                    },
                )
                .on_click(cx.listener(move |d, _, _, cx| {
                    d.shell.expanded = !expanded;
                    d.shell.take = true;
                    cx.notify();
                })),
            )
            .when_some(shown.map(|t| t.name.clone()), |r, name| {
                r.child(
                    danger_button("shell-end")
                        .size(px(24.))
                        .p_0()
                        .justify_center()
                        .child(icon("\u{e18e}").text_size(px(14.)))
                        .tooltip(tip("End this shell and what it runs"))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.desktop.shell_end(name.clone());
                            cx.notify();
                        })),
                )
            })
            .child(
                key(
                    "shell-hide",
                    "\u{e06d}",
                    "Hide (Ctrl+Shift+J). Your shells keep running.",
                )
                .on_click(cx.listener(|d, _, _, cx| {
                    d.desktop.shell_hide();
                    cx.notify();
                })),
            )
    }

    fn open_shell_list(&mut self, e: &ClickEvent, w: &mut Window, cx: &mut Context<Self>) {
        let popup = Popup::open(e.position(), w.focused(cx), w, cx, |d, _, _, cx| {
            if matches!(d.menu, Some(Menu::Shells(_))) {
                d.menu = None;
                cx.notify();
            }
        });
        self.menu = Some(Menu::Shells(popup));
        cx.notify();
    }

    pub(super) fn shell_list(
        &self,
        popup: &Popup,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let items = self
            .desktop
            .shell()
            .map(|p| p.elsewhere)
            .unwrap_or_default()
            .into_iter()
            .map(|tab| {
                let text = format!("{} · {}", tab.label, tab.dir);
                Item::new(tab.name, text, "terminal")
            })
            .collect();
        popup.render("Shells elsewhere", items, window, cx, Self::pick_shell)
    }

    fn pick_shell(&mut self, name: Option<String>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Menu::Shells(popup)) = self.menu.take() else {
            return;
        };
        popup.restore_focus(w, cx);
        if let Some(name) = name {
            self.desktop.shell_pick(&name);
        }
        cx.notify();
    }

    fn shell_find_bar(find: &Find, cx: &Context<Self>) -> Div {
        let step = |id: &'static str, glyph, hint: &'static str, to: Step| {
            icon_button(id, glyph)
                .size(px(24.))
                .tooltip(tip(hint))
                .on_click(cx.listener(move |d, _, _, cx| d.shell_find(to, cx)))
        };
        row()
            .flex_none()
            .px_2()
            .py(px(4.))
            .gap(px(5.))
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex_1()
                    .max_w(px(340.))
                    .min_w_0()
                    .child(find.field.clone()),
            )
            .child(label(find.result()).flex_none().min_w(px(64.)))
            .child(step(
                "shell-find-older",
                "\u{e070}",
                "Previous match, further up (Enter)",
                Step::Older,
            ))
            .child(step(
                "shell-find-newer",
                "\u{e06d}",
                "Next match, further down (Shift+Enter)",
                Step::Newer,
            ))
            .child(div().flex_1())
            .child(
                icon_button("shell-find-close", "\u{e1b2}")
                    .size(px(24.))
                    .tooltip(tip("Close the search (Esc)"))
                    .on_click(cx.listener(|d, _, _, cx| d.close_shell_find(cx))),
            )
    }

    /// What is wrong with the shell on screen, and the way out.
    fn shell_notice(state: ShellState, name: String, cx: &Context<Self>) -> Option<Div> {
        let (text, action) = match state {
            ShellState::Live => return None,
            ShellState::Taken => (
                "This shell is open in another OmpDeck window. It keeps running there.",
                "Use it here",
            ),
            ShellState::Lost => ("The connection to this shell broke.", "Reconnect"),
            ShellState::Ended => ("The shell stopped. Its last output is below.", "Close"),
        };
        Some(
            strip(GOLD)
                .m_2()
                .child(label(text).flex_1().whitespace_normal())
                .child(
                    raised_button("shell-notice")
                        .child(action)
                        .on_click(cx.listener(move |d, _, _, cx| {
                            if state == ShellState::Ended {
                                d.desktop.shell_end(name.clone());
                            } else {
                                d.desktop.shell_take(&name);
                            }
                            cx.notify();
                        })),
                ),
        )
    }

    fn shell_empty(panel: &ShellPanel, cx: &Context<Self>) -> Div {
        let body = column()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_2()
            .p_3();
        if panel.waiting || !panel.tabs.is_empty() {
            return body.child(
                row()
                    .child(busy_ring())
                    .child(label(if panel.tabs.is_empty() {
                        "Starting a shell…"
                    } else {
                        "Connecting to the shell…"
                    })),
            );
        }
        let Some(folder) = panel.folder else {
            return body.child(label("Open a session or a folder to use a shell in it."));
        };
        body.child(heading(format!("No shell in {}", abbreviate_home(folder))))
            .child(
                label("A shell of your own in this folder. It keeps running when you hide this panel or quit OmpDeck.")
                    .max_w(px(520.))
                    .whitespace_normal()
                    .text_center(),
            )
            .child(
                accent_button("shell-open")
                    .child("Open shell")
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.desktop.shell_new();
                        cx.notify();
                    })),
            )
    }

    /// The panel, `width` wide; `None` while it is closed.
    pub(super) fn shell_panel(
        &mut self,
        width: Pixels,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let panel = self.desktop.shell()?;
        let header = self.shell_header(&panel, width, cx);
        let problem = panel.problem.map(|why| {
            strip(GOLD)
                .m_2()
                .child(label(why.to_owned()).flex_1().whitespace_normal())
        });
        let name = panel
            .tabs
            .iter()
            .find(|t| t.shown)
            .map(|t| t.name.clone())
            .unwrap_or_default();
        let shown = panel.shown;
        let notice = shown.and_then(|(_, state)| Self::shell_notice(state, name, cx));
        let empty = shown.is_none().then(|| Self::shell_empty(&panel, cx));
        let height = self.desktop.shell_height();
        let size = self.desktop.terminal_size();

        let take = std::mem::take(&mut self.shell.take);
        let mut recount = None;
        let grid = shown.and_then(|(view, _)| {
            let term = self.desktop.shell_terminal(view)?;
            let grid = self.terminal.view(term, view, size, take, w, cx);
            let find = self.shell.find.as_mut();
            self.terminal.mark(view, |marks| {
                marks.clear();
                if let Some(find) = find {
                    recount = find.refresh(view, term);
                    if let Some(text) = &mut find.text {
                        text.visible(term, marks);
                    }
                }
            });
            Some(grid)
        });
        if let Some(delay) = recount {
            self.desktop.wake_after(delay);
        }
        let find = self
            .shell
            .find
            .as_ref()
            .filter(|_| shown.is_some())
            .map(|find| Self::shell_find_bar(find, cx));

        let body = crate::chrome::panel()
            .when(!self.desktop.preferences().separated_panels, |p| {
                p.rounded_none()
            })
            .bg(rgb(0x0e1724))
            .track_focus(&self.shell.focus)
            .size_full()
            .child(header)
            .children(find)
            .children(problem)
            .children(notice)
            .children(empty)
            .children(grid.map(|grid| {
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .pl(px(6.))
                    .pt(px(3.))
                    .child(grid)
            }));
        if self.shell.expanded {
            return Some(column().flex_1().w_full().child(body));
        }
        let window = w.viewport_size().height;
        let height = clamp(
            if height > 0. {
                px(height)
            } else {
                window * 0.34
            },
            window,
        );
        Some(
            div()
                .relative()
                .flex_none()
                .w_full()
                .h(height)
                .child(body)
                .child(
                    div()
                        .id("shell-grip")
                        .absolute()
                        .top(px(-2.))
                        .left_0()
                        .right_0()
                        .h(px(6.))
                        .cursor(CursorStyle::ResizeUpDown)
                        .hover(|s| s.bg(rgb(BLUE).alpha(0.5)))
                        .tooltip(tip("Drag to resize · double-click to reset"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |d, e: &MouseDownEvent, _, cx| {
                                if e.click_count == 2 {
                                    d.shell.resize = None;
                                    d.desktop.set_shell_height(0.);
                                } else {
                                    d.shell.resize = Some((e.position.y, height));
                                }
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ),
                ),
        )
    }

    /// The status bar's words while shells run in this folder: on the chip and in its tip.
    pub(super) fn shell_chip(&self) -> Option<(SharedString, String)> {
        let (count, job) = self.desktop.shells_here();
        if count == 0 {
            return None;
        }
        let shells = if count == 1 {
            "1 shell".to_owned()
        } else {
            format!("{count} shells")
        };
        let text = job.map_or_else(|| shells.clone(), str::to_owned);
        Some((
            text.into(),
            format!("{shells} running in this folder.\n{}", job.unwrap_or("")),
        ))
    }
}
