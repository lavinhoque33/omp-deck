//! One session of an orchestration tree: its ledger row (status, badges, progress, last report
//! and reply), its commands and its details.
use super::*;
use deck_service::gateway::protocol::OrchReport;

/// Centre of a ledger row's title line from the top of its box (border, padding, half the
/// header): where the tree's elbow meets it.
pub(super) const STUB: f32 = 18.;
/// Details sit this far in from their row's left edge, clear of the rails.
const DETAIL_DX: f32 = 18.;

/// Model and thinking level, wherever an agent is named.
pub(super) fn model_chips(n: &Node) -> Vec<Div> {
    let mut v = Vec::new();
    if let Some(m) = &n.model {
        v.push(badge(g::CPU, m.clone(), MUTED));
    }
    if let Some(t) = &n.thinking {
        v.push(badge(g::BRAIN, t.clone(), MUTED));
    }
    v
}

pub(super) fn risk_chips(n: &Node) -> impl Iterator<Item = Div> {
    let conflicts = n.conflicts();
    let shared = n.overlaps();
    [
        (conflicts > 0).then(|| {
            badge(
                g::ALERT,
                plural(conflicts, "likely conflict", "likely conflicts"),
                DANGER,
            )
        }),
        (shared > 0).then(|| badge(g::SWAP, plural(shared, "shared path", "shared paths"), GOLD)),
        n.scan_warning()
            .is_some()
            .then(|| badge(g::ALERT, "scan incomplete", GOLD)),
    ]
    .into_iter()
    .flatten()
}

/// The badges of a session: model, thinking, task, branch, decisions, merge risk (before the
/// finish state: seen before finishing), finish, fan-out, watched. `in_plan` leaves out what the
/// plan row already says (its number, its fan-out).
pub(super) fn chips(n: &Node, in_plan: bool) -> Vec<Div> {
    let mut v = model_chips(n);
    if !in_plan && let Some(t) = n.task {
        v.push(badge(g::WORKFLOW, format!("task #{t}"), MUTED));
    }
    if let Some(b) = n.worktree.as_ref().and_then(|w| w.branch.as_ref()) {
        v.push(badge(g::BRANCH, b.clone(), MUTED));
    }
    if n.decisions > 0 {
        v.push(badge(
            g::ASK,
            plural(n.decisions, "decision", "decisions"),
            GOLD,
        ));
    }
    v.extend(risk_chips(n));
    if let (Some(f), Some((text, _))) = (&n.finish, &n.finish_chip) {
        let glyph = if matches!(f, OrchFinish::Queued { .. }) {
            g::HOURGLASS
        } else {
            g::MERGE
        };
        v.push(badge(glyph, text.clone(), finish_tone(f)));
    }
    if !in_plan && let Some(f) = &n.fan_out {
        v.push(badge(g::NETWORK, f.clone(), MUTED));
    }
    if n.watched {
        v.push(badge(g::EYE, "watched", BLUE));
    }
    v
}

fn stop_tip(n: &Node) -> &'static str {
    if n.live {
        "Stop session (asks first)"
    } else {
        "The session is not running"
    }
}

/// Why Finish is off, else what it does, with the merge risk to check first (it only warns).
fn finish_tip(n: &Node) -> String {
    match &n.finish {
        Some(OrchFinish::Queued { .. }) => "Already queued to finish".into(),
        Some(OrchFinish::Merging) => "Already finishing".into(),
        _ if !n.live => "The session is not running".into(),
        _ => {
            let what =
                "Finish worktree: ask its agent to commit and merge, then remove the worktree";
            match &n.risk_note {
                Some(note) => format!("{what}\n\n⚠ {note}"),
                None => what.into(),
            }
        }
    }
}

