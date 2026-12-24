//! The subagents in Session details: how many work, wait or failed, a search and a filter over
//! them, and one foldable card each.
use crate::{
    Deck,
    chrome::{ink as rgb, *},
    search::{Changed, Search},
};
use deck_core::agents::AgentStatus;
use desktop::fleet::{CardKey, Doing, Show};
use gpui::{prelude::*, *};
use std::{collections::HashMap, path::Path};

const FAILED: u32 = 0xff8e9e;

#[derive(Default)]
pub(super) struct AgentList {
    folded: bool,
    /// Cards folded or opened by hand. Expires when the agent starts or stops running.
    folds: HashMap<String, bool>,
    show: Show,
    search: Option<Entity<Search>>,
}

impl AgentList {
    /// Another session is on screen: nothing chosen for the last one applies.
    pub(super) fn reset(&mut self, cx: &mut Context<Deck>) {
        self.folds.clear();
        self.show = Show::All;
        if let Some(search) = &self.search {
            search.update(cx, |search, cx| search.clear(cx));
        }
    }
}

fn look(show: Show) -> (&'static str, u32) {
    match show {
        Show::Working => ("\u{e038}", TEAL),
        Show::Waiting => ("\u{e296}", BLUE),
        Show::Failed => ("\u{e084}", FAILED),
        Show::Done | Show::All => ("\u{e06c}", MUTED),
    }
}

