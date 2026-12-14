//! A root card: the session that opened the others, its counts and risks, the tree of its
//! children hanging off rails, and its dependency plans.
use super::node::{STUB, detail, ledger, model_chips};
use super::plan;
use super::*;

/// Width of one tree level; its rail runs this far in from the level's left edge.
const INDENT: f32 = 18.;
const RAIL_X: f32 = 9.;

fn vline(x: f32, top: f32) -> Div {
    div()
        .absolute()
        .left(px(x))
        .top(px(top))
        .bottom(px(0.))
        .w(px(1.))
        .bg(rail())
}

/// An ancestor level's rail: a line while that level still has children below this row.
fn guide(continues: bool) -> Div {
    div()
        .relative()
        .flex_shrink_0()
        .w(px(INDENT))
        .when(continues, |d| d.child(vline(RAIL_X, 0.)))
}

/// The row's own level: the rail drops to the title line (and on, when siblings follow), then
/// a stub points at the box.
fn elbow(last: bool) -> Div {
    div()
        .relative()
        .flex_shrink_0()
        .w(px(INDENT))
        .child(if last {
            div()
                .absolute()
                .left(px(RAIL_X))
                .top(px(0.))
                .h(px(STUB))
                .w(px(1.))
                .bg(rail())
        } else {
            vline(RAIL_X, 0.)
        })
        .child(
            div()
                .absolute()
                .left(px(RAIL_X))
                .top(px(STUB))
                .w(px(INDENT - RAIL_X - 2.))
                .h(px(1.))
                .bg(rail()),
        )
}

fn tree_row(ci: usize, j: usize, r: &Row, f: &Fleet, now: SystemTime, cx: &Context<Deck>) -> Div {
    let depth = r.depth.max(1);
    let mut cells: Vec<Div> = (0..depth - 1)
        .map(|l| guide(r.guides.get(l).copied().unwrap_or(false)))
        .collect();
    cells.push(elbow(r.last));
    let id = SharedString::from(format!("child-{ci}-{j}"));
    let key = node_key(&r.node);
    let open = f.orch_open(&key, false);
    // The rail of its own children starts below its box and carries on beside its details.
    let content = column()
        .relative()
        .flex_1()
        .min_w_0()
        .pb(px(4.))
        .when(r.has_children, |c| c.child(vline(RAIL_X, STUB + 10.)))
        .child(ledger(id, &r.node, open, key, now, cx));
    row().items_stretch().gap_0().children(cells).child(content)
}

