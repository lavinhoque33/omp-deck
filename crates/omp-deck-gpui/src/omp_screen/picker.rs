use super::*;
use deck_tsp::wire::Event;
use desktop::{PickerEntry, prop, prop_value};
use serde_json::Value;

fn picker_state(n: &SNode, empty: bool) -> Option<Div> {
    let (message, color) = match n.str("state") {
        Some("loading") => (n.str("message").unwrap_or("Loading…"), BLUE),
        Some("error") => (
            n.str("message").unwrap_or("Something went wrong"),
            crate::live::DANGER,
        ),
        _ if empty => (n.str("empty").unwrap_or("Nothing matches"), MUTED),
        _ => return None,
    };
    Some(
        row()
            .p_2()
            .rounded_md()
            .bg(rgb(SELECT))
            .when(n.str("state") == Some("loading"), |r| {
                r.child(crate::live::spinner(("picker-loading", n.ord as usize)))
            })
            .child(label(message.to_owned()).text_color(rgb(color))),
    )
}

fn picker_facts(n: &SNode, item: &Value) -> Option<Div> {
    let facts = item.get("facts").and_then(Value::as_object);
    let mut body = row().flex_wrap().gap_1();
    let mut shown = false;
    if let Some(facts) = facts {
        let columns = n.arr("columns");
        for (key, value) in facts {
            let column = columns
                .iter()
                .find(|col| col.get("id").and_then(Value::as_str) == Some(key.as_str()));
            let key = column
                .and_then(|col| col.get("label").or_else(|| col.get("title")))
                .map_or_else(|| key.clone(), prop_value);
            let value = prop_value(value);
            if value.is_empty() {
                continue;
            }
            shown = true;
            body = body.child(
                row()
                    .gap_1()
                    .child(label(key))
                    .child(data::badge(value, BLUE)),
            );
        }
    }
    for badge in item
        .get("badges")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(text) = badge
            .as_str()
            .or_else(|| badge.get("text")?.as_str())
            .filter(|text| !text.is_empty())
        else {
            continue;
        };
        let tone = match badge.get("tone").and_then(Value::as_str) {
            Some("success" | "ok") => TEAL,
            Some("warning" | "warn") => GOLD,
            Some("error" | "danger") => crate::live::DANGER,
            Some("accent") => BLUE,
            _ => MUTED,
        };
        shown = true;
        body = body.child(data::badge(text.to_owned(), tone));
    }
    shown.then_some(body)
}

