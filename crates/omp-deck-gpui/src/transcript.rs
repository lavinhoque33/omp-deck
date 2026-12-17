use super::{Deck, PAGE, Reader, chrome::*};
use crate::{chrome::ink as rgb, live::rich_markdown::Markdown};
use deck_core::agents::TranscriptItem as Item;
use gpui::{prelude::*, *};
use std::{cell::RefCell, sync::Arc};

mod agent;
mod document;
mod explorer;
mod history;
mod images;
mod selection;

pub(super) use agent::Detail;
pub(crate) use history::History;
pub(crate) use selection::Mark;

const DOC_SLOTS: usize = 32;

struct CachedRich {
    position: u64,
    document: Option<Box<Markdown>>,
}

#[derive(Default)]
pub(super) struct WorkspaceRich {
    documents: RefCell<[Option<CachedRich>; DOC_SLOTS]>,
    rows: document::RichRows,
}

impl WorkspaceRich {
    fn retain(&mut self, keep: impl Fn(u64) -> bool) {
        self.rows.retain(&keep);
        for slot in self.documents.get_mut() {
            if slot.as_ref().is_some_and(|cached| !keep(cached.position)) {
                *slot = None;
            }
        }
    }

    fn render(
        &self,
        position: u64,
        source: &str,
        project_root: Option<&std::path::Path>,
        remeasure: impl Fn(&mut App) + 'static,
    ) -> Option<Div> {
        let mut documents = self.documents.borrow_mut();
        let slot = &mut documents[(position % DOC_SLOTS as u64) as usize];
        if slot
            .as_ref()
            .is_none_or(|cached| cached.position != position)
        {
            *slot = Some(CachedRich {
                position,
                document: Markdown::parse_rich(source).map(Box::new),
            });
        }
        let markdown = slot.as_ref()?.document.as_ref()?;
        let row = self.rows.row(position);
        Some(markdown.render_hosted(row.controls(None, remeasure).project_root(project_root)))
    }
}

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
            self.rich.retain(|_| false);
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
            if next.first > start {
                self.rich.retain(|id| id >= next.first);
            }
        }
        self.snapshot = next;
    }
}

impl Deck {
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
        let epoch = reader.snapshot.epoch;
        let mut content = column().flex_1();
        if items.is_empty() {
            content = content.child(label("No recorded messages yet").p_4());
        }
        self.reader_body(
            content.child(Self::item_list(
                reader.list.clone(),
                items,
                first,
                epoch,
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
        epoch: u64,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let items = list(state.clone(), move |i, _, cx| {
            let Some(deck) = view.upgrade() else {
                return div().into_any();
            };
            let pos = first + i as u64;
            let Some(reader) = deck.read(cx).reader.as_ref() else {
                return div().into_any();
            };
            let expanded = reader.expanded.contains(&pos);
            let Some(item) = items.get(i) else {
                return div().into_any();
            };
            let entry = Entry::new(item);
            let body = entry.body;
            let foldable = entry.fold && !body.is_empty();
            let user = matches!(item, Item::User { .. });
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
                .when(entry.color == GOLD, |c| c.border_color(rgb(GOLD)))
                .when(foldable, |c| c.py_1().px_1());
            let head = row()
                .flex_1()
                .min_w_0()
                .child(icon(entry.glyph).text_size(px(15.)).flex_shrink_0())
                .child(heading(entry.title).flex_1().min_w_0().text_size(px(13.)))
                .text_color(crate::live::tint(entry.tone));
            if foldable {
                card = card.child(
                    button(("expand", pos))
                        .w_full()
                        .py_2()
                        .child(head)
                        .child(icon(if expanded { "\u{e06d}" } else { "\u{e06f}" }))
                        .on_click({
                            let deck = deck.clone();
                            move |_, _, cx| {
                                deck.update(cx, |d, cx| {
                                    let Some(reader) = d
                                        .reader
                                        .as_mut()
                                        .filter(|r| r.snapshot.first + i as u64 == pos)
                                    else {
                                        return;
                                    };
                                    if !reader.expanded.remove(&pos) {
                                        reader.expanded.insert(pos);
                                    }
                                    reader.list.remeasure_items(i..i + 1);
                                    cx.notify();
                                });
                            }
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
                    if matches!(
                        item,
                        Item::Assistant { .. } | Item::Irc { .. } | Item::User { .. }
                    ) {
                        let view = view.clone();
                        if let Some(rich) = reader.rich.render(
                            pos,
                            body,
                            reader.project_root.as_deref(),
                            move |cx| {
                                let _ = view.update(cx, |d, cx| {
                                    let Some(reader) = &d.reader else {
                                        return;
                                    };
                                    if reader.snapshot.epoch == epoch
                                        && reader.snapshot.first + i as u64 == pos
                                        && i < reader.list.item_count()
                                    {
                                        reader.list.remeasure_items(i..i + 1);
                                        cx.notify();
                                    }
                                });
                            },
                        ) {
                            content.child(rich)
                        } else if user {
                            content.child(body.to_owned())
                        } else {
                            let (text, highlights) = crate::live::markdown(body);
                            content.child(StyledText::new(text).with_highlights(highlights))
                        }
                    } else {
                        content
                            .when(foldable, |b| {
                                b.font_family(output_family())
                                    .text_size(px(13.))
                                    .p_3()
                                    .rounded_lg()
                                    .bg(rgb(0x0b1523))
                            })
                            .child(body.to_owned())
                    },
                );
            }
            crate::workspace::chat_row(card).py_1().into_any()
        })
        .flex_1();
        crate::scrollbar::conversation("reader-scroll", &state, items)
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
                    r.child(
                        crate::chrome::raised_button("older")
                            .child("Load earlier")
                            .on_click(cx.listener(|d, _, _, _| {
                                if let Some(r) = &d.reader {
                                    r.watch.set_window(r.snapshot.items.len() + PAGE);
                                }
                            })),
                    )
                })
                .child(label(format!(
                    "{} entries in view",
                    reader.snapshot.items.len()
                )))
                .child(div().flex_1())
                .child(
                    crate::chrome::raised_button("latest")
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

struct Entry<'a> {
    item: &'a Item,
    title: String,
    body: &'a str,
    color: u32,
    fold: bool,
    glyph: &'static str,
    tone: u32,
}

impl<'a> Entry<'a> {
    fn new(item: &'a Item) -> Self {
        let (title, body, color, fold) = match item {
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
        Self {
            item,
            title,
            body,
            color,
            fold,
            glyph,
            tone,
        }
    }

    fn foldable(&self) -> bool {
        self.fold
            && (!self.body.is_empty()
                || matches!(self.item, Item::ToolResult { images, .. } if !images.is_empty()))
    }
}
