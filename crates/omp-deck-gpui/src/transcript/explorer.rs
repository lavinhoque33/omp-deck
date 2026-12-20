use super::{Entry, Item, cards::Cards, document::Document};
use crate::live::explorer::{Indexed, Needle, Place, Topic, excerpt};
use std::sync::Arc;

fn topic(item: &Item) -> Option<Topic> {
    match item {
        Item::User {
            from_agent: false, ..
        } => Some(Topic::Prompt),
        Item::Assistant { text, .. } if !text.trim().is_empty() => Some(Topic::Response),
        Item::ToolCall { .. } | Item::ToolResult { is_error: true, .. } => Some(Topic::Tool),
        Item::Compaction { .. } | Item::Error { .. } => Some(Topic::Section),
        _ => None,
    }
}

fn literal(entry: &Entry<'_>) -> bool {
    entry.result.is_none() && entry.arguments().is_none() && entry.preview().is_none()
}

pub(super) fn transcript(
    items: Arc<Cards>,
    rows: &[usize],
    needle: Option<&Needle>,
) -> Vec<Indexed> {
    rows.iter()
        .map(|&row| {
            let mut index = Indexed::default();
            let Some(item) = items.get(row) else {
                return index;
            };
            let title = Place::at(row, 0, 0);
            if let Some(kind) = topic(item) {
                index.topic(title, kind);
            }
            if needle.is_some() {
                let Some(entry) = items.entry(row) else {
                    return index;
                };
                index.search(title, &entry.title, needle);
                if literal(&entry) {
                    index.search(Place::at(row, 1, 0), entry.body, needle);
                } else {
                    for (block, content) in entry.card_document(false).0.iter().enumerate() {
                        content.visit_text(|piece, text| {
                            index.search(Place::at(row, block + 1, piece), text, needle)
                        });
                    }
                }
            }
            index
        })
        .collect()
}

pub(super) fn output(
    document: Arc<Document>,
    rows: &[usize],
    needle: Option<&Needle>,
) -> Vec<Indexed> {
    rows.iter()
        .map(|&row| {
            let mut index = Indexed::default();
            if let Some(block) = document.0.get(row) {
                if block.is_heading() {
                    index.topic(Place::at(row, 0, 0), Topic::Section);
                }
                if needle.is_some() {
                    block.visit_text(|piece, text| {
                        index.search(Place::at(row, 0, piece), text, needle)
                    });
                }
            }
            index
        })
        .collect()
}

pub(super) fn transcript_excerpt(items: &Cards, at: Place, topic: Option<Topic>) -> String {
    let Some(entry) = items.entry(at.row) else {
        return String::new();
    };
    if matches!(topic, Some(Topic::Prompt | Topic::Response)) {
        return excerpt(entry.body, at);
    }
    if at.block == 0 {
        return excerpt(&entry.title, at);
    }
    if literal(&entry) {
        return excerpt(entry.body, at);
    }
    entry
        .card_document(false)
        .0
        .get(at.block - 1)
        .and_then(|block| block.text_at(at.piece))
        .map_or_else(String::new, |text| excerpt(text, at))
}

pub(super) fn output_excerpt(document: &Document, at: Place) -> String {
    document
        .0
        .get(at.row)
        .and_then(|block| block.text_at(at.piece))
        .map_or_else(String::new, |text| excerpt(text, at))
}
