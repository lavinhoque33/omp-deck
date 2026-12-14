//! The Orchestration tab: restart-interrupted finishes, watches, then one card per session that
//! opened sessions of its own, with its tree of children (rails), merge risks and dependency
//! plans (prerequisite arrows in a lane gutter). Every row is a native control: click to open its
//! details, icon buttons for open / split / finish / stop / answer, tooltips that explain each.
use super::*;
use deck_core::sessions::abbreviate_home;
use deck_service::gateway::protocol::{OrchFinish, OrchTaskState};
use deck_service::statusfmt::fmt_cost;
use desktop::fleet::{
    Bucket, DashState, Edge, Node, NodeRef, PlanView, RootCard, Row, TaskRow, WatchEnd, WatchRow,
    format_age, task_finished,
};
use std::{
    path::Path,
    time::{Duration, SystemTime},
};

pub(crate) mod menu;
mod node;
mod plan;
mod tree;
mod watch;

/// How to ask for a plan, shown while none exists.
const PLAN_TIP: &str = "Try asking: “Build the API and client in parallel, then run end-to-end tests after both succeed.” A failed task blocks only the tasks that depend on it.";

/// Copy glyph (the same lucide icon the session details use).
const COPY: &str = "\u{e09e}";

fn target(n: &Node) -> NodeRef {
    NodeRef {
        session: n.session_path.clone(),
        title: n.title.clone(),
        target: n.target.clone(),
    }
}

/// A plan task's state: label, glyph, colour.
fn task_look(s: OrchTaskState) -> (&'static str, &'static str, u32) {
    match s {
        OrchTaskState::Waiting => ("waiting", g::HOURGLASS, MUTED),
        OrchTaskState::Opening => ("starting", g::PLAY, BLUE),
        OrchTaskState::Running => ("running", g::ACTIVITY, BLUE),
        OrchTaskState::Attention => ("needs you", g::ASK, GOLD),
        OrchTaskState::Succeeded => ("succeeded", g::CHECK_CIRCLE, TEAL),
        OrchTaskState::Failed => ("failed", g::X_CIRCLE, DANGER),
        OrchTaskState::Blocked => ("blocked", g::BAN, DANGER),
        OrchTaskState::Interrupted => ("interrupted", g::PAUSE, GOLD),
    }
}

fn node_active(n: &Node) -> bool {
    n.live && matches!(n.bucket, Bucket::Busy | Bucket::Attention)
}

fn task_open(f: &Fleet, key: &Fold, state: OrchTaskState) -> bool {
    f.orch_open(
        key,
        matches!(
            state,
            OrchTaskState::Opening | OrchTaskState::Running | OrchTaskState::Attention
        ),
    )
}

fn failed_dependency(state: OrchTaskState) -> bool {
    matches!(
        state,
        OrchTaskState::Failed | OrchTaskState::Blocked | OrchTaskState::Interrupted
    )
}

fn notice(glyph: &'static str, title: &'static str, color: u32, text: &str) -> Div {
    column()
        .min_w_0()
        .gap_1()
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_l_2()
        .border_color(blend(LINE, color, 0.62))
        .bg(blend(SURFACE, color, 0.09))
        .child(
            row()
                .gap_1()
                .text_color(rgb(color))
                .child(icon(glyph))
                .child(heading(title).text_size(rems(0.79))),
        )
        .child(div().text_size(rems(0.76)).child(text.to_owned()))
}

