//! The notification inbox: the gateway's entries and the pending review requests, with the title
//! bar's actions (open, dismiss, clear all, settings).

use crate::inventory::{pill, tip};
use crate::{Deck, chrome::ink as rgb, chrome::*};
use desktop::{InboxGroup, InboxId, InboxRow, InboxTone};
use gpui::{prelude::*, *};
use std::collections::HashSet;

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
    pub(super) fn inbox_panel(&self, folded: &HashSet<InboxGroup>, cx: &Context<Self>) -> Div {
        let mut rows = self.desktop.inbox();
        let count = rows.len();
        let clearable = rows.iter().any(|r| r.dismissable);
        let header = row()
            .flex_shrink_0()
            .p_4()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .rounded_lg()
                    .p_2()
                    .bg(rgb(SELECT))
                    .child(icon(BELL).text_color(rgb(BLUE))),
            )
            .child(heading("Activity inbox").flex_1())
            .when(count > 0, |d| d.child(pill(count.to_string(), BLUE)))
            .child(
                button("inbox-clear")
                    .child("Clear all")
                    .tooltip(tip(
                        "Dismiss notifications. Review requests stay until answered.",
                    ))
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
                    .tooltip(tip("Notification settings"))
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
            let mut list = column()
                .id("inbox-rows")
                .overflow_y_scroll()
                .p_3()
                .gap_2()
                .bg(rgb(0x09111d));
            // Stable order preserves outstanding reviews and newest-first events within a section.
            rows.sort_by_key(|r| r.group);
            let mut entries = rows.into_iter().enumerate().peekable();
            while let Some((_, first)) = entries.peek() {
                let group = first.group;
                let (name, color) = match group {
                    InboxGroup::Attention => ("Needs attention", GOLD),
                    InboxGroup::Failures => ("Failures", DANGER),
                    InboxGroup::Messages => ("Agent messages", BLUE),
                    InboxGroup::Finished => ("Completed turns", TEAL),
                    InboxGroup::Ended => ("Ended sessions", MUTED),
                };
                let closed = folded.contains(&group);
                let mut items = column().gap_2().flex_shrink_0();
                let mut total = 0usize;
                while let Some((i, r)) = entries.next_if(|(_, r)| r.group == group) {
                    total += 1;
                    if !closed {
                        items = items.child(self.inbox_row(i, r, cx));
                    }
                }
                list = list
                    .child(
                        button(name)
                            .flex_shrink_0()
                            .text_color(rgb(color))
                            .child(icon(if closed { "\u{e06f}" } else { "\u{e06d}" }))
                            .child(heading(name).flex_1().text_size(px(13.)))
                            .child(pill(total.to_string(), color))
                            .on_click(cx.listener(move |d, _, _, cx| {
                                if let Some(super::View::Inbox(set)) =
                                    d.commands.as_mut().map(|c| &mut c.view)
                                {
                                    if !set.insert(group) {
                                        set.remove(&group);
                                    }
                                    cx.notify();
                                }
                            })),
                    )
                    .when(!closed, |l| l.child(items));
            }
            list
        };
        panel()
            .shadow_lg()
            .w(px(486.))
            .max_w_full()
            .max_h(relative(0.8))
            .child(header)
            .child(body)
    }

    fn inbox_row(&self, i: usize, r: InboxRow, cx: &Context<Self>) -> Stateful<Div> {
        let (action, dismiss) = match &r.id {
            InboxId::Review(_) => ("Review changes", None),
            InboxId::Entry(target) => (
                if r.group == InboxGroup::Attention {
                    "Respond in session"
                } else {
                    "Open session"
                },
                Some(target.clone()),
            ),
        };
        let mut source = r.project;
        if r.group == InboxGroup::Messages
            && let Some(tab) = self
                .tabs
                .iter()
                .find(|t| Some(&t.target) == dismiss.as_ref())
        {
            if !source.is_empty() {
                source.push_str("  /  ");
            }
            source.push_str(&tab.label);
        }
        let tint = tint(r.tone);
        let id = r.id;
        row()
            .id(("inbox-row", i))
            .flex_shrink_0()
            .items_start()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_l_2()
            .border_color(rgb(tint).alpha(0.48))
            .bg(rgb(SURFACE))
            .cursor_pointer()
            .hover(|s| crate::chrome::lift(s).bg(rgb(SELECT)))
            .child(icon(r.icon).flex_shrink_0().text_color(rgb(tint)))
            .child(
                column()
                    .flex_1()
                    .gap_1()
                    .child(
                        row()
                            .child(label(source).truncate().flex_1())
                            .child(label(r.age).flex_none()),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(14.))
                            .child(r.title),
                    )
                    .when(!r.body.is_empty(), |c| {
                        c.child(label(r.body).text_size(px(12.5)))
                    })
                    .child(
                        row()
                            .mt_1()
                            .child(label(action).text_color(rgb(BLUE)))
                            .child(icon("\u{e06f}").text_color(rgb(BLUE)).text_size(px(12.))),
                    ),
            )
            .when_some(dismiss, |d, target| {
                d.child(
                    button(("inbox-dismiss", i))
                        .tooltip(tip("Dismiss notification"))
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
                d.close_commands(cx);
            }))
    }
}
