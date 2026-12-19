//! A dependency plan: its tasks as numbered rows, with the prerequisite arrows drawn in a lane
//! gutter on their left (out of the prerequisite's box, along its lane, into the dependent's box
//! with an arrowhead, tinted by the prerequisite's state). Each row paints only the slice of each
//! arrow that crosses it, so the arrows stay joined however tall a task's details grow.
use super::node::{chips, commands, detail, detail_panel, kv, text_block};
use super::*;

/// Height of a task's title line; the arrows meet its middle.
const HEAD_H: f32 = 32.;
const LANE_W: f32 = 9.;
const LANE_PAD: f32 = 7.;

#[derive(Clone, Copy)]
enum Y {
    Top,
    At(f32),
    Bottom,
}

/// One stroke of the gutter, in the gutter's own coordinates.
enum Op {
    V {
        x: f32,
        a: Y,
        b: Y,
        color: Hsla,
        w: f32,
    },
    H {
        x0: f32,
        x1: f32,
        y: f32,
        color: Hsla,
        w: f32,
    },
    Dot {
        x: f32,
        y: f32,
        color: Hsla,
    },
    Arrow {
        x1: f32,
        y: f32,
        color: Hsla,
    },
}

fn gutter_width(lanes: usize) -> f32 {
    if lanes == 0 {
        0.
    } else {
        LANE_PAD + lanes as f32 * LANE_W + 4.
    }
}

/// What row `i` of the plan paints of every arrow crossing it.
/// `open` has bit k set while task k + 1 shows its details (tasks past the 128th are never lit).
fn lane_ops(p: &PlanView, open: u128, i: usize, gutter: f32) -> Vec<Op> {
    let cy = HEAD_H / 2. + 1.;
    let (y_out, y_in) = (cy + 5., cy - 5.);
    let bit = |k: usize| k < 128 && (open >> k) & 1 == 1;
    let mut ops = Vec::new();
    for &Edge { from, to, lane } in &p.edges {
        let (lo, hi) = (from.min(to), from.max(to));
        if i < lo || i > hi {
            continue;
        }
        let x = gutter - LANE_PAD - lane as f32 * LANE_W;
        let lit = bit(from) || bit(to);
        let state = p.tasks[from].state;
        let base = if failed_dependency(state) {
            DANGER
        } else if state == OrchTaskState::Succeeded {
            TEAL
        } else {
            MUTED
        };
        let tint = if lit {
            rgb(base)
        } else {
            blend(LINE, base, 0.75)
        };
        let color: Hsla = tint.into();
        let w = if lit { 2. } else { 1.3 };
        let y_of = |k: usize| if k == from { y_out } else { y_in };
        ops.push(Op::V {
            x,
            a: if i == lo { Y::At(y_of(lo)) } else { Y::Top },
            b: if i == hi { Y::At(y_of(hi)) } else { Y::Bottom },
            color,
            w,
        });
        if i == from {
            ops.push(Op::H {
                x0: x,
                x1: gutter - 1.,
                y: y_out,
                color,
                w,
            });
            ops.push(Op::Dot { x, y: y_out, color });
        }
        if i == to {
            ops.push(Op::H {
                x0: x,
                x1: gutter - 6.,
                y: y_in,
                color,
                w,
            });
            ops.push(Op::Arrow {
                x1: gutter - 1.,
                y: y_in,
                color,
            });
        }
    }
    ops
}

/// The gutter of one row, stretched over the row's whole height.
fn gutter_cell(width: f32, ops: Vec<Op>) -> Div {
    div().relative().flex_shrink_0().w(px(width)).child(
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let (ox, oy) = (bounds.origin.x, bounds.origin.y);
                let h = bounds.size.height;
                let at = |y: Y| match y {
                    Y::Top => px(0.),
                    Y::At(v) => px(v),
                    Y::Bottom => h,
                };
                for op in &ops {
                    match *op {
                        Op::V { x, a, b, color, w } => {
                            let (y0, y1) = (at(a), at(b));
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(ox + px(x - w / 2.), oy + y0),
                                    size(px(w), (y1 - y0).max(px(0.))),
                                ),
                                color,
                            ));
                        }
                        Op::H {
                            x0,
                            x1,
                            y,
                            color,
                            w,
                        } => {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(ox + px(x0), oy + px(y - w / 2.)),
                                    size(px(x1 - x0), px(w)),
                                ),
                                color,
                            ));
                        }
                        Op::Dot { x, y, color } => {
                            window.paint_quad(quad(
                                Bounds::new(
                                    point(ox + px(x - 2.5), oy + px(y - 2.5)),
                                    size(px(5.), px(5.)),
                                ),
                                px(2.5),
                                color,
                                px(0.),
                                transparent_black(),
                                BorderStyle::default(),
                            ));
                        }
                        Op::Arrow { x1, y, color } => {
                            let mut path = PathBuilder::fill();
                            path.move_to(point(ox + px(x1 - 6.), oy + px(y - 3.5)));
                            path.line_to(point(ox + px(x1), oy + px(y)));
                            path.line_to(point(ox + px(x1 - 6.), oy + px(y + 3.5)));
                            path.close();
                            if let Ok(path) = path.build() {
                                window.paint_path(path, color);
                            }
                        }
                    }
                }
            },
        )
        .absolute()
        .size_full(),
    )
}

