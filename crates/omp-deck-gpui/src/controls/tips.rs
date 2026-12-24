use super::{
    BLUE, Deck, GOLD, INK, LINE, MUTED, PANEL, SELECT, TEAL, column, icon, label, panel, rgb, row,
};
use crate::chrome::family;
use desktop::PickerAction;
use gpui::{prelude::*, *};
use std::{rc::Rc, time::Duration};

const OUTLINE: u32 = 0x405f80;
const DANGER: u32 = 0xff8e9e;

pub(super) struct StatusTip(pub(super) &'static str, pub(super) String);

impl Render for StatusTip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut lines = self.1.lines();
        let line = lines.next().unwrap_or_default();
        let (shortcut, message) = line
            .split_once(" (")
            .and_then(|(before, after)| {
                let (key, after) = after.split_once(')')?;
                matches!(
                    key,
                    "Ctrl+Shift+B" | "Ctrl+Shift+K" | "Ctrl+Shift+U" | "Esc"
                )
                .then(|| (Some((key, "Keyboard shortcut")), format!("{before}{after}")))
            })
            .unwrap_or_else(|| (None, line.to_owned()));
        let mut content = body().child(prose(message));
        for reason in lines.filter(|line| !line.is_empty()) {
            content =
                content.child(tone_box().child(prose(reason.to_owned()).text_color(rgb(GOLD))));
        }
        card(window, self.0, None, 294., content, shortcut)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Side {
    Below,
    Above,
    AboveSubaction,
    Left(Pixels),
}

#[derive(Default)]
struct Hover {
    bounds: Bounds<Pixels>,
    content: Option<AnyView>,
    visible: bool,
    over_source: bool,
    over_card: bool,
    timer: Option<Task<()>>,
}

impl Hover {
    fn change(&mut self, cx: &mut Context<Self>) {
        let inside = self.over_source || self.over_card;
        self.timer = None;
        if inside == self.visible {
            return;
        }
        // Match GPUI's tooltip delay, with a short grace period to cross the
        // gap into a scrollable card. Never extend its hitbox over siblings.
        let delay = Duration::from_millis(if inside { 500 } else { 150 });
        self.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |tip, cx| {
                tip.visible = inside;
                if !inside {
                    tip.content = None;
                }
                cx.notify();
            });
        }));
    }
}

type BuildTip = dyn Fn(&mut Window, &mut App) -> AnyView;

#[derive(IntoElement)]
struct OffsetTip {
    side: Side,
    build: Box<BuildTip>,
}

