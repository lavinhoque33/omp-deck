//! The notification inbox: the gateway's entries and the pending review requests, with the title
//! bar's actions (open, dismiss, clear all, settings).

use crate::{Deck, chrome::ink as rgb, chrome::*};
use desktop::{InboxId, InboxRow, InboxTone};
use gpui::{prelude::*, *};

const BELL: &str = "\u{e059}";
const SETTINGS: &str = "\u{e154}";
const CLOSE: &str = "\u{e1b2}";
const CAUGHT_UP: &str = "\u{e226}";
const DANGER: u32 = 0xff7b86;
const SURFACE: u32 = 0x192a3f;

fn tint(tone: InboxTone) -> u32 {
    match tone {
        InboxTone::Ok => TEAL,
        InboxTone::Danger => DANGER,
        InboxTone::Warn => GOLD,
        InboxTone::Weak => MUTED,
        InboxTone::Accent => BLUE,
    }
}

impl Deck {
    pub(super) fn inbox_panel(&self, cx: &Context<Self>) -> Div {
        let rows = self.desktop.inbox();
        let count = rows.len();
        let clearable = rows.iter().any(|r| r.dismissable);
        let header = row()
            .flex_shrink_0()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(icon(BELL).text_color(rgb(BLUE)))
            .child(heading("Notifications"))
            .when(count > 0, |d| {
                d.child(
                    div()
                        .px_2()
                        .rounded_full()
                        .bg(rgb(GOLD))
                        .text_color(rgb(0x09111d))
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(count.to_string()),
                )
            })
            .child(div().flex_1())
            .child(
                button("inbox-clear")
                    .child("Clear all")
                    .when(!clearable, |b| b.opacity(0.45))
                    .when(clearable, |b| {
                        b.on_click(cx.listener(|d, _, _, cx| {
                            d.desktop.inbox_clear();
                            cx.notify();
                        }))
                    }),
            )
            .child(
                button("inbox-settings")
                    .child(icon(SETTINGS))
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.desktop.inbox_settings();
                        d.commands = None;
                        d.request_focus = true;
                        cx.notify();
                    })),
            )
            .child(
                button("inbox-close")
                    .child(icon(CLOSE))
                    .on_click(cx.listener(|d, _, _, cx| d.close_commands(cx))),
            );
        let body = if rows.is_empty() {
            column()
                .id("empty-inbox")
                .items_center()
                .gap_1()
                .py_6()
                .child(icon(CAUGHT_UP).text_size(px(26.)).text_color(rgb(TEAL)))
                .child(label("You're all caught up"))
        } else {
            let mut list = column().id("inbox-rows").overflow_y_scroll().p_2().gap_2();
            for (i, r) in rows.into_iter().enumerate() {
                list = list.child(self.inbox_row(i, r, cx));
            }
            list
        };
        panel()
            .shadow_lg()
            .w(px(380.))
            .max_w_full()
            .max_h(relative(0.8))
            .child(header)
            .child(body)
    }

    fn inbox_row(&self, i: usize, r: InboxRow, cx: &Context<Self>) -> Stateful<Div> {
        let mut sub = r.project;
        if !sub.is_empty() {
            sub.push_str(" · ");
        }
        sub.push_str(&r.age);
        let id = r.id.clone();
        let dismiss = match &r.id {
            InboxId::Entry(target) if r.dismissable => Some(target.clone()),
            _ => None,
        };
        row()
            .id(("inbox-row", i))
            .flex_shrink_0()
            .items_start()
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
            .cursor_pointer()
            .hover(|s| crate::chrome::lift(s).bg(rgb(SELECT)))
            .child(icon(r.icon).flex_shrink_0().text_color(rgb(tint(r.tone))))
            .child(
                column()
                    .flex_1()
                    .gap_0p5()
                    .child(heading(r.title).text_size(px(13.5)))
                    .child(label(sub).text_size(px(11.5)))
                    .child(div().text_size(px(12.5)).child(r.body)),
            )
            .when_some(dismiss, |d, target| {
                d.child(
                    button(("inbox-dismiss", i))
                        .flex_shrink_0()
                        .p_1()
                        .child(icon(CLOSE).text_size(px(14.)))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            // The row behind it would open the session.
                            cx.stop_propagation();
                            d.desktop.inbox_dismiss(target.clone());
                            cx.notify();
                        })),
                )
            })
            .on_click(cx.listener(move |d, _, _, cx| {
                d.desktop.inbox_open(id.clone());
                d.commands = None;
                d.request_focus = true;
                cx.notify();
            }))
    }
}
