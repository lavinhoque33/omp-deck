//! The Running view of the hub: the live omp sessions with the memory they use, bulk kill.

use super::sessions::row_base;
use super::*;
use desktop::inventory::{Check, RunCol, RunRow, backend_label, plural};
use std::ops::Range;

const CHECK_W: f32 = 30.;
const KILL_W: f32 = 78.;
const TITLE_MIN: f32 = 170.;

struct Col {
    col: RunCol,
    label: &'static str,
    tip: &'static str,
    w: f32,
    right: bool,
    /// Place in the order columns are dropped when the table is too narrow (`0` = never).
    drop: u8,
}

fn columns() -> [Col; 6] {
    let c = |col, label, tip, w, right, drop| Col {
        col,
        label,
        tip,
        w,
        right,
        drop,
    };
    [
        c(
            RunCol::Title,
            "Session",
            "Session title, else the terminal title, else the session name",
            0.,
            false,
            0,
        ),
        c(
            RunCol::Project,
            "Project",
            "Folder the session runs in",
            150.,
            false,
            2,
        ),
        c(
            RunCol::Backend,
            "Backend",
            "What keeps the session alive",
            90.,
            false,
            1,
        ),
        c(
            RunCol::Ram,
            "RAM",
            "Memory of the whole process tree (shared pages are split between their users)",
            90.,
            true,
            0,
        ),
        c(
            RunCol::Uptime,
            "Uptime",
            "Time since the session's process started",
            90.,
            true,
            4,
        ),
        c(
            RunCol::Status,
            "Status",
            "Current activity and whether the session is open in a tab",
            156.,
            false,
            0,
        ),
    ]
}

fn fit(avail: f32) -> Vec<Col> {
    let mut cols: Vec<Col> = columns().into();
    let need =
        |cols: &[Col]| CHECK_W + KILL_W + 8. + TITLE_MIN + cols.iter().map(|c| c.w).sum::<f32>();
    while need(&cols) > avail {
        let Some(at) = cols
            .iter()
            .enumerate()
            .filter(|(_, c)| c.drop > 0)
            .min_by_key(|(_, c)| c.drop)
            .map(|(i, _)| i)
        else {
            break;
        };
        cols.remove(at);
    }
    cols
}

fn cell(col: RunCol, w: f32, right: bool) -> Div {
    let d = div()
        .h_full()
        .flex()
        .items_center()
        .px(px(8.))
        .overflow_hidden();
    let d = if col == RunCol::Title {
        d.flex_1().min_w(px(TITLE_MIN))
    } else {
        d.w(px(w)).flex_shrink_0()
    };
    if right { d.justify_end() } else { d }
}

impl Deck {
    pub(super) fn running_mode(
        &self,
        view: &HubView<'_>,
        content_w: f32,
        cx: &Context<Self>,
    ) -> Div {
        let run = view.run;
        let body = if !run.loaded() {
            empty(ic::HARD_DRIVE, "Looking for running sessions…", "")
        } else if run.rows().is_empty() {
            empty(
                ic::CPU,
                "No running sessions",
                "omp sessions that OmpDeck keeps alive show up here with the memory they use.",
            )
        } else {
            let cols = fit(content_w - 34.);
            let cols_header = self.running_header(view, &cols, cx);
            let n = run.order().len();
            let widths: Vec<(RunCol, f32, bool)> =
                cols.iter().map(|c| (c.col, c.w, c.right)).collect();
            column()
                .flex_1()
                .min_h_0()
                .gap_1()
                .child(cols_header)
                .child(crate::scrollbar::uniform(
                    "inv-running-scroll",
                    &self.inventory.running,
                    uniform_list(
                        "inv-running",
                        n,
                        cx.processor(move |d, range: Range<usize>, _, cx| {
                            d.running_rows(range, &widths, cx)
                        }),
                    )
                    .track_scroll(&self.inventory.running)
                    .w_full()
                    .flex_1()
                    .min_h_0(),
                ))
        };
        column()
            .flex_1()
            .gap(px(8.))
            .when(run.loaded() && !run.rows().is_empty(), |d| {
                d.child(running_overview(view))
            })
            .child(pane().flex_1().child(body))
            .child(self.running_footer(view, cx))
    }

