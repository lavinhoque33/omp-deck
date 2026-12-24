//! The dialog about a failed GitHub run: its failed jobs, the steps that failed and the end of
//! their logs, each to be added to the message of the session it belongs to.

use crate::{
    Deck,
    backups::widgets::{DANGER, badge, block, danger, modal, note, text, warn},
    chrome::{ink as rgb, *},
    workspace::Insert,
};
use deck_core::ci::FailedJob;
use desktop::ci::FailedRun;
use gpui::{prelude::*, *};

const QUOTE: &str = "\u{e572}";
/// Tallest log shown at once; the rest scrolls.
const LOG_HEIGHT: f32 = 330.;

impl Deck {
    pub(crate) fn failed_run_panel(&self, run: &FailedRun, cx: &Context<Self>) -> Div {
        let mut body = column().gap_3();
        let mut all = 0;
        match &run.read {
            None => {
                body = body.child(
                    row()
                        .gap_2()
                        .py_4()
                        .child(busy_ring())
                        .child(text("Reading the failed jobs from GitHub…")),
                );
            }
            Some(Err(why)) => body = body.child(danger(why.clone())),
            Some(Ok(read)) => {
                all = read.jobs.len();
                if all == 0 {
                    body = body.child(warn(
                        "GitHub lists no failed job for this run. It may have been started again.",
                    ));
                }
                for (i, job) in read.jobs.iter().enumerate() {
                    body = body.child(self.failed_job(i, job, cx));
                }
                if read.more > 0 {
                    body = body.child(note(format!(
                        "{} more failed jobs are on GitHub.",
                        read.more
                    )));
                }
            }
        }
        let url = run.run.url.clone();
        let footer = row()
            .child(
                neutral_button("failed-run-open")
                    .child(icon(desktop::chat_glyph("external-link")))
                    .child("Open on GitHub")
                    .on_click(cx.listener(move |d, _, _, _| d.desktop.open_terminal_link(&url))),
            )
            .child(
                neutral_button("failed-run-again")
                    .child(icon(desktop::chat_glyph("refresh")))
                    .child("Read again")
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.desktop.reread_failed_run();
                        cx.notify();
                    })),
            )
            .when(all > 1, |f| {
                f.child(
                    raised_button("failed-run-all")
                        .child(icon(QUOTE))
                        .child("Add all to message")
                        .on_click(cx.listener(|d, _, w, cx| d.quote_failed_jobs(None, w, cx))),
                )
            })
            .child(
                neutral_button("failed-run-close")
                    .child("Close")
                    .on_click(cx.listener(|d, _, _, cx| d.close_failed_run(cx))),
            );
        modal(
            "failed-run",
            860.,
            desktop::chat_glyph("circle-x"),
            format!("Why {} failed", run.run.name),
            format!(
                "{} at {}, {}",
                run.branch,
                run.commit,
                run.run.describe(deck_core::ci::unix_ms())
            ),
            DANGER,
            None,
            body,
            footer,
        )
    }

    fn failed_job(&self, index: usize, job: &FailedJob, cx: &Context<Self>) -> Div {
        let url = job.url.clone();
        let log = job.log.excerpt().cloned();
        let head = row()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(job.name.clone()),
            )
            .child(div().flex_1())
            .when_some(log.clone(), |head, log| {
                head.child(copy_block(
                    ("failed-job-copy", index),
                    "Copy this part of the log",
                    move |_| Some(log.lines.join("\n")),
                ))
            })
            .child(
                compact(neutral_button(("failed-job-open", index)))
                    .child(icon(desktop::chat_glyph("external-link")).text_size(rems(0.86)))
                    .child("GitHub")
                    .tooltip(crate::inventory::tip("Open this job on GitHub"))
                    .on_click(cx.listener(move |d, _, _, _| d.desktop.open_terminal_link(&url))),
            )
            .child(
                compact(raised_button(("failed-job-add", index)))
                    .child(icon(QUOTE).text_size(rems(0.86)))
                    .child("Add to message")
                    .tooltip(crate::inventory::tip(
                        "Put this log into your message; nothing is sent",
                    ))
                    .on_click(
                        cx.listener(move |d, _, w, cx| d.quote_failed_jobs(Some(index), w, cx)),
                    ),
            );
        block()
            .gap_2()
            .child(head)
            .when(!job.steps.is_empty(), |b| {
                b.child(
                    row()
                        .flex_wrap()
                        .gap_2()
                        .children(job.steps.iter().map(|step| badge(step.clone(), DANGER))),
                )
            })
            .child(match log {
                Some(log) => column()
                    .gap_1()
                    .when(log.skipped > 0, |c| {
                        c.child(note(format!(
                            "The last {} of {} lines",
                            log.lines.len(),
                            log.lines.len() + log.skipped
                        )))
                    })
                    .child(
                        // What failed is at the end of a log.
                        crate::scrollbar::vertical(div().id(("failed-job-log", index)))
                            .start_at_end()
                            .pinned()
                            .max_h(px(LOG_HEIGHT))
                            .p_2()
                            .rounded_lg()
                            .bg(code_wash())
                            .font_family(output_family())
                            .text_size(px(11.5))
                            .line_height(px(17.))
                            .text_color(rgb(INK))
                            .whitespace_normal()
                            .child(log.lines.join("\n")),
                    ),
                None => note(job.log.without().unwrap_or_default()),
            })
    }

    pub(super) fn close_failed_run(&mut self, cx: &mut Context<Self>) {
        self.desktop.close_failed_run();
        self.request_focus = true;
        cx.notify();
    }

    /// Puts one failed job, or all, into the message of the run's session; nothing is sent.
    fn quote_failed_jobs(
        &mut self,
        only: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.desktop.failed_run() else {
            return;
        };
        let Some(Ok(read)) = &run.read else {
            return;
        };
        let jobs = match only {
            Some(i) => read.jobs.get(i..=i).unwrap_or_default(),
            None => &read.jobs,
        };
        let message = run.message(jobs);
        let uid = match self.desktop.failed_run_tab() {
            Some(Ok(uid)) => uid,
            Some(Err(why)) => {
                self.desktop.note(why);
                return;
            }
            None => return,
        };
        // The message is behind this dialog, which makes room for it.
        let modal = std::mem::replace(&mut self.was_modal, false);
        if self.insert(uid, Insert::Lines(message), window, cx) {
            self.close_failed_run(cx);
        } else {
            self.was_modal = modal;
            self.desktop.note(
                "This session can't take text right now. Try again once its input is free, or copy the log.",
            );
        }
        cx.notify();
    }
}