impl RenderOnce for OffsetTip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_state(cx, |_, _| Hover::default());
        let anchor = state.clone();
        let source = state.clone();
        let host = div()
            .id("tip-source")
            .absolute()
            .inset_0()
            .on_hover(move |inside, _, cx| {
                source.update(cx, |tip, cx| {
                    tip.over_source = *inside;
                    tip.change(cx);
                });
            })
            .child(
                canvas(
                    move |bounds, _, cx| {
                        anchor.update(cx, |tip, _| tip.bounds = bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        if !state.read(cx).visible {
            return host;
        }
        let mut bounds = state.read(cx).bounds;
        let (corner, target, offset) = match self.side {
            Side::Below => (Anchor::TopRight, Anchor::BottomRight, point(px(0.), px(6.))),
            Side::Above => (
                Anchor::BottomCenter,
                Anchor::TopCenter,
                point(px(0.), -px(10.)),
            ),
            Side::AboveSubaction => (
                Anchor::BottomRight,
                Anchor::TopRight,
                point(px(0.), -px(10.)),
            ),
            Side::Left(extra) => {
                bounds.origin.x -= extra;
                bounds.size.width += extra;
                (
                    Anchor::RightCenter,
                    Anchor::LeftCenter,
                    point(-px(10.), px(0.)),
                )
            }
        };
        let content = state.update(cx, |tip, cx| {
            tip.content
                .get_or_insert_with(|| (self.build)(window, cx))
                .clone()
        });
        let card = div()
            .id("tip-card")
            .occlude()
            .on_hover(move |inside, _, cx| {
                state.update(cx, |tip, cx| {
                    tip.over_card = *inside;
                    tip.change(cx);
                });
            })
            .child(content);
        host.child(
            deferred(
                anchored()
                    .anchor(corner)
                    .attach(bounds, target)
                    .offset(offset)
                    .snap_to_window_with_margin(px(6.))
                    .child(card),
            )
            .with_priority(4),
        )
    }
}

pub(crate) fn offset_tip(
    chip: Stateful<Div>,
    side: Side,
    build: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
) -> Stateful<Div> {
    chip.relative().child(OffsetTip {
        side,
        build: Box::new(build),
    })
}

type TipText = Rc<dyn Fn(&Deck) -> String>;

struct DockTip {
    kind: &'static str,
    deck: WeakEntity<Deck>,
    text: TipText,
}

pub(super) fn dock_tip(
    chip: Stateful<Div>,
    kind: &'static str,
    cx: &Context<Deck>,
    text: impl Fn(&Deck) -> String + 'static,
) -> Stateful<Div> {
    let deck = cx.weak_entity();
    let text: TipText = Rc::new(text);
    offset_tip(chip, Side::Above, move |_, cx| {
        cx.new(|_| DockTip {
            kind,
            deck: deck.clone(),
            text: text.clone(),
        })
        .into()
    })
}

impl Render for DockTip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(deck) = self.deck.upgrade() else {
            return div();
        };
        let deck = deck.read(cx);
        if deck.insights.open == Some(self.kind) && self.kind != "Usage" {
            return div();
        }
        let text = || (self.text)(deck);
        let (subtitle, width, content, shortcut) = match self.kind {
            "Log in" => {
                let bar = deck.desktop.bar();
                let mut content = body();
                if bar.login_problems().is_empty() {
                    content = content.child(prose(text()));
                }
                for (i, problem) in bar.login_problems().iter().enumerate() {
                    let target = self.deck.clone();
                    let provider = problem.provider.clone();
                    content = content.child(
                        tone_box()
                            .child(prose(problem.title.clone()).text_color(rgb(GOLD)))
                            .child(note(problem.detail.clone()))
                            .child(
                                crate::chrome::raised_button(("provider-login", i))
                                    .child("Log in")
                                    .on_click(move |_, _, cx| {
                                        let _ = target.update(cx, |d, cx| {
                                            d.desktop.change_model(PickerAction::Login(Some(
                                                provider.clone(),
                                            )));
                                            cx.notify();
                                        });
                                    }),
                            ),
                    );
                }
                (Some("Provider accounts"), 338., content, None)
            }
            "Usage" => (
                Some("Provider quota"),
                352.,
                usage(deck, text),
                Some(("Ctrl+Shift+U", "Open usage & accounts")),
            ),
            "Agents" => (
                Some("This session"),
                294.,
                agents(deck),
                Some(("Ctrl+Shift+A", "Open agents dashboard")),
            ),
            "Git changes" => (
                Some("Repository status"),
                338.,
                git(deck, text),
                Some(("Ctrl+Shift+G", "Review changes")),
            ),
            "GitHub runs" => (Some("Click to open a run"), 338., runs(deck), None),
            "Agent's browser" => {
                let text = text();
                let (hint, url) = text.split_once('\n').unwrap_or((&text, ""));
                let content = body().child(prose(hint.to_owned()));
                (
                    Some("The page it has open"),
                    338.,
                    content.child(field("Address", url.to_owned())),
                    Some(("Ctrl+Shift+O", "Show or hide the page")),
                )
            }
            "Shell" => {
                let text = text();
                let (hint, job) = text.split_once('\n').unwrap_or((&text, ""));
                let content = body().child(prose(hint.to_owned()));
                (
                    Some("Your own, not the agent's"),
                    300.,
                    if job.is_empty() {
                        content
                    } else {
                        content.child(field("Running", job.to_owned()))
                    },
                    Some(("Ctrl+Shift+J", "Show or hide the shell")),
                )
            }
            "Working directory" => (None, 338., body().child(field("Path", text())), None),
            "Context" | "Cost" | "Progress" | "Tokens" => (
                Some("Click the status chip to pin this view"),
                366.,
                insight_content(deck, self.kind, None),
                None,
            ),
            _ => (None, 294., body().child(prose(text())), None),
        };
        card(window, self.kind, subtitle, width, content, shortcut)
    }
}

