use super::*;
use deck_core::agents::{ActivityKind, ActivityStatus};
use std::time::SystemTime;

const STRIDE: f32 = 60.;

#[derive(Default)]
pub(super) struct Reader {
    scroll: UniformListScrollHandle,
    previous: Pixels,
}

impl Deck {
    pub(super) fn prepare_activity(&mut self) -> Vec<(PathBuf, String)> {
        let sessions = self.desktop.activity_sessions();
        let reader = &mut self.fleet.activity;
        let handle = &reader.scroll.0.borrow().base_handle;
        let current = -handle.offset().y;
        if current != reader.previous {
            self.desktop.dashboard_mut().activity.follow = current <= px(2.);
        }
        let offset = px(self.desktop.activity_offset(current.into(), STRIDE));
        if current != offset {
            handle.set_offset(point(px(0.), -offset));
        }
        reader.previous = offset;
        sessions
    }

    pub(super) fn activity_list(&self, cx: &Context<Self>) -> Div {
        let (events, listing) = self.desktop.activity_listing();
        if events.is_empty() {
            return blank(
                g::ACTIVITY,
                "No subagent activity yet",
                "Responses, tool calls and messages appear here.",
            );
        }
        if listing.rows.is_empty() {
            return blank(
                g::ACTIVITY,
                "No matching activity",
                "Change the kind, scope or search.",
            );
        }
        column().flex_1().min_h_0().child(
            uniform_list(
                "fleet-events",
                listing.rows.len(),
                cx.processor(|d, range: std::ops::Range<usize>, _, cx| {
                    let now = SystemTime::now();
                    range.map(|i| d.event_row(i, now, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.fleet.activity.scroll)
            .flex_1(),
        )
    }

    fn event_row(&self, i: usize, now: SystemTime, cx: &Context<Self>) -> Div {
        let slot = column().w_full().h(px(STRIDE)).pb_1();
        let Some(dash) = self.desktop.dashboard() else {
            return slot;
        };
        let Some(path) = &dash.activity.session else {
            return slot;
        };
        let (rows, listing) = self.desktop.activity_listing();
        let Some(r) = listing.rows.get(i).and_then(|&j| rows.get(j)) else {
            return slot;
        };
        let color = match r.status {
            ActivityStatus::Error => DANGER,
            ActivityStatus::Aborted => GOLD,
            _ if r.kind == ActivityKind::Irc => GOLD,
            ActivityStatus::Pending => BLUE,
            ActivityStatus::Success => TEAL,
        };
        let (glyph, kind) = match r.kind {
            ActivityKind::Irc => (g::NETWORK, "irc"),
            ActivityKind::Response => (g::BOT, "Reply"),
            ActivityKind::Tool => (g::WORKFLOW, "Tool"),
            ActivityKind::Lifecycle => (g::ACTIVITY, "State"),
        };
        let mut meta = row()
            .min_w_0()
            .gap_2()
            .child(heading(r.agent_id.clone()).text_size(px(12.)));
        let mut action = div();
        if let Some(s) = dash.sessions.get(path)
            && let Some(j) = s.view.agents().iter().position(|a| a.id == r.agent_id)
        {
            let v = &s.view.cards[j];
            if !v.short_model.is_empty() {
                meta = meta.child(label(v.short_model.clone()).truncate());
            }
            if !v.thinking.is_empty() {
                meta = meta.child(tag(v.thinking.clone(), MUTED));
            }
            if let Some(c) = dash.cards.iter().find(|c| c.session.as_ref() == Some(path))
                && self
                    .desktop
                    .agent_chat_blocked(&c.key, s.view.agents()[j].advisor)
                    .is_none()
            {
                let session = path.clone();
                let id = r.agent_id.clone();
                action = action.child(
                    button("chat")
                        .tooltip(crate::inventory::tip("Open in chat view"))
                        .child(icon(g::EYE))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            cx.stop_propagation();
                            d.desktop.dashboard_action(A::OpenInChat {
                                session: session.clone(),
                                id: id.clone(),
                            });
                            cx.notify();
                        })),
                );
            }
        }
        let session = path.clone();
        let id = r.agent_id.clone();
        let anchor = fleet::anchor_of(r);
        slot.child(
            button(("event", i))
                .h_full()
                .gap_2()
                .border_color(rgb(LINE))
                .bg(rgb(PANEL))
                .child(div().w(px(3.)).h_full().rounded_full().bg(rgb(color)))
                .child(if r.status == ActivityStatus::Pending {
                    busy_ring()
                } else {
                    icon(glyph).text_color(rgb(color))
                })
                .child(
                    column()
                        .flex_1()
                        .min_w_0()
                        .child(
                            meta.child(tag(kind, color))
                                .child(label(r.title.clone()).truncate().text_color(rgb(color))),
                        )
                        .child(
                            label(r.summary.clone())
                                .truncate()
                                .when(r.kind == ActivityKind::Irc, |s| s.text_color(rgb(GOLD))),
                        ),
                )
                .child(action)
                .child(label(fleet::format_age(now, r.at)))
                .on_click(cx.listener(move |d, _, _, cx| {
                    d.desktop.dashboard_action(A::AgentAt {
                        session: session.clone(),
                        id: id.clone(),
                        anchor: anchor.clone(),
                    });
                    cx.notify();
                })),
        )
    }
}