/// Open, split, answer, finish and stop for a session. `labels` writes the names out (details);
/// otherwise icon buttons whose tooltips name them (rows).
pub(super) fn commands(n: &Node, labels: bool, cx: &Context<Deck>) -> Div {
    let text = |s: &'static str| if labels { s } else { "" };
    let finish = n
        .worktree
        .as_ref()
        .filter(|_| n.can_finish())
        .map(|w| O::Finish(w.path.clone()));
    row()
        .flex_wrap()
        .gap_1()
        .flex_shrink_0()
        .when(n.decisions > 0, |r| {
            r.child(
                tool(
                    "needs",
                    g::ASK,
                    text("Answer in Needs you"),
                    "Answer the dialogs this session waits on in Needs you",
                    false,
                    Some(O::NeedsYou),
                    cx,
                )
                .text_color(rgb(GOLD))
                .border_color(blend(LINE, GOLD, 0.45)),
            )
        })
        .child(tool(
            "open",
            g::OPEN,
            text("Open"),
            "Open (focus its tab or open it)",
            false,
            Some(O::Open(target(n))),
            cx,
        ))
        .child(tool(
            "split",
            g::SPLIT,
            text("Split right"),
            "Open in split right",
            false,
            Some(O::OpenSplit(target(n))),
            cx,
        ))
        .when(n.worktree.is_some(), |r| {
            r.child(tool(
                "finish",
                g::MERGE,
                text("Finish worktree"),
                &finish_tip(n),
                false,
                finish,
                cx,
            ))
        })
        .child(tool(
            "stop",
            g::STOP,
            text("Stop session…"),
            stop_tip(n),
            true,
            n.live.then(|| O::Stop(target(n))),
            cx,
        ))
}

/// A key and its value: keys muted, values in ink.
pub(super) fn kv(key: &'static str, value: impl IntoElement) -> Div {
    row()
        .items_start()
        .gap_3()
        .child(label(key).w(px(74.)).flex_shrink_0())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.))
                .text_color(rgb(INK))
                .child(value),
        )
}

/// A path, in the middle-ellipsis mono line with a copy button for the whole of it.
fn path_kv(id: impl Into<ElementId>, key: &'static str, p: &Path) -> Div {
    kv(
        key,
        row()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_middle()
                    .font_family(MONO)
                    .text_size(px(11.5))
                    .child(abbreviate_home(p)),
            )
            .child(copy_button(id, p.display().to_string())),
    )
}

/// A captioned, scrolled list of paths.
fn path_list(
    id: SharedString,
    caption: String,
    glyph: &'static str,
    color: u32,
    paths: &[String],
) -> Div {
    column()
        .gap_1()
        .child(badge(glyph, caption, color).self_start())
        .child(
            div()
                .id(id)
                .max_h(px(104.))
                .map(crate::scrollbar::vertical)
                .px(px(8.))
                .py(px(5.))
                .rounded_md()
                .border_1()
                .border_color(blend(LINE, color, 0.3))
                .bg(rgb(SURFACE))
                .font_family(MONO)
                .text_size(px(11.5))
                .children(paths.iter().map(|p| div().child(p.clone()))),
        )
}

/// A captioned, scrolled block of text (a reply, a report, a result) with a copy button.
pub(super) fn text_block(
    id: SharedString,
    caption: String,
    color: u32,
    text: &str,
    prose: bool,
) -> Div {
    let preview_id = SharedString::from(format!("{id}-markdown"));
    column()
        .gap_1()
        .child(
            row()
                .child(tag(caption, color))
                .child(div().flex_1())
                .child(copy_button(
                    SharedString::from(format!("{id}-copy")),
                    text.to_owned(),
                )),
        )
        .child(
            div()
                .id(id)
                .max_h(px(200.))
                .map(crate::scrollbar::vertical)
                .px(px(8.))
                .py(px(5.))
                .rounded_md()
                .border_1()
                .border_color(blend(LINE, color, 0.25))
                .bg(rgb(SURFACE))
                .text_size(px(12.))
                .line_height(px(17.))
                .map(|d| {
                    if prose && !text.trim_end().ends_with("\n[… truncated]") {
                        d.child(crate::live::rich_markdown::document(
                            preview_id,
                            text.to_owned(),
                        ))
                    } else {
                        d.whitespace_normal().child(text.to_owned())
                    }
                }),
        )
}

fn report_color(kind: &str) -> u32 {
    match kind {
        "done" => TEAL,
        "blocked" => DANGER,
        "progress" => BLUE,
        _ => MUTED,
    }
}

