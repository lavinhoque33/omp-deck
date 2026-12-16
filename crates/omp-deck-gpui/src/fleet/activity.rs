use super::*;
use crate::context_menu::{Item, Menu, Popup, keyboard_open};
use crate::inventory::tip;
use deck_core::agents::{ActivityKind, ActivityStatus};
use fleet::Anchor;
use std::{path::Path, rc::Rc, time::SystemTime};

struct EventTarget {
    session: PathBuf,
    id: String,
    anchor: Anchor,
}

#[derive(Clone, Copy)]
enum Route {
    Transcript,
    Chat,
}

pub(crate) struct ActivityMenu {
    popup: Popup,
    target: Rc<EventTarget>,
    blocked: Option<&'static str>,
}

impl ActivityMenu {
    pub(crate) fn render(&self, w: &Window, cx: &Context<Deck>) -> Div {
        let chat = Item::new(Route::Chat, "Open in chat view", "eye");
        div().child(self.popup.render(
            self.target.id.clone(),
            vec![
                Item::new(Route::Transcript, "Open transcript here", "play"),
                match self.blocked {
                    Some(why) => chat.disabled(why),
                    None => chat,
                },
            ],
            w,
            cx,
            Deck::pick_activity_menu,
        ))
    }
}

#[derive(Default)]
pub(super) struct Reader {
    scroll: UniformListScrollHandle,
    previous: Pixels,
}

