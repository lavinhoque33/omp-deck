use crate::{
    Composer, Deck,
    chrome::{ink as rgb, *},
    inventory::empty,
    search::{Changed, Search},
};
use deck_service::status::TabStatus;
use desktop::fleet::{self, CardKey, DashAction as A, DashTab as Tab, OrchAction as O};
use gpui::{prelude::*, *};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

mod activity;
pub(crate) mod orch;
mod sessions;
mod timeline;

pub(crate) use activity::ActivityMenu;

const SURFACE: u32 = 0x0b1523;
const DANGER: u32 = 0xff8f8f;
const MONO: &str = "JetBrains Mono";

/// Lucide glyphs of the dashboard.
mod g {
    pub const ACTIVITY: &str = "\u{e038}";
    pub const ALERT: &str = "\u{e193}";
    pub const ASK: &str = "\u{e568}";
    pub const BAN: &str = "\u{e051}";
    pub const BOT: &str = "\u{e1bb}";
    pub const BRAIN: &str = "\u{e3c6}";
    pub const BRANCH: &str = "\u{e0e2}";
    pub const CHECK: &str = "\u{e06c}";
    pub const CHECK_CIRCLE: &str = "\u{e226}";
    pub const CHEVRON_DOWN: &str = "\u{e06d}";
    pub const CHEVRON_RIGHT: &str = "\u{e06f}";
    pub const CPU: &str = "\u{e0a9}";
    pub const ELBOW: &str = "\u{e0a2}";
    pub const EYE: &str = "\u{e0ba}";
    pub const FOLDER: &str = "\u{e0d7}";
    pub const HOURGLASS: &str = "\u{e296}";
    pub const MERGE: &str = "\u{e0e4}";
    pub const MINUS: &str = "\u{e11c}";
    pub const NETWORK: &str = "\u{e125}";
    pub const OPEN: &str = "\u{e0b9}";
    pub const PAUSE: &str = "\u{e07f}";
    pub const PLAY: &str = "\u{e13c}";
    pub const REVIVE: &str = "\u{e148}";
    pub const SEND: &str = "\u{e152}";
    pub const SPLIT: &str = "\u{e098}";
    pub const STOP: &str = "\u{e083}";
    pub const SWAP: &str = "\u{e24a}";
    pub const TARGET: &str = "\u{e180}";
    pub const TREE: &str = "\u{e408}";
    pub const TRASH: &str = "\u{e18e}";
    pub const LIST: &str = "\u{e106}";
    pub const WORKFLOW: &str = "\u{e425}";
    pub const X: &str = "\u{e1b2}";
    pub const X_CIRCLE: &str = "\u{e084}";
    pub const BROOM: &str = "\u{e730}";
    pub const CIRCLE: &str = "\u{e076}";
}

/// A section of the orchestration tab whose default disclosure can be overridden.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Fold {
    Interrupted,
    Watches,
    /// A root card, by its session file.
    Card(PathBuf),
    /// A plan, by its id.
    Plan(String),
    Node(PathBuf),
    Task(String, usize),
}

#[derive(Default)]
pub(super) struct Fleet {
    pub(super) detail: Option<crate::transcript::Detail>,
    opening: Option<Opening>,
    restore_reader_focus: bool,
    searches: [Option<Entity<Search>>; 3],
    folds: HashMap<Fold, bool>,
    session_folds: HashMap<CardKey, bool>,
    replies: HashMap<CardKey, ExpandedReply>,
    tasks: HashSet<PathBuf>,
    agent_folds: HashMap<CardKey, bool>,
    pub(super) collapsed: HashMap<CardKey, HashSet<String>>,
    message: Option<(CardKey, String, Entity<Composer>)>,
    sessions_scroll: ScrollHandle,
    activity: activity::Reader,
    tape: timeline::Tape,
    sought: Option<timeline::Sought>,
}

struct ExpandedReply {
    excerpt: String,
    full: Option<SharedString>,
    pending: Option<Task<()>>,
}

/// Capture the opener once, independently of when its card or agent snapshot arrives.
struct Opening {
    session: Option<CardKey>,
}

impl Fleet {
    pub(super) fn dashboard_closed(&mut self) {
        if self.opening.is_some() {
            *self = Self {
                detail: self.detail.take(),
                folds: std::mem::take(&mut self.folds),
                sought: self.sought.take(),
                ..Self::default()
            };
        }
    }

