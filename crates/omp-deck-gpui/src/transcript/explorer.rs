use super::{Entry, Item, agent::parsed, document::Document};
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

fn literal(item: &Item) -> bool {
    matches!(item, Item::ToolCall { .. } | Item::ToolResult { .. })
}

pub(super) fn transcript(
    items: Arc<Vec<Item>>,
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
                let entry = Entry::new(item);
                index.search(title, &entry.title, needle);
                if literal(item) {
                    index.search(Place::at(row, 1, 0), entry.body, needle);
                } else if !entry.body.is_empty() {
                    for (block, content) in parsed(&entry).0.iter().enumerate() {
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

pub(super) fn transcript_excerpt(items: &[Item], at: Place, topic: Option<Topic>) -> String {
    let Some(item) = items.get(at.row) else {
        return String::new();
    };
    let entry = Entry::new(item);
    if matches!(topic, Some(Topic::Prompt | Topic::Response)) {
        return excerpt(entry.body, at);
    }
    if at.block == 0 {
        return excerpt(&entry.title, at);
    }
    if literal(item) {
        return excerpt(entry.body, at);
    }
    parsed(&entry)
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
