use super::{Deck, PAGE, Reader, chrome::*};
use crate::{chrome::ink as rgb, live::rich_markdown::Markdown};
use deck_core::agents::TranscriptItem as Item;
use gpui::{prelude::*, *};
use std::{cell::RefCell, sync::Arc};

mod agent;
mod cards;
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
    document: Box<Markdown>,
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
        prefix: usize,
        project_root: Option<&std::path::Path>,
        remeasure: impl Fn(&mut App) + 'static,
    ) -> Div {
        let mut documents = self.documents.borrow_mut();
        let slot = &mut documents[(position % DOC_SLOTS as u64) as usize];
        if slot
            .as_ref()
            .is_none_or(|cached| cached.position != position)
        {
            *slot = Some(CachedRich {
                position,
                document: Box::new(Markdown::with_literal_prefix(source, prefix, &[])),
            });
        }
        let markdown = &slot.as_ref().expect("cached above").document;
        let row = self.rows.row(position);
        markdown.render_hosted(row.controls(None, remeasure).project_root(project_root))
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
            let mut entry = Entry::new(item);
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
                .child(
                    heading(std::mem::take(&mut entry.title))
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.)),
                )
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
                let raw = reader.rich.rows.is_raw(pos);
                let remeasure = {
                    let view = view.clone();
                    move |cx: &mut App| {
                        let _ = view.update(cx, |d, cx| {
                            if let Some(reader) = d.reader.as_ref().filter(|r| {
                                r.snapshot.epoch == epoch
                                    && r.snapshot.first + i as u64 == pos
                                    && i < r.list.item_count()
                            }) {
                                reader.list.remeasure_items(i..i + 1);
                                cx.notify();
                            }
                        });
                    }
                };
                if entry.switchable() {
                    let source = Arc::clone(&items);
                    let view = view.clone();
                    card = card.child(preview_actions(
                        ("reader-markdown", pos),
                        raw,
                        move |_| Some(Entry::new(source.get(i)?).body.to_owned()),
                        move |cx| {
                            let _ = view.update(cx, |d, cx| {
                                if let Some(reader) = d.reader.as_ref().filter(|r| {
                                    r.snapshot.epoch == epoch
                                        && r.snapshot.first + i as u64 == pos
                                        && i < r.list.item_count()
                                }) {
                                    reader.rich.rows.set_raw(pos, !raw);
                                    reader.list.remeasure_items(i..i + 1);
                                    cx.notify();
                                }
                            });
                        },
                    ));
                }
                card = card.child(if !raw && let Some(prefix) = entry.preview() {
                    let root = matches!(
                        item,
                        Item::Assistant { .. } | Item::User { .. } | Item::Irc { .. }
                    )
                    .then_some(reader.project_root.as_deref())
                    .flatten();
                    content.child(reader.rich.render(
                        pos,
                        entry.preview_source(),
                        prefix,
                        root,
                        remeasure,
                    ))
                } else {
                    content
                        .when(foldable || raw, |b| {
                            b.font_family(output_family())
                                .text_size(px(13.))
                                .p_3()
                                .rounded_lg()
                                .bg(rgb(0x0b1523))
                        })
                        .child(body.to_owned())
                });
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

pub(crate) fn preview_actions(
    id: impl Into<ElementId>,
    raw: bool,
    source: impl Fn(&App) -> Option<String> + 'static,
    change: impl Fn(&mut App) + 'static,
) -> Stateful<Div> {
    const LABEL: f32 = 4.25;
    const THUMB: f32 = 1.1;
    let thumb = div()
        .absolute()
        .top_0()
        .size(rems(THUMB))
        .rounded_full()
        .bg(rgb(BLUE))
        .shadow_sm()
        .with_spring(
            "position",
            SpringAnimation::new(SpringConfig::new(1024., 64., 1.)).to(if raw {
                rems(LABEL)
            } else {
                rems(0.)
            }),
            |thumb, left| thumb.left(left),
        );
    let switch = div()
        .id("document-mode")
        .role(Role::Switch)
        .aria_label("Raw source")
        .aria_toggled(if raw { Toggled::True } else { Toggled::False })
        .tab_index(0)
        .flex_none()
        .cursor_pointer()
        .rounded_full()
        .border_1()
        .border_color(rgb(CONTROL_LINE))
        .bg(rgb(PANEL))
        .hover(|s| s.border_color(rgb(HOVER_LINE)))
        .focus_visible(|s| s.border_color(rgb(BLUE)))
        .p(px(3.))
        .child(
            row()
                .relative()
                .w(rems(LABEL + THUMB))
                .h(rems(THUMB))
                .when(!raw, |r| r.justify_end())
                .child(
                    div()
                        .w(rems(LABEL))
                        .text_center()
                        .text_size(rems(0.75))
                        .line_height(rems(THUMB))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(INK))
                        .child(if raw { "Raw" } else { "Preview" }),
                )
                .child(thumb),
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            change(cx);
        });
    row()
        .id(id)
        .w_full()
        .gap_1()
        .justify_end()
        .child(switch)
        .child(copy_block(
            "markdown-source",
            "Copy original source",
            source,
        ))
}