/// "#3 title · state" lines of the tasks `numbers` name.
fn named(p: &PlanView, numbers: impl Iterator<Item = usize>) -> Div {
    column().gap_1().children(numbers.map(|n| {
        let t = &p.tasks[n - 1];
        let (state, _, color) = task_look(t.state);
        row()
            .gap_1()
            .child(tag(format!("#{n}"), color))
            .child(div().flex_1().min_w_0().truncate().child(t.title.clone()))
            .child(label(state).text_color(rgb(color)))
    }))
}

/// A task in full: its prerequisites and dependents, why it waits, its result; then its
/// session's details when it has one.
fn task_detail(id: SharedString, p: &PlanView, t: &TaskRow, cx: &Context<Deck>) -> Div {
    let (state, glyph, color) = task_look(t.state);
    let mut d = column()
        .gap_2()
        .child(kv("Task", format!("#{} {}", t.number, t.title)))
        .child(kv("State", badge(glyph, state, color)))
        .child(kv(
            "Prerequisites",
            if t.after.is_empty() {
                div().child("nothing: starts right away")
            } else {
                named(p, t.after.iter().copied())
            },
        ));
    if p.tasks.iter().any(|o| o.after.contains(&t.number)) {
        d = d.child(kv(
            "Needed by",
            named(
                p,
                p.tasks
                    .iter()
                    .filter(|o| o.after.contains(&t.number))
                    .map(|o| o.number),
            ),
        ));
    }
    if t.node.is_none() {
        d = d.child(kv(
            "Session",
            match &t.handle {
                Some(h) => format!("{h} (not in the session tree)"),
                None => "not opened yet".to_owned(),
            },
        ));
    }
    if let Some(r) = &t.result {
        d = d.child(text_block(
            SharedString::from(format!("{id}-result")),
            "result".to_owned(),
            color,
            r,
            t.state == OrchTaskState::Succeeded,
        ));
    }
    if let Some(n) = &t.node {
        d = d.child(
            div()
                .pt_2()
                .border_t_1()
                .border_color(rgb(LINE))
                .child(detail(
                    SharedString::from(format!("{id}-node")),
                    n,
                    false,
                    cx,
                )),
        );
    }
    d
}

