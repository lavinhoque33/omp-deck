use super::{
    Deck, Entry, Item, Mark,
    agent::{entry_heading, entry_images, fold_header, parsed},
    document::{Document, Draw, Fragment, RichRows, Target},
    images, rgb,
    selection::{CopyText, SelectionState},
};
use crate::chrome::*;
use desktop::trails::TrailsInput;
use gpui::{prelude::*, *};
use std::sync::Arc;

/// An entry preview lays out headers, body fragments and attachments as independent virtual
/// rows. Its document coordinates survive scrolling; no mounted element owns selection text.
pub(crate) struct History {
    list: ListState,
    items: Option<Arc<Vec<Item>>>,
    documents: Vec<Option<Document>>,
    rich: RichRows,
    rows: Vec<ReadingRow>,
    images: images::Cache,
    syntax: desktop::SyntaxCache,
    source_revision: u64,
    pub(crate) selection: SelectionState,
    pub(crate) revision: u64,
}

struct ReadingRow {
    item: usize,
    kind: Part,
}

enum Part {
    Header,
    Note,
    Body(usize, Fragment),
    Image(usize),
}

impl Default for History {
    fn default() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, px(160.)),
            items: None,
            documents: Vec::new(),
            rich: RichRows::default(),
            rows: Vec::new(),
            images: Default::default(),
            syntax: Default::default(),
            source_revision: 0,
            selection: Default::default(),
            revision: 0,
        }
    }
}

impl History {
    pub(crate) fn show(&mut self, new_entry: bool, items: Option<&Arc<Vec<Item>>>, fallback: &str) {
        let same = match (&self.items, items) {
            (Some(previous), Some(next)) => Arc::ptr_eq(previous, next),
            (None, None) => true,
            _ => false,
        };
        if !new_entry && same {
            return;
        }
        self.items = items.cloned();
        self.documents.clear();
        self.rich.retain(|_| false);
        self.rows.clear();
        if let Some(items) = self.items.as_ref() {
            for (i, item) in items.iter().enumerate() {
                let entry = Entry::new(item);
                let expanded = !entry.foldable();
                self.rows.push(ReadingRow {
                    item: i,
                    kind: Part::Header,
                });
                let doc = expanded.then(|| parsed(&entry));
                if let Some(doc) = &doc {
                    append_body(&mut self.rows, i, item, doc);
                }
                self.documents.push(doc);
            }
        } else if !fallback.is_empty() {
            let doc = Document::literal(fallback, "");
            append_document(&mut self.rows, 0, &doc);
            self.documents.push(Some(doc));
        }
        self.selection.clear();
        self.revision = self.revision.wrapping_add(1);
        self.source_revision = self.revision;
        self.list.reset(self.rows.len());
    }

