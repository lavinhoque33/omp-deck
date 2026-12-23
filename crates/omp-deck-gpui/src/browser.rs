//! The page the agent's browser tool has open, live: the picture, an address row and the page's
//! questions. What the user does goes to the page itself, next to the agent's own work on it.

use desktop::{
    BrowserPanel, BrowserView,
    browser::{BrowserAct, BrowserDialog, BrowserGo, BrowserPage},
};
use gpui::{prelude::*, *};

use crate::{
    Deck,
    chrome::{ink as rgb, *},
    inventory::tip,
    search::Search,
};

mod keys;
mod page;

use page::Page;

const GLOBE: &str = "\u{e0e8}";
const EXTERNAL: &str = "\u{e0b9}";

#[derive(Default)]
pub(super) struct BrowserPane {
    page: Option<Entity<Page>>,
    address: Option<Entity<Search>>,
    /// The typed address was none; said until another try or until the user leaves the field.
    refused: bool,
    /// The answer to a `prompt`.
    answer: Option<Entity<Search>>,
    asked: Option<BrowserDialog>,
    focus: Option<FocusHandle>,
}

impl BrowserPane {
    fn on_page(&self, w: &Window, cx: &App) -> bool {
        self.page
            .as_ref()
            .is_some_and(|p| p.read(cx).focus.is_focused(w))
    }

    fn typing(&self, w: &Window, cx: &App) -> bool {
        self.address.as_ref().is_some_and(|a| a.read(cx).focused(w))
    }

    fn owns_keys(&self, w: &Window, cx: &App) -> bool {
        self.focus
            .as_ref()
            .is_some_and(|f| f.contains_focused(w, cx))
    }
}

/// What a page is called: its title, else its address, else the agent's name for it.
fn caption(page: &BrowserPage) -> &str {
    [&page.title, &page.url, &page.name]
        .into_iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .unwrap_or("Page")
}

fn web(url: &str) -> bool {
    url.split_once(':').is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    })
}

/// The empty panel: what there is instead of a page.
fn notice(title: &'static str, text: impl Into<SharedString>) -> Div {
    column()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .p_4()
        .child(icon(GLOBE).text_size(px(28.)).text_color(rgb(MUTED)))
        .child(heading(title))
        .child(
            label(text)
                .max_w(px(420.))
                .whitespace_normal()
                .text_center(),
        )
}

/// A strip above the page that asks for something.
fn strip(tone: u32) -> Div {
    row()
        .flex_shrink_0()
        .flex_wrap()
        .gap_2()
        .px_2()
        .py(px(5.))
        .rounded_lg()
        .border_1()
        .border_color(rgb(tone).alpha(0.7))
        .bg(rgb(tone).alpha(0.08))
}

impl Deck {
    pub(super) fn close_browser(&mut self, cx: &mut Context<Self>) {
        if self.desktop.browser().is_some() {
            self.desktop.run_command_id("view.browser");
        }
        self.side.close();
        self.browser = BrowserPane::default();
        self.request_focus = true;
        cx.notify();
    }

    /// Whether keys without an app command belong to the panel.
    pub(super) fn browser_has_keys(&self, w: &Window, cx: &App) -> bool {
        self.side.expanded || self.browser.owns_keys(w, cx)
    }