#[allow(clippy::too_many_arguments)]
fn task_row(
    ci: usize,
    pi: usize,
    p: &PlanView,
    i: usize,
    f: &Fleet,
    gutter: f32,
    lit: u128,
    cx: &Context<Deck>,
) -> Div {
    let t = &p.tasks[i];
    let key = task_key(&p.id, t.number);
    let open = task_open(f, &key, t.state);
    let id = SharedString::from(format!("task-{ci}-{pi}-{i}"));
    let (state, glyph, color) = task_look(t.state);
    let toggle = focusable(row().id("toggle"))
        .flex_1()
        .min_w_0()
        .h_full()
        .px(px(4.))
        .rounded_md()
        .cursor_pointer()
        .hover(|s| s.bg(crate::chrome::hover_wash()))
        .child(chevron(open))
        .child(
            div()
                .size(px(22.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(rgb(color))
                .bg(blend(SURFACE, color, 0.18))
                .text_size(px(11.))
                .font_family(MONO)
                .text_color(rgb(color))
                .child(t.number.to_string()),
        )
        .child(
            heading(t.title.clone())
                .flex_1()
                .min_w_0()
                .text_color(rgb(if task_finished(t.state) { MUTED } else { INK })),
        )
        .child(badge(glyph, state, color))
        .on_navigate(flip(key.clone(), open, cx))
        .when_some(t.node.as_ref(), |b, n| {
            let node = target(n);
            b.on_click(cx.listener(move |d, e: &ClickEvent, _, cx| {
                if e.click_count() == 2 {
                    d.orch_command(O::Open(node.clone()), cx);
                    cx.notify();
                }
            }))
        });
    let head = row()
        .h(px(HEAD_H))
        .gap_1()
        .child(toggle)
        .when_some(t.node.as_ref().and_then(|n| n.cost), |r, c| {
            r.child(label(fmt_cost(c)).font_family(MONO).flex_shrink_0())
        })
        .when_some(t.node.as_ref(), |r, n| r.child(commands(n, false, cx)));
    let mut b = menu::node_menu(column().id(id.clone()), key, open, cx)
        .min_w_0()
        .px(px(6.))
        .pb(px(4.))
        .gap(px(3.))
        .rounded_md()
        .border_1()
        .border_color(if open {
            blend(LINE, BLUE, 0.55)
        } else {
            blend(LINE, INK, 0.16)
        })
        .bg(rgb(PANEL))
        .hover(|s| s.border_color(rgb(HOVER_LINE)))
        .child(head);
    let badges = t.node.as_ref().map(|n| chips(n, true)).unwrap_or_default();
    if !t.after.is_empty() || !badges.is_empty() {
        b = b.child(
            row()
                .flex_wrap()
                .gap_1()
                .pl(px(4.))
                .when(!t.after.is_empty(), |r| {
                    r.child(label("After")).children(t.after.iter().map(|&n| {
                        let dep = &p.tasks[n - 1];
                        let (state, _, color) = task_look(dep.state);
                        let text =
                            if t.state == OrchTaskState::Blocked && failed_dependency(dep.state) {
                                format!("#{n} · {state}")
                            } else {
                                format!("#{n}")
                            };
                        tag(text, color)
                            .id(("dependency", n))
                            .tooltip(crate::inventory::tip(&format!(
                                "#{} {} · {state}",
                                dep.number, dep.title
                            )))
                    }))
                })
                .children(badges),
        );
    }
    if let Some(why) = &t.reason {
        b = b.child(match t.state {
            OrchTaskState::Blocked => notice(g::BAN, "Dependency blocked", DANGER, why),
            OrchTaskState::Interrupted => notice(g::PAUSE, "Task interrupted", GOLD, why),
            _ => row()
                .items_start()
                .gap_1()
                .pl_1()
                .text_size(rems(0.76))
                .text_color(rgb(MUTED))
                .child(icon(glyph).text_size(rems(0.76)).flex_shrink_0())
                .child(div().flex_1().min_w_0().child(why.clone())),
        });
    } else if let Some(r) = &t.result {
        b = b.child(
            row().gap_2().pl(px(4.)).child(tag("result", TEAL)).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .child(first_line(r).to_owned()),
            ),
        );
    }
    let content = column()
        .flex_1()
        .min_w_0()
        .pb(px(4.))
        .child(b)
        .when(open, |c| {
            c.child(detail_panel(
                SharedString::from(format!("{id}-detail")),
                task_detail(id.clone(), p, t, cx),
            ))
        });
    row()
        .items_stretch()
        .gap_0()
        .when(gutter > 0., |r| {
            r.child(gutter_cell(gutter, lane_ops(p, lit, i, gutter)))
        })
        .child(content)
}

/// One plan: a header (fold, summary, age), then its tasks.
pub(super) fn plan(
    ci: usize,
    pi: usize,
    p: &PlanView,
    f: &Fleet,
    now: SystemTime,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let fold = Fold::Plan(p.id.clone());
    let open = f.orch_open(&fold, !p.finished);
    let done = p
        .tasks
        .iter()
        .filter(|t| t.state == OrchTaskState::Succeeded)
        .count();
    let mut head = disclosure("plan-fold", open)
        .flex_wrap()
        .child(icon(g::WORKFLOW).text_size(px(14.)).text_color(rgb(BLUE)))
        .child(heading("Dependency plan"))
        .child(label(p.id.clone()).font_family(MONO))
        .when_some(p.opener.as_ref(), |r, o| {
            r.child(badge(g::FOLDER, format!("of {o}"), MUTED))
        })
        .child(tag(
            format!("{done}/{} succeeded", p.tasks.len()),
            if done == p.tasks.len() { TEAL } else { MUTED },
        ));
    for s in [
        OrchTaskState::Waiting,
        OrchTaskState::Opening,
        OrchTaskState::Running,
        OrchTaskState::Attention,
        OrchTaskState::Failed,
        OrchTaskState::Blocked,
        OrchTaskState::Interrupted,
    ] {
        let n = p.tasks.iter().filter(|t| t.state == s).count();
        if n > 0 {
            let (name, _, color) = task_look(s);
            head = head.child(tag(format!("{n} {name}"), color));
        }
    }
    head = head
        .when(p.finished, |r| {
            r.child(badge(g::CHECK_CIRCLE, "finished", TEAL))
        })
        .child(label(format!("updated {}", format_age(now, p.updated))))
        .on_navigate(flip(fold, open, cx));
    let mut out = inset()
        .id(SharedString::from(format!("plan-{ci}-{pi}")))
        .child(head);
    if open {
        let gutter = gutter_width(p.lanes);
        if !p.edges.is_empty() {
            out = out.child(
                label("Arrows run from a prerequisite into the task that waits for it.")
                    .text_size(px(11.)),
            );
        }
        let mut lit = 0u128;
        if !p.edges.is_empty() {
            for (k, t) in p.tasks.iter().enumerate().take(128) {
                if task_open(f, &task_key(&p.id, t.number), t.state) {
                    lit |= 1 << k;
                }
            }
        }
        let mut tasks = column().gap_0();
        for i in 0..p.tasks.len() {
            tasks = tasks.child(task_row(ci, pi, p, i, f, gutter, lit, cx));
        }
        out = out.child(tasks);
    }
    out
}