    pub(crate) fn dispose(&mut self, cx: &mut App) {
        self.images.borrow_mut().dispose(cx);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub(crate) fn toggle(&mut self, item: usize) -> bool {
        self.replace_body(item, false)
    }

    pub(crate) fn toggle_raw(&mut self, item: usize) -> bool {
        self.replace_body(item, true)
    }

    fn replace_body(&mut self, item: usize, toggle_raw: bool) -> bool {
        let Some(source) = self.items.as_ref().and_then(|items| items.get(item)) else {
            return false;
        };
        let Some(at) = self.rows.iter().position(|r| r.item == item) else {
            return false;
        };
        let start = at + 1;
        let end = start + self.rows[start..].partition_point(|r| r.item == item);
        let slot = &mut self.documents[item];
        let entry = Entry::new(source);
        if toggle_raw {
            if slot.is_none() || !entry.switchable() {
                return false;
            }
            self.rich
                .set_raw(item as u64, !self.rich.is_raw(item as u64));
        }
        let replacement = if !toggle_raw && slot.take().is_some() {
            Vec::new()
        } else {
            let doc = if self.rich.is_raw(item as u64) {
                Document::literal(entry.body, "")
            } else {
                parsed(&entry)
            };
            let mut expanded = Vec::with_capacity(doc.0.len() + entry_images(source).len());
            append_body(&mut expanded, item, source, &doc);
            *slot = Some(doc);
            expanded
        };
        self.list.splice(start..end, replacement.len());
        drop(self.rows.splice(start..end, replacement));
        self.list.remeasure_items(at..start);
        self.selection.clear();
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub(crate) fn select(&mut self, at: Mark, len: usize, event: &MouseDownEvent) {
        self.selection.begin(&self.list, at, len, event);
    }

    pub(crate) fn extend(&mut self, at: Mark) -> bool {
        self.selection.extend(at)
    }

    pub(crate) fn plain_click(&self, at: Mark) -> bool {
        self.selection.plain_click(at)
    }

    pub(crate) fn select_all(&mut self) -> bool {
        self.selection.all(&self.list)
    }

    pub(crate) fn copy(&self) -> Option<String> {
        let selection = self.selection.range?;
        let [first, last] = selection.sorted();
        if first == last {
            return None;
        }
        let mut copy = CopyText::new(selection);
        for index in first.row..=last.row {
            if let Some(row) = self.rows.get(index)
                && let Part::Body(block, fragment) = &row.kind
                && let Some(doc) = &self.documents[row.item]
            {
                let choices = self.rich.choices(row.item as u64);
                doc.0[*block].copy_fragment(fragment, &mut copy, index, 0, choices.as_ref());
            }
        }
        copy.finish()
    }

    pub(crate) fn scroll_selection(&mut self, y: Pixels) -> bool {
        self.selection.scroll(&self.list, y)
    }

    pub(crate) fn scroll_key(&self, key: &str) -> bool {
        let page = (self.list.viewport_bounds().size.height - px(24.)).max(px(32.));
        match key {
            "up" => self.list.scroll_by(-px(34.)),
            "down" => self.list.scroll_by(px(34.)),
            "pageup" => self.list.scroll_by(-page),
            "pagedown" => self.list.scroll_by(page),
            "home" => self.list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            }),
            "end" => self.list.scroll_to_end(),
            _ => return false,
        }
        true
    }