    /// The panel's own keys. The others go on to what has the focus: the page or a field.
    pub(super) fn browser_key(&mut self, k: &Keystroke, w: &mut Window, cx: &mut Context<Self>) {
        let dialog = self
            .desktop
            .browser()
            .is_some_and(|p| p.frame().is_some_and(|f| f.dialog.is_some()));
        let typing = self.browser.typing(w, cx);
        let composing = self
            .browser
            .answer
            .as_ref()
            .is_some_and(|a| a.read(cx).composing());
        let m = k.modifiers;
        let plain = !m.control && !m.alt && !m.platform && !m.shift;
        match k.key.as_str() {
            "enter" if typing && plain => {
                let Some(address) = self.browser.address.clone() else {
                    return;
                };
                if address.read(cx).composing() {
                    return;
                }
                self.browser.refused = !self.desktop.browser_open(address.read(cx).value());
                if !self.browser.refused {
                    self.focus_page(w, cx);
                }
            }
            "escape" if typing => self.focus_page(w, cx),
            "enter" if dialog && plain && !composing => self.browser_answer(true, w, cx),
            "escape" if dialog && !composing => self.browser_answer(false, w, cx),
            "escape" if !self.browser.on_page(w, cx) => self.close_browser(cx),
            "l" if m.control && !m.alt && !m.shift && !self.browser.on_page(w, cx) => {
                self.focus_address(w, cx);
            }
            key => {
                // The page and the fields have these keys for themselves.
                if typing || dialog || self.browser.on_page(w, cx) {
                    return;
                }
                let Some(go) = keys::go(m.control, m.alt, m.shift, key) else {
                    return;
                };
                self.desktop.browser_act(BrowserAct::Go { go });
                self.focus_page(w, cx);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn focus_page(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = &self.browser.page {
            page.read(cx).focus.clone().focus(w, cx);
        }
    }

    pub(super) fn focus_address(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(address) = &self.browser.address {
            address.update(cx, |a, cx| a.focus_and_select(w, cx));
        }
    }

    fn browser_answer(&mut self, accept: bool, w: &mut Window, cx: &mut Context<Self>) {
        // The field stays until the page is past the question.
        let text = self
            .browser
            .answer
            .as_ref()
            .filter(|_| accept)
            .map(|field| field.read(cx).value().to_owned());
        self.desktop
            .browser_act(BrowserAct::Answer { accept, text });
        self.focus_page(w, cx);
        cx.notify();
    }

    /// Takes the newest picture, address and question over into the panel's own parts.
    fn sync_browser(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let picture = self.desktop.browser_picture();
        let deck = cx.weak_entity();
        let Some(panel) = self.desktop.browser() else {
            return;
        };
        let ui = &mut self.browser;
        let page = ui
            .page
            .get_or_insert_with(|| cx.new(|cx| Page::new(deck, cx)));
        let frame = panel.frame();
        page.update(cx, |p, cx| p.show(panel.turn, frame, picture, cx));
        let address = ui
            .address
            .get_or_insert_with(|| cx.new(|cx| Search::with_glyph("Address", GLOBE, cx)));
        let url = match (frame, panel.shown) {
            (Some(frame), _) => frame.url.as_str(),
            (None, Some(i)) => panel.pages[i].url.as_str(),
            (None, None) => "",
        };
        if !address.read(cx).focused(w) {
            ui.refused = false;
            if address.read(cx).value() != url {
                address.update(cx, |a, cx| {
                    a.populate(url, cx);
                    a.rewind();
                });
            }
        }
        let dialog = frame.and_then(|f| f.dialog.as_ref());
        if ui.asked.as_ref() != dialog {
            ui.asked = dialog.cloned();
            // Answered by the agent while the user was typing: the page has the keys again.
            if ui.answer.take().is_some_and(|a| a.read(cx).focused(w)) {
                page.read(cx).focus.clone().focus(w, cx);
            }
            ui.answer = dialog.filter(|d| d.kind == "prompt").map(|d| {
                let field = cx.new(|cx| Search::with_glyph("Your answer", "\u{e1f9}", cx));
                field.update(cx, |f, cx| {
                    f.populate(&d.default, cx);
                    // The page had the keys: they answer its question now.
                    if ui
                        .page
                        .as_ref()
                        .is_some_and(|p| p.read(cx).focus.is_focused(w))
                    {
                        f.focus_and_select(w, cx);
                    }
                });
                field
            });
        }
    }

    fn browser_header(&self, panel: &BrowserPanel, cx: &Context<Self>) -> Div {
        let expanded = self.side.expanded;
        let busy = panel.frame().is_some_and(|f| f.busy);
        let agent = panel.shown.and_then(|i| panel.pages[i].agent.as_deref());
        row()
            .gap_2()
            .child(icon(GLOBE).text_color(rgb(BLUE)))
            .child(heading("Browser"))
            .when_some(agent, |r, agent| {
                r.child(info_badge(agent.to_owned()).max_w(px(160.)).truncate())
            })
            .when(busy, |r| {
                r.child(busy_ring())
                    .child(label("The agent is using the page").truncate().min_w_0())
            })
            .child(div().flex_1())
            .child(
                raised_button("browser-expand")
                    .px(px(6.))
                    .py(px(3.))
                    .child(if expanded { "Dock" } else { "Expand" })
                    .on_click(cx.listener(move |d, _, w, cx| {
                        d.side.expanded = !expanded;
                        if !expanded {
                            d.focus_page(w, cx);
                        }
                        d.request_focus = expanded;
                        cx.notify();
                    })),
            )
            .child(
                icon_button("browser-close", "\u{e1b2}")
                    .size(px(26.))
                    .tooltip(tip("Close (Ctrl+Shift+O). The page stays open."))
                    .on_click(cx.listener(|d, _, _, cx| d.close_browser(cx))),
            )
    }

    fn browser_bar(&self, panel: &BrowserPanel, cx: &Context<Self>) -> Div {
        let frame = panel.frame();
        let go = |id: &'static str, glyph, hint: &'static str, to: BrowserGo, on: bool| {
            icon_button(id, glyph)
                .when(!on, |b| b.opacity(0.4))
                .when(on, |b| {
                    b.tooltip(tip(hint))
                        .on_click(cx.listener(move |d, _, w, cx| {
                            d.desktop.browser_act(BrowserAct::Go { go: to });
                            d.focus_page(w, cx);
                            cx.notify();
                        }))
                })
        };
        let loading = frame.is_some_and(|f| f.loading);
        let url = match (frame, panel.shown) {
            (Some(frame), _) => frame.url.as_str(),
            (None, Some(i)) => panel.pages[i].url.as_str(),
            (None, None) => "",
        };
        row()
            .gap_1()
            .child(go(
                "browser-back",
                "\u{e048}",
                "Back (Alt+Left)",
                BrowserGo::Back,
                frame.is_some_and(|f| f.back),
            ))
            .child(go(
                "browser-forward",
                "\u{e049}",
                "Forward (Alt+Right)",
                BrowserGo::Forward,
                frame.is_some_and(|f| f.forward),
            ))
            .child(if loading {
                go(
                    "browser-stop",
                    "\u{e167}",
                    "Stop loading",
                    BrowserGo::Stop,
                    true,
                )
            } else {
                go(
                    "browser-reload",
                    "\u{e145}",
                    "Reload (Ctrl+R)",
                    BrowserGo::Reload,
                    frame.is_some(),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(self.browser.address.clone()),
            )
            .when(!url.is_empty(), |r| {
                r.child(
                    icon_button("browser-copy", "\u{e09e}")
                        .tooltip(tip("Copy address"))
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.desktop.browser_copy_url();
                            cx.notify();
                        })),
                )
            })
            .when(web(url), |r| {
                r.child(
                    icon_button("browser-external", EXTERNAL)
                        .tooltip(tip("Open in your browser"))
                        .on_click(cx.listener(|d, _, _, _| d.desktop.browser_external())),
                )
            })
    }

    /// The question the page stopped at.
    fn browser_dialog(&self, dialog: &BrowserDialog, cx: &Context<Self>) -> Div {
        let alert = dialog.kind == "alert";
        let (title, no, yes) = match dialog.kind.as_str() {
            "alert" => ("The page says", "", "OK"),
            "beforeunload" => ("Leave the page?", "Stay", "Leave"),
            _ => ("The page asks", "Cancel", "OK"),
        };
        strip(GOLD)
            .child(
                column()
                    .flex_1()
                    .min_w(px(180.))
                    .gap_1()
                    .child(heading(title))
                    .when(!dialog.message.is_empty(), |c| {
                        c.child(
                            div()
                                .id("browser-question")
                                .max_h(px(140.))
                                .map(crate::scrollbar::vertical)
                                .whitespace_normal()
                                .child(dialog.message.clone()),
                        )
                    })
                    .children(self.browser.answer.clone()),
            )
            .when(!alert, |r| {
                r.child(
                    neutral_button("browser-dismiss")
                        .child(no)
                        .on_click(cx.listener(|d, _, w, cx| d.browser_answer(false, w, cx))),
                )
            })
            .child(
                accent_button("browser-accept")
                    .flex_shrink_0()
                    .child(yes)
                    .on_click(cx.listener(|d, _, w, cx| d.browser_answer(true, w, cx))),
            )
    }

    /// The window the page wanted, which its browser does not open.
    fn browser_offer(&self, url: &str, cx: &Context<Self>) -> Div {
        let pick = |b: Stateful<Div>, here: Option<bool>| {
            b.on_click(cx.listener(move |d, _, w, cx| {
                d.desktop.browser_popup(here);
                d.focus_page(w, cx);
                cx.notify();
            }))
        };
        strip(BLUE)
            .child(
                column()
                    .flex_1()
                    .min_w(px(180.))
                    .child(heading("The page wants to open a new window"))
                    .child(label(url.to_owned()).truncate()),
            )
            .child(pick(
                raised_button("popup-here").child("Open here"),
                Some(true),
            ))
            .when(web(url), |r| {
                r.child(pick(
                    raised_button("popup-external").child("Open in your browser"),
                    Some(false),
                ))
            })
            .child(pick(neutral_button("popup-ignore").child("Ignore"), None))
    }

    fn browser_body(&self, panel: &BrowserPanel, cx: &App) -> AnyElement {
        let Some(shown) = panel.shown.map(|i| &panel.pages[i]) else {
            return notice(
                "No page is open",
                "A page the agent opens with its browser tool appears here. If it has one open and it is missing, restart the session: it was started with an older control extension.",
            )
            .into_any_element();
        };
        if !shown.live {
            return notice(
                "This page is in your own browser",
                "The agent works in a window you already have, so it is not repeated here.",
            )
            .into_any_element();
        }
        match panel.view {
            Some(BrowserView::Unavailable(why)) => {
                notice("The page can't be shown", why.clone()).into_any_element()
            }
            Some(BrowserView::Closed) => notice(
                "The page was closed",
                "It comes back when the agent opens it again.",
            )
            .into_any_element(),
            Some(BrowserView::Shown(frame)) => {
                let blank = self
                    .browser
                    .page
                    .as_ref()
                    .is_none_or(|p| p.read(cx).blank());
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .children(self.browser.page.clone())
                    .when(blank && frame.dialog.is_none(), |body| {
                        body.child(
                            row()
                                .absolute()
                                .inset_0()
                                .justify_center()
                                .gap_2()
                                .child(busy_ring())
                                .child(label("Waiting for the page's picture…")),
                        )
                    })
                    .into_any_element()
            }
            Some(BrowserView::Connecting) | None => row()
                .flex_1()
                .justify_center()
                .gap_2()
                .child(busy_ring())
                .child(label("Connecting to the page…"))
                .into_any_element(),
        }
    }

    pub(super) fn browser_panel(
        &mut self,
        width: Pixels,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.sync_browser(w, cx);
        let focus = self
            .browser
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let Some(panel) = self.desktop.browser() else {
            return div();
        };
        let frame = panel.frame();
        let mut shell = crate::chrome::panel()
            .when(!self.desktop.preferences().separated_panels, |p| {
                p.rounded_none()
            })
            .track_focus(&focus)
            .size_full()
            .gap_2()
            .p_2()
            .shadow_lg()
            .child(
                crate::chrome::panel()
                    .rounded_lg()
                    .shadow_sm()
                    .flex_shrink_0()
                    .px(px(6.))
                    .py(px(5.))
                    .gap(px(6.))
                    .child(self.browser_header(&panel, cx))
                    .child(self.browser_bar(&panel, cx)),
            );
        if panel.pages.len() > 1 {
            shell = shell.child(row().flex_shrink_0().flex_wrap().gap_1().children(
                panel.pages.iter().enumerate().map(|(i, page)| {
                    let name = page.name.clone();
                    choice(("browser-tab", i), panel.shown == Some(i))
                        .max_w(px(190.))
                        .py(px(3.))
                        .child(div().min_w_0().truncate().child(caption(page).to_owned()))
                        .tooltip(tip(&format!("{}\n{}", page.name, page.url)))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.desktop.browser_pick(name.clone());
                            cx.notify();
                        }))
                }),
            ));
        }
        let problem = (self.browser.refused)
            .then_some("This is not a web address")
            .or(panel.problem)
            .or_else(|| frame.map(|f| f.error.as_str()).filter(|e| !e.is_empty()));
        if let Some(problem) = problem {
            shell = shell.child(
                label(problem.to_owned())
                    .flex_shrink_0()
                    .px_2()
                    .whitespace_normal()
                    .line_clamp(3)
                    .text_color(rgb(GOLD)),
            );
        }
        if let Some(dialog) = frame.and_then(|f| f.dialog.as_ref()) {
            shell = shell.child(self.browser_dialog(dialog, cx));
        } else if let Some(url) = panel.popup {
            shell = shell.child(self.browser_offer(url, cx));
        }
        shell = shell.child(self.browser_body(&panel, cx));
        self.side
            .frame(width, cx)
            .child(shell)
            .children(self.side.grip(width, cx))
    }

    /// The status bar's words while the agent has a page open: on the chip and in its tip.
    pub(super) fn browser_chip(&self) -> Option<(SharedString, String)> {
        let pages = self.desktop.browser_pages();
        let mut live = pages.iter().rev().filter(|p| p.live);
        let page = live.next()?;
        let more = live.count();
        let mut text = caption(page).to_owned();
        if more > 0 {
            text.push_str(&format!(" +{more}"));
        }
        let hint = format!(
            "Watch the page the agent has open, and click or type in it.\n{}",
            page.url
        );
        Some((text.into(), hint))
    }
}