fn card(
    window: &Window,
    title: &'static str,
    subtitle: Option<&'static str>,
    width: f32,
    content: Div,
    shortcut: Option<(&str, &'static str)>,
) -> Div {
    let (glyph, tone) = match title {
        "Usage" | "Usage…" => ("\u{e1bf}", BLUE),
        "Log in" => ("\u{e10d}", GOLD),
        "Agents" => ("\u{e125}", BLUE),
        "Git changes" => ("\u{e0e2}", BLUE),
        "GitHub runs" => ("\u{e0e3}", BLUE),
        "Agent's browser" | "Browser" => ("\u{e0e8}", BLUE),
        "Files" => ("\u{e0cb}", BLUE),
        "Shell" => ("\u{e181}", BLUE),
        "Working directory" => ("\u{e0d7}", BLUE),
        "Context" | "Tokens" => ("\u{e06b}", BLUE),
        "Cost" => ("\u{e097}", BLUE),
        "Progress" => ("\u{e1d0}", BLUE),
        "Favorites" => ("\u{e176}", GOLD),
        "Stop" => ("\u{e167}", GOLD),
        "Retry" => ("\u{e148}", BLUE),
        "Plan mode" => ("\u{e110}", BLUE),
        "Handoff" => ("\u{e5c0}", BLUE),
        title if title.starts_with("Compact") || title == "Snapcompact" => ("\u{e43c}", BLUE),
        title if title.starts_with("Shake") => ("\u{e223}", BLUE),
        "Fork" => ("\u{e28d}", BLUE),
        "Session tree" => ("\u{e408}", BLUE),
        "Rename…" => ("\u{e1f9}", BLUE),
        "Auto-name" => ("\u{e412}", BLUE),
        "Copy last response" => ("\u{e09e}", BLUE),
        "Export as HTML" => ("\u{e0b2}", BLUE),
        _ => ("\u{e0b6}", BLUE),
    };
    let viewport = window.viewport_size();
    panel()
        .w(px(width).min(viewport.width - px(16.)))
        .max_h(viewport.height - px(16.))
        .border_color(rgb(OUTLINE))
        .text_color(rgb(INK))
        .font_family(family())
        .shadow_lg()
        .child(
            row()
                .p(px(10.))
                .gap(px(9.))
                .flex_shrink_0()
                .bg(rgb(SELECT))
                .border_b_1()
                .border_color(rgb(LINE))
                .child(
                    row()
                        .size(px(30.))
                        .flex_shrink_0()
                        .justify_center()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(OUTLINE))
                        .bg(rgb(PANEL))
                        .shadow_sm()
                        .child(icon(glyph).text_size(rems(0.93)).text_color(rgb(tone))),
                )
                .child(
                    column()
                        .flex_1()
                        .child(prose(title).font_weight(FontWeight::SEMIBOLD))
                        .when_some(subtitle, |header, subtitle| header.child(note(subtitle))),
                ),
        )
        .child(
            column()
                .id("status-tip-body")
                .map(crate::scrollbar::vertical)
                .min_h_0()
                .max_h((viewport.height * 0.55).min(px(430.)))
                .child(content.flex_shrink_0()),
        )
        .when_some(shortcut, |card, (shortcut, caption)| {
            card.child(
                row()
                    .px(px(10.))
                    .py(px(6.))
                    .gap_2()
                    .flex_wrap()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(PANEL))
                    .child(
                        row()
                            .gap(px(3.))
                            .children(shortcut.split('+').map(|key| keycap(key.to_owned()))),
                    )
                    .child(note(caption)),
            )
        })
}

fn body() -> Div {
    column().p(px(10.)).gap(px(7.))
}

fn tone_box() -> Div {
    column()
        .px(px(8.))
        .py(px(6.))
        .gap(px(4.))
        .rounded_md()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
}