    pub(crate) fn render(&self, input: &TrailsInput, cx: &Context<Deck>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let key = (input.epoch, self.revision);
        let head = input.head.clone();
        let items = list(self.list.clone(), move |index, window, cx| {
            let Some(deck) = view.upgrade() else {
                return div().into_any();
            };
            let deck = deck.read(cx);
            let Some(reader) = deck.trails_reader(key) else {
                return div().into_any();
            };
            let Some(row) = reader.rows.get(index) else {
                return div().into_any();
            };
            let item = reader.items.as_ref().and_then(|items| items.get(row.item));
            let header = matches!(row.kind, Part::Header);
            let first = header || index == 0;
            let last = reader
                .rows
                .get(index + 1)
                .is_none_or(|next| next.item != row.item);
            let alert = matches!(
                item,
                Some(
                    Item::Irc { .. }
                        | Item::User {
                            from_agent: true,
                            ..
                        }
                )
            );
            let border = rgb(if alert { GOLD } else { LINE });
            let surface = rgb(if alert { 0x2a2414 } else { PANEL });
            let mut pending = Vec::new();
            let content = match &row.kind {
                Part::Header => {
                    let entry = Entry::new(item.expect("headers belong to transcript items"));
                    let heading = entry_heading(&entry);
                    let mut header = if entry.foldable() {
                        let view = view.clone();
                        let item = row.item;
                        fold_header(("history-expand", item), heading, !last)
                            .on_click(move |_, _, cx| {
                                let _ =
                                    view.update(cx, |d, cx| d.trails_toggle_item(key, item, cx));
                            })
                            .into_any_element()
                    } else {
                        heading.px_3().py_2().bg(rgb(SELECT)).into_any()
                    };
                    if reader.documents[row.item].is_some() && entry.switchable() {
                        let view = view.clone();
                        let source =
                            Arc::clone(reader.items.as_ref().expect("header has source items"));
                        let item = row.item;
                        header = column()
                            .child(header)
                            .child(
                                super::preview_actions(
                                    ("history-markdown", item),
                                    reader.rich.is_raw(item as u64),
                                    move |_| Some(Entry::new(source.get(item)?).body.to_owned()),
                                    move |cx| {
                                        let _ = view
                                            .update(cx, |d, cx| d.trails_toggle_raw(key, item, cx));
                                    },
                                )
                                .px_3(),
                            )
                            .into_any();
                    }
                    header
                }
                Part::Note => {
                    let Some(Item::Irc {
                        note: Some(note), ..
                    }) = item
                    else {
                        unreachable!()
                    };
                    label(note.clone()).px_3().pt_2().into_any()
                }
                Part::Body(block, fragment) => {
                    let doc = reader.documents[row.item]
                        .as_ref()
                        .expect("body has a document");
                    let draw = Draw {
                        view: view.clone(),
                        target: Target::History {
                            epoch: key.0,
                            revision: key.1,
                        },
                        list: &reader.list,
                        rich_rows: &reader.rich,
                        rich_key: row.item as u64,
                        syntax_origin: Some((row.item, *block)),
                        selection: reader.selection.range,
                        finder: None,
                        syntax: &reader.syntax,
                        generation: reader.source_revision,
                        desktop: &deck.desktop,
                        project_root: if matches!(item, Some(Item::ToolResult { .. })) {
                            None
                        } else {
                            deck.preview_root(&head.session)
                        },
                    };
                    let at = Mark {
                        row: index,
                        block: 0,
                        piece: 0,
                        byte: 0,
                    };
                    let before = match fragment {
                        Fragment::Whole => true,
                        Fragment::Code { bytes, .. } | Fragment::Prose(bytes) => bytes.start == 0,
                        Fragment::Table(rows) => rows.start == 0,
                    };
                    let block = doc.0[*block].render_fragment(fragment, at, &draw);
                    div()
                        .px_3()
                        .when(before, |p| p.pt_2())
                        .child(block)
                        .into_any()
                }
                Part::Image(image) => {
                    let image =
                        &entry_images(item.expect("attachments belong to transcript items"))
                            [*image];
                    div()
                        .px_3()
                        .pt_2()
                        .child(images::preview(&reader.images, image, &mut pending))
                        .into_any()
                }
            };
            if !pending.is_empty() {
                images::Request {
                    path: head.session.clone(),
                    cache: reader.images.clone(),
                    pending,
                }
                .load(view.clone(), window, cx);
            }
            div()
                .w_full()
                .px_2()
                .when(first, |d| d.pt_2())
                .when(last, |d| d.pb_2())
                .child(
                    column()
                        .text_size(rems(0.92))
                        .min_w_0()
                        .bg(surface)
                        .border_l_1()
                        .border_r_1()
                        .border_color(border)
                        .when(first, |d| d.rounded_t_lg().border_t_1())
                        .when(last, |d| d.rounded_b_lg().border_b_1())
                        .when(last && !header, |d| d.pb_2())
                        .when(alert, |d| d.text_color(rgb(GOLD)))
                        .overflow_hidden()
                        .child(content),
                )
                .into_any()
        })
        .flex_1()
        .min_h_0();
        crate::scrollbar::scrollable("history-scroll", &self.list, items)
    }
}

fn append_document(rows: &mut Vec<ReadingRow>, item: usize, doc: &Document) {
    for (block, content) in doc.0.iter().enumerate() {
        content.fragments(|fragment| {
            rows.push(ReadingRow {
                item,
                kind: Part::Body(block, fragment),
            })
        });
    }
}

fn append_body(rows: &mut Vec<ReadingRow>, index: usize, item: &Item, doc: &Document) {
    if matches!(item, Item::Irc { note: Some(_), .. }) {
        rows.push(ReadingRow {
            item: index,
            kind: Part::Note,
        });
    }
    append_document(rows, index, doc);
    rows.extend((0..entry_images(item).len()).map(|image| ReadingRow {
        item: index,
        kind: Part::Image(image),
    }));
}
