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
        c(RunCol::Status, "Status", "Badges", 210., false, 3),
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
            column().flex_1().gap_1().child(cols_header).child(
                uniform_list(
                    "inv-running",
                    n,
                    cx.processor(move |d, range: Range<usize>, _, cx| {
                        d.running_rows(range, &widths, cx)
                    }),
                )
                .track_scroll(&self.inventory.running)
                .flex_1(),
            )
        };
        column()
            .flex_1()
            .gap(px(8.))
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
            .h(px(HEAD_H))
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
                .text_size(px(13.))
                .text_color(rgb(BLUE))
            });
            let mut h = cell(c.col, c.w, c.right)
                .id(("inv-run-head", i))
                .gap_1()
                .cursor_pointer()
                .text_size(px(12.5))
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
        let name = r.name().to_owned();
        let mut line = row_base(("inv-run-row", pos), selected, false)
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
                    .text_size(px(size))
                    .text_color(rgb(color))
                    .child(t.to_owned())
            };
            line = line.child(match col {
                RunCol::Title => base.child(
                    div()
                        .truncate()
                        .text_size(px(13.5))
                        .text_color(rgb(INK))
                        .child(session_title(&r.title)),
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
                    let mut pills = row().gap_1().overflow_hidden();
                    if killing {
                        pills = pills.child(pill("Killing…", DANGER));
                    }
                    if r.flags.in_tab {
                        pills = pills.child(pill("Open in tab", BLUE));
                    }
                    if r.flags.busy {
                        pills = pills.child(pill("Busy", GOLD));
                    }
                    if r.flags.attention {
                        pills = pills.child(pill("Attention", GOLD));
                    }
                    base.child(pills)
                }
            });
        }
        let kill_name = name.clone();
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
                    small_wide(("inv-run-kill", pos), "Kill", can_kill).when(can_kill, |b| {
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
                .gap_3()
                .child(heading(format!(
                    "{} selected · frees {}",
                    plan.count,
                    human_size(plan.bytes)
                )))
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
            row().child(heading(format!(
                "{} · {} in total",
                plural(run.rows().len(), "running session", "running sessions"),
                human_size(run.total_bytes())
            )))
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
            .h(px(FOOT_H))
            .flex_shrink_0()
            .gap_3()
            .child(left)
            .children(tmux)
            .child(div().flex_1())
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

/// Hover text of a running row.
fn row_tip(r: &RunRow) -> String {
    let mut t = format!("{}\nSession: {}\nUptime: {}", r.title, r.name(), r.uptime);
    if let Some(m) = r.raw.memory {
        t.push_str(&format!(
            "\nMemory: {} · {}",
            human_size(m.bytes),
            plural(m.processes as usize, "process", "processes")
        ));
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
        .text_size(px(12.))
        .text_color(rgb(DANGER))
        .child(icon(ic::CIRCLE_STOP).text_size(px(13.)))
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