pub(super) fn root_card(
    index: usize,
    c: &RootCard,
    f: &Fleet,
    now: SystemTime,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let root = &c.root;
    let fold = Fold::Card(root.session_path.clone());
    let working = root.live
        && matches!(
            root.status,
            TabStatus::Busy | TabStatus::Attention | TabStatus::Bell
        );
    let open = f.orch_open(&fold, working || c.decisions > 0 || c.counts[1] > 0);
    let root_key = node_key(root);
    let root_open = f.orch_open(&root_key, false);
    let base = if root.live { tone(root.status) } else { MUTED };
    let any_live = c.rows.iter().any(|r| r.node.live);
    let head = column()
        .gap_1()
        .child(
            row()
                .flex_wrap()
                .child(
                    disclosure("fold", open)
                        .flex_1()
                        .min_w(px(200.))
                        .child(dot(base))
                        .child(heading(root.title.clone()).flex_1().min_w_0())
                        .on_navigate(flip(fold, open, cx)),
                )
                .child(match c.total_cost {
                    Some(cost) => tag(fmt_cost(cost), TEAL).font_family(MONO),
                    None => tag("Cost unavailable", MUTED),
                }
                .id("cost")
                .tooltip(crate::inventory::tip(
                    "Cost of this session and every session below it",
                )))
                .when(c.decisions > 0, |r| {
                    r.child(
                        tool(
                            "decisions",
                            g::ASK,
                            &plural(c.decisions, "decision", "decisions"),
                            "Sessions of this tree wait on these dialogs: answer them in Needs you",
                            false,
                            Some(O::NeedsYou),
                            cx,
                        )
                        .text_color(rgb(GOLD))
                        .border_color(blend(LINE, GOLD, 0.45)),
                    )
                })
                .child(
                    focusable(act(
                        "root-details",
                        if root_open {
                            g::CHEVRON_DOWN
                        } else {
                            g::CHEVRON_RIGHT
                        },
                        "Details",
                        false,
                    ))
                    .tooltip(crate::inventory::tip("Where this session runs, its replies"))
                    .on_navigate(flip(root_key.clone(), root_open, cx)),
                )
                .child(tool(
                    "open",
                    g::OPEN,
                    "",
                    "Open this session",
                    false,
                    Some(O::Open(target(root))),
                    cx,
                ))
                .child(tool(
                    "split",
                    g::SPLIT,
                    "",
                    "Open in split right",
                    false,
                    Some(O::OpenSplit(target(root))),
                    cx,
                ))
                .child(tool(
                    "stop-all",
                    g::STOP,
                    "Stop all children…",
                    if any_live {
                        "Stop every running session this one opened (asks first)"
                    } else {
                        "None of its sessions is running"
                    },
                    true,
                    any_live.then(|| {
                        O::StopAll(
                            c.rows
                                .iter()
                                .filter(|r| r.node.live)
                                .map(|r| target(&r.node))
                                .collect(),
                        )
                    }),
                    cx,
                )),
        )
        .child(
            row()
                .flex_wrap()
                .gap_1()
                .pl(px(6.))
                .children(model_chips(root))
                .when(root.watched, |r| r.child(badge(g::EYE, "watched", BLUE)))
                .child(if root.cwd.as_os_str().is_empty() {
                    fact(g::FOLDER, "not in the session tree", MUTED)
                } else {
                    fact(g::FOLDER, abbreviate_home(&root.cwd), MUTED)
                })
                .children(
                    [
                        ("need you", GOLD),
                        ("working", BLUE),
                        ("idle", MUTED),
                        ("ended", MUTED),
                    ]
                    .into_iter()
                    .zip(c.counts)
                    .filter(|(_, n)| *n > 0)
                    .map(|((name, color), n)| tag(format!("{n} {name}"), color)),
                )
                .when(c.risky[0] > 0, |r| {
                    r.child(
                        badge(
                            g::ALERT,
                            format!("{} with likely conflicts", c.risky[0]),
                            DANGER,
                        )
                        .id("risk-conflicts")
                        .tooltip(crate::inventory::tip(
                            "Sessions whose worktree changes likely conflict on merge: check before finishing",
                        )),
                    )
                })
                .when(c.risky[1] > 0, |r| {
                    r.child(
                        badge(g::SWAP, format!("{} sharing paths", c.risky[1]), GOLD)
                            .id("risk-shared")
                            .tooltip(crate::inventory::tip(
                                "Sessions whose worktrees change paths another session changes too",
                            )),
                    )
                })
                .when(c.risky[2] > 0, |r| {
                    r.child(
                        badge(
                            g::ALERT,
                            plural(c.risky[2], "incomplete scan", "incomplete scans"),
                            GOLD,
                        )
                        .id("risk-scan")
                        .tooltip(crate::inventory::tip(
                            "Changes of these worktrees could not be read in full: their risk may be higher",
                        )),
                    )
                })
                .when(!c.plans.is_empty(), |r| {
                    r.child(badge(
                        g::WORKFLOW,
                        plural(c.plans.len(), "plan", "plans"),
                        MUTED,
                    ))
                }),
        );
    let mut out = card(("orch", index), if root.live { base } else { LINE }).child(
        menu::node_menu(head.id("root-header"), root_key, root_open, cx),
    );
    if root_open {
        let id = SharedString::from(format!("root-{index}"));
        out = out.child(
            div()
                .id(SharedString::from(format!("root-detail-{index}")))
                .p(px(10.))
                .rounded_md()
                .border_1()
                .border_color(blend(LINE, BLUE, 0.4))
                .bg(rgb(SURFACE))
                .child(detail(id, root, true, cx)),
        );
    }
    if !open {
        return out;
    }
    if !c.rows.is_empty() {
        let mut kids = column().gap_0().child(
            row()
                .pb(px(6.))
                .child(icon(g::NETWORK).text_size(px(14.)).text_color(rgb(BLUE)))
                .child(heading(plural(
                    c.rows.len(),
                    "child session",
                    "child sessions",
                ))),
        );
        for (j, r) in c.rows.iter().enumerate() {
            kids = kids.child(tree_row(index, j, r, f, now, cx));
        }
        out = out.child(inset().child(kids));
    }
    for (pi, p) in c.plans.iter().enumerate() {
        out = out.child(plan::plan(index, pi, p, f, now, cx));
    }
    out
}