impl Surface<'_> {
    fn choice(
        &self,
        s: &Snap,
        n: &SNode,
        event: Event,
        cx: &Context<Deck>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<> {
        Deck::choice_action(Some(self.uid), cx.weak_entity(), s, n, move |_, _, _| {
            Some(event.clone())
        })
    }
}
impl Deck {
    pub(super) fn choice_action<F: Fn(&Snap, &SNode, bool) -> Option<Event> + 'static>(
        uid: Option<u64>,
        deck: WeakEntity<Deck>,
        s: &Snap,
        n: &SNode,
        event: F,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<F> {
        let stamp = n.sub;
        let fence = NodeFence::new(s, n);
        move |e, w, cx| {
            let _ = deck.update(cx, |d, cx| {
                let Some(uid) = uid.filter(|&u| d.hosted_input(u)) else {
                    return;
                };
                let doc = d.remote_doc();
                if let Some(n) = fence
                    .get(doc)
                    .filter(|v| v.sub == stamp && !d.live.hosted.hides_branch(doc, v))
                    && let Some(event) = event(doc, n, e.click_count() >= 2)
                {
                    cx.stop_propagation();
                    d.return_to_omp(e, w, cx);
                    d.desktop.chat_event(uid, event);
                    cx.notify();
                }
            });
        }
    }
    // Reveal keyboard navigation without overriding wheel scrolling on the next repaint.
    fn choice_scroll(
        live: &crate::live::Conversation,
        n: &SNode,
        index: Option<usize>,
    ) -> ScrollHandle {
        let mut handles = live.choice_scroll.borrow_mut();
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

    pub(crate) fn choice_list(
        &self,
        live: &crate::live::Conversation,
        uid: Option<u64>,
        s: &Snap,
        n: &SNode,
        deck: WeakEntity<Deck>,
        render_other: impl Fn(&SNode) -> Div,
    ) -> Div {
        let mut list = column()
            .id(("choices", n.ord as usize))
            .min_w_0()
            .gap_1()
            // The plan's outline has the height of the plan beside it.
            .when(n.role() != "omp.plan.toc", |l| l.max_h(px(185.)))
            .map(crate::scrollbar::vertical);
        if n.role() == "omp.approval.code" {
            // Nobody should approve a command without seeing that it goes on.
            list = list.pinned();
        }
        let selected = n.str("selected");
        let mut count = 0;
        let mut selected_index = None;
        let jobs = data::in_jobs_sheet(s, n);
        for item in s.kids(n).filter(|i| !i.hidden()) {
            let index = count;
            count += 1;
            if item.kind != "item" {
                list = list.child(render_other(item));
                continue;
            }
            let active = selected == Some(&item.id);
            if active {
                selected_index = Some(index);
            }
            let name = prop(item, "label")
                .unwrap_or_else(|| item.id.rsplit('/').next().unwrap_or_default().to_owned());
            let ask = matches!(item.role(), "omp.ask.option" | "omp.ask.check");
            let marked = item.tone() == Some("accent");
            let mut content = row()
                .min_w_0()
                .w_full()
                .gap_1()
                .when(ask, |b| {
                    b.items_start().child(
                        glyph(match (item.role(), marked) {
                            ("omp.ask.check", true) => "check-square",
                            ("omp.ask.check", false) => "square",
                            (_, true) => "check",
                            _ => "circle",
                        })
                        .text_color(rgb(if marked {
                            TEAL
                        } else {
                            MUTED
                        })),
                    )
                })
                .when_some(item.str("icon").filter(|_| !ask), |b, icon| {
                    b.child(glyph(icon).text_color(rgb(action::tone(item))))
                })
                .child(
                    div()
                        .min_w_0()
                        .when(ask, |d| d.flex_1().whitespace_normal())
                        .when(!ask, |d| d.flex_shrink_0().max_w(relative(0.55)).truncate())
                        .child(match item.get("label") {
                            Some(label) if ask => {
                                crate::questions::rich::value(label).into_any_element()
                            }
                            _ => name.into_any_element(),
                        }),
                );
            for key in ["detail", "description", "value"] {
                if ask && key == "detail" {
                    continue;
                }
                if let Some(t) = prop(item, key) {
                    content = content.child(if key == "description" {
                        label("")
                            .min_w_0()
                            .whitespace_normal()
                            .child(crate::live::rich_markdown::inline(&t))
                    } else {
                        label(t).min_w_0().truncate()
                    });
                }
            }
            if !item.arr("hint").is_empty() {
                content = content.child(data::keycaps(item.arr("hint")));
            } else if let Some(t) = prop(item, "hint") {
                content = content.child(label(t));
            }
            let identity = jobs
                .then(|| data::task_job_id(n, item))
                .flatten()
                .and_then(|id| {
                    self.job_identity(uid?, id).or_else(|| {
                        let label = item.arr("label").first()?.get("t")?.as_str()?.trim();
                        self.job_identity(uid?, label)
                    })
                });
            let mut b = crate::chrome::neutral_button(("choice", item.ord as usize))
                .flex_shrink_0()
                .w_full()
                .min_w_0()
                .when(active, crate::chrome::chosen_row)
                .when_some(item.str("aria"), |b, aria| b.aria_label(aria.to_owned()))
                .when_some(item.str("title"), |b, tip| {
                    b.tooltip(crate::inventory::tip(&data::clean(tip)))
                })
                .child(
                    column()
                        .w_full()
                        .gap_1()
                        .child(content)
                        .when(ask, |d| {
                            d.when_some(item.get("detail"), |d, note| {
                                d.child(
                                    label("")
                                        .whitespace_normal()
                                        .child(crate::questions::rich::value(note)),
                                )
                            })
                        })
                        .when_some(identity, |d, a| d.child(a.badges())),
                );
            if n.flag("disabled") || item.flag("disabled") {
                b = b.opacity(0.5);
            } else {
                let row_id = item.id.clone();
                b = action::focusable(b).on_click(Self::choice_action(
                    uid,
                    deck.clone(),
                    s,
                    n,
                    move |doc, list, double| {
                        let item = doc.get(&row_id)?;
                        list_event(
                            doc,
                            list,
                            item,
                            list.str("selected") == Some(&row_id),
                            double,
                        )
                    },
                ));
            }
            if !ask {
                list = list.child(b);
                continue;
            }
            let mut answer = row().w_full().min_w_0().child(b.flex_1());
            if !n.flag("disabled") && offers_note(item) {
                answer = answer.child(
                    action::focusable(raised_button(("answer-note", item.ord as usize)))
                        .map(crate::chrome::compact)
                        .child(if item.get("detail").is_some() {
                            "Edit note"
                        } else {
                            "Note"
                        })
                        .on_click(Self::choice_action(
                            uid,
                            deck.clone(),
                            s,
                            item,
                            |doc, item, _| {
                                offers_note(item)
                                    .then(|| chat_events::action(&doc.sf, &item.id, "note"))
                            },
                        )),
                );
            }
            list = list.child(
                column()
                    .flex_shrink_0()
                    .gap_1()
                    .child(answer)
                    .children(s.kids(item).filter(|c| !c.hidden()).map(&render_other)),
            );
        }
        if let Some(state) = picker_state(n, count == 0) {
            return state;
        }
        column().child(list.track_scroll(&Self::choice_scroll(live, n, selected_index)))
    }
}
fn offers_note(item: &SNode) -> bool {
    !item.flag("disabled")
        && crate::live::offered_actions(item).any(|a| a.id == "note" && !a.disabled)
}

fn list_event(s: &Snap, list: &SNode, item: &SNode, selected: bool, double: bool) -> Option<Event> {
    let explicit = double
        .then(|| item.dblclick())
        .flatten()
        .or_else(|| item.click());
    if let Some(act) = explicit {
        return match chat_events::resolve_click(s, item, act, false) {
            Click::Send(event) | Click::Toggle(event) => Some(event),
            _ => None,
        };
    }
    let ask = matches!(item.role(), "omp.ask.option" | "omp.ask.check");
    let activate = !ask && (double || (selected && list.click() != Some("select")));
    Some(if activate {
        chat_events::activate(&s.sf, &list.id, &item.id)
    } else {
        chat_events::select(&s.sf, &list.id, &item.id)
    })
}

fn picker_event(s: &Snap, picker: &SNode, id: &str, selected: bool, double: bool) -> Event {
    if selected || double {
        chat_events::activate(&s.sf, &picker.id, id)
    } else {
        chat_events::select(&s.sf, &picker.id, id)
    }
}

impl Surface<'_> {
    pub(super) fn grouped_list(&self, s: &Snap, n: &SNode, cx: &Context<Deck>) -> Div {
        self.deck
            .choice_list(self.live, Some(self.uid), s, n, cx.weak_entity(), |child| {
                if child.role() == "omp.jobs.group" {
                    div()
                        .px_2()
                        .py_1()
                        .text_color(rgb(MUTED))
                        .text_size(rems(0.8))
                        .font_weight(FontWeight::SEMIBOLD)
                        .children(data::node_text(child))
                } else {
                    self.omp_node(s, child, cx)
                }
            })
    }

