use super::{
    BLUE, Deck, GOLD, INK, LINE, MUTED, PANEL, SELECT, TEAL, column, icon, label, panel, rgb, row,
};
use crate::chrome::family;
use gpui::{prelude::*, *};
use std::rc::Rc;

const SURFACE: u32 = 0x0b1523;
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
    chip.hoverable_tooltip(move |_, cx| {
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
        let bar = deck.desktop.bar();
        let text = || (self.text)(deck);
        let (subtitle, width, content, shortcut) = match self.kind {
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
            "Working directory" => (None, 338., body().child(field("Path", text())), None),
            "Context" => {
                let tone = match bar.ctx_level {
                    Some(deck_service::statusfmt::ContextLevel::Critical) => DANGER,
                    Some(
                        deck_service::statusfmt::ContextLevel::High
                        | deck_service::statusfmt::ContextLevel::Warn,
                    ) => GOLD,
                    _ => BLUE,
                };
                (
                    Some("Prompt window"),
                    338.,
                    context(&text(), bar.ctx_frac, tone),
                    None,
                )
            }
            "Tokens" => {
                let t = &bar.tokens_tip;
                (
                    Some("Whole session"),
                    256.,
                    body().child(tone_box().children([
                        kv("Input", t.input.clone()),
                        kv("Output", t.output.clone()),
                        kv("Cache read", t.cache_read.clone()),
                        kv("Cache written", t.cache_write.clone()),
                    ])),
                    None,
                )
            }
            "Cost" => (Some("Recorded session spend"), 358., cost(&text()), None),
            "Progress" => (Some("Goals and tasks"), 366., progress(&text()), None),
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
        "Agents" => ("\u{e1bb}", BLUE),
        "Git changes" => ("\u{e0e2}", BLUE),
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
                .overflow_y_scroll()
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
                    .bg(rgb(SURFACE))
                    .child(
                        row()
                            .gap(px(3.))
                            .children(shortcut.split('+').map(|key| badge(key.to_owned(), INK))),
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
        .bg(rgb(SURFACE))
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
    div()
        .px(px(5.))
        .py(px(1.))
        .flex_shrink_0()
        .rounded_md()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
        .text_color(rgb(color))
        .text_size(rems(0.72))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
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
                            }),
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
    content
}

fn context(text: &str, fraction: Option<f32>, tone: u32) -> Div {
    // The desktop host formats the live breakdown and the snapshot fallback differently.
    let mut lines = text.lines();
    let first = lines.next().unwrap_or_default();
    let mut content = body();
    if let Some((window, used)) = first.split_once("  ·  ") {
        let mut breakdown = tone_box();
        let mut tools = tone_box().child(note("Tool schemas"));
        let mut has_tools = false;
        let mut compaction = None;
        for line in lines {
            if let Some(threshold) = line.strip_prefix("Auto-compact at ") {
                compaction = Some(threshold);
            } else if let Some((name, value)) = line.rsplit_once("  ") {
                if let Some((label, tokens)) =
                    name.rsplit_once("  ").filter(|_| value.ends_with('%'))
                {
                    breakdown = breakdown.child(
                        row()
                            .gap_2()
                            .child(note(label.to_owned()).flex_1())
                            .child(prose(tokens.to_owned()))
                            .child(badge(value.to_owned(), MUTED)),
                    );
                } else {
                    has_tools = true;
                    tools = tools.child(kv(name.to_owned(), value.to_owned()));
                }
            }
        }
        content
            .child(
                tone_box()
                    .child(kv(window.to_owned(), used.to_owned()))
                    .when_some(fraction, |header, fraction| {
                        header.child(meter(fraction, tone))
                    })
                    .when_some(compaction, |header, threshold| {
                        header.child(kv("Auto-compact at", threshold.to_owned()))
                    }),
            )
            .child(breakdown)
            .when(has_tools, |content| content.child(tools))
    } else {
        content = content.child(
            tone_box()
                .child(prose(first.to_owned()))
                .when_some(fraction, |header, fraction| {
                    header.child(meter(fraction, tone))
                }),
        );
        content.children(lines.map(|line| note(line.to_owned())))
    }
}

fn cost(text: &str) -> Div {
    let mut lines = text.lines();
    let mut content = body();
    if let Some(total) = lines.next() {
        content = content.child(tone_box().child(kv("Total", total.to_owned())));
    }
    let mut section = None;
    for line in lines {
        if let Some((title, metrics)) = line
            .split_once(" · ")
            .filter(|(title, _)| matches!(*title, "Assistant replies" | "Side-model calls"))
        {
            content = content.children(section.take());
            let (count, total) = metrics.rsplit_once(" · ").unwrap_or((metrics, ""));
            section = Some(
                tone_box()
                    .child(kv(title.to_owned(), total.to_owned()))
                    .child(note(count.to_owned())),
            );
        } else {
            let s = section.take().unwrap_or_else(tone_box);
            section = Some(
                if let Some((label_tokens, usd)) = line.rsplit_once("  ")
                    && let Some((name, tokens)) = label_tokens.rsplit_once("  ")
                {
                    s.child(
                        row()
                            .gap_2()
                            .child(note(name.to_owned()).flex_1())
                            .child(note(tokens.to_owned()))
                            .child(prose(usd.to_owned()).font_weight(FontWeight::SEMIBOLD)),
                    )
                } else {
                    s.child(note(line.to_owned()))
                },
            );
        }
    }
    content.children(section).child(note("All branches, before and after compaction. Does not include subagents or spend not yet recorded by omp."))
}

fn progress(text: &str) -> Div {
    let mut content = body();
    let mut phase = None;
    for line in text.lines() {
        if let Some((state, task)) = line.split_once(" · ")
            && let Some((state, tone)) = match state {
                "Pending" => Some(("Pending", MUTED)),
                "InProgress" => Some(("In progress", BLUE)),
                "Completed" => Some(("Completed", TEAL)),
                "Abandoned" => Some(("Abandoned", MUTED)),
                "Blocked" => Some(("Blocked", GOLD)),
                "Unknown" => Some(("Unknown", MUTED)),
                _ => None,
            }
        {
            phase = Some(
                phase.take().unwrap_or_else(tone_box).child(
                    row()
                        .items_start()
                        .child(prose(task.to_owned()).flex_1())
                        .child(badge(state, tone)),
                ),
            );
        } else {
            content = content.children(phase.take());
            phase = Some(
                if let Some((objective, state)) = line.rsplit_once(" · ")
                    && let Some((state, tone)) = match state {
                        "Active" => Some(("Active", BLUE)),
                        "Paused" => Some(("Paused", GOLD)),
                        "BudgetLimited" => Some(("Budget limit reached", GOLD)),
                        "Complete" => Some(("Complete", TEAL)),
                        "Dropped" => Some(("Dropped", MUTED)),
                        "Unknown" => Some(("Unknown", MUTED)),
                        _ => None,
                    }
                {
                    tone_box()
                        .child(
                            row()
                                .justify_between()
                                .child(note("Goal"))
                                .child(badge(state, tone)),
                        )
                        .child(prose(objective.to_owned()).font_weight(FontWeight::SEMIBOLD))
                } else {
                    tone_box().child(prose(line.to_owned()).font_weight(FontWeight::SEMIBOLD))
                },
            );
        }
    }
    content.children(phase)
}