    fn featured(&self, key: &CardKey) -> bool {
        self.opening
            .as_ref()
            .and_then(|opening| opening.session.as_ref())
            == Some(key)
    }

    fn orch_open(&self, fold: &Fold, default: bool) -> bool {
        self.folds.get(fold).copied().unwrap_or(default)
    }
}

/// Color is reserved for the small status indicators.
fn tone(s: TabStatus) -> u32 {
    match s {
        TabStatus::Exited { clean: true } => MUTED,
        TabStatus::Exited { clean: false } => DANGER,
        TabStatus::Attention | TabStatus::Bell => GOLD,
        TabStatus::Busy => BLUE,
        TabStatus::Idle => MUTED,
    }
}

fn blend(base: u32, tint: u32, strength: f32) -> Rgba {
    let (a, b) = (rgb(base), rgb(tint));
    Rgba {
        r: a.r + (b.r - a.r) * strength,
        g: a.g + (b.g - a.g) * strength,
        b: a.b + (b.b - a.b) * strength,
        a: a.a,
    }
}

/// Session and subagent cards share a neutral surface; only the outer frame is raised.
fn shell(id: impl Into<ElementId>, body: Div, raised: bool) -> Stateful<Div> {
    column()
        .id(id)
        .min_w_0()
        .rounded_lg()
        .border_1()
        .border_color(blend(LINE, INK, if raised { 0.22 } else { 0.12 }))
        .hover(crate::chrome::lift_edge)
        .bg(rgb(PANEL))
        .text_size(px(13.))
        .text_color(rgb(INK))
        .when(raised, |s| s.shadow_md())
        .child(body.p(px(10.)).gap_2())
}

/// A recessed block inside a card (metrics, plans, the subagent panel).
fn inset() -> Div {
    column()
        .gap_2()
        .p(px(8.))
        .rounded_md()
        .border_1()
        .border_color(blend(LINE, INK, 0.10))
        .bg(rgb(SURFACE))
}

fn dot(color: u32) -> Div {
    div()
        .size(px(6.))
        .flex_shrink_0()
        .rounded_full()
        .bg(rgb(color))
}

fn chip(color: u32) -> Div {
    badge_face(color)
        .max_w(px(240.))
        .min_w_0()
        .overflow_hidden()
}

fn tag(text: impl Into<SharedString>, color: u32) -> Div {
    chip(color).child(div().min_w_0().truncate().child(text.into()))
}

/// A compact metadata badge with a glyph.
fn badge(glyph: &'static str, text: impl Into<SharedString>, color: u32) -> Div {
    chip(color)
        .child(icon(glyph).text_size(px(11.)).flex_shrink_0())
        .child(div().min_w_0().truncate().child(text.into()))
}

/// A glyph and a muted line of text.
fn fact(glyph: &'static str, text: impl Into<SharedString>, color: u32) -> Div {
    row()
        .gap_1()
        .min_w_0()
        .text_size(px(12.))
        .text_color(rgb(color))
        .child(icon(glyph).text_size(px(12.)).flex_shrink_0())
        .child(div().min_w_0().truncate().child(text.into()))
}

fn chevron(open: bool) -> Div {
    icon(if open {
        g::CHEVRON_DOWN
    } else {
        g::CHEVRON_RIGHT
    })
    .text_size(px(14.))
    .flex_shrink_0()
    .text_color(rgb(MUTED))
}

/// A padded, outlined hit area that clearly responds to pointer movement.
fn disclosure(id: impl Into<ElementId>, open: bool) -> Stateful<Div> {
    crate::chrome::neutral_button(id)
        .role(Role::Button)
        .tab_index(0)
        .focus_visible(lift)
        .min_w_0()
        .gap_1()
        .px(px(5.))
        .py(px(3.))
        .rounded_md()
        .text_color(rgb(INK))
        .child(chevron(open))
}

fn meter(frac: f32, color: u32) -> Div {
    div()
        .h(px(4.))
        .flex_1()
        .min_w(px(28.))
        .rounded_full()
        .bg(rgb(LINE))
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(relative(frac.clamp(0., 1.)))
                .rounded_full()
                .bg(rgb(color)),
        )
}

/// A recessed excerpt or an expanded reading surface.
fn quote(text: &str, color: u32, lines: usize, id: Option<&'static str>) -> Div {
    div()
        .px(px(8.))
        .py(px(5.))
        .rounded_md()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(blend(LINE, color, 0.2))
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(rgb(INK))
        .when(lines > 0, |d| d.line_clamp(lines))
        .map(|d| match id {
            Some(id) => d.child(crate::live::rich_markdown::document(id, text.to_owned())),
            None => d.child(text.to_owned()),
        })
}