impl Deck {
    pub(super) fn inspector_agents(
        &mut self,
        uid: u64,
        session: &Path,
        blocked: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let snapshot = self.desktop.inspector_agents(session)?;
        let agents = snapshot.agents();
        let counts = snapshot.shown_counts();
        let each = || Show::EACH.into_iter().zip(counts).skip(1);
        let summary = each()
            .filter(|(_, n)| *n > 0)
            .map(|(show, n)| format!("{n} {}", show.label().to_lowercase()))
            .collect::<Vec<_>>()
            .join(", ");
        let list = &mut self.agent_list;
        let folded = list.folded;
        let mut body = column().flex_shrink_0().gap_2().child(
            section_header("details-agents")
                .py_2()
                .gap_2()
                .child(icon("\u{e1bb}").text_color(rgb(BLUE)))
                .child(heading("Agents").flex_1().min_w_0().truncate())
                .children(
                    each()
                        .filter(|(show, n)| *n > 0 && *show != Show::Done)
                        .map(|(show, n)| {
                            let (glyph, tone) = look(show);
                            row()
                                .gap(px(3.))
                                .flex_shrink_0()
                                .text_size(px(12.))
                                .text_color(rgb(tone))
                                .child(icon(glyph).text_size(px(12.)))
                                .child(n.to_string())
                        }),
                )
                .child(
                    label(agents.len().to_string())
                        .px_2()
                        .rounded_full()
                        .bg(rgb(PANEL)),
                )
                .child(icon(if folded { "\u{e06f}" } else { "\u{e06d}" }))
                .when(!summary.is_empty(), |h| {
                    h.tooltip(crate::inventory::tip(&summary))
                })
                .on_navigate(cx.listener(|d, _, _, cx| {
                    d.agent_list.folded = !d.agent_list.folded;
                    cx.notify();
                })),
        );
        if folded {
            return Some(body);
        }
        if agents.is_empty() {
            return Some(body.child(label("No subagents in this session.")));
        }
        let mut query = String::new();
        if agents.len() > 1 {
            let search = list.search.get_or_insert_with(|| {
                let search = cx.new(|cx| Search::new("Find an agent", cx));
                cx.subscribe(&search, |_, _, _: &Changed, cx| cx.notify())
                    .detach();
                search
            });
            query.push_str(search.read(cx).value());
            body = body.child(search.clone()).child(
                row().flex_wrap().gap_1().children(
                    Show::EACH
                        .into_iter()
                        .zip(counts)
                        .filter(|(show, n)| *n > 0 || *show == list.show)
                        .map(|(show, n)| {
                            choice(("inspector-show", show as usize), show == list.show)
                                .h(px(22.))
                                .px(px(6.))
                                .gap_1()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .child(show.label())
                                .child(n.to_string())
                                .on_click(cx.listener(move |d, _, _, cx| {
                                    d.agent_list.show = show;
                                    cx.notify();
                                }))
                        }),
                ),
            );
        } else {
            list.show = Show::All;
        }
        let rows = snapshot.listed(list.show, &query);
        if rows.is_empty() {
            body = body.child(
                row()
                    .flex_wrap()
                    .child(label("No agent matches.").flex_1())
                    .child(
                        raised_button("inspector-show-all")
                            .px_2()
                            .text_size(px(12.))
                            .child("Show all")
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.agent_list.show = Show::All;
                                if let Some(search) = &d.agent_list.search {
                                    search.update(cx, |search, cx| search.clear(cx));
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        for i in rows {
            let (a, info) = (&agents[i], &snapshot.cards[i]);
            let running = a.status == AgentStatus::Running;
            let folds = &mut self.agent_list.folds;
            if folds
                .get(&a.id)
                .is_some_and(|&previous| previous != running)
            {
                folds.remove(&a.id);
            }
            let folded = folds.get(&a.id).copied().unwrap_or(!running);
            let tone = match info.doing {
                Doing::Settled(AgentStatus::Aborted | AgentStatus::Interrupted) => GOLD,
                doing => look(doing.show()).1,
            };
            let state = match info.doing {
                Doing::Waiting(_) => "waiting".into(),
                doing => doing.label(),
            };
            let id = a.id.clone();
            let card = panel()
                .id(("inspector-agent", i))
                .flex_shrink_0()
                .bg(rgb(if running { 0x192a3f } else { 0x0b1523 }))
                .p_1()
                .gap_1()
                .child(
                    button(("agent", i))
                        .text_color(rgb(INK))
                        .child(icon("\u{e1bb}").text_color(rgb(tone)))
                        .child(heading(a.id.clone()).min_w_0().flex_1())
                        .child(label(state).text_color(rgb(tone)).flex_shrink_0())
                        .child(icon(if folded { "\u{e06f}" } else { "\u{e06d}" }))
                        .on_navigate(cx.listener(move |d, _, _, cx| {
                            if d.agent_list.folds.remove(&id).is_none() {
                                d.agent_list.folds.insert(id.clone(), running);
                            }
                            cx.notify();
                        })),
                )
                .child(
                    row()
                        .flex_wrap()
                        .min_w_0()
                        .px_2()
                        .pb_1()
                        .gap_1()
                        .when_some(
                            a.agent.as_deref().filter(|kind| !kind.is_empty()),
                            |r, kind| {
                                r.child(
                                    crate::inventory::pill(kind.to_owned(), crate::live::TASK_ROSE)
                                        .max_w_full()
                                        .truncate(),
                                )
                            },
                        )
                        .child(
                            label({
                                let model = if info.short_model.is_empty() {
                                    "Unknown model"
                                } else {
                                    &info.short_model
                                };
                                // omp records no level for an agent that never set one.
                                match a.thinking.as_deref().unwrap_or(&info.thinking) {
                                    "" => model.to_owned(),
                                    level => format!("{model} · {level}"),
                                }
                            })
                            .min_w_0()
                            .max_w_full()
                            .truncate(),
                        ),
                )
                .when(matches!(info.doing, Doing::Waiting(1..)), |card| {
                    card.child(
                        row()
                            .px_2()
                            .pb_1()
                            .gap_1()
                            .text_size(px(12.))
                            .text_color(rgb(tone))
                            .child(icon("\u{e296}").text_size(px(12.)))
                            .child(info.doing.label()),
                    )
                })
                .when(!folded, |card| {
                    card.child(
                        div()
                            .px_2()
                            .py_1()
                            .border_t_1()
                            .border_color(rgb(LINE))
                            .child(a.task_gist.clone()),
                    )
                    .child(label(format!(
                        "{} tools   ·   {} tokens   ·   ${:.2}",
                        a.tool_calls, a.tokens, a.cost
                    )))
                    .when(!blocked, |card| {
                        card.child(self.reader_actions(&CardKey::Tab(uid), session, a, true, cx))
                    })
                });
            body = if info.doing == Doing::Working {
                let edge = rgb(tone);
                body.child(card.with_animation(
                    ("inspector-pulse", i),
                    running_pulse(),
                    move |card, phase| card.border_color(edge.alpha(phase)),
                ))
            } else {
                body.child(card)
            };
        }
        Some(body)
    }
}
