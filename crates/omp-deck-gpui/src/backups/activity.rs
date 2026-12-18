//! Activity shared by the title bar and inbox. The tooltip holds a job identity, not a snapshot.
use super::widgets::{badge, bar, fact, g, scroll_list, text};
use crate::{
    Deck,
    chrome::{ink as rgb, *},
};
use gpui::{prelude::*, *};
use std::time::Duration;

pub(crate) fn activity_bar(fraction: Option<f32>) -> Div {
    bar(fraction)
        .unwrap_or_else(|| {
            div()
                .w_full()
                .h(px(5.))
                .rounded_full()
                .overflow_hidden()
                .bg(rgb(SELECT))
                .child(
                    div().size_full().relative().with_animation(
                        "backup-sweep",
                        Animation::new(Duration::from_millis(1200))
                            .repeat_synced()
                            .with_steps(30),
                        |track, phase| {
                            track.child(
                                div()
                                    .absolute()
                                    .h_full()
                                    .rounded_full()
                                    .bg(rgb(TEAL))
                                    .w(relative(0.35))
                                    .left(relative(phase * 1.35 - 0.35)),
                            )
                        },
                    ),
                )
        })
        .flex_none()
}

struct ActivityTip {
    deck: WeakEntity<Deck>,
    started: u64,
}

pub(crate) fn activity_tip(deck: WeakEntity<Deck>, started: u64, cx: &mut App) -> AnyView {
    cx.new(|_| ActivityTip { deck, started }).into()
}

impl Render for ActivityTip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let started = self.started;
        let Some(deck) = self.deck.upgrade() else {
            return div();
        };
        let Some(job) = deck
            .read(cx)
            .desktop
            .backup_badge()
            .filter(|j| j.started_unix_ms == started)
        else {
            return div();
        };
        let title = row()
            .gap_2()
            .p_3()
            .bg(rgb(SELECT))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(icon(g::CLOUD).text_color(rgb(TEAL)))
            .child(heading("Backup activity").flex_1())
            .child(label(job.elapsed()).text_color(rgb(INK)))
            .when_some(job.percent, |r, n| r.child(badge(format!("{n}%"), TEAL)));
        let details =
            column()
                .gap_2()
                .p_3()
                .child(text(job.what.clone()).font_weight(FontWeight::SEMIBOLD))
                .child(activity_bar(job.fraction))
                .when_some(job.folder.as_ref(), |c, folder| {
                    c.child(fact("Folder", text(folder.clone())))
                })
                .when_some(job.pass, |c, (i, n)| {
                    c.child(fact("Progress", text(format!("Folder {i} of {n}"))))
                })
                .child(fact("Destination", text(job.destination.clone())))
                .when_some(job.stage.as_ref(), |c, stage| {
                    c.child(fact("Stage", text(stage.clone()).text_color(rgb(BLUE))))
                })
                .when_some(job.amount.as_ref(), |c, amount| {
                    c.child(fact("Amount", text(amount.clone())))
                })
                .child(fact("Started by", text(job.started_by.clone())))
                .when(job.cancelling, |c| {
                    c.child(label("Cancelling…").text_color(rgb(GOLD)))
                })
                .when(job.can_cancel(), |c| {
                    let target = self.deck.clone();
                    c.child(row().justify_end().child(
                        danger_button("cancel-backup").child("Cancel job").on_click(
                            move |_, _, cx| {
                                let _ = target.update(cx, |d, cx| {
                                    d.desktop.cancel_current_backup(started);
                                    cx.notify();
                                });
                            },
                        ),
                    ))
                });
        panel()
            .shadow_lg()
            .font_family(family())
            .text_size(rems(0.88))
            .text_color(rgb(INK))
            .w(px(350.).min(window.viewport_size().width - px(16.)))
            .child(title)
            .child(scroll_list(
                "backup-activity-details",
                f32::from(window.viewport_size().height) - 88.,
                details,
            ))
    }
}
