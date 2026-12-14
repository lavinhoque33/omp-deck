use super::*;
use deck_tsp::wire::Event;
use desktop::{PickerEntry, prop, prop_value};
use serde_json::Value;

impl Deck {
    fn choice(
        &self,
        s: &Snap,
        n: &SNode,
        event: Event,
        cx: &Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<> {
        let uid = self.desktop.active();
        let id = n.id.clone();
        let stamp = n.sub;
        let resets = s.resets;
        let surface = s.sf.clone();
        let deck = cx.weak_entity();
        move |e, w, cx| {
            let _ = deck.update(cx, |d, cx| {
                let Some(uid) = uid.filter(|u| Some(*u) == d.desktop.active() && !d.was_modal)
                else {
                    return;
                };
                let doc = d.live.page.as_ref().unwrap_or(&d.live.snap);
                if doc.sf == surface
                    && doc.resets == resets
                    && doc
                        .get(&id)
                        .is_some_and(|v| v.sub == stamp && !v.hidden() && !v.flag("disabled"))
                {
                    d.return_to_omp(e, w, cx);
                    d.desktop.chat_event(uid, event.clone());
                    cx.notify();
                }
            });
        }
    }
    // Reveal keyboard navigation without overriding wheel scrolling on the next repaint.
    fn choice_scroll(&self, n: &SNode, index: Option<usize>) -> ScrollHandle {
        let mut handles = self.live.choice_scroll.borrow_mut();
        let (handle, previous) = match handles.get_mut(&n.id) {
            Some(state) => state,
            None => handles.entry(n.id.clone()).or_default(),
        };
        if *previous != index {
            *previous = index;
            if let Some(i) = index {
                handle.scroll_to_item(i);
            }
        }
        handle.clone()
    }
    pub(super) fn remote_list(&self, s: &Snap, n: &SNode, cx: &Context<Self>) -> Div {
        let mut list = column()
            .id(("choices", n.ord as usize))
            .gap_1()
            .max_h(px(185.))
            .overflow_y_scroll();
        let selected = n.str("selected");
        let mut count = 0;
        let mut selected_index = None;
        for item in s.kids(n).filter(|i| !i.hidden()) {
            let active = selected == Some(&item.id);
            if active {
                selected_index = Some(count);
            }
            let name = prop(item, "label")
                .unwrap_or_else(|| item.id.rsplit('/').next().unwrap_or_default().to_owned());
            let mut b = button(("choice", item.ord as usize))
                .flex_shrink_0()
                .w_full()
                .when(active, |b| b.bg(rgb(SELECT)).border_color(rgb(BLUE)))
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(relative(0.55))
                        .truncate()
                        .child(name),
                );
            for key in ["detail", "description", "value", "hint"] {
                if let Some(t) = prop(item, key) {
                    b = b.child(label(t).min_w_0().truncate());
                }
            }
            if n.flag("disabled") || item.flag("disabled") {
                b = b.opacity(0.5);
            } else {
                let event = match item.click() {
                    Some(a) => match chat_events::resolve_click(s, item, a, false) {
                        Click::Send(e) | Click::Toggle(e) => Some(e),
                        _ => None,
                    },
                    None => Some(if active {
                        chat_events::activate(&s.sf, &n.id, &item.id)
                    } else {
                        chat_events::select(&s.sf, &n.id, &item.id)
                    }),
                };
                if let Some(event) = event {
                    b = action::focusable(b).on_click(self.choice(s, n, event, cx));
                }
            }
            list = list.child(b);
            count += 1;
        }
        if count == 0 {
            return label(n.str("empty").unwrap_or_default().to_owned());
        }
        column().child(list.track_scroll(&self.choice_scroll(n, selected_index)))
    }
    pub(super) fn remote_picker(&self, s: &Snap, n: &SNode, cx: &Context<Self>) -> Div {
        let mut body = column().gap_1().flex_shrink_0();
        let tabs = n.kind == "tabs";
        if !tabs {
            if let Some(title) = prop(n, "title") {
                body = body.child(heading(title));
            }
            let query = n
                .str("query")
                .filter(|q| !q.is_empty())
                .or_else(|| n.str("placeholder"))
                .unwrap_or("Search…");
            body = body.child(label(query.to_owned()).bg(rgb(SELECT)).p_2());
        }
        for (key, action) in if tabs {
            &[("items", "active")][..]
        } else {
            &[("tabs", "tab"), ("scopes", "scope")][..]
        } {
            let mut chips = row().flex_wrap();
            for (i, it) in n.arr(key).iter().enumerate() {
                let Some(id) = it.as_str().or_else(|| it.get("id")?.as_str()) else {
                    continue;
                };
                let name = it
                    .get("label")
                    .map(prop_value)
                    .unwrap_or_else(|| id.to_owned());
                let event = if tabs {
                    chat_events::select(&s.sf, &n.id, id)
                } else {
                    chat_events::action_value(&s.sf, &n.id, action, Some(id))
                };
                chips = chips.child(
                    button((*key, i))
                        .child(name)
                        .when(n.str(action) == Some(id), |b| {
                            b.bg(rgb(SELECT)).text_color(rgb(BLUE))
                        })
                        .map(|b| {
                            if n.flag("disabled") || it.get("disabled") == Some(&Value::Bool(true))
                            {
                                b.opacity(0.5).cursor_not_allowed()
                            } else {
                                action::focusable(b).on_click(self.choice(s, n, event, cx))
                            }
                        }),
                );
            }
            if !n.arr(key).is_empty() {
                body = body.child(chips);
            }
        }
        if tabs {
            return body;
        }
        let mut selected_index = None;
        let mut list = column()
            .id(("picker-items", n.ord as usize))
            .max_h(px(250.))
            .overflow_y_scroll();
        {
            let mut cache = self.live.pickers.borrow_mut();
            desktop::refresh_items(&mut cache, n);
            for (i, entry) in desktop::ordered(&cache[&n.id].items, n.arr("order"))
                .into_iter()
                .enumerate()
            {
                match entry {
                    PickerEntry::Group { label: name, count } => {
                        list = list.child(
                            heading(name.to_owned())
                                .when_some(count, |b, c| b.child(format!(" · {c}"))),
                        )
                    }
                    PickerEntry::Item(it) => {
                        let Some(id) = it.get("id").and_then(Value::as_str) else {
                            continue;
                        };
                        let active = n.str("selected") == Some(id);
                        if active {
                            selected_index = Some(i);
                        }
                        let name = it
                            .get("label")
                            .map(prop_value)
                            .unwrap_or_else(|| id.to_owned());
                        let mut item = button(("picker-option", i))
                            .flex_shrink_0()
                            .when(active, |b| b.border_color(rgb(BLUE)).bg(rgb(SELECT)))
                            .child(name)
                            .when_some(it.get("detail"), |b, v| {
                                b.child(label(prop_value(v)).truncate())
                            })
                            .when(
                                n.arr("current").iter().any(|v| v.as_str() == Some(id)),
                                |b| b.child(label("Current").text_color(rgb(TEAL))),
                            );
                        if n.flag("disabled") || it.get("disabled") == Some(&Value::Bool(true)) {
                            item = item.opacity(0.5);
                        } else {
                            let event = if active {
                                chat_events::activate(&s.sf, &n.id, id)
                            } else {
                                chat_events::select(&s.sf, &n.id, id)
                            };
                            item = action::focusable(item).on_click(self.choice(s, n, event, cx));
                        }
                        list = list.child(item);
                    }
                }
            }
        }
        body = body.child(list.track_scroll(&self.choice_scroll(n, selected_index)));
        if let Some(confirm) = n.get("confirm").filter(|v| !v.is_null()) {
            let msg = ["message", "text", "title"]
                .iter()
                .find_map(|k| confirm.get(k)?.as_str())
                .unwrap_or("Are you sure?");
            let act = confirm
                .get("act")
                .and_then(Value::as_str)
                .unwrap_or("confirm");
            body = body
                .child(label(msg.to_owned()).text_color(rgb(GOLD)))
                .child(
                    row()
                        .child(
                            button("confirm-picker")
                                .child("Confirm")
                                .on_click(self.choice(
                                    s,
                                    n,
                                    chat_events::action(&s.sf, &n.id, act),
                                    cx,
                                )),
                        )
                        .child(
                            button("cancel-picker")
                                .child("Cancel")
                                .on_click(self.choice(
                                    s,
                                    n,
                                    chat_events::action(&s.sf, &n.id, "cancel"),
                                    cx,
                                )),
                        ),
                );
        } else {
            let mut actions = row().flex_wrap();
            for (i, a) in n.arr("actions").iter().enumerate() {
                let Some(id) = a.get("id").and_then(Value::as_str) else {
                    continue;
                };
                if a.get("on") == Some(&Value::Bool(false)) {
                    continue;
                }
                let mut action = button(("picker-action", i)).child(
                    a.get("label")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_owned(),
                );
                if n.flag("disabled") || a.get("disabled") == Some(&Value::Bool(true)) {
                    action = action.opacity(0.5);
                } else {
                    action = action::focusable(action).on_click(self.choice(
                        s,
                        n,
                        chat_events::action(&s.sf, &n.id, id),
                        cx,
                    ));
                }
                actions = actions.child(action);
            }
            body = body.child(actions);
        }
        for child in s.kids(n) {
            body = body.child(self.omp_node(s, child, cx));
        }
        body
    }
}