    fn running_header(&self, view: &HubView<'_>, cols: &[Col], cx: &Context<Self>) -> Div {
        let run = view.run;
        let state = match run.header_check() {
            Check::None => 0,
            Check::Some => 1,
            Check::All => 2,
        };
        let mut head = row()
            .gap_0()
            .h(rems(HEAD_H / 14.))
            .flex_shrink_0()
            .rounded_md()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(RAISED))
            .child(
                div()
                    .id("inv-run-check-all")
                    .w(px(CHECK_W))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .tooltip(tip("Select / clear every running session"))
                    .child(checkbox(state))
                    .on_click(
                        cx.listener(|d, _, _, cx| d.inventory_edit(cx, |e| e.run.toggle_all())),
                    ),
            );
        for (i, c) in cols.iter().enumerate() {
            let active = run.sort.col == c.col;
            let col = c.col;
            let arrow = active.then(|| {
                icon(if run.sort.desc {
                    ic::ARROW_DOWN
                } else {
                    ic::ARROW_UP
                })
                .text_size(rems(13. / 14.))
                .text_color(rgb(BLUE))
            });
            let mut h = cell(c.col, c.w, c.right)
                .id(("inv-run-head", i))
                .gap_1()
                .cursor_pointer()
                .text_size(rems(12.5 / 14.))
                .text_color(rgb(if active { INK } else { MUTED }))
                .border_1()
                .border_color(transparent_black())
                .rounded_md()
                .hover(|s| crate::chrome::lift(s).text_color(rgb(INK)))
                .tooltip(tip(&format!("{} — click to sort", c.tip)))
                .child(c.label)
                .children(arrow);
            h = h.on_click(cx.listener(move |d, _, _, cx| {
                d.inventory_edit(cx, |e| {
                    e.run.sort.click(col);
                    e.run.mark_order_dirty();
                })
            }));
            head = head.child(h);
        }
        head.child(div().w(px(KILL_W + 8.)).flex_shrink_0())
    }

    fn running_rows(
        &self,
        range: Range<usize>,
        cols: &[(RunCol, f32, bool)],
        cx: &Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let Some(view) = self.desktop.inventory() else {
            return Vec::new();
        };
        let run = view.run;
        let can_kill = view.input.can_stop && !run.any_killing();
        range
            .filter_map(|pos| {
                let r = run.order().get(pos).and_then(|&i| run.rows().get(i))?;
                Some(self.running_row(
                    pos,
                    r,
                    cols,
                    run.is_selected(r.name()),
                    can_kill,
                    run.is_killing(r.name()),
                    cx,
                ))
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn running_row(
        &self,
        pos: usize,
        r: &RunRow,
        cols: &[(RunCol, f32, bool)],
        selected: bool,
        can_kill: bool,
        killing: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let mut line = row_base(("inv-run-row", pos), selected, false)
            .w_full()
            .h(px(43.))
            .tooltip(tip(&row_tip(r)))
            .child(
                div()
                    .id(("inv-run-check", pos))
                    .w(px(CHECK_W))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(checkbox(if selected { 2 } else { 0 }))
                    .on_click(cx.listener(move |d, e: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        let shift = e.modifiers().shift;
                        d.inventory_edit(cx, |ed| ed.run.click_row(pos, shift));
                    })),
            );
        for &(col, w, right) in cols {
            let base = cell(col, w, right);
            let text = |t: &str, size: f32, color: u32| {
                div()
                    .truncate()
                    .text_size(rems(size / 14.))
                    .text_color(rgb(color))
                    .child(t.to_owned())
            };
            line = line.child(match col {
                RunCol::Title => base.child(
                    column()
                        .flex_1()
                        .gap_0p5()
                        .child(
                            div()
                                .truncate()
                                .text_size(rems(13.5 / 14.))
                                .text_color(rgb(INK))
                                .child(session_title(&r.title)),
                        )
                        .child(
                            label(r.raw.pid.map_or_else(
                                || backend_label(r).to_owned(),
                                |pid| format!("{} · PID {pid}", backend_label(r)),
                            ))
                            .text_size(rems(11. / 14.))
                            .truncate(),
                        ),
                ),
                RunCol::Project => base.child(text(
                    desktop::inventory::split_project_label(&r.project).0,
                    12.5,
                    INK,
                )),
                RunCol::Backend => base.child(text(backend_label(r), 12.5, MUTED)),
                RunCol::Ram => base.child(text(
                    &r.ram,
                    13.,
                    if r.raw.memory.is_some() { INK } else { MUTED },
                )),
                RunCol::Uptime => base.child(text(&r.uptime, 12.5, INK)),
                RunCol::Status => {
                    let (status, tone) = match (killing, r.flags.attention, r.flags.busy) {
                        (true, _, _) => ("Stopping", DANGER),
                        (_, true, _) => ("Needs input", GOLD),
                        (_, _, true) => ("Working", TEAL),
                        _ => ("Live", MUTED),
                    };
                    base.child(
                        row()
                            .gap_1()
                            .child(pill(status, tone))
                            .when(r.flags.in_tab, |p| p.child(pill("In tab", BLUE))),
                    )
                }
            });
        }
        let kill_name = r.name().to_owned();
        line = line.child(
            div()
                .w(px(KILL_W + 8.))
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_end()
                .pr(px(8.))
                .child(
                    small_wide(("inv-run-kill", pos), "Kill", can_kill)
                        .tooltip(tip("Kill only this process; the saved session stays"))
                        .when(can_kill, |b| {
                            b.on_click(cx.listener(move |d, _, _, cx| {
                                cx.stop_propagation();
                                d.inventory_do(
                                    SessionsAction::KillRunning(vec![kill_name.clone()]),
                                    cx,
                                );
                            }))
                        }),
                ),
        );
        line.on_click(cx.listener(move |d, e: &ClickEvent, _, cx| {
            let shift = e.modifiers().shift;
            d.inventory_edit(cx, |ed| ed.run.click_row(pos, shift));
        }))
    }

    fn running_footer(&self, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        let run = view.run;
        let plan = run.selection_plan();
        let names = run.selected_names();
        let killing = run.any_killing();
        let left = if killing {
            row().child(heading("Killing…"))
        } else if plan.count > 0 {
            row()
                .gap_2()
                .flex_wrap()
                .child(heading(format!("{} selected", plan.count)))
                .child(label(ram_summary(plan.count, plan.unread, plan.bytes)))
                .when(plan.busy > 0, |r| {
                    r.child(label(format!("{} working", plan.busy)).text_color(rgb(GOLD)))
                })
                .when(plan.in_tab > 0, |r| {
                    r.child(label(format!("{} open in tabs", plan.in_tab)).text_color(rgb(GOLD)))
                })
                .child(link("inv-run-clear", "Clear").on_click(
                    cx.listener(|d, _, _, cx| d.inventory_edit(cx, |e| e.run.clear_selection())),
                ))
        } else {
            row().child(label("Select process trees to stop them together"))
        };
        let tmux = run.tmux().then(|| {
            let text = run.tmux_server().map_or_else(
                || "tmux server: not running".to_owned(),
                |m| format!("tmux server: {}", human_size(m.bytes)),
            );
            label(text).id("inv-tmux").tooltip(tip(
                "One process shared by every tmux session; killing sessions does not free it",
            ))
        });
        let on = view.input.can_stop && !killing && plan.count > 0;
        row()
            .min_h(px(FOOT_H))
            .flex_shrink_0()
            .flex_wrap()
            .gap_2()
            .p_2()
            .border_1()
            .border_color(rgb(LINE))
            .rounded_lg()
            .bg(rgb(if plan.count > 0 || killing {
                SELECT
            } else {
                PANE
            }))
            .child(left)
            .children(tmux)
            .child(div().flex_1().min_w_0())
            .child(
                action_button("inv-run-kill-all", ic::CIRCLE_STOP, "Kill…", on, true)
                    .tooltip(tip("Kill the selected sessions' processes"))
                    .when(on, |b| {
                        b.on_click(cx.listener(move |d, _, _, cx| {
                            d.inventory_do(SessionsAction::KillRunning(names.clone()), cx)
                        }))
                    }),
            )
    }
}

fn running_overview(view: &HubView<'_>) -> Div {
    let rows = view.run.rows();
    let (bytes, unread, working, attention) =
        rows.iter()
            .fold((0, 0, 0, 0), |(bytes, unread, working, attention), r| {
                (
                    bytes + r.bytes().unwrap_or(0),
                    unread + usize::from(r.raw.memory.is_none()),
                    working + usize::from(r.flags.busy && !r.flags.attention),
                    attention + usize::from(r.flags.attention),
                )
            });
    row()
        .flex_shrink_0()
        .flex_wrap()
        .gap_2()
        .px_2()
        .py_1()
        .child(
            icon(ic::CPU).text_size(rems(16. / 14.))
                .text_color(rgb(BLUE))
                .flex_shrink_0(),
        )
        .child(heading(plural(rows.len(), "live session", "live sessions")))
        .child(
            label(ram_summary(rows.len(), unread, bytes))
                .id("inv-run-ram-summary")
                .tooltip(tip("Estimated memory of these process trees. Shared pages are counted proportionally.")),
        )
        .child(div().flex_1())
        .child(pill(format!("{working} working"), TEAL))
        .when(attention > 0, |r| r.child(pill(format!("{attention} need input"), GOLD)))
}

fn ram_summary(count: usize, unread: usize, bytes: u64) -> String {
    if count == unread {
        "RAM unavailable".to_owned()
    } else {
        let suffix = if unread > 0 { " (partial)" } else { "" };
        format!("≈{} RAM{suffix}", human_size(bytes))
    }
}

/// Hover text of a running row.
fn row_tip(r: &RunRow) -> String {
    let mut t = format!(
        "{}\nSession: {}\nBackend: {}\nUptime: {}",
        r.title,
        r.name(),
        backend_label(r),
        r.uptime
    );
    if let Some(pid) = r.raw.pid {
        t.push_str(&format!("\nPID: {pid}"));
    }
    if let Some(m) = r.raw.memory {
        t.push_str(&format!(
            "\nMemory: {} · {}",
            human_size(m.bytes),
            plural(m.processes as usize, "process", "processes")
        ));
    } else {
        t.push_str("\nMemory reading unavailable");
    }
    if let Some(cwd) = &r.raw.cwd {
        t.push_str(&format!("\nFolder: {}", cwd.display()));
    }
    t
}

/// A small text button of a row (the kill button).
fn small_wide(id: (&'static str, usize), text: &'static str, enabled: bool) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(24.))
        .w(px(KILL_W))
        .justify_center()
        .rounded_md()
        .border_1()
        .border_color(rgb(0x6e3a44))
        .bg(rgb(0x2a1a22))
        .text_size(rems(12. / 14.))
        .text_color(rgb(DANGER))
        .child(icon(ic::CIRCLE_STOP).text_size(rems(13. / 14.)))
        .child(text)
        .when(enabled, |b| {
            b.cursor_pointer().hover(|s| {
                crate::chrome::lift(s)
                    .border_color(rgb(DANGER))
                    .bg(rgb(0x3a2029))
            })
        })
        .when(!enabled, |b| b.opacity(0.4))
}