struct Entry<'a> {
    item: &'a Item,
    result: Option<&'a Item>,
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
            result: None,
            title,
            body,
            color,
            fold,
            glyph,
            tone,
        }
    }

    /// The byte offset of prose following a literal tool/delivery header, when the journal
    /// identifies this body as Markdown. The default for unrecognized results is source.
    fn preview(&self) -> Option<usize> {
        use crate::live::prose::{
            delivery_prefix, prose_content_type, segmented_read, session_reply,
        };

        match self.item {
            Item::User { .. }
            | Item::Assistant { .. }
            | Item::Thinking { .. }
            | Item::Irc { .. }
            | Item::Compaction { .. } => Some(0),
            Item::Notice { kind, .. } => match kind.as_str() {
                "ompdeck-message" | "ompdeck-wait" | "ompdeck-watch" => {
                    delivery_prefix(kind, self.body)
                }
                "branch_summary" | "skill-prompt" | "collab-prompt" | "handoff" | "advisor"
                | "agent-message" | "message" | "developer" => Some(0),
                _ => None,
            },
            Item::ToolCall { .. } if self.written_markdown().is_some() => Some(0),
            Item::ToolResult {
                name,
                details,
                is_error: false,
                truncated: false,
                ..
            } if !segmented_read(details.as_ref()) => {
                let details = details.as_ref();
                let field = |key| {
                    details
                        .and_then(|d| d.get(key))
                        .and_then(serde_json::Value::as_str)
                };
                match name.as_str() {
                    "ompdeck_wait_session" | "ompdeck_watch_session" => {
                        session_reply(name, self.body)
                    }
                    "memory_reflect" => Some(0),
                    "read"
                        if field("contentType") == Some("text/markdown")
                            && field("kind") != Some("url")
                            && details
                                .and_then(|d| d.get("raw"))
                                .and_then(serde_json::Value::as_bool)
                                != Some(true)
                            && (details
                                .and_then(|d| d.pointer("/displayContent/text"))
                                .is_some()
                                || details
                                    .and_then(|d| d.get("rowPrefixes"))
                                    .and_then(serde_json::Value::as_bool)
                                    != Some(true)) =>
                    {
                        Some(0)
                    }
                    "fetch" | "read"
                        if field("kind") == Some("url")
                            && field("contentType").is_some_and(prose_content_type)
                            && field("method") != Some("raw") =>
                    {
                        let (header, _) = self.body.split_once("\n---\n\n")?;
                        header
                            .starts_with("URL: ")
                            .then_some(header.len() + "\n---\n\n".len())
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn written_markdown(&self) -> Option<&str> {
        let Item::ToolCall {
            name,
            args_value: Some(args),
            ..
        } = self.item
        else {
            return None;
        };
        if name != "write" {
            return None;
        }
        let path = args
            .get("file_path")
            .or_else(|| args.get("path"))?
            .as_str()?;
        if !path.contains("://") && crate::live::prose::markdown_path(path) {
            args.get("content")?.as_str()
        } else {
            None
        }
    }

    fn preview_source(&self) -> &str {
        if let Some(source) = self.written_markdown() {
            return source;
        }
        // Read's display body is the original file, without model-facing hashline prefixes.
        if let Item::ToolResult {
            name,
            details: Some(details),
            ..
        } = self.item
            && name == "read"
            && details.get("kind").and_then(serde_json::Value::as_str) != Some("url")
            && let Some(text) = details
                .pointer("/displayContent/text")
                .and_then(serde_json::Value::as_str)
        {
            return text;
        }
        self.body
    }

    fn switchable(&self) -> bool {
        !self.body.is_empty()
            && self.preview().is_some()
            && matches!(
                self.item,
                Item::ToolCall { .. }
                    | Item::ToolResult { .. }
                    | Item::Compaction { .. }
                    | Item::Notice { .. }
            )
    }

    fn foldable(&self) -> bool {
        self.fold
            && (self.result.is_some()
                || !self.body.is_empty()
                || matches!(self.item, Item::ToolResult { images, .. } if !images.is_empty()))
    }
}
