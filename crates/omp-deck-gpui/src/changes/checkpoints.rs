use super::*;
use deck_core::checkpoints::CheckpointKind;
use desktop::CheckpointPreview;
use std::time::{Duration, SystemTime};

impl Deck {
    pub(super) fn checkpoint_timeline(&self, compact: bool, cx: &Context<Self>) -> Div {
        let Some(v) = self.desktop.changes() else {
            return div();
        };
        let cp = &v.checkpoints;
        let frame = || card_surface().flex_1().min_h_0();
        let empty = |title: &str, message: &str| {
            frame()
                .justify_center()
                .items_center()
                .gap_2()
                .p_4()
                .child(icon("\u{e176}").text_color(rgb(BLUE)))
                .child(heading(title.to_owned()))
                .child(label(message.to_owned()).text_center())
        };
        if cp.session.is_none() {
            return empty(
                "No session file",
                "Open a session tab to see its checkpoints.",
            );
        }
        let Some(data) = &cp.view else {
            return empty(
                "Reading checkpoints…",
                "Fetching snapshots for this session.",
            );
        };
        if let Some(error) = &data.error {
            return empty("Could not read checkpoints", error);
        }
        if data.repo.is_none() {
            return empty(
                "Not a Git repository",
                "Checkpoints are available for sessions in a Git repository.",
            );
        }
        if data.items.is_empty() {
            return if cp.disabled {
                empty(
                    "Checkpoints are off",
                    "Enable checkpoints under Settings → Agent tools for new sessions.",
                )
            } else {
                empty(
                    "No checkpoints yet",
                    "The agent takes a snapshot before the first edit in each turn.",
                )
            };
        }
        let uid = self.desktop.active();
        let guard = |seq: u32, rollback: bool| {
            let session = cp.session.clone();
            cx.listener(move |d, _: &ClickEvent, _, cx| {
                let Some(v) = d.desktop.changes() else { return };
                let current = &v.checkpoints;
                if !v.show_checkpoints
                    || d.desktop.active() != uid
                    || current.session != session
                    || !current
                        .view
                        .as_ref()
                        .is_some_and(|view| view.items.iter().any(|item| item.seq == seq))
                {
                    return;
                }
                if rollback {
                    if current.blocked.is_none() && current.restoring.is_none() {
                        d.desktop.changes_action(Act::RollBack(seq));
                    }
                } else if current.preview.seq() == Some(seq)
                    && d.review.checkpoint_hidden != Some((uid, seq))
                    && !matches!(current.preview, CheckpointPreview::Failed(..))
                {
                    d.review.checkpoint_hidden = Some((uid, seq));
                } else {
                    let already_loaded = current.preview.seq() == Some(seq)
                        && !matches!(current.preview, CheckpointPreview::Failed(..));
                    d.review.checkpoint_hidden = None;
                    if !already_loaded {
                        d.desktop.changes_action(Act::PreviewCheckpoint(seq));
                    }
                }
                cx.notify();
            })
        };
        let time = SystemTime::now();
        let selected = cp
            .preview
            .seq()
            .filter(|seq| self.review.checkpoint_hidden != Some((uid, *seq)));
        let mut timeline = column()
            .id("checkpoint-timeline")
            .flex_1()
            .overflow_y_scroll()
            .p_2()
            .gap_1();
        for item in &data.items {
            let seq = item.seq;
            let safety = item.kind == CheckpointKind::Rollback;
            let active = selected == Some(seq);
            let color = if safety { GOLD } else { BLUE };
            let age = desktop::fleet::format_age(
                time,
                SystemTime::UNIX_EPOCH + Duration::from_millis(item.at_unix_ms),
            );
            let body = column()
                .w_full()
                .min_w_0()
                .gap_1()
                .child(
                    row()
                        .gap_1()
                        .child(pill(format!("#{seq}"), color))
                        .child(
                            label(if safety {
                                "Before rollback"
                            } else {
                                "Before turn"
                            })
                            .text_color(rgb(color))
                            .truncate()
                            .flex_1(),
                        )
                        .child(label(age).flex_none()),
                )
                .when(!item.prompt.is_empty(), |col| {
                    col.child(label(item.prompt.clone()).line_clamp(2))
                });
            timeline = timeline.child(
                div()
                    .id(("checkpoint", seq))
                    .group("checkpoint-row")
                    .relative()
                    .flex()
                    .items_stretch()
                    .flex_shrink_0()
                    .gap_2()
                    .child(
                        column()
                            .relative()
                            .w(px(10.))
                            .flex_none()
                            .items_center()
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom(px(-4.))
                                    .w(px(1.))
                                    .bg(rgb(LINE)),
                            )
                            .child(div().mt(px(13.)).size(px(8.)).rounded_full().bg(rgb(color))),
                    )
                    .child(
                        control("checkpoint-preview")
                            .min_w_0()
                            .flex_1()
                            .p_2()
                            .border_color(rgb(if active { BLUE } else { LINE }))
                            .when(active, |b| b.bg(rgb(SELECT)))
                            .child(body)
                            .tooltip(crate::inventory::tip(if active {
                                "Collapse rollback preview"
                            } else {
                                "Preview what would change"
                            }))
                            .on_click(guard(seq, false)),
                    )
                    .child(
                        row()
                            .absolute()
                            .bottom_0()
                            .right_0()
                            .gap_1()
                            .bg(rgb(PANEL))
                            .rounded_md()
                            .invisible()
                            .group_hover("checkpoint-row", |s| s.visible())
                            .child(
                                control("preview-row")
                                    .child(if active { "Hide" } else { "Preview" })
                                    .on_click(guard(seq, false)),
                            )
                            .child(
                                control("rollback-row")
                                    .child("Roll back…")
                                    .text_color(rgb(GOLD))
                                    .when(cp.blocked.is_none() && cp.restoring.is_none(), |b| {
                                        b.on_click(guard(seq, true))
                                    })
                                    .when(cp.blocked.is_some() || cp.restoring.is_some(), |b| {
                                        b.opacity(0.6).tooltip(crate::inventory::tip(
                                            cp.blocked
                                                .as_deref()
                                                .unwrap_or("Restoring a checkpoint"),
                                        ))
                                    }),
                            ),
                    ),
            );
        }
        let list = card_surface()
            .w(relative(if compact { 0.40 } else { 0.34 }))
            .min_w(px(195.))
            .flex_none()
            .min_h_0()
            .child(
                row()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .flex_shrink_0()
                    .child(heading("Checkpoints").flex_1())
                    .child(pill(data.items.len().to_string(), BLUE)),
            )
            .child(timeline);
        let preview_title = selected.map_or("Rollback preview".to_owned(), |seq| {
            format!("Rollback preview · #{seq}")
        });
        let mut preview = frame().bg(rgb(CANVAS)).child(
            row()
                .px_3()
                .py_2()
                .flex_wrap()
                .flex_shrink_0()
                .border_b_1()
                .border_color(rgb(LINE))
                .child(heading(preview_title).flex_1())
                .when_some(selected, |r, seq| {
                    if cp.restoring == Some(seq) {
                        r.child(busy_ring()).child(label("Rolling back…"))
                    } else if cp.blocked.is_none() && cp.restoring.is_none() {
                        r.child(
                            control("rollback-checkpoint")
                                .py_1()
                                .px_2()
                                .text_color(rgb(GOLD))
                                .child("Roll back…")
                                .on_click(guard(seq, true)),
                        )
                    } else {
                        r
                    }
                }),
        );
        if let Some(reason) = &cp.blocked {
            preview = preview.child(
                label(reason.clone())
                    .mx_2()
                    .mt_2()
                    .px_2()
                    .py_1()
                    .flex_shrink_0()
                    .bg(rgb(0x211f20))
                    .border_1()
                    .border_color(rgb(GOLD))
                    .rounded_md()
                    .text_color(rgb(GOLD)),
            );
        }
        let mut details = column()
            .id("checkpoint-deltas")
            .flex_1()
            .overflow_y_scroll()
            .p_2()
            .gap_2();
        match &cp.preview {
            CheckpointPreview::Loading(seq) if selected == Some(*seq) => {
                details = details.child(
                    row()
                        .flex_shrink_0()
                        .child(busy_ring())
                        .child(label("Comparing this checkpoint with the working tree…")),
                );
            }
            CheckpointPreview::Failed(seq, error) if selected == Some(*seq) => {
                details = details
                    .child(label(error.clone()).text_color(rgb(RED)).flex_shrink_0())
                    .child(
                        row().child(
                            control("retry-checkpoint-preview")
                                .child("Retry preview")
                                .on_click(guard(*seq, false)),
                        ),
                    );
            }
            CheckpointPreview::Ready(seq, files, total) if selected == Some(*seq) => {
                let count = match *total {
                    0 => "The working tree matches this checkpoint".to_owned(),
                    1 => "1 file would change".to_owned(),
                    n => format!("{n} files would change"),
                };
                details = details.child(column().gap_1().flex_shrink_0().p_2().rounded_md().border_1().border_color(rgb(LINE)).bg(rgb(SURFACE))
                    .child(heading(count)).child(label("Rollback restores the working tree, preserves staged changes, and saves a safety checkpoint first.")));
                for file in files {
                    // The host compares checkpoint → current. Present the inverse as the rollback effect.
                    let (effect, color) = match file.status {
                        'A' | 'C' => ("Remove", RED),
                        'D' => ("Restore", TEAL),
                        'R' => ("Rename back", BLUE),
                        _ => ("Revert", GOLD),
                    };
                    let path = match (&file.old_path, file.status) {
                        (Some(old), 'R') => format!("{} → {old}", file.path),
                        _ => file.path.clone(),
                    };
                    let mut lines = row().gap_1().flex_none();
                    if let Some(n) = file.removed.filter(|&n| n > 0) {
                        lines = lines.child(label(format!("+{n}")).text_color(rgb(TEAL)));
                    }
                    if let Some(n) = file.added.filter(|&n| n > 0) {
                        lines = lines.child(label(format!("−{n}")).text_color(rgb(RED)));
                    }
                    if file.added.is_none() && file.removed.is_none() {
                        lines = lines.child(label("No line counts"));
                    }
                    details = details.child(
                        row()
                            .flex_shrink_0()
                            .px_2()
                            .py_1()
                            .gap_2()
                            .border_b_1()
                            .border_color(rgb(LINE))
                            .child(pill(effect, color))
                            .child(
                                label(path)
                                    .font_family("JetBrains Mono")
                                    .min_w_0()
                                    .flex_1()
                                    .text_color(rgb(INK)),
                            )
                            .child(lines),
                    );
                }
                if files.len() < *total as usize {
                    details = details.child(
                        label(format!(
                            "{} more files not shown",
                            *total as usize - files.len()
                        ))
                        .flex_shrink_0(),
                    );
                }
            }
            _ => {
                details = details.child(label("Select a checkpoint to see exactly what would change before you roll back.").flex_shrink_0());
            }
        }
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .gap_2()
            .child(list)
            .child(preview.child(details))
    }
}