/// A compact bordered action; `danger` is the destructive kind.
fn act(id: impl Into<ElementId>, glyph: &'static str, text: &str, danger: bool) -> Stateful<Div> {
    (if danger {
        toned_button(id, DANGER)
    } else if glyph == g::X {
        crate::chrome::neutral_button(id)
    } else {
        raised_button(id)
    })
    .h(px(26.))
    .px(px(8.))
    .gap_1()
    .rounded_md()
    .shadow_sm()
    .text_size(px(12.))
    .child(icon(glyph).text_size(px(13.)))
    .when(!text.is_empty(), |b| b.child(text.to_owned()))
}

/// A filter or choice chip.
fn seg(id: impl Into<ElementId>, text: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    crate::chrome::choice(id, on)
        .h(px(26.))
        .px(px(10.))
        .flex_shrink_0()
        .text_size(px(12.))
        .child(text.into())
}

fn orch_act(
    id: impl Into<ElementId>,
    glyph: &'static str,
    text: &str,
    danger: bool,
    a: O,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    act(id, glyph, text, danger).on_click(cx.listener(move |d, _, _, cx| {
        d.orch_command(a.clone(), cx);
        cx.notify();
    }))
}

/// Folds or unfolds an orchestration section.
fn flip(
    fold: Fold,
    open: bool,
    cx: &Context<Deck>,
) -> impl Fn(&Point<Pixels>, &mut Window, &mut App) + 'static + use<> {
    let deck = cx.weak_entity();
    move |_, _, cx| {
        let _ = deck.update(cx, |d, cx| {
            d.fleet.folds.insert(fold.clone(), !open);
            cx.notify();
        });
    }
}

fn blank(glyph: &'static str, title: &str, hint: &str) -> Div {
    column()
        .flex_shrink_0()
        .py(px(48.))
        .child(empty(glyph, title, hint))
}

impl Deck {
    fn orch_command(&mut self, action: O, cx: &mut Context<Self>) {
        self.desktop.dashboard_action(A::Orch(action));
        cx.notify();
    }

    fn reset_activity_scroll(&mut self) {
        self.fleet.activity = activity::Reader::default();
        self.desktop.dashboard_mut().activity.reset_reader();
    }

    pub(super) fn send_agent_message(&mut self, cx: &mut Context<Self>) {
        let Some((key, id, edit)) = &self.fleet.message else {
            return;
        };
        let text = edit.read(cx).value().trim();
        if text.is_empty() || !self.desktop.can_message_agent(key, id) {
            return;
        }
        self.desktop.agent_chat(key, id, text.to_owned());
        self.fleet.message = None;
        cx.notify();
    }

    pub(super) fn cancel_fleet_edit(&mut self, cx: &mut Context<Self>) -> bool {
        if self
            .desktop
            .dashboard()
            .is_none_or(|d| d.tab != Tab::Agents)
        {
            return false;
        }
        if self.fleet.message.take().is_none() {
            if !self.desktop.dashboard_mut().selecting() {
                return false;
            }
            self.desktop.dashboard_mut().cancel_selecting();
        }
        cx.notify();
        true
    }
    pub(crate) fn restore_fleet_reader_focus(&mut self) {
        self.fleet.restore_reader_focus = self.desktop.dashboard().is_some();
    }