/// Kind badge, the text's first line, an age on the right: one line of a ledger row.
fn tagged(kind: &str, color: u32, text: &str, age: Option<String>) -> Div {
    row()
        .gap_2()
        .pl(px(4.))
        .child(tag(kind.to_owned(), color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .child(first_line(text).to_owned()),
        )
        .when_some(age, |r, a| {
            r.child(label(a).text_size(px(11.)).flex_shrink_0())
        })
}

fn report_line(rep: &OrchReport, now: SystemTime) -> Div {
    tagged(
        &rep.kind,
        report_color(&rep.kind),
        &rep.text,
        Some(format_age(now, at(rep.at_unix_ms))),
    )
}

/// Everything known about a session: where it runs, its worktree and finish, its merge risk,
/// its decisions, its last report and (with `reply`) its latest reply; then what can be done.
pub(super) fn detail(id: SharedString, n: &Node, reply: bool, cx: &Context<Deck>) -> Div {
    let mut d = column().gap_2().child(kv(
        "Session",
        row()
            .flex_wrap()
            .gap_1()
            .child(div().child(n.title.clone()))
            .when_some(n.handle.as_ref(), |r, h| r.child(tag(h.clone(), BLUE)))
            .when(!n.live, |r| r.child(tag("not running", MUTED))),
    ));
    if !n.cwd.as_os_str().is_empty() {
        d = d.child(path_kv(
            SharedString::from(format!("{id}-cwd")),
            "Folder",
            &n.cwd,
        ));
    }
    d = d.child(path_kv(
        SharedString::from(format!("{id}-file")),
        "File",
        &n.session_path,
    ));
    if let Some(w) = &n.worktree {
        d = d.child(path_kv(
            SharedString::from(format!("{id}-wt")),
            "Worktree",
            &w.path,
        ));
        if let Some(b) = &w.branch {
            d = d.child(kv(
                "Branch",
                match &w.base {
                    Some(base) => format!("{b} → {base}"),
                    None => b.clone(),
                },
            ));
        }
    }
    if let Some(f) = &n.finish {
        let finish = |text: String| kv("Finish", div().text_color(rgb(finish_tone(f))).child(text));
        d = d.child(match f {
            OrchFinish::Queued { ahead } => finish(format!("Queued, {ahead} ahead")),
            OrchFinish::Merging => finish("Merging".to_owned()),
            OrchFinish::Blocked { reason } => notice(g::MERGE, "Finish blocked", DANGER, reason),
            OrchFinish::Done { outcome } => finish(format!("Done: {outcome}")),
        });
    }
    if let Some(t) = &n.progress_text {
        d = d.child(kv(
            "Progress",
            row()
                .child(meter(n.progress_ratio.unwrap_or(0.), BLUE).max_w(px(160.)))
                .child(div().child(t.clone())),
        ));
    }
    if let Some(c) = n.cost {
        d = d.child(kv("Cost", div().font_family(MONO).child(fmt_cost(c))));
    }
    if n.decisions > 0 {
        d = d.child(
            row()
                .flex_wrap()
                .child(badge(
                    g::ASK,
                    plural(n.decisions, "decision waits", "decisions wait"),
                    GOLD,
                ))
                .child(orch_act(
                    "answer",
                    g::ASK,
                    "Answer in Needs you",
                    false,
                    O::NeedsYou,
                    cx,
                )),
        );
    }
    if let Some(r) = &n.risk {
        let danger = if r.conflicts.is_empty() { GOLD } else { DANGER };
        let risk = column()
            .gap_2()
            .child(notice(
                g::ALERT,
                "Review before finishing",
                danger,
                "These findings warn about possible merge problems. They do not prevent finishing.",
            ))
            .when(!r.conflicts.is_empty(), |d| {
                d.child(path_list(
                    SharedString::from(format!("{id}-conflicts")),
                    plural(
                        r.conflicts.len(),
                        "likely merge conflict",
                        "likely merge conflicts",
                    ),
                    g::ALERT,
                    DANGER,
                    &r.conflicts,
                ))
            })
            .when(!r.overlap.is_empty(), |d| {
                d.child(path_list(
                    SharedString::from(format!("{id}-overlap")),
                    plural(
                        r.overlap.len(),
                        "path another session changes too",
                        "paths other sessions change too",
                    ),
                    g::SWAP,
                    GOLD,
                    &r.overlap,
                ))
            })
            .when_some(r.warning.as_deref(), |d, why| {
                d.child(notice(g::ALERT, "Scan incomplete", GOLD, why))
            });
        d = d.child(risk);
    }
    if let Some(rep) = &n.report {
        d = d.child(text_block(
            SharedString::from(format!("{id}-report")),
            format!("last report: {}", rep.kind),
            report_color(&rep.kind),
            &rep.text,
            true,
        ));
    }
    if reply && let Some(r) = &n.result {
        d = d.child(text_block(
            SharedString::from(format!("{id}-reply")),
            "latest reply".to_owned(),
            TEAL,
            r,
            true,
        ));
    }
    d.child(commands(n, true, cx))
}

/// The panel details open in, below their row.
pub(super) fn detail_panel(id: SharedString, body: Div) -> Stateful<Div> {
    column()
        .id(id)
        .ml(px(DETAIL_DX))
        .mt(px(3.))
        .p(px(10.))
        .rounded_md()
        .border_1()
        .border_color(blend(LINE, BLUE, 0.4))
        .bg(rgb(PANEL))
        .child(body)
}

/// One child of a tree: a box with a click-to-open title line (status, title, cost, commands),
/// its badges and progress, its last report and latest reply; its details open below.
pub(super) fn ledger(
    id: SharedString,
    n: &Node,
    open: bool,
    key: Fold,
    now: SystemTime,
    cx: &Context<Deck>,
) -> Div {
    let toggle = focusable(row().id("toggle"))
        .flex_1()
        .min_w_0()
        .h_full()
        .px(px(4.))
        .rounded_md()
        .cursor_pointer()
        .hover(|s| s.bg(crate::chrome::hover_wash()))
        .child(chevron(open))
        .child(dot(if n.live { tone(n.status) } else { MUTED }))
        .child(
            heading(n.title.clone())
                .flex_1()
                .min_w_0()
                .text_color(rgb(if n.live { INK } else { MUTED })),
        )
        .on_navigate(flip(key.clone(), open, cx))
        .on_click({
            let node = target(n);
            cx.listener(move |d, e: &ClickEvent, _, cx| {
                if e.click_count() == 2 {
                    d.orch_command(O::Open(node.clone()), cx);
                    cx.notify();
                }
            })
        });
    let head = row()
        .h(px(26.))
        .gap_1()
        .child(toggle)
        .when_some(n.cost, |r, c| {
            r.child(label(fmt_cost(c)).font_family(MONO).flex_shrink_0())
        })
        .child(commands(n, false, cx));
    let mut b = menu::node_menu(column().id(id.clone()), key, open, cx)
        .min_w_0()
        .px(px(6.))
        .py(px(4.))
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
    let badges = chips(n, false);
    if !badges.is_empty() || n.progress_text.is_some() {
        b = b.child(
            row()
                .flex_wrap()
                .gap_1()
                .pl(px(4.))
                .children(badges)
                .when_some(n.progress_text.as_ref(), |r, t| {
                    r.child(
                        row()
                            .gap_1()
                            .child(
                                meter(n.progress_ratio.unwrap_or(0.), BLUE)
                                    .w(px(56.))
                                    .flex_none(),
                            )
                            .child(label(t.clone()).text_size(px(11.))),
                    )
                }),
        );
    }
    if let Some(rep) = &n.report {
        b = b.child(report_line(rep, now));
    }
    if n.shows_reply()
        && let Some(r) = &n.result
    {
        b = b.child(tagged("reply", TEAL, r, None));
    }
    column().child(b).when(open, |c| {
        c.child(detail_panel(
            SharedString::from(format!("{id}-detail")),
            detail(id.clone(), n, true, cx),
        ))
    })
}
