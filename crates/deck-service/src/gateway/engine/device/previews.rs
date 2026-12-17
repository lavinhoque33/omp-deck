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
fn image_text(item: &TranscriptItem) -> Option<&str> {
    let text = match item {
        TranscriptItem::Assistant { text, .. } if text.len() > api::MAX_ITEM_TEXT => {
            // Never grant a preview for markup truncated by the wire limit.
            let end = text.floor_char_boundary(api::MAX_ITEM_TEXT - api::CUT_MARK.len());
            text[..end].rsplit_once('\n')?.0
        }
        TranscriptItem::Assistant { text, .. } => text.as_str(),
        TranscriptItem::ToolCall {
            name,
            args_value: Some(args),
            ..
        } if name == "write" => {
            let path = args.get("path")?.as_str()?;
            if !path.get(..6)?.eq_ignore_ascii_case("out://") {
                return None;
            }
            args.get("content")?.as_str()?
        }
        _ => return None,
    };
    (text.len() <= api::MAX_ITEM_TEXT
        && (text.contains("![")
            || text.contains('<')
                && text.split('<').skip(1).any(|tail| {
                    tail.get(..3)
                        .is_some_and(|tag| tag.eq_ignore_ascii_case("img"))
                })))
    .then_some(text)
}

struct Image<'a> {
    markup: markup::ReplyImage<'a>,
    mime: &'static str,
}

fn images<'a>(text: &'a str, root: &Path) -> impl Iterator<Item = Image<'a>> {
    markup::reply_images(text)
        .filter_map(|markup| {
            let path = platform::project_image_relative(root, &markup.src)?;
            let mime = platform::project_image_mime(&path)?;
            Some(Image { markup, mime })
        })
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

pub(super) fn project(item: &TranscriptItem, root: &Path) -> Vec<ReplyImage> {
    let Some(text) = image_text(item) else {
        return Vec::new();
    };
    // Count each prefix once. JS slices UTF-16, while Markdown offsets index UTF-8.
    let (mut at, mut line, mut units) = (0, 0, 0);
    images(text, root)
        .map(|Image { markup, mime }| {
            let before = &text[at..markup.range.start];
            let raw = &text[markup.range.clone()];
            let start = units + before.encode_utf16().count();
            line += before.bytes().filter(|&b| b == b'\n').count();
            let first_line = line;
            line += raw.bytes().filter(|&b| b == b'\n').count();
            at = markup.range.end;
            units = start + raw.encode_utf16().count();
            ReplyImage {
                line: first_line as u32,
                start: Some(start as u32),
                end: Some(units as u32),
                alt: cut(markup.alt, 512),
                image: api::ImageRef {
                    blob: token(item, &markup.src),
                    mime: mime.into(),
                    bytes: 0,
                },
            }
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
        let Some(text) = image_text(item) else {
            continue;
        };
        for Image { markup, mime } in images(text, root) {
            if token(item, &markup.src) == blob {
                if let TranscriptItem::ToolCall { call_id, .. } = item
                    && items[index + 1..].iter().any(|result| matches!(result,
                        TranscriptItem::ToolResult { call_id: id, is_error: true, .. } if id == call_id))
                {
                    return Ok(None);
                }
                let Some(src) = platform::project_image_relative(root, &markup.src) else {
                    return Ok(None);
                };
                return platform::read_project_image(root, &src, max)
                    .map(|data| data.map(|bytes| (mime.to_owned(), bytes)));
            }
        }
    }
    Ok(None)
}