    pub(super) fn remote_picker(&self, s: &Snap, n: &SNode, cx: &Context<Deck>) -> Div {
        let mut body = column().gap_1().flex_shrink_0();
        let tabs = n.kind == "tabs";
        if !tabs {
            if !s
                .region("layer")
                .is_some_and(|layer| n.parent.as_deref() == Some(layer.id.as_str()))
                && let Some(title) = prop(n, "title")
            {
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
            // The tab strip and a picker's own tab row switch pages; scopes only narrow the list.
            let pages = tabs || *key == "tabs";
            let mut chips = row()
                .id(if pages {
                    ("picker-pages", n.ord as usize)
                } else {
                    ("picker-scopes", n.ord as usize)
                })
                .flex_wrap();
            if pages {
                chips = chips.role(Role::TabList).gap_1();
            }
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
                let current = n.str(action) == Some(id);
                let text = |key: &str| it.get(key).and_then(Value::as_str);
                let badge = text("badge").filter(|t| !t.is_empty());
                let control = if pages {
                    let content = row()
                        .gap_1()
                        .children(text("icon").map(|icon| {
                            glyph(icon)
                                .text_color(rgb(text("tone")
                                    .map_or(MUTED, |tone| action::tone_named(Some(tone)))))
                        }))
                        .child(div().max_w(rems(18.)).truncate().child(name))
                        .children(badge.map(|t| label(t.to_owned()).flex_none()));
                    crate::chrome::page_tab((*key, i), current, content)
                        .when_some(text("aria"), |b, aria| b.aria_label(aria.to_owned()))
                        .when_some(text("title"), |b, tip| {
                            b.tooltip(crate::inventory::tip(&data::clean(tip)))
                        })
                } else {
                    crate::chrome::choice((*key, i), current)
                        .flex_shrink_0()
                        .child(name)
                };
                let disabled = n.flag("disabled") || it.get("disabled") == Some(&Value::Bool(true));
                let control = control.map(|b| {
                    if disabled {
                        b.opacity(0.5).cursor_not_allowed()
                    } else if pages {
                        b.on_click(self.choice(s, n, event, cx))
                    } else {
                        action::focusable(b).on_click(self.choice(s, n, event, cx))
                    }
                });
                // The jobs sheet's tab of a running job carries its cancel button.
                let Some(close) = text("close").filter(|_| tabs && !disabled) else {
                    chips = chips.child(control);
                    continue;
                };
                let event = chat_events::action_value(&s.sf, &n.id, "close-tab", Some(id));
                chips = chips.child(
                    row().flex_none().gap(px(2.)).child(control).child(
                        action::focusable(crate::chrome::icon_button(("close-tab", i), "\u{e1b2}"))
                            .size(px(22.))
                            .aria_label(close.to_owned())
                            .tooltip(crate::inventory::tip(&data::clean(close)))
                            .on_click(self.choice(s, n, event, cx)),
                    ),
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
            .max_h(rems(17.))
            .map(crate::scrollbar::vertical)
            .gap_1();
        let mut count = 0;
        {
            let mut cache = self.live.pickers.borrow_mut();
            desktop::refresh_items(&mut cache, n);
            let entries = if matches!(n.str("state"), Some("loading" | "error")) {
                Vec::new()
            } else {
                desktop::ordered(&cache[&n.id].items, n.arr("order"))
            };
            for (i, entry) in entries.into_iter().enumerate() {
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
                        let primary = row()
                            .min_w_0()
                            .gap_1()
                            .when_some(it.get("icon").and_then(Value::as_str), |r, icon| {
                                r.child(glyph(icon).text_color(rgb(MUTED)))
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .when(it.get("mono") == Some(&Value::Bool(true)), |d| {
                                        d.font_family("JetBrains Mono")
                                    })
                                    .child(name),
                            )
                            .when(
                                n.arr("current").iter().any(|v| v.as_str() == Some(id)),
                                |r| r.child(data::badge("Current", TEAL)),
                            );
                        let content = column()
                            .w_full()
                            .min_w_0()
                            .gap_1()
                            .child(primary)
                            .when_some(it.get("detail"), |d, v| d.child(label(prop_value(v))))
                            .children(picker_facts(n, it));
                        let mut item = crate::chrome::neutral_button(("picker-option", i))
                            .flex_shrink_0()
                            .when(active, |b| b.map(crate::chrome::chosen_row))
                            .child(content);
                        count += 1;
                        if n.flag("disabled") || it.get("disabled") == Some(&Value::Bool(true)) {
                            item = item.opacity(0.5);
                        } else {
                            let id = id.to_owned();
                            item = action::focusable(item).on_click(Deck::choice_action(
                                Some(self.uid),
                                cx.weak_entity(),
                                s,
                                n,
                                move |doc, picker, double| {
                                    Some(picker_event(
                                        doc,
                                        picker,
                                        &id,
                                        picker.str("selected") == Some(&id),
                                        double,
                                    ))
                                },
                            ));
                        }
                        list = list.child(item);
                    }
                }
            }
        }
        body = if let Some(state) = picker_state(n, count == 0) {
            body.child(state)
        } else {
            body.child(list.track_scroll(&Deck::choice_scroll(self.live, n, selected_index)))
        };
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
                            crate::chrome::raised_button("confirm-picker")
                                .child("Confirm")
                                .on_click(self.choice(
                                    s,
                                    n,
                                    chat_events::action(&s.sf, &n.id, act),
                                    cx,
                                )),
                        )
                        .child(
                            crate::chrome::neutral_button("cancel-picker")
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
                let mut action = crate::chrome::raised_button(("picker-action", i)).child(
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::prelude::v1::test;

    #[test]
    fn recorded_jobs_group_does_not_steal_the_list_target_from_unselected_jobs() {
        let ops = serde_json::from_str(include_str!(
            "../../../omp-deck/src/chat_view/jobs-overlay-task.json"
        ))
        .expect("recorded /jobs frame");
        let (_, s) = super::super::hosted_fixture(ops);
        let list = s.get("w.split/master/jobs").unwrap();
        let mut rows = s.kids(list);
        let heading = rows.next().unwrap();
        let selected = rows.next().unwrap();
        let unselected = rows.next().unwrap();
        let bash = rows.next().unwrap();
        assert_eq!(heading.role(), "omp.jobs.group");
        assert!(data::in_jobs_sheet(&s, list));
        assert_eq!(data::task_job_id(list, selected), Some("Probe"));
        assert_eq!(data::task_job_id(list, bash), None);
        assert_eq!(
            list_event(&s, list, selected, true, false),
            Some(Event::Select {
                sf: s.sf.clone(),
                id: list.id.clone(),
                item: selected.id.clone(),
            })
        );
        assert_eq!(
            list_event(&s, list, unselected, false, true),
            Some(Event::Activate {
                sf: s.sf.clone(),
                id: list.id.clone(),
                item: unselected.id.clone(),
            })
        );
    }

    #[test]
    fn double_click_activates_picker_result_before_selection_echo() {
        let (_, s) = super::super::hosted_fixture(json!([
            ["add","picker","layer",null,{"id":"picker","k":"picker","p":{"selected":"other"}}]
        ]));
        let picker = s.get("picker").unwrap();
        assert!(matches!(picker_event(&s, picker, "result", false, false),
            Event::Select { id, item, .. } if id == "picker" && item == "result"));
        assert!(matches!(picker_event(&s, picker, "result", false, true),
            Event::Activate { id, item, .. } if id == "picker" && item == "result"));
    }
}