    pub(super) fn close_fleet(&mut self, cx: &mut Context<Self>) {
        self.desktop.dashboard_action(A::Close);
        self.fleet.dashboard_closed();
        self.request_focus = true;
        cx.notify();
    }
    pub(super) fn fleet_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        if self.fleet.opening.is_none() && self.desktop.dashboard().is_some() {
            self.fleet.opening = Some(Opening {
                session: self.desktop.active().map(CardKey::Tab),
            });
            self.desktop.dashboard_mut().filter = Default::default();
        }
        if self
            .desktop
            .dashboard()
            .is_some_and(|d| d.tab == Tab::Agents)
        {
            self.desktop.dashboard_mut().sync_agent_selection();
        }
        let Some(dash) = self.desktop.dashboard() else {
            return div();
        };
        let tab = dash.tab;
        let attention = dash
            .cards
            .iter()
            .filter(|c| c.status.needs_attention())
            .count();
        let mut head = row()
            .flex_wrap()
            .gap_2()
            .child(icon(g::BOT).text_size(px(17.)).text_color(rgb(BLUE)))
            .child(heading("Agents").text_size(px(15.)).mr_2());
        let mut pages = row().id("fleet-tabs").role(Role::TabList).gap_1();
        for (name, t) in [
            ("Sessions", Tab::Agents),
            ("Activity", Tab::Activity),
            ("Timeline", Tab::Timeline),
            ("Orchestration", Tab::Orchestration),
        ] {
            pages = pages.child(page_tab(name, tab == t, name).on_click(cx.listener(
                move |d, _, w, cx| {
                    d.desktop.dashboard_mut().turn_to(t);
                    if let Some(search) = match t {
                        Tab::Agents => d.fleet.searches[0].as_ref(),
                        Tab::Activity => d.fleet.searches[1].as_ref(),
                        Tab::Timeline => d.fleet.searches[2].as_ref(),
                        Tab::Orchestration => None,
                    } {
                        search.update(cx, |search, cx| search.focus(w, cx));
                    }
                    cx.notify();
                },
            )));
        }
        head = head
            .child(pages)
            .child(div().flex_1())
            .when(attention > 0, |h| {
                h.child(tag(format!("{attention} need you"), GOLD))
            })
            .child(
                act("close-fleet", g::X, "Close", true)
                    .on_click(cx.listener(|d, _, _, cx| d.close_fleet(cx))),
            );
        let mut card = panel().size_full().p(px(12.)).gap_2().child(head);
        let restore_reader_focus = std::mem::take(&mut self.fleet.restore_reader_focus);
        let search = match tab {
            Tab::Agents => Some((&mut self.fleet.searches[0], "Search sessions or agents")),
            Tab::Activity => Some((&mut self.fleet.searches[1], "Search activity")),
            Tab::Timeline => Some((&mut self.fleet.searches[2], "Search steps or agents")),
            Tab::Orchestration => None,
        };
        let query = if let Some((search, hint)) = search {
            let search = search.get_or_insert_with(|| {
                let e = cx.new(|cx| Search::new(hint, cx));
                cx.subscribe(&e, |_, _, _: &Changed, cx| cx.notify())
                    .detach();
                e.update(cx, |f, cx| f.focus(w, cx));
                e
            });
            if restore_reader_focus {
                let lanes = self.fleet.tape.focus.as_ref();
                let lanes =
                    lanes.filter(|_| tab == Tab::Timeline && dash.timeline.picked.is_some());
                match lanes {
                    Some(lanes) => lanes.focus(w, cx),
                    None => search.update(cx, |f, cx| f.focus(w, cx)),
                }
            }
            card = card.child(search.clone());
            search.read(cx).value().to_owned()
        } else {
            String::new()
        };
        let mut list = column()
            .id(("fleet", tab as usize))
            .map(crate::scrollbar::vertical)
            .gap_3()
            .p(px(2.))
            .flex_1();
        match tab {
            Tab::Agents => {
                list = list.track_scroll(&self.fleet.sessions_scroll);
                let gates = self.desktop.dashboard_gates();
                let mut filters = row().flex_wrap().gap_2();
                for (f, count) in fleet::FILTERS.into_iter().zip(dash.status_counts()) {
                    filters = filters.child(
                        seg(
                            f.label(),
                            format!("{}  {count}", f.label()),
                            dash.filter == f,
                        )
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.desktop.dashboard_mut().filter = f;
                            cx.notify();
                        })),
                    );
                }
                card = card.child(
                    filters.child(div().flex_1()).child(
                        act(
                            "tree-mode",
                            if dash.tree { g::TREE } else { g::LIST },
                            if dash.tree { "Tree" } else { "Flat" },
                            false,
                        )
                        .tooltip(crate::inventory::tip("Subagent layout"))
                        .on_click(cx.listener(|d, _, _, cx| {
                            let s = d.desktop.dashboard_mut();
                            s.tree = !s.tree;
                            cx.notify();
                        })),
                    ),
                );
                let mut order =
                    fleet::visible(&dash.cards, &fleet::Query::new(&query), dash.filter, |c| {
                        c.session
                            .as_ref()
                            .and_then(|p| dash.sessions.get(p))
                            .map_or(&[], |s| s.view.agents())
                    });
                if order.is_empty() {
                    list = list.child(if dash.cards.is_empty() {
                        blank(
                            g::BOT,
                            "No sessions yet",
                            "Open or resume a session and it appears here.",
                        )
                    } else {
                        blank(
                            g::BOT,
                            "No matching sessions",
                            "Change the search or the status filter.",
                        )
                    });
                } else {
                    if let Some(at) = order
                        .iter()
                        .position(|&i| self.fleet.featured(&dash.cards[i].key))
                    {
                        let i = order.remove(at);
                        list = list.child(self.session_card(i, dash, &gates, cx));
                    }
                    if !order.is_empty() {
                        list = list.child(
                            row()
                                .flex_wrap()
                                .items_start()
                                .gap_3()
                                .w_full()
                                .flex_shrink_0()
                                .children(
                                    order
                                        .into_iter()
                                        .map(|i| self.session_card(i, dash, &gates, cx)),
                                ),
                        );
                    }
                }
            }
            Tab::Activity => {
                if dash.activity.query != query {
                    self.reset_activity_scroll();
                    self.desktop.dashboard_mut().activity.query = query;
                }
                let stride = w.rem_size() * 3.75;
                let sessions = self.prepare_activity(stride);
                let mut filters = row().flex_wrap().gap_2();
                let counts = self.desktop.activity_listing().1.counts;
                let Some(dash) = self.desktop.dashboard() else {
                    return div();
                };
                let a = &dash.activity;
                for (k, count) in fleet::Kind::EACH.into_iter().zip(counts) {
                    filters = filters.child(
                        seg(k.label(), format!("{}  {count}", k.label()), a.kind == k).on_click(
                            cx.listener(move |d, _, _, cx| {
                                d.reset_activity_scroll();
                                d.desktop.dashboard_mut().activity.kind = k;
                                cx.notify();
                            }),
                        ),
                    );
                }
                filters = filters.child(
                    seg(
                        "follow",
                        if a.follow { "Following" } else { "Follow" },
                        a.follow,
                    )
                    .on_click(cx.listener(|d, _, _, cx| {
                        let a = &mut d.desktop.dashboard_mut().activity;
                        a.follow = !a.follow;
                        cx.notify();
                    })),
                );
                card = card.child(filters);
                let mut filters = row()
                    .id("activity-sessions")
                    .map(crate::scrollbar::horizontal)
                    .gap_2();
                for (i, (p, name)) in sessions.into_iter().enumerate() {
                    let on = a.session.as_ref() == Some(&p);
                    filters = filters.child(seg(("scope", i), name, on).on_click(cx.listener(
                        move |d, _, _, cx| {
                            d.reset_activity_scroll();
                            let a = &mut d.desktop.dashboard_mut().activity;
                            a.show(p.clone());
                            a.scope = fleet::Range::All;
                            cx.notify();
                        },
                    )));
                }
                card = card.child(filters);
                if let Some(p) = &a.session
                    && let Some(sa) = dash.sessions.get(p)
                {
                    let mut scopes = row()
                        .id("agent-scopes")
                        .map(crate::scrollbar::horizontal)
                        .gap_2()
                        .child(
                            seg("all", "All agents", a.scope == fleet::Range::All).on_click(
                                cx.listener(|d, _, _, cx| {
                                    d.reset_activity_scroll();
                                    d.desktop.dashboard_mut().activity.scope = fleet::Range::All;
                                    cx.notify();
                                }),
                            ),
                        );
                    for (i, agent) in sa.view.agents().iter().enumerate() {
                        for (j, scope) in [
                            fleet::Range::Agent(agent.id.clone()),
                            fleet::Range::Subtree(agent.id.clone()),
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            let name = if j == 0 {
                                agent.id.clone()
                            } else {
                                format!("{} + descendants", agent.id)
                            };
                            let on = scope == a.scope;
                            scopes =
                                scopes.child(seg(("scope-agent", i * 2 + j), name, on).on_click(
                                    cx.listener(move |d, _, _, cx| {
                                        d.reset_activity_scroll();
                                        d.desktop.dashboard_mut().activity.scope = scope.clone();
                                        cx.notify();
                                    }),
                                ));
                        }
                    }
                    card = card.child(scopes);
                }
                return column()
                    .flex_1()
                    .min_h_0()
                    .child(card.child(self.activity_list(stride, cx)));
            }
            Tab::Timeline => return self.timeline_view(card, query, w, cx),
            Tab::Orchestration => {
                list = list.child(self.orch_view(dash, cx));
            }
        }
        column().flex_1().child(card.child(list))
    }
}