fn prose(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .whitespace_normal()
        .text_size(rems(0.82))
        .line_height(rems(1.15))
        .child(text.into())
}

fn note(text: impl Into<SharedString>) -> Div {
    label(text)
        .min_w_0()
        .whitespace_normal()
        .line_height(rems(1.04))
}

fn badge(text: impl Into<SharedString>, color: u32) -> Div {
    crate::chrome::badge_face(color)
        .flex_shrink_0()
        .px(px(7.))
        .py(px(1.))
        .text_size(px(11.))
        .child(text.into())
}

fn keycap(text: String) -> Div {
    div()
        .px(px(5.))
        .py(px(1.))
        .flex_shrink_0()
        .rounded_md()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
        .text_color(rgb(INK))
        .text_size(rems(0.72))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn kv(key: impl Into<SharedString>, value: impl Into<SharedString>) -> Div {
    row().justify_between().child(note(key).flex_1()).child(
        prose(value)
            .flex_shrink_0()
            .font_weight(FontWeight::SEMIBOLD),
    )
}

fn field(key: &'static str, value: impl Into<SharedString>) -> Div {
    tone_box()
        .child(note(key))
        .child(prose(value).font_weight(FontWeight::MEDIUM))
}

fn meter(fraction: f32, color: u32) -> Div {
    div()
        .h(px(4.))
        .w_full()
        .rounded_full()
        .overflow_hidden()
        .bg(rgb(LINE))
        .child(
            div()
                .h_full()
                .w(relative(fraction.clamp(0., 1.)))
                .rounded_full()
                .bg(rgb(color)),
        )
}

fn usage(deck: &Deck, fallback: impl FnOnce() -> String) -> Div {
    use deck_core::usage::LimitStatus;
    let desktop = &deck.desktop;
    let mut content = body();
    if let Some(summary) = desktop.usage().summary() {
        let card = desktop
            .bar()
            .model_selector
            .as_deref()
            .and_then(|selector| selector.split_once('/'))
            .and_then(|(provider, _)| summary.card_of(provider));
        if let Some(card) = card {
            let account = desktop.account();
            let serving = card.serving(account.as_ref());
            if let Some(reason) = serving.note(card) {
                return content
                    .child(field("Provider", card.name.clone()))
                    .child(note(reason));
            }
            if let Some(page) = serving.page().and_then(|page| card.pages.get(page)) {
                content = content.child(if page.account.is_empty() {
                    field("Provider", card.name.clone())
                } else {
                    field("Account", format!("{} · {}", card.name, page.account))
                });
                for quota in &page.rows {
                    let color = match quota.status {
                        LimitStatus::Warning => GOLD,
                        LimitStatus::Exhausted => DANGER,
                        _ => BLUE,
                    };
                    content = content.child(
                        tone_box()
                            .child(
                                row()
                                    .justify_between()
                                    .child(note(quota.label.clone()).flex_1())
                                    .when_some(quota.tag.as_ref(), |row, tag| {
                                        row.child(badge(tag.clone(), MUTED))
                                    })
                                    .when_some(quota.value.as_ref(), |row, value| {
                                        row.child(
                                            prose(value.clone())
                                                .text_color(rgb(if quota.measured {
                                                    color
                                                } else {
                                                    INK
                                                }))
                                                .font_weight(FontWeight::SEMIBOLD),
                                        )
                                    }),
                            )
                            .when_some(quota.remaining, |section, remaining| {
                                section.child(meter(remaining, color))
                            })
                            .when_some(quota.reset.as_ref(), |section, reset| {
                                section.child(note(reset.clone()))
                            })
                            .children(quota.forecast.as_ref().map(crate::usage::forecast)),
                    );
                }
                if page.unlimited {
                    content = content.child(note("No quota limit reported for this provider."));
                } else if page.rows.is_empty() {
                    content = content.child(note("No quota windows reported for this account."));
                }
                if let Some(credits) = &page.reset_credits {
                    content = content.child(note(credits.clone()));
                }
                return content
                    .children(page.daybreak.iter().chain(&page.notes).cloned().map(note));
            }
        } else if let Some(chip) = summary.chip.as_ref().filter(|chip| !chip.tight.is_empty()) {
            return content
                .child(field("Tightest reported limit", chip.tight.clone()))
                .child(note(chip.text.clone()));
        }
    }
    content.child(prose(fallback()))
}

fn agents(deck: &Deck) -> Div {
    let view = deck
        .active
        .and_then(|i| deck.tabs[i].path.as_deref())
        .and_then(|path| deck.desktop.inspector_agents(path));
    let mut content = body();
    if let Some(view) = view {
        let c = view.counts;
        if c.total() == 0 {
            return content.child(note("No subagents in this session."));
        }
        let states = [
            ("Running", c.running, BLUE),
            ("Parked", c.parked, MUTED),
            ("Done", c.done, TEAL),
            ("Failed", c.failed, DANGER),
            ("Aborted", c.aborted, GOLD),
            ("Interrupted", c.interrupted, GOLD),
        ];
        content = content.child(
            tone_box().children(states.into_iter().filter(|(_, count, _)| *count > 0).map(
                |(key, count, tone)| {
                    row()
                        .justify_between()
                        .child(note(key))
                        .child(badge(count.to_string(), tone))
                },
            )),
        );
        if !view.totals.is_empty() {
            content = content.child(field("Totals", view.totals.clone()));
        }
        content
    } else {
        content.child(note("Open the dashboard to see agent activity."))
    }
}

fn git(deck: &Deck, fallback: impl FnOnce() -> String) -> Div {
    let b = deck.desktop.bar();
    let Some(git) = &b.git else {
        return body().child(prose(fallback()));
    };
    let c = git.counts;
    let mut content = body().child(
        tone_box().child(
            row()
                .justify_between()
                .child(
                    prose(git.branch.clone())
                        .flex_1()
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(if git.dirty {
                    badge("Changes", GOLD)
                } else {
                    badge("Clean", TEAL)
                }),
        ),
    );
    content = content.child(tone_box().children([
        kv("Ahead", c.ahead.to_string()),
        kv("Behind", c.behind.to_string()),
        kv("Staged", c.staged.to_string()),
        kv("Unstaged", c.unstaged.to_string()),
        kv("Untracked", c.untracked.to_string()),
    ]));
    if let Some(follow) = &b.git_follow {
        let source = match follow.source {
            deck_core::status::GitFollowSource::Tool => "Worktree set by agent",
            deck_core::status::GitFollowSource::Commands => "Worktree from agent commands",
        };
        content = content
            .child(field(source, follow.dir.display().to_string()))
            .child(field("Session directory", b.path_full.clone()));
    }
    if let Some(primary) = &git.worktree_of {
        content = content.child(field("Worktree of", primary.display().to_string()));
    }
    if let Some((label, _)) = &git.pr {
        content = content.child(field("Pull request", label.clone()));
    }
    if let Some(runs) = deck.desktop.runs()
        && let Some(state) = runs.repo.state()
    {
        content = content.child(
            tone_box().child(
                row()
                    .justify_between()
                    .child(note("GitHub runs").flex_1())
                    .child(badge(runs.repo.summary(), super::runs::color(state))),
            ),
        );
    }
    content
}

fn runs(deck: &Deck) -> Div {
    let Some(runs) = deck.desktop.runs() else {
        return body().child(note("No GitHub runs for this branch."));
    };
    let now = deck_core::ci::unix_ms();
    body()
        .child(tone_box().children([
            kv("Branch", runs.repo.branch.clone()),
            kv("Commit", runs.repo.short_commit().to_owned()),
        ]))
        .child(tone_box().children(runs.repo.runs.iter().map(|run| {
            row()
                .justify_between()
                .child(prose(run.name.clone()).flex_1())
                .child(badge(run.describe(now), super::runs::color(run.state)))
        })))
        .when(runs.tell, |content| {
            content.child(note("This session gets a message when they end."))
        })
}

#[derive(Default)]
pub(crate) struct Insights {
    pub open: Option<&'static str>,
    folded: std::collections::HashSet<(&'static str, usize)>,
    session: Option<u64>,
}

impl Deck {
    pub(super) fn toggle_insights(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        self.insights.open = (self.insights.open != Some(kind)).then_some(kind);
        cx.notify();
    }

    pub(crate) fn insights_panel(&mut self, cx: &Context<Self>) -> Div {
        let uid = self.desktop.active();
        if self.insights.session != uid {
            self.insights.session = uid;
            self.insights.folded.clear();
        }
        let active = self.insights.open.unwrap_or("Context");
        let tabs = row()
            .id("insights-tabs")
            .role(Role::TabList)
            .flex_shrink_0()
            .flex_wrap()
            .gap_1()
            .px_2()
            .children(
                ["Context", "Tokens", "Cost", "Progress", "Usage"]
                    .into_iter()
                    .map(|kind| {
                        crate::chrome::page_tab(kind, kind == active, kind).on_click(cx.listener(
                            move |d, _, _, cx| {
                                d.insights.open = Some(kind);
                                cx.notify();
                            },
                        ))
                    }),
            );
        panel()
            .flex_shrink_0()
            .gap_2()
            .child(
                row()
                    .flex_shrink_0()
                    .p_2()
                    .bg(rgb(SELECT))
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(icon("\u{e06b}").text_color(rgb(BLUE)))
                    .child(crate::chrome::heading("Session insights").flex_1())
                    .child(
                        crate::chrome::icon_button("close-insights", "\u{e1b2}")
                            .size(px(24.))
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.insights.open = None;
                                cx.notify();
                            })),
                    ),
            )
            .when_some(self.active.and_then(|i| self.tabs.get(i)), |b, t| {
                b.child(label(t.label.clone()).px_3().truncate().flex_shrink_0())
            })
            .child(tabs)
            .child(
                column()
                    .id((active, uid.unwrap_or_default()))
                    .flex_1()
                    .map(crate::scrollbar::vertical)
                    .child(insight_content(self, active, Some(cx)).flex_shrink_0()),
            )
    }
}