impl Deck {
    fn activity_chat_blocked(&self, session: &Path, id: &str) -> Option<&'static str> {
        let advisor = self.desktop.dashboard().and_then(|dash| {
            let card = dash
                .cards
                .iter()
                .find(|c| c.session.as_deref() == Some(session))?;
            let agent = dash
                .sessions
                .get(session)?
                .view
                .agents()
                .iter()
                .find(|a| a.id == id)?;
            Some((&card.key, agent.advisor))
        });
        match advisor {
            Some((key, advisor)) => self.desktop.agent_chat_blocked(key, advisor),
            None => Some("This agent's session is no longer available"),
        }
    }

    fn open_activity_menu(
        &mut self,
        target: Rc<EventTarget>,
        position: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let blocked = self.activity_chat_blocked(&target.session, &target.id);
        w.prevent_default();
        cx.stop_propagation();
        let popup = Popup::open(position, w.focused(cx), w, cx, |d, _, _, cx| {
            if matches!(d.menu, Some(Menu::Activity(_))) {
                d.menu = None;
                cx.notify();
            }
        });
        self.menu = Some(Menu::Activity(ActivityMenu {
            popup,
            target,
            blocked,
        }));
        cx.notify();
    }

    fn pick_activity_menu(&mut self, route: Option<Route>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Menu::Activity(menu)) = self.menu.take() else {
            return;
        };
        menu.popup.restore_focus(w, cx);
        if let Some(route) = route {
            self.open_activity(&menu.target, route, cx);
        }
        cx.notify();
    }

    fn open_activity(&mut self, at: &EventTarget, route: Route, cx: &mut Context<Self>) {
        if !self.desktop.dashboard().is_some_and(|d| {
            d.tab == Tab::Activity && d.activity.session.as_ref() == Some(&at.session)
        }) {
            return;
        }
        let action = match route {
            Route::Transcript => A::AgentAt {
                session: at.session.clone(),
                id: at.id.clone(),
                anchor: at.anchor.clone(),
            },
            Route::Chat if self.activity_chat_blocked(&at.session, &at.id).is_none() => {
                A::OpenInChat {
                    session: at.session.clone(),
                    id: at.id.clone(),
                }
            }
            Route::Chat => return,
        };
        self.desktop.dashboard_action(action);
        cx.notify();
    }

    pub(super) fn prepare_activity(&mut self, stride: Pixels) -> Vec<(PathBuf, String)> {
        let sessions = self.desktop.activity_sessions();
        let reader = &mut self.fleet.activity;
        let handle = &reader.scroll.0.borrow().base_handle;
        let current = -handle.offset().y;
        if current != reader.previous {
            self.desktop.dashboard_mut().activity.follow = current <= px(2.);
        }
        let offset = px(self.desktop.activity_offset(current.into(), stride.into()));
        if current != offset {
            handle.set_offset(point(px(0.), -offset));
        }
        reader.previous = offset;
        sessions
    }

    pub(super) fn activity_list(&self, stride: Pixels, cx: &Context<Self>) -> Div {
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
        column().flex_1().child(crate::scrollbar::uniform(
            "fleet-events-scroll",
            &self.fleet.activity.scroll,
            uniform_list(
                "fleet-events",
                listing.rows.len(),
                cx.processor(move |d, range: std::ops::Range<usize>, _, cx| {
                    let now = SystemTime::now();
                    range
                        .map(|i| d.event_row(i, stride, now, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.fleet.activity.scroll)
            .w_full()
            .flex_1()
            .min_h_0(),
        ))
    }

    fn event_row(&self, i: usize, stride: Pixels, now: SystemTime, cx: &Context<Self>) -> Div {
        let slot = column().w_full().h(stride).pb_1();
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
            .gap_1()
            .child(heading(r.agent_id.clone()).truncate().text_size(rems(0.82)));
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
        }
        let target = Rc::new(EventTarget {
            session: path.clone(),
            id: r.agent_id.clone(),
            anchor: fleet::anchor_of(r),
        });
        let blocked = self.activity_chat_blocked(path, &r.agent_id);
        let chat = button("activity-open-chat")
            .role(Role::Button)
            .aria_label(blocked.map_or_else(
                || "Open in chat view".to_owned(),
                |why| format!("Open in chat view unavailable: {why}"),
            ))
            .tab_index(0)
            .focus_visible(|s| lift(s).opacity(1.))
            .flex_shrink_0()
            .child(icon(g::EYE));
        let chat = if let Some(why) = blocked {
            chat.tab_stop(false)
                .opacity(0.55)
                .cursor_not_allowed()
                .tooltip(tip(why))
        } else {
            let target = target.clone();
            chat.opacity(0.7)
                .group_hover("activity-event", |s| s.opacity(1.))
                .tooltip(tip("Open in chat view"))
                .on_click(cx.listener(move |d, _, _, cx| d.open_activity(&target, Route::Chat, cx)))
        };
        let read = target.clone();
        let right_click = target.clone();
        let keyboard = target.clone();
        slot.child(
            row()
                .id(SharedString::from(r.id.clone()))
                .group("activity-event")
                .h_full()
                .gap_1()
                .pr_2()
                .rounded_lg()
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(PANEL))
                .hover(lift)
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |d, e: &MouseDownEvent, w, cx| {
                        d.open_activity_menu(right_click.clone(), e.position, w, cx);
                    }),
                )
                .on_key_down(cx.listener(move |d, event: &KeyDownEvent, w, cx| {
                    if keyboard_open(&event.keystroke) {
                        let position = {
                            let scroll = d.fleet.activity.scroll.0.borrow();
                            let base = &scroll.base_handle;
                            let b = base.bounds();
                            let y = b.top() + base.offset().y + stride * (i as f32 + 1.);
                            point(b.right() - w.rem_size() * 2., y.clamp(b.top(), b.bottom()))
                        };
                        d.open_activity_menu(keyboard.clone(), position, w, cx);
                    }
                }))
                .child(
                    button("activity-open-transcript")
                        .role(Role::Button)
                        .aria_label(format!(
                            "Open transcript here: {} · {}",
                            r.agent_id, r.title
                        ))
                        .tab_index(0)
                        .focus_visible(|s| lift(s).bg(rgb(SELECT)))
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .gap_2()
                        .py_0()
                        .child(div().w(rems(0.17)).h_full().rounded_full().bg(rgb(color)))
                        .child(if r.status == ActivityStatus::Pending {
                            busy_ring()
                        } else {
                            icon(glyph).text_color(rgb(color))
                        })
                        .child(
                            column()
                                .flex_1()
                                .min_w_0()
                                .child(meta.child(tag(kind, color)).child(
                                    label(r.title.clone()).truncate().text_color(rgb(color)),
                                ))
                                .child(
                                    label(r.summary.clone())
                                        .truncate()
                                        .when(r.kind == ActivityKind::Irc, |s| {
                                            s.text_color(rgb(GOLD))
                                        }),
                                ),
                        )
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.open_activity(&read, Route::Transcript, cx);
                        })),
                )
                .child(label(fleet::format_age(now, r.at)).flex_shrink_0())
                .child(chat)
                .child(
                    button("activity-more")
                        .role(Role::Button)
                        .aria_label("Activity actions")
                        .tab_index(0)
                        .focus_visible(|s| lift(s).opacity(1.))
                        .opacity(0.7)
                        .group_hover("activity-event", |s| s.opacity(1.))
                        .flex_shrink_0()
                        .tooltip(tip("Activity actions (Shift+F10)"))
                        .child(icon("\u{e0b6}"))
                        .on_click(cx.listener(move |d, e: &ClickEvent, w, cx| {
                            d.open_activity_menu(target.clone(), e.position(), w, cx);
                        })),
                ),
        )
    }
}
