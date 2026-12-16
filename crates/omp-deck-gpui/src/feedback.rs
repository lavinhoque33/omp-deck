//! Desktop and session feedback floats above the workspace without moving the reader.
use super::{Deck, chrome::*, inventory::tip};
use crate::chrome::ink as rgb;
use desktop::{Notice, ToastKind};
use gpui::{prelude::*, *};
use std::time::Instant;

fn badge(glyph: &'static str, color: u32) -> Div {
    row()
        .size(px(28.))
        .flex_shrink_0()
        .justify_center()
        .rounded_lg()
        .bg(rgb(color).alpha(0.12))
        .child(icon(glyph).text_size(px(16.)).text_color(rgb(color)))
}

fn notice_card(n: Notice<'_>, cx: &Context<Deck>) -> Div {
    let (glyph, color) = match n.kind {
        ToastKind::Info => ("\u{e0f9}", BLUE),
        ToastKind::Success => ("\u{e06c}", TEAL),
        ToastKind::Error => ("\u{e084}", 0xff8f8f),
    };
    let id = n.id;
    let mut body = column()
        .flex_1()
        .gap_1()
        .child(div().whitespace_normal().child(n.text.to_owned()));
    for (details, title) in [
        (true, n.has_details.then_some("Copy details")),
        (false, n.action),
    ] {
        if let Some(title) = title {
            body = body.child(
                button((
                    if details {
                        "copy-notice"
                    } else {
                        "notice-action"
                    },
                    id,
                ))
                .self_start()
                .text_color(rgb(BLUE))
                .bg(rgb(SELECT))
                .child(title.to_owned())
                .on_click(cx.listener(move |d, _, _, cx| {
                    d.desktop.activate_notice(id, details);
                    cx.notify();
                })),
            );
        }
    }
    row()
        .w_full()
        .flex_shrink_0()
        .occlude()
        .p_3()
        .gap_3()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(color).alpha(0.56))
        .rounded_xl()
        .shadow_lg()
        .child(badge(glyph, color))
        .child(body)
        .child(
            button(("dismiss-notice", id))
                .size(px(24.))
                .p_0()
                .justify_center()
                .flex_shrink_0()
                .tooltip(tip("Dismiss"))
                .child(icon("\u{e1b2}"))
                .on_click(cx.listener(move |d, _, _, cx| {
                    d.desktop.dismiss_notice(id);
                    cx.notify();
                })),
        )
}

impl Deck {
    pub(super) fn connection_banners(&self) -> impl Iterator<Item = Div> + use<> {
        [
            (!self.desktop.connected()).then(|| self.desktop.link()),
            self.desktop.backend_warning(),
        ]
        .into_iter()
        .flatten()
        .map(|message| {
            row()
                .flex_shrink_0()
                .rounded_lg()
                .px_3()
                .py_1()
                .gap_3()
                .border_1()
                .border_color(rgb(GOLD).alpha(0.46))
                .bg(rgb(GOLD).alpha(0.08))
                .child(badge("\u{e193}", GOLD))
                .child(div().min_w_0().flex_1().whitespace_normal().child(message))
        })
    }

    pub(super) fn feedback(&mut self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let now = Instant::now();
        let session = &mut self.live.notices;
        session.retain(|t| t.at + t.ttl > now);
        if let Some(end) = session.iter().map(|t| t.at + t.ttl).min() {
            self.desktop.wake_after(end - now);
        }
        let desktop = self.desktop.notices();
        if desktop.len() == 0 && session.is_empty() {
            return None;
        }
        let mut stack = column()
            .absolute()
            .right(px(18.))
            .bottom(px(18.))
            .w(px(368.).min(window.viewport_size().width - px(36.)))
            .max_h(relative(0.72))
            .id("feedback-stack")
            .map(crate::scrollbar::vertical)
            .gap_2();
        for t in session.iter() {
            let body = column()
                .flex_1()
                .gap_1()
                .child(div().whitespace_normal().child(t.text.to_string()))
                .when_some(t.sub.as_ref(), |b, sub| {
                    b.child(label(sub.to_string()).whitespace_normal())
                });
            stack = stack.child(
                row()
                    .w_full()
                    .flex_shrink_0()
                    .occlude()
                    .rounded_xl()
                    .border_1()
                    .border_color(rgb(LINE))
                    .shadow_md()
                    .bg(rgb(PANEL))
                    .p_3()
                    .gap_3()
                    .child(badge("\u{e181}", BLUE))
                    .child(body),
            );
        }
        Some(
            column()
                .absolute()
                .inset_0()
                .child(stack.children(desktop.map(|n| notice_card(n, cx)))),
        )
    }
}
