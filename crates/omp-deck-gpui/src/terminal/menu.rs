//! The terminal's right-click menu: clipboard actions, plus link actions when a link (OSC 8 or a
//! plain URL) was under the click.

use gpui::{prelude::*, *};

use super::openable;
use crate::{
    Deck,
    chrome::{INK, LINE, MUTED, PANEL, SELECT, ink as rgb},
};

#[derive(Clone)]
pub(super) enum Pick {
    Copy,
    Paste,
    SelectAll,
    OpenLink(String),
    CopyLink(String),
}

/// An open menu: where it was asked for and the link under that point.
pub(super) struct Menu {
    pub pos: Point<Pixels>,
    pub link: Option<String>,
}

fn item(
    id: usize,
    uid: u64,
    text: &'static str,
    hint: Option<&'static str>,
    enabled: bool,
    pick: Pick,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let row = div()
        .id(("terminal-menu", id))
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .px_2()
        .py_1()
        .rounded_md()
        .text_size(px(12.))
        .text_color(rgb(if enabled { INK } else { MUTED }))
        .child(text)
        .children(hint.map(|h| div().text_color(rgb(MUTED)).child(h)));
    if enabled {
        row.cursor_pointer()
            .hover(|s| crate::chrome::lift(s).bg(rgb(SELECT)))
            .on_click(cx.listener(move |deck, _, window, cx| {
                let Deck {
                    terminal, desktop, ..
                } = deck;
                terminal.pick(uid, pick.clone(), desktop.terminal_mut(uid), window, cx);
            }))
    } else {
        row.opacity(0.6)
    }
}

pub(super) fn render(uid: u64, menu: &Menu, copy: bool, cx: &Context<Deck>) -> AnyElement {
    let mut panel = div()
        .occlude()
        .flex()
        .flex_col()
        .min_w(px(210.))
        .p_1()
        .gap_0p5()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
        .rounded_lg()
        .shadow_lg()
        .on_mouse_down_out(cx.listener(move |deck, _, _, cx| {
            deck.terminal.close_menu(uid);
            cx.notify();
        }))
        .child(item(
            0,
            uid,
            "Copy",
            Some("Ctrl+Shift+C"),
            copy,
            Pick::Copy,
            cx,
        ))
        .child(item(
            1,
            uid,
            "Paste",
            Some("Ctrl+Shift+V"),
            true,
            Pick::Paste,
            cx,
        ))
        .child(item(2, uid, "Select all", None, true, Pick::SelectAll, cx));
    if let Some(link) = &menu.link {
        panel = panel
            .child(div().h(px(1.)).my_1().bg(rgb(LINE)))
            .child(item(
                3,
                uid,
                "Open link",
                Some("Ctrl+Click"),
                openable(link),
                Pick::OpenLink(link.clone()),
                cx,
            ))
            .child(item(
                4,
                uid,
                "Copy link",
                None,
                true,
                Pick::CopyLink(link.clone()),
                cx,
            ));
    }
    deferred(
        anchored()
            .position(menu.pos)
            .snap_to_window_with_margin(px(8.))
            .child(panel),
    )
    .with_priority(1)
    .into_any_element()
}
