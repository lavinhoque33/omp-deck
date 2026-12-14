//! Interrupted finishes and watches: the two lists above the trees.
use super::*;
use deck_service::gateway::protocol::OrchInterrupted;

pub(super) fn end_ref(e: &WatchEnd) -> NodeRef {
    NodeRef {
        session: e.session_path.clone(),
        title: e.title.clone(),
        target: e.target.clone(),
    }
}

/// Worktree finishes an OmpDeck restart cut off: each with what it was doing, finished again
/// only through the usual gated Finish.
pub(super) fn interrupted(
    list: &[OrchInterrupted],
    roots: &[RootCard],
    f: &Fleet,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let open = f.orch_open(&Fold::Interrupted, true);
    let mut c = card("interrupted", GOLD).child(section_head(
        "interrupted-fold",
        Fold::Interrupted,
        g::PAUSE,
        "Interrupted finishes",
        list.len(),
        GOLD,
        "OmpDeck did not retry these worktree finishes after restarting. Review the worktree before finishing it again.",
        open,
        cx,
    ));
    if !open {
        return c;
    }
    for (i, it) in list.iter().enumerate() {
        let w = &it.worktree;
        let name = w.branch.clone().unwrap_or_else(|| {
            w.path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
        });
        let current_risk = roots
            .iter()
            .flat_map(|root| std::iter::once(&root.root).chain(root.rows.iter().map(|r| &r.node)))
            .find(|n| n.worktree.as_ref().is_some_and(|tree| tree.path == w.path))
            .and_then(|n| n.risk_note.as_deref());
        c = c.child(
            column()
                .id(("interrupted", i))
                .gap_1()
                .px(px(10.))
                .py(px(8.))
                .rounded_md()
                .border_1()
                .border_color(blend(LINE, GOLD, 0.35))
                .bg(rgb(SURFACE))
                .hover(|s| s.border_color(rgb(HOVER_LINE)))
                .child(
                    row()
                        .flex_wrap()
                        .child(badge(g::BRANCH, name, MUTED))
                        .child(
                            fact(g::FOLDER, abbreviate_home(&w.path), MUTED)
                                .flex_1()
                                .min_w(px(160.)),
                        )
                        .child(tool(
                            "retry",
                            g::MERGE,
                            "Finish again",
                            "Finish this worktree through the usual gated Finish: its session is asked to commit and merge, then the worktree is removed",
                            false,
                            Some(O::FinishInterrupted(w.clone())),
                            cx,
                        )),
                )
                .child(notice(g::PAUSE, "Previous attempt interrupted", GOLD, &it.reason))
                .when_some(current_risk, |d, why| {
                    d.child(notice(g::ALERT, "Current merge risk", DANGER, why))
                }),
        );
    }
    c
}

/// One end of a watch: who it is and what it runs on.
fn end(e: &WatchEnd, marker: bool) -> Div {
    column()
        .gap(px(2.))
        .flex_1()
        .min_w(px(160.))
        .child(
            row()
                .when(marker, |r| {
                    r.child(dot(if e.live { tone(e.status) } else { MUTED }))
                })
                .child(
                    heading(e.title.clone())
                        .min_w_0()
                        .text_color(rgb(if e.live { INK } else { MUTED })),
                ),
        )
        .child(
            row()
                .flex_wrap()
                .gap_1()
                .child(tag(e.ref_.clone(), BLUE).font_family(MONO))
                .when_some(e.model.as_ref(), |r, m| {
                    r.child(badge(g::CPU, m.clone(), MUTED))
                })
                .when_some(e.thinking.as_ref(), |r, t| {
                    r.child(badge(g::BRAIN, t.clone(), MUTED))
                }),
        )
}

const STOP_WATCH_TIP: &str = "Stop watching: the watcher gets “Stopped by the user”";

fn watch_row(i: usize, w: &WatchRow, now: SystemTime, cx: &Context<Deck>) -> Stateful<Div> {
    let until = if w.next {
        "Until the watched session's next turn ends"
    } else {
        "Until the watched session's current turn ends"
    };
    let mode = if w.background {
        "Background: the watcher keeps working and gets the result as a message"
    } else {
        "Waiting: the watcher's turn is blocked until then"
    };
    menu::watch_menu(column().id(("watch", i)), w.id.clone(), cx)
        .gap_1()
        .px(px(10.))
        .py(px(8.))
        .rounded_md()
        .border_1()
        .border_color(blend(LINE, INK, 0.16))
        .bg(rgb(SURFACE))
        .hover(|s| s.border_color(rgb(HOVER_LINE)))
        .child(
            row()
                .flex_wrap()
                .gap_3()
                .child(end(&w.watcher, false))
                .child(
                    icon(g::EYE)
                        .text_size(px(15.))
                        .text_color(rgb(BLUE))
                        .flex_shrink_0(),
                )
                .child(end(&w.watched, true))
                .child(
                    row()
                        .gap_1()
                        .flex_shrink_0()
                        .child(if w.background {
                            tag("Background", BLUE)
                        } else {
                            badge(g::HOURGLASS, "Waiting", GOLD)
                        })
                        .when(w.next, |r| r.child(tag("next turn", MUTED)))
                        .child(label(format!("since {}", format_age(now, w.since)))),
                ),
        )
        .child(label(format!("{until}. {mode}")).text_size(px(11.5)))
        .child(
            row()
                .flex_wrap()
                .gap_1()
                .child(tool(
                    "open-watcher",
                    g::OPEN,
                    "Open watcher",
                    "Open the watching session",
                    false,
                    Some(O::Open(end_ref(&w.watcher))),
                    cx,
                ))
                .child(tool(
                    "open-watched",
                    g::EYE,
                    "Open watched",
                    "Open the watched session",
                    false,
                    Some(O::Open(end_ref(&w.watched))),
                    cx,
                ))
                .child(tool(
                    "stop-watch",
                    g::X,
                    "Stop watching",
                    STOP_WATCH_TIP,
                    true,
                    Some(O::StopWatch {
                        id: w.id.clone(),
                        title: w.watched.title.clone(),
                    }),
                    cx,
                )),
        )
}

/// Which session watches which (`ompdeck_watch_session`), above the trees.
pub(super) fn watches(
    list: &[WatchRow],
    f: &Fleet,
    now: SystemTime,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let open = f.orch_open(&Fold::Watches, true);
    let mut c = card("watches", BLUE).child(section_head(
        "watches-fold",
        Fold::Watches,
        g::EYE,
        "Watches",
        list.len(),
        BLUE,
        "Sessions waiting on another session's turn",
        open,
        cx,
    ));
    if open {
        for (i, w) in list.iter().enumerate() {
            c = c.child(watch_row(i, w, now, cx));
        }
    }
    c
}