fn disclosure(
    deck: &Deck,
    cx: Option<&Context<Deck>>,
    group: &'static str,
    index: usize,
    title: String,
    build: impl FnOnce() -> Div,
) -> Div {
    let Some(cx) = cx else {
        return tone_box()
            .child(prose(title).font_weight(FontWeight::SEMIBOLD))
            .child(build());
    };
    let key = (group, index);
    let folded = deck.insights.folded.contains(&key);
    tone_box()
        .flex_shrink_0()
        .child(
            crate::chrome::section_header(key)
                .w_full()
                .gap_2()
                .child(icon(if folded { "\u{e06f}" } else { "\u{e06d}" }))
                .child(prose(title).flex_1().font_weight(FontWeight::SEMIBOLD))
                .on_click(cx.listener(move |d, _, _, cx| {
                    if !d.insights.folded.remove(&key) {
                        d.insights.folded.insert(key);
                    }
                    cx.notify();
                })),
        )
        .when(!folded, |b| b.child(build()))
}

fn segment(kind: desktop::SegKind) -> u32 {
    use desktop::SegKind::*;
    match kind {
        SystemPrompt => 0x6cc8ff,
        SystemTools => GOLD,
        SystemContext => 0xb79cff,
        Skills => 0x9bd36c,
        Messages => BLUE,
        Free => LINE,
        Buffer => MUTED,
        Other(i) => [0xff9cc8, TEAL, 0xffb885][usize::from(i) % 3],
    }
}