fn finish_tone(f: &OrchFinish) -> u32 {
    match f {
        OrchFinish::Queued { .. } => GOLD,
        OrchFinish::Merging => BLUE,
        OrchFinish::Blocked { .. } => DANGER,
        OrchFinish::Done { .. } => TEAL,
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn at(unix_ms: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_millis(unix_ms)
}

/// The first non-blank line.
fn first_line(s: &str) -> &str {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
}

/// Open details are remembered in the fold map: a session's ledger row, and a plan's task.
fn node_key(n: &Node) -> Fold {
    Fold::Node(n.session_path.clone())
}

fn task_key(plan: &str, number: usize) -> Fold {
    Fold::Task(plan.to_owned(), number)
}

fn rail() -> Rgba {
    blend(LINE, MUTED, 0.55)
}

/// Native controls stay reachable by keyboard.
fn focusable(b: Stateful<Div>) -> Stateful<Div> {
    b.role(Role::Button)
        .tab_index(0)
        .focus_visible(|s| lift(s).bg(rgb(SELECT)).text_color(rgb(INK)))
}

/// A compact command: runs `action` when it is `Some`, else dims and only explains in its
/// tooltip why it does not apply.
fn tool(
    id: impl Into<ElementId>,
    glyph: &'static str,
    text: &str,
    tip: &str,
    danger: bool,
    action: Option<O>,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let b = match action {
        Some(a) => focusable(orch_act(id, glyph, text, danger, a, cx)),
        None => act(id, glyph, text, danger).opacity(0.45).cursor_default(),
    };
    b.tooltip(crate::inventory::tip(tip))
}

fn copy_button(id: impl Into<ElementId>, text: String) -> Stateful<Div> {
    focusable(act(id, COPY, "", false))
        .tooltip(crate::inventory::tip("Copy"))
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
}

/// The raised surface every card of the tab shares; `tint` colours its outline.
fn card(id: impl Into<ElementId>, tint: u32) -> Stateful<Div> {
    column()
        .id(id)
        .min_w_0()
        .p_3()
        .gap_2()
        .rounded_lg()
        .border_1()
        .border_color(blend(LINE, tint, 0.42))
        .bg(blend(PANEL, SELECT, 0.3))
        .shadow_md()
        .text_size(rems(0.81))
        .text_color(rgb(INK))
}

/// The header of a section: glyph, title, count, what it is for.
#[allow(clippy::too_many_arguments)]
fn section_head(
    id: &'static str,
    fold: Fold,
    glyph: &'static str,
    title: &str,
    count: usize,
    color: u32,
    note: &str,
    open: bool,
    cx: &Context<Deck>,
) -> Div {
    row()
        .flex_wrap()
        .child(
            disclosure(id, open)
                .child(icon(glyph).text_size(px(14.)).text_color(rgb(color)))
                .child(heading(title.to_owned()))
                .child(tag(count.to_string(), color))
                .on_navigate(flip(fold, open, cx)),
        )
        .child(label(note.to_owned()).flex_1().min_w(px(160.)))
}

/// How to get a dependency plan, while none exists.
fn plan_tip() -> Div {
    row()
        .items_start()
        .p(px(10.))
        .rounded_md()
        .border_1()
        .border_color(blend(LINE, BLUE, 0.3))
        .bg(rgb(SURFACE))
        .child(icon(g::WORKFLOW).text_size(px(14.)).text_color(rgb(BLUE)))
        .child(
            label(PLAN_TIP)
                .flex_1()
                .min_w_0()
                .text_size(px(12.))
                .line_height(px(17.)),
        )
}

impl Deck {
    pub(super) fn orch_view(&self, dash: &DashState, cx: &Context<Deck>) -> Div {
        let o = &dash.orch;
        let now = SystemTime::now();
        let f = &self.fleet;
        let mut out = column().gap_3().flex_shrink_0();
        if o.rev == 0 {
            return out.child(blank(
                g::NETWORK,
                "Reading the session tree…",
                "The gateway is building the orchestration snapshot.",
            ));
        }
        if o.is_empty() {
            return out
                .child(blank(
                    g::NETWORK,
                    "No orchestrated sessions",
                    "When an agent opens sessions of its own (ompdeck_open_session for one, ompdeck_fan_out for up to 8 in parallel worktrees) they show here as a tree under the session that opened them, with their progress, replies, decisions, merge risks, finish state and cost. Sessions watching another session (ompdeck_watch_session) are listed here too.",
                ))
                .child(plan_tip());
        }
        if !o.interrupted.is_empty() {
            out = out.child(watch::interrupted(&o.interrupted, &o.cards, f, cx));
        }
        if !o.cards.iter().any(|c| !c.plans.is_empty()) {
            out = out.child(plan_tip());
        }
        if !o.watches.is_empty() {
            out = out.child(watch::watches(&o.watches, f, now, cx));
        }
        for (i, c) in o.cards.iter().enumerate() {
            out = out.child(tree::root_card(i, c, f, now, cx));
        }
        out
    }
}
