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
            .child(heading("Activity").flex_1())
            .when(count > 0, |d| d.child(pill(count.to_string(), BLUE)))
            .child(
                crate::chrome::raised_button("inbox-clear")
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
                crate::chrome::icon_button("inbox-settings", SETTINGS)
                    .map(crate::chrome::raised)
                    .tooltip(tip("Notification settings"))
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.desktop.inbox_settings();
                        d.commands = None;
                        d.request_focus = true;
                        cx.notify();
                    })),
            )
            .child(
                crate::chrome::icon_button("inbox-close", CLOSE)
                    .on_click(cx.listener(|d, _, _, cx| d.close_commands(cx))),
            );
        let job = self.desktop.backup_badge();
        let pairing = self.desktop.pairing_badge();
        let body = if rows.is_empty() && job.is_none() && pairing.is_none() {
            column()
                .id("empty-inbox")
                .items_center()
                .gap_1()
                .py_6()
                .child(icon(CAUGHT_UP).text_size(px(26.)).text_color(rgb(TEAL)))
                .child(label("You're all caught up"))
                .into_any_element()
        } else {
            let mut list = column()
                .id("inbox-rows")
                .map(crate::scrollbar::vertical)
                .p_3()
                .gap_2()
                .bg(rgb(PANEL));
            if let Some(p) = pairing {
                list = list.child(
                    panel()
                        .flex_none()
                        .p_3()
                        .gap_1()
                        .border_color(rgb(GOLD))
                        .child(
                            row()
                                .child(heading(p.label).flex_1().text_color(rgb(GOLD)))
                                .child(
                                    crate::chrome::raised_button("resume-pairing")
                                        .child("Review")
                                        .on_click(cx.listener(|d, _, _, cx| {
                                            d.close_commands(cx);
                                            d.desktop.mobile_restore();
                                            cx.notify();
                                        })),
                                ),
                        )
                        .when_some(p.device, |card, (name, platform)| {
                            card.child(label(format!("{name} · {platform} · {} left", p.expires)))
                        }),
                );
            }
            if let Some(job) = job {
                let started = job.started_unix_ms;
                let collapsed = self.activity_fold == Some(started);
                list = list.child(
                    panel()
                        .flex_none()
                        .gap_2()
                        .p_3()
                        .child(
                            button("activity-job")
                                .child(icon(if collapsed { "\u{e06f}" } else { "\u{e06d}" }))
                                .child(heading(job.what.clone()).flex_1())
                                .when_some(job.percent, |b, n| b.child(pill(format!("{n}%"), TEAL)))
                                .on_click(cx.listener(move |d, _, _, cx| {
                                    d.activity_fold = (!collapsed).then_some(started);
                                    cx.notify();
                                })),
                        )
                        .when(!collapsed, |p| {
                            p.when_some(job.folder.clone(), |p, s| p.child(label(s)))
                                .child(label(format!("{} · {}", job.destination, job.started_by)))
                                .when_some(job.stage.clone(), |p, s| {
                                    p.child(label(s).text_color(rgb(BLUE)))
                                })
                                .when_some(job.pass, |p, (i, n)| {
                                    p.child(label(format!("Folder {i} of {n}")))
                                })
                                .when_some(job.fraction, |p, f| {
                                    p.child(
                                        div()
                                            .h(px(5.))
                                            .w_full()
                                            .rounded_full()
                                            .bg(rgb(LINE))
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(relative(f.clamp(0., 1.)))
                                                    .rounded_full()
                                                    .bg(rgb(TEAL)),
                                            ),
                                    )
                                })
                                .child(
                                    row()
                                        .when_some(job.amount.clone(), |r, s| r.child(label(s)))
                                        .child(div().flex_1())
                                        .child(
                                            crate::chrome::raised_button("job-detail")
                                                .child("Details")
                                                .on_click(cx.listener(|d, _, _, cx| {
                                                    d.close_commands(cx);
                                                    d.desktop.open_backup_activity();
                                                })),
                                        )
                                        .when(job.cancelling, |r| r.child(label("Cancelling…")))
                                        .when(job.can_cancel(), |r| {
                                            r.child(
                                                crate::chrome::toned_button(
                                                    "cancel-backup",
                                                    DANGER,
                                                )
                                                .text_color(rgb(DANGER))
                                                .child("Cancel job")
                                                .on_click(cx.listener(move |d, _, _, cx| {
                                                    d.desktop.cancel_current_backup(started);
                                                    cx.notify();
                                                })),
                                            )
                                        }),
                                )
                        }),
                );
            }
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
            list.into_any_element()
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
            .hover(crate::chrome::lift_edge)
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
