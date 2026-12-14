use super::{Deck, PAGE, Reader, chrome::*};
use crate::chrome::ink as rgb;
use deck_core::agents::TranscriptItem as Item;
use gpui::{prelude::*, *};

impl Reader {
    pub fn refresh(&mut self) {
        let next = self.watch.window();
        if std::sync::Arc::ptr_eq(&next.items, &self.snapshot.items) {
            return;
        }
        let start = self.snapshot.first;
        let end = start + self.snapshot.items.len() as u64;
        let new_end = next.first + next.items.len() as u64;
        if next.epoch != self.snapshot.epoch || next.first >= end || new_end < end {
            self.list.reset(next.items.len());
            self.expanded.clear();
        } else {
            if next.first < start {
                self.list.splice(0..0, (start - next.first) as usize);
            } else if next.first > start {
                self.list.splice(0..(next.first - start) as usize, 0);
            }
            let len = self.list.item_count();
            if new_end > end {
                self.list.splice(len..len, (new_end - end) as usize);
            }
            self.expanded.retain(|id| *id >= next.first);
        }
        self.snapshot = next;
    }
}

use desktop::fleet::{Anchor, PopupTab};
use std::{collections::HashSet, sync::Arc};
pub(super) struct Detail {
    path: std::path::PathBuf,
    list: ListState,
    expanded: HashSet<u64>,
    items: std::sync::Weak<Vec<Item>>,
    text: Option<SharedString>,
    output_generation: Option<usize>,
}
impl Deck {
    pub(super) fn close_detail(&mut self, cx: &mut Context<Self>) {
        self.desktop.close_detail();
        self.fleet.detail = None;
        self.request_focus = true;
        cx.notify();
    }
    pub(super) fn agent_detail(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(view) = self.desktop.detail() else {
            self.close_detail(cx);
            return div();
        };
        let a = view.agent;
        let mut header = row().gap_2().child(
            heading(format!(
                "{} · {} · {}",
                a.id,
                a.model.as_deref().unwrap_or("—"),
                a.thinking.as_deref().unwrap_or("—")
            ))
            .flex_1()
            .truncate(),
        );
        for (name, tab) in [
            ("Transcript", PopupTab::Transcript),
            ("Output", PopupTab::Output),
            ("Task", PopupTab::Task),
        ] {
            header = header.child(
                button(name)
                    .child(name)
                    .when(tab == view.tab, |b| b.bg(rgb(SELECT)))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.desktop.detail_tab(tab);
                        cx.notify();
                    })),
            );
        }
        header = header.child(
            button("close-detail")
                .child("Close")
                .on_click(cx.listener(|d, _, _, cx| d.close_detail(cx))),
        );
        let state = &mut self.fleet.detail;
        if state.as_ref().is_none_or(|s| s.path != a.path) {
            let list = ListState::new(0, ListAlignment::Bottom, px(200.));
            list.set_follow_mode(FollowMode::Tail);
            *state = Some(Detail {
                path: a.path.clone(),
                list,
                expanded: Default::default(),
                items: Default::default(),
                text: None,
                output_generation: None,
            });
        }
        let Some(state) = state.as_mut() else {
            return div();
        };
        if !state.items.ptr_eq(&Arc::downgrade(view.items)) {
            let old = state.list.item_count();
            let len = view.items.len();
            if len < old {
                state.list.reset(len);
                state.expanded.clear();
            } else {
                state
                    .list
                    .splice(old.saturating_sub(1)..old, len - old.saturating_sub(1));
            }
            state.items = Arc::downgrade(view.items);
        }
        if let Some(anchor) = view.anchor {
            let pos = view.items.iter().position(|i| match (&anchor, i) {
                (Anchor::Tool(id), Item::ToolCall { call_id, .. }) => id == call_id,
                (Anchor::Response(time), Item::Assistant { at: Some(at), .. }) => time == at,
                _ => false,
            });
            if let Some(i) = pos {
                state.list.scroll_to_reveal_item(i);
            } else {
                state.list.scroll_to_end();
            }
        }
        let list = state.list.clone();
        let mut footer = row().child(
            label(format!(
                "{:?} · {} tokens · ${:.3}",
                a.status, a.tokens, a.cost
            ))
            .flex_1(),
        );
        if !view.active {
            footer = footer.child(
                button("open-detail-session")
                    .child("Open session")
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.desktop.detail_session();
                        cx.notify();
                    })),
            );
        }
        if !a.advisor {
            footer = footer.child(button("view-agent").child("Open in chat").on_click(
                cx.listener(|d, _, _, cx| {
                    d.desktop.detail_chat();
                    cx.notify();
                }),
            ));
        }
        let body =
            if view.tab == PopupTab::Transcript {
                footer = footer.child(button("follow-detail").child("Follow").on_click(
                    cx.listener(move |_, _, _, cx| {
                        list.scroll_to_end();
                        cx.notify();
                    }),
                ));
                column().flex_1().child(Self::item_list(
                    state.list.clone(),
                    view.items.clone(),
                    0,
                    true,
                    cx,
                ))
            } else {
                let (body, truncated, generation) = view.output.unwrap_or((&a.task, false, None));
                if state.output_generation != generation
                    || (generation.is_none() && state.text.as_deref() != Some(body))
                {
                    state.output_generation = generation;
                    state.text = Some(body.to_owned().into());
                }
                let text = state.text.clone().unwrap_or_default();
                let copy = text.clone();
                footer = footer.child(
                    button("copy-agent")
                        .child(if truncated {
                            "Copy full output"
                        } else {
                            "Copy"
                        })
                        .on_click(cx.listener(move |d, _, _, cx| {
                            if truncated {
                                d.desktop.copy_agent_output();
                            } else {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.to_string()));
                            }
                        })),
                );
                div().flex_1().min_h_0().child(
                    column()
                        .id("agent-text")
                        .h_full()
                        .overflow_y_scroll()
                        .child(text),
                )
            };
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x040912bb))
            .flex()
            .items_center()
            .justify_center()
            .child(
                panel()
                    .w(relative(0.83))
                    .h(relative(0.87))
                    .gap_3()
                    .p_4()
                    .child(header)
                    .child(body)
                    .child(footer),
            )
    }
    pub fn transcript(&self, cx: &Context<Self>) -> Div {
        let Some(reader) = &self.reader else {
            return column()
                .flex_1()
                .items_center()
                .justify_center()
                .child(label("Choose a conversation in Projects"));
        };
        let items = reader.snapshot.items.clone();
        let first = reader.snapshot.first;
        let mut content = column().flex_1();
        if items.is_empty() {
            content = content.child(label("No recorded messages yet").p_4());
        }
        self.reader_body(
            content.child(Self::item_list(
                reader.list.clone(),
                items,
                first,
                false,
                cx,
            )),
            first,
            cx,
        )
    }

    fn item_list(
        state: ListState,
        items: Arc<Vec<Item>>,
        first: u64,
        detail: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let view = cx.entity().downgrade();
        list(state, move |i, _, cx| {
            let Some(deck) = view.upgrade() else {
                return div().into_any();
            };
            let pos = first + i as u64;
            let d = deck.read(cx);
            let expanded = if detail {
                d.fleet
                    .detail
                    .as_ref()
                    .is_some_and(|r| r.expanded.contains(&pos))
            } else {
                d.reader.as_ref().is_some_and(|r| r.expanded.contains(&pos))
            };
            let Some(item) = items.get(i) else {
                return div().into_any();
            };
            let (title, body, color, foldable) = match item {
                Item::User {
                    text,
                    from_agent,
                    images,
                    ..
                } => (
                    if *from_agent {
                        "Agent".into()
                    } else if images.is_empty() {
                        "You".into()
                    } else {
                        format!("You · {} images", images.len())
                    },
                    text,
                    if *from_agent { GOLD } else { BLUE },
                    false,
                ),
                Item::Assistant { text, model, .. } => (
                    model
                        .as_ref()
                        .map_or_else(|| "omp".into(), |m| format!("omp   /   {m}")),
                    text,
                    TEAL,
                    false,
                ),
                Item::ToolCall {
                    name,
                    args,
                    intent,
                    summary,
                    ..
                } => (
                    format!("{name}   ·   {}", intent.as_ref().unwrap_or(summary)),
                    args,
                    BLUE,
                    true,
                ),
                Item::ToolResult {
                    name,
                    text,
                    is_error,
                    truncated,
                    ..
                } => (
                    format!(
                        "{name}   /   {}{}",
                        if *is_error { "Error" } else { "Result" },
                        if *truncated { " · truncated" } else { "" }
                    ),
                    text,
                    if *is_error { 0xff8e9e } else { TEAL },
                    true,
                ),
                Item::Thinking { text } => ("Thinking".into(), text, MUTED, true),
                Item::Irc {
                    text, agent, from, ..
                } => (
                    format!(
                        "irc   /   {}",
                        agent
                            .as_ref()
                            .or(from.as_ref())
                            .map_or("Agent", String::as_str)
                    ),
                    text,
                    GOLD,
                    false,
                ),
                Item::Notice { kind, text, .. } => (kind.clone(), text, MUTED, false),
                Item::Compaction { summary, .. } => ("Compaction".into(), summary, MUTED, true),
                Item::Error { message } => ("Error".into(), message, 0xff8e9e, false),
                Item::Exit { reason } => ("Exited".into(), reason, MUTED, false),
                Item::ModelChange { model } => ("Model".into(), model, MUTED, false),
            };
            let (glyph, tone) = match item {
                Item::ToolCall { name, .. } => crate::live::tool_style(name),
                Item::ToolResult { is_error, .. } => {
                    (if *is_error { "\u{e084}" } else { "\u{e226}" }, color)
                }
                Item::Thinking { .. } => ("\u{e3c6}", color),
                Item::User {
                    from_agent: false, ..
                } => ("\u{e19f}", color),
                Item::Assistant { .. } => ("\u{e412}", color),
                Item::Irc { .. } | Item::User { .. } => ("\u{e40d}", color),
                Item::Error { .. } => ("\u{e193}", color),
                Item::ModelChange { .. } => ("\u{e0a9}", color),
                _ => ("\u{e038}", color),
            };
            let user = matches!(item, Item::User { .. });
            let foldable = foldable && !body.is_empty();
            let mut card = column()
                .gap_2()
                .rounded_xl()
                .px_3()
                .py_3()
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(PANEL))
                .when(user, |c| {
                    c.ml_8().bg(rgb(SELECT)).border_color(rgb(0x40658d))
                })
                .when(color == GOLD, |c| c.border_color(rgb(GOLD)))
                .when(foldable, |c| c.py_1().px_1());
            let head = row()
                .flex_1()
                .min_w_0()
                .child(icon(glyph).text_size(px(15.)).flex_shrink_0())
                .child(heading(title).flex_1().min_w_0().text_size(px(13.)))
                .text_color(crate::live::tint(tone));
            if foldable {
                card = card.child(
                    button(("expand", pos))
                        .w_full()
                        .py_2()
                        .child(head)
                        .child(icon(if expanded { "\u{e06d}" } else { "\u{e06f}" }))
                        .on_click(move |_, _, cx| {
                            deck.update(cx, |d, cx| {
                                let pair = if detail {
                                    d.fleet.detail.as_mut().map(|r| (&mut r.expanded, &r.list))
                                } else {
                                    d.reader
                                        .as_mut()
                                        .filter(|r| r.snapshot.first + i as u64 == pos)
                                        .map(|r| (&mut r.expanded, &r.list))
                                };
                                if let Some((expanded, list)) = pair {
                                    if !expanded.remove(&pos) {
                                        expanded.insert(pos);
                                    }
                                    list.remeasure_items(i..i + 1);
                                    cx.notify();
                                }
                            });
                        }),
                );
            } else {
                card = card.child(head.flex_none());
            }
            if (!foldable || expanded) && !body.is_empty() {
                let content = div()
                    .whitespace_normal()
                    .text_size(rems(1.))
                    .line_height(rems(1.5));
                card = card.child(
                    if matches!(item, Item::Assistant { .. } | Item::Irc { .. }) {
                        let (text, highlights) = crate::live::markdown(body);
                        content.child(StyledText::new(text).with_highlights(highlights))
                    } else {
                        content
                            .when(foldable, |b| {
                                b.font_family("JetBrains Mono")
                                    .text_size(px(13.))
                                    .p_3()
                                    .rounded_lg()
                                    .bg(rgb(0x0b1523))
                            })
                            .child(body.clone())
                    },
                );
            }
            if detail {
                div().px_3().py_1().child(card).into_any()
            } else {
                crate::workspace::chat_row(card).py_1().into_any()
            }
        })
        .flex_1()
    }
    fn reader_body(&self, content: Div, first: u64, cx: &Context<Self>) -> Div {
        let Some(reader) = self.reader.as_ref() else {
            return content;
        };
        content.child(
            row()
                .flex_shrink_0()
                .border_t_1()
                .border_color(rgb(LINE))
                .p_2()
                .when(first != 0, |r| {
                    r.child(button("older").child("Load earlier").on_click(cx.listener(
                        |d, _, _, _| {
                            if let Some(r) = &d.reader {
                                r.watch.set_window(r.snapshot.items.len() + PAGE);
                            }
                        },
                    )))
                })
                .child(label(format!(
                    "{} entries in view",
                    reader.snapshot.items.len()
                )))
                .child(div().flex_1())
                .child(
                    button("latest")
                        .text_color(rgb(BLUE))
                        .child(icon("\u{e042}"))
                        .child("Latest")
                        .on_click(cx.listener(|d, _, _, cx| {
                            if let Some(r) = &d.reader {
                                r.list.scroll_to_end();
                                cx.notify();
                            }
                        })),
                ),
        )
    }
}