fn insight_content(deck: &Deck, kind: &str, cx: Option<&Context<Deck>>) -> Div {
    let bar = deck.desktop.bar();
    let mut content = body();
    match kind {
        "Usage" => usage(deck, || {
            "No provider quota available for this session.".into()
        })
        .when_some(cx, |d, cx| {
            d.child(
                crate::chrome::raised_button("full-usage")
                    .child("Usage and accounts")
                    .on_click(cx.listener(|d, _, _, cx| d.command(crate::NativeAction::Usage, cx))),
            )
        }),
        "Context" => {
            let Some(tip) = bar.context_detail() else {
                return content.child(
                    tone_box()
                        .child(prose(if bar.ctx_tip.is_empty() {
                            "Context details are not available yet.".into()
                        } else {
                            bar.ctx_tip.clone()
                        }))
                        .when_some(bar.ctx_frac, |b, f| b.child(meter(f, BLUE))),
                );
            };
            let segments = row()
                .relative()
                .gap_0()
                .w_full()
                .h(px(12.))
                .rounded_md()
                .overflow_hidden()
                .bg(rgb(LINE))
                .children(tip.rows.iter().filter(|r| r.frac > 0.).map(|r| {
                    div()
                        .h_full()
                        .flex_shrink_0()
                        .w(relative(r.frac))
                        .bg(rgb(segment(r.kind)))
                }))
                .when_some(tip.threshold, |b, f| {
                    b.child(
                        div()
                            .absolute()
                            .h_full()
                            .top_0()
                            .left(relative(f.clamp(0., 0.99)))
                            .w(px(3.))
                            .bg(rgb(INK)),
                    )
                });
            content = content.child(
                tone_box()
                    .gap_2()
                    .child(kv(
                        tip.window_label.clone(),
                        format!("{} {}", tip.used_text, tip.pct_paren),
                    ))
                    .child(segments)
                    .when_some(tip.threshold, |b, f| {
                        b.child(kv("Auto-compact at", format!("{:.0}%", 100. * f)))
                    })
                    .child(match &tip.compaction {
                        desktop::Compaction::Off => note("Auto-compaction is off"),
                        desktop::Compaction::Left { text } => note(text.clone()),
                        desktop::Compaction::Past { text } => {
                            note(text.clone()).text_color(rgb(GOLD))
                        }
                    })
                    .children(tip.snapcompact.iter().cloned().map(note)),
            );
            content = content.child(disclosure(
                deck,
                cx,
                "categories",
                0,
                "Window allocation".into(),
                || {
                    column()
                        .gap_1()
                        .children(tip.rows.iter().map(|r| {
                            row()
                                .gap_2()
                                .child(div().size(px(9.)).rounded_sm().bg(rgb(segment(r.kind))))
                                .child(note(r.label.clone()).flex_1())
                                .child(prose(r.tokens.clone()))
                                .child(badge(r.pct.clone(), INK))
                        }))
                        .children(tip.skills.iter().cloned().map(note))
                },
            ));
            if !tip.tools.is_empty() {
                let shown = if cx.is_some() {
                    tip.tools.len()
                } else {
                    tip.tools.len().min(5)
                };
                content =
                    content.child(disclosure(
                        deck,
                        cx,
                        "schemas",
                        0,
                        format!("Tool schemas · {}", tip.tools_label),
                        || {
                            column()
                                .gap_1()
                                .children(tip.tools.iter().take(shown).enumerate().map(
                                    |(i, (name, n))| kv(format!("{}  {name}", i + 1), n.clone()),
                                ))
                                .when(shown < tip.tools.len(), |b| {
                                    b.child(note(format!(
                                        "{} more in Session insights",
                                        tip.tools.len() - shown
                                    )))
                                })
                        },
                    ));
            }
            content
        }
        "Tokens" => {
            let t = &bar.tokens_tip;
            let total = bar.token_counts.iter().map(|&v| v as f64).sum::<f64>();
            content.child(
                tone_box()
                    .child(note("Token traffic · whole session"))
                    .children(
                        [
                            ("Input", &t.input, BLUE),
                            ("Output", &t.output, TEAL),
                            ("Cache read", &t.cache_read, 0xb79cff),
                            ("Cache written", &t.cache_write, GOLD),
                        ]
                        .into_iter()
                        .zip(bar.token_counts)
                        .map(|((name, value, color), n)| {
                            column()
                                .py_1()
                                .gap_1()
                                .child(kv(name, value.clone()))
                                .child(meter((n as f64 / total.max(1.)) as f32, color))
                        }),
                    ),
            )
        }
        "Cost" => {
            let cost = &bar.cost_tip;
            content = content.child(
                tone_box()
                    .child(kv("Recorded total", cost.total.clone()))
                    .when(cost.partial, |b| {
                        b.child(note("Partial cost data").text_color(rgb(GOLD)))
                    }),
            );
            if !bar.model_costs.is_empty() {
                content =
                    content.child(disclosure(deck, cx, "models", 0, "By model".into(), || {
                        column().gap_2().children(bar.model_costs.iter().map(|m| {
                            let label = match (m.provider.as_str(), m.model.as_str()) {
                                ("", "") => "Other or unidentified".to_owned(),
                                ("", id) => id.to_owned(),
                                (p, "") => format!("{p} · unknown"),
                                (p, id) => format!("{p}/{id}"),
                            };
                            let recorded = if m.priced == 0 {
                                "Unpriced".into()
                            } else {
                                format!("${:.4}", m.assistant + m.side)
                            };
                            column()
                                .gap_1()
                                .child(kv(label, recorded))
                                .when(m.side > 0., |b| {
                                    b.child(note(format!(
                                        "Replies ${:.4} · Side calls ${:.4}",
                                        m.assistant, m.side
                                    )))
                                })
                                .when(m.unpriced > 0, |b| {
                                    b.child(
                                        note(format!("{} without a recorded cost", m.unpriced))
                                            .text_color(rgb(GOLD)),
                                    )
                                })
                        }))
                    }));
            }
            for (i, s) in cost.sources.iter().enumerate() {
                content = content.child(disclosure(
                    deck,
                    cx,
                    "cost-source",
                    i,
                    format!("{} · {}", s.title, s.total),
                    || {
                        column()
                            .gap_1()
                            .child(note(s.count.clone()))
                            .children(s.caption.iter().cloned().map(note))
                            .children(s.rows.iter().filter(|r| !r.zero).map(|r| {
                                row()
                                    .gap_1()
                                    .child(note(r.label).flex_1())
                                    .child(note(r.tokens.clone()))
                                    .child(prose(r.usd.clone()))
                            }))
                            .children(s.notes.iter().cloned().map(note))
                    },
                ));
            }
            content.child(note("All branches, including before compaction. Excludes subagents and unrecorded spend."))
        }
        _ => {
            use deck_core::ctl::TodoStatus;
            let Some(progress) = bar.progress() else {
                return content.child(note("No active goal or task list for this session."));
            };
            if let Some(g) = &progress.goal {
                content = content.child(
                    tone_box()
                        .child(kv("Goal", format!("{:?}", g.status)))
                        .child(prose(g.objective.clone()))
                        .child(note(format!(
                            "{} tokens · {}s elapsed",
                            g.tokens_used, g.time_used_seconds
                        )))
                        .when_some(g.token_budget, |b, n| {
                            b.child(kv("Token budget", n.to_string()))
                                .child(meter(g.tokens_used as f32 / n.max(1) as f32, BLUE))
                        }),
                );
            }
            let (done, total) = progress.counts();
            if total > 0 {
                content = content.child(
                    tone_box()
                        .child(kv("Completed", format!("{done} / {total}")))
                        .child(meter(done as f32 / total as f32, TEAL)),
                );
            }
            for (i, phase) in progress.phases.iter().enumerate() {
                let name = if phase.name.is_empty() {
                    format!("Phase {}", i + 1)
                } else {
                    phase.name.clone()
                };
                content = content.child(disclosure(deck, cx, "phase", i, name, || {
                    column().gap_2().children(phase.tasks.iter().map(|task| {
                        let (state, color) = match task.status {
                            TodoStatus::Pending => ("Pending", MUTED),
                            TodoStatus::InProgress => ("In progress", BLUE),
                            TodoStatus::Completed => ("Done", TEAL),
                            TodoStatus::Blocked => ("Blocked", GOLD),
                            TodoStatus::Abandoned => ("Abandoned", MUTED),
                            TodoStatus::Unknown => ("Unknown", MUTED),
                        };
                        row()
                            .items_start()
                            .child(prose(task.content.clone()).flex_1())
                            .child(badge(state, color))
                    }))
                }));
            }
            content.when(progress.truncated, |b| {
                b.child(note("omp supplied a partial task list."))
            })
        }
    }
}
