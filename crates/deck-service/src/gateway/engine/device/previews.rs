//! Assistant answers are Markdown, not trusted HTML. Only project images actually referenced
//! in the device's current transcript window can be fetched. Never accept a device path, keep
//! a second copy of the transcript, or touch the filesystem on the gateway thread.

use std::io;
use std::path::Path;

use deck_core::agents::{TranscriptItem, markup};
use deck_core::platform;
use deck_remote::api::{self, ReplyImage};
use sha2::{Digest, Sha256};

use super::{cut, views};

const MAX_IMAGES: usize = 16;

/// Same two surfaces as the phone's assistant Markdown renderer (including `outReply`).
fn answer(item: &TranscriptItem) -> Option<&str> {
    match item {
        TranscriptItem::Assistant { text, .. } if text.len() > api::MAX_ITEM_TEXT => {
            // Only complete lines before the truncation mark can be standalone tags.
            let end = text.floor_char_boundary(api::MAX_ITEM_TEXT - api::CUT_MARK.len());
            Some(text[..end].rsplit_once('\n')?.0)
        }
        TranscriptItem::Assistant { text, .. } => Some(text),
        TranscriptItem::ToolCall {
            name,
            args_value: Some(args),
            ..
        } if name == "write" => {
            let path = args.get("path")?.as_str()?;
            if !path.get(..6)?.eq_ignore_ascii_case("out://") {
                return None;
            }
            args.get("content")?.as_str()
        }
        _ => None,
    }
}

fn images(item: &TranscriptItem) -> impl Iterator<Item = (usize, &str, &str, &'static str)> {
    answer(item)
        .filter(|text| text.contains("<img"))
        .into_iter()
        .flat_map(markup::reply_images)
        .filter_map(|(line, src, alt)| Some((line, src, alt, platform::project_image_mime(src)?)))
        .take(MAX_IMAGES)
}

/// Include the reply identity so two successive screenshots named `result.png` don't share
/// the phone's cached thumbnail. A window's provisional item positions can change.
fn token(item: &TranscriptItem, src: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"ompdeck/reply-image\0");
    match item {
        TranscriptItem::Assistant { at: Some(t), .. } => h.update(super::unix_ms(*t).to_le_bytes()),
        TranscriptItem::ToolCall { call_id, .. } => h.update(call_id.as_bytes()),
        _ => {}
    }
    h.update([0]);
    h.update(src.as_bytes());
    format!("p-{}", views::hex16(&h.finalize()))
}

pub(super) fn project(item: &TranscriptItem) -> Vec<ReplyImage> {
    images(item)
        .map(|(line, src, alt, mime)| ReplyImage {
            line: line as u32,
            alt: cut(alt, 512),
            image: api::ImageRef {
                blob: token(item, src),
                mime: mime.into(),
                bytes: 0,
            },
        })
        .collect()
}

/// Recompute rather than retain a per-link file capability table. This runs in a blob worker
/// against an Arc snapshot of the subscribed session (or subagent) at request time.
pub(super) fn read(
    root: &Path,
    items: &[TranscriptItem],
    blob: &str,
    max: u64,
) -> io::Result<Option<(String, Vec<u8>)>> {
    for (index, item) in items.iter().enumerate().rev() {
        for (_, src, _, mime) in images(item) {
            if token(item, src) == blob {
                if let TranscriptItem::ToolCall { call_id, .. } = item
                    && items[index + 1..].iter().any(|result| matches!(result,
                        TranscriptItem::ToolResult { call_id: id, is_error: true, .. } if id == call_id))
                {
                    return Ok(None);
                }
                return platform::read_project_image(root, src, max)
                    .map(|data| data.map(|bytes| (mime.to_owned(), bytes)));
            }
        }
    }
    Ok(None)
}
