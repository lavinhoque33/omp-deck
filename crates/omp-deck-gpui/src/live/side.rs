use super::{
    cards::{Flow, Pass},
    *,
};
use desktop::chat_events;

pub(super) fn note_kind(n: &SNode) -> Option<(&'static str, u32)> {
    match n.role() {
        "omp.tan.note" | "omp.tan.note.active" | "omp.tan.note.folded" => Some((
            "Tangent",
            match n.str("status") {
                Some("done") => TEAL,
                Some("failed") => DANGER,
                Some("stopped") => GOLD,
                _ => SKY,
            },
        )),
        "omp.btw.note" | "omp.btw.note.active" | "omp.btw.note.folded" => Some(("BTW", VIOLET)),
        "omp.ask.card" => Some(("Decision", GOLD)),
        _ => None,
    }
}

pub(super) fn outside(n: &SNode) -> Option<&str> {
    n.obj("actions")?.get("outside")?.as_str()
}

impl Conversation {
    pub(super) fn side_card(
        &self,
        n: &SNode,
        p: &Pass,
        f: Flow,
        caption: &'static str,
        tone: u32,
    ) -> AnyElement {
        let active = n.role().ends_with(".active");
        let color = tint(tone);
        let mut head = row()
            .px_2()
            .py_1()
            .flex_wrap()
            .border_b_1()
            .border_color(color.alpha(0.54))
            .bg(color.alpha(0.12))
            .child(heading(caption).text_color(color).flex_1())
            .when_some(n.str("status"), |r, state| {
                r.child(label(cards::title_case(state)).text_color(color))
            })
            .when(active, |r| {
                r.child(label("Composer active").text_color(color))
            });
        if let Some(uid) = p.uid {
            let id = n.id.clone();
            let generation = n.gen_;
            if outside(n).is_some() {
                let deck = p.deck.clone();
                head = head.child(
                    crate::chrome::raised_button(("return-main", n.ord as usize))
                        .map(crate::chrome::compact)
                        .child("Return to Main")
                        .on_click(move |_, _, cx| {
                            deck.update(cx, |d, cx| d.leave_side(uid, &id, generation, cx));
                        }),
                );
            } else if n.click().is_some() && !n.flag("disabled") {
                let deck = p.deck.clone();
                head = head.child(
                    crate::chrome::raised_button(("open-side", n.ord as usize))
                        .map(crate::chrome::compact)
                        .child(if n.role().ends_with(".folded") {
                            "Expand"
                        } else {
                            "Open"
                        })
                        .on_click(move |_, _, cx| {
                            deck.update(cx, |d, cx| d.chat_click(Some(uid), &id, generation, cx));
                        }),
                );
            }
        }
        let mut card = column()
            .relative()
            .w_full()
            .gap_0()
            .overflow_hidden()
            .rounded_lg()
            .border_1()
            .border_l_2()
            .border_color(color.alpha(if active { 1.0 } else { 0.66 }))
            .bg(rgb(PANEL))
            .when(active, |d| d.shadow_md())
            .child(head)
            .child(
                column()
                    .p_2()
                    .gap_1()
                    .children(self.snap.kids(n).filter_map(|n| self.node(n, p, f))),
            );
        if let Some(uid) = p.uid
            && outside(n).is_some()
        {
            let deck = p.deck.downgrade();
            let (id, generation) = (n.id.clone(), n.gen_);
            card = card.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), _, cx| {
                        if let Some(d) = deck.upgrade() {
                            let d = d.read(cx);
                            let live = if d.desktop.active() == Some(uid) {
                                &d.live
                            } else if let Some(reader) = d.panes.others.get(&uid) {
                                reader
                            } else {
                                return;
                            };
                            if live.snap.get(&id).is_some_and(|n| n.gen_ == generation) {
                                live.side_bounds.borrow_mut().insert(id, bounds);
                            }
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );
        }
        card.into_any_element()
    }
}

impl Deck {
    fn leave_side(&mut self, uid: u64, id: &str, generation: u64, cx: &mut Context<Self>) {
        if self.desktop.active() != Some(uid)
            || self.was_modal
            || self.questions.open
            || self.live.page.is_some()
        {
            return;
        }
        let snap = &self.live.snap;
        if let Some(action) = snap
            .get(id)
            .filter(|n| n.gen_ == generation && !n.hidden() && !n.flag("disabled"))
            .and_then(outside)
        {
            self.desktop
                .chat_event(uid, chat_events::action(&snap.sf, id, action));
            cx.notify();
        }
    }

    pub(super) fn side_click(&mut self, uid: u64, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.desktop.active() != Some(uid) || !self.live.side_active {
            return;
        }
        let events = {
            let bounds = self.live.side_bounds.borrow();
            let mut events: Vec<_> = bounds
                .iter()
                .filter_map(|(id, bounds)| {
                    let n = self.live.snap.get(id)?;
                    (outside(n).is_some() && !bounds.contains(&position))
                        .then(|| (id.clone(), n.gen_))
                })
                .collect();
            events.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            events
        };
        for (id, generation) in events {
            self.leave_side(uid, &id, generation, cx);
        }
    }
}
