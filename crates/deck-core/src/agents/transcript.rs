//! Active-branch journal transcripts, with a live tail.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::markup::{Segment, bracket_note, segments};
use super::tail::{self, LineTail, cap_bytes, from_epoch_ms, line_type, one_line};
use super::{ImageRef, TranscriptItem};
use crate::secret_chips::SecretChips;
use crate::status::lock;

const MAX_TOOL_RESULT: usize = 16 * 1024;
const MAX_THINKING: usize = 64 * 1024;
const MAX_ARGS: usize = 4 * 1024;
const MAX_ARG_LEAF: usize = 16 * 1024;
const MAX_ARGS_VALUE: usize = 64 * 1024;
const MAX_DETAILS: usize = 32 * 1024;
/// `read_blob` decodes images up to this size …
const MAX_BLOB: u64 = 20 * 1024 * 1024;
/// … and skips lines longer than 20 MiB of base64 (4/3 expansion) plus envelope.
const MAX_BLOB_LINE: usize = (MAX_BLOB as usize / 3 + 1) * 4 + 64 * 1024;
/// omp's marker for an image kept in its content-addressed blob store.
const BLOB_REF: &str = "blob:sha256:";
/// `read_blob` keeps the image index of this many transcripts (the latest read).
const MAX_BLOB_INDEXES: usize = 8;
/// Read buffer of an index scan (a long session is hundreds of MiB).
const SCAN_BUF: usize = 256 * 1024;
const MAX_TEXT: usize = 256 * 1024;
const MAX_NOTICE: usize = 16 * 1024;
const MAX_SUMMARY: usize = 64 * 1024;
/// A `message` line states its role within this many leading bytes.
const ROLE_PEEK: usize = 600;
const POLL: Duration = Duration::from_millis(500);

#[derive(Deserialize)]
struct MessageEntry {
    message: Message,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum MessageRole {
    User,
    Assistant,
    ToolResult,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Message {
    role: MessageRole,
    content: Option<Content>,
    #[serde(default, rename = "richText")]
    chips: SecretChips,
    attribution: Option<String>,
    timestamp: Option<f64>,
    provider: Option<String>,
    model: Option<String>,
    #[serde(rename = "stopReason")]
    stop_reason: Option<String>,
    #[serde(rename = "errorMessage")]
    error_message: Option<String>,
    #[serde(rename = "toolCallId")]
    tool_call_id: Option<String>,
    #[serde(rename = "toolName")]
    tool_name: Option<String>,
    #[serde(rename = "isError")]
    is_error: Option<bool>,
    details: Option<Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Parts(Vec<Part>),
}

#[derive(Deserialize)]
struct Part {
    #[serde(rename = "type")]
    kind: Option<String>,
    text: Option<String>,
    thinking: Option<String>,
    id: Option<String>,
    name: Option<String>,
    arguments: Option<Value>,
    intent: Option<String>,
    data: Option<String>,
    #[serde(rename = "mimeType")]
    mime_type: Option<String>,
}

#[derive(Deserialize)]
struct CustomMessage {
    #[serde(rename = "customType")]
    custom_type: Option<String>,
    content: Option<Content>,
    display: Option<bool>,
}

#[derive(Deserialize)]
struct Compaction {
    summary: Option<String>,
    #[serde(rename = "tokensBefore")]
    tokens_before: Option<f64>,
    #[serde(rename = "tokensAfter")]
    tokens_after: Option<f64>,
}

#[derive(Deserialize)]
struct ModelChange {
    model: Option<String>,
}

#[derive(Deserialize)]
struct CustomLine {
    data: Option<ExitData>,
}

#[derive(Deserialize)]
struct ExitData {
    reason: Option<String>,
    kind: Option<String>,
}

fn parse<'a, T: Deserialize<'a>>(line: &'a [u8], what: &str) -> Option<T> {
    match serde_json::from_slice(line) {
        Ok(v) => Some(v),
        Err(e) => {
            log::debug!(
                "agents: skipping malformed {what} line ({} bytes): {e}",
                line.len()
            );
            None
        }
    }
}

fn text_of(content: Option<Content>, sep: &str) -> String {
    match content {
        Some(Content::Text(t)) => t,
        Some(Content::Parts(parts)) => parts
            .into_iter()
            .filter_map(|p| match p.kind.as_deref() {
                Some("text") => p.text,
                Some("image") => Some("[image]".to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(sep),
        None => String::new(),
    }
}

fn count(v: Option<f64>) -> Option<u64> {
    v.filter(|v| v.is_finite() && *v >= 0.0).map(|v| v as u64)
}

/// A tool result's details within [`MAX_DETAILS`]. An edit gives up its copies of the whole file
/// first and then its diffs, so that the files it changed stay known.
fn bounded_details(mut details: Value) -> Option<Value> {
    fn without(details: &mut Value, keys: &[&str]) {
        let Value::Object(top) = details else { return };
        for key in keys {
            top.remove(*key);
        }
        if let Some(Value::Array(files)) = top.get_mut("perFileResults") {
            files.iter_mut().for_each(|file| without(file, keys));
        }
    }
    let fits = |d: &Value| serde_json::to_vec(d).is_ok_and(|b| b.len() <= MAX_DETAILS);
    without(&mut details, &["oldText", "newText"]);
    if !fits(&details) {
        without(&mut details, &["diff"]);
        if !fits(&details) {
            return None;
        }
    }
    Some(details)
}

/// Cuts every string leaf to [`MAX_ARG_LEAF`] bytes (`…` appended); `None` when the result is
/// still over [`MAX_ARGS_VALUE`] serialized.
fn structured_args(mut args: Value) -> Option<Value> {
    fn cut(v: &mut Value) {
        match v {
            Value::String(s) if s.len() > MAX_ARG_LEAF => {
                s.truncate(s.floor_char_boundary(MAX_ARG_LEAF));
                s.push('…');
                s.shrink_to_fit();
            }
            Value::Array(a) => a.iter_mut().for_each(cut),
            Value::Object(o) => o.values_mut().for_each(cut),
            _ => {}
        }
    }
    cut(&mut args);
    serde_json::to_vec(&args)
        .is_ok_and(|b| b.len() <= MAX_ARGS_VALUE)
        .then_some(args)
}

/// Stable id of an image: first 16 hex digits of SHA-256 over its `data` string.
fn blob_id(data: &str) -> String {
    use std::fmt::Write;
    Sha256::digest(data.as_bytes())
        .iter()
        .take(8)
        .fold(String::with_capacity(16), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Decoded size of standard base64 `data` (padding aware).
fn decoded_len(data: &str) -> u64 {
    let pad = data.bytes().rev().take_while(|b| *b == b'=').count();
    (data.len() as u64 / 4 * 3).saturating_sub(pad as u64)
}

fn image_ref(p: &Part) -> Option<ImageRef> {
    if p.kind.as_deref() != Some("image") {
        return None;
    }
    let data = p.data.as_deref()?;
    Some(ImageRef {
        blob: blob_id(data),
        mime: p
            .mime_type
            .clone()
            .unwrap_or_else(|| "application/octet-stream".into()),
        bytes: if data.starts_with(BLOB_REF) {
            0
        } else {
            decoded_len(data)
        },
    })
}

fn images_of(content: Option<&Content>) -> Vec<ImageRef> {
    match content {
        Some(Content::Parts(parts)) => parts.iter().filter_map(image_ref).collect(),
        _ => Vec::new(),
    }
}

/// Where a transcript's images are: blob id → byte offset of the line holding it. Built on the
/// first lookup and extended as the file grows, so an image late in a long session costs one
/// seek instead of a scan of everything before it.
#[derive(Default)]
struct BlobIndex {
    /// Offset of the first byte not indexed yet (always a line start).
    scanned: u64,
    lines: HashMap<String, u64>,
}

impl BlobIndex {
    /// Indexes what `file` gained since the last call. A last line without its newline is
    /// indexed but read again next time: omp may still be writing it.
    fn extend(&mut self, file: &mut File) -> io::Result<()> {
        file.seek(SeekFrom::Start(self.scanned))?;
        let mut reader = BufReader::with_capacity(SCAN_BUF, file);
        let mut line = Vec::new();
        loop {
            let (read, ended) = read_capped_line(&mut reader, &mut line, MAX_BLOB_LINE)?;
            if read == 0 {
                return Ok(());
            }
            for part in image_parts(&line).iter().flatten() {
                if let Some(data) = image_data(part) {
                    self.lines.entry(blob_id(data)).or_insert(self.scanned);
                }
            }
            if !ended {
                return Ok(());
            }
            self.scanned += read;
        }
    }
}

/// Indexes of the transcripts read most recently, latest first.
static BLOB_INDEXES: Mutex<Vec<(PathBuf, Arc<Mutex<BlobIndex>>)>> = Mutex::new(Vec::new());

/// The index of `transcript`; lookups in one transcript share it (and wait for each other),
/// other transcripts are not held up.
fn blob_index(transcript: &Path) -> Arc<Mutex<BlobIndex>> {
    let mut all = lock(&BLOB_INDEXES);
    let at = match all.iter().position(|(p, _)| p == transcript) {
        Some(at) => at,
        None => {
            all.truncate(MAX_BLOB_INDEXES - 1);
            all.push((transcript.to_path_buf(), Arc::default()));
            all.len() - 1
        }
    };
    all[..=at].rotate_right(1);
    Arc::clone(&all[0].1)
}

/// The content parts of a transcript line that may hold an image; `None` for any other line,
/// a truncated tail or a malformed one.
fn image_parts(line: &[u8]) -> Option<Vec<Value>> {
    memchr::memmem::find(line, b"\"image\"")?;
    let mut v: Value = serde_json::from_slice(line).ok()?;
    let content = match v.pointer_mut("/message/content") {
        Some(c) => c.take(),
        None => v.get_mut("content")?.take(),
    };
    match content {
        Value::Array(parts) => Some(parts),
        _ => None,
    }
}

/// The `data` of an image part: its base64, or omp's blob-store reference.
fn image_data(part: &Value) -> Option<&str> {
    if part.get("type").and_then(Value::as_str) != Some("image") {
        return None;
    }
    part.get("data").and_then(Value::as_str)
}

/// The `(mime, data)` of image `blob` on the line at offset `at`; `None` when that line does
/// not hold it (the file changed under the index).
fn image_at(file: &mut File, at: u64, blob: &str) -> io::Result<Option<(String, String)>> {
    file.seek(SeekFrom::Start(at))?;
    let mut line = Vec::new();
    read_capped_line(&mut BufReader::new(file), &mut line, MAX_BLOB_LINE)?;
    Ok(image_parts(&line)
        .into_iter()
        .flatten()
        .find_map(|mut part| {
            if image_data(&part).is_none_or(|data| blob_id(data) != blob) {
                return None;
            }
            let mime = part
                .get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or("application/octet-stream")
                .to_owned();
            match part.get_mut("data").map(Value::take) {
                Some(Value::String(data)) => Some((mime, data)),
                _ => None,
            }
        }))
}

/// Finds image `blob` through the transcript's index: `(mime, data)`.
fn locate_blob(transcript: &Path, blob: &str) -> io::Result<Option<(String, String)>> {
    let mut file = File::open(transcript)?;
    let index = blob_index(transcript);
    let mut index = lock(&index);
    let mut rebuilt = false;
    loop {
        if file.metadata()?.len() < index.scanned {
            *index = BlobIndex::default();
        }
        rebuilt |= index.scanned == 0;
        index.extend(&mut file)?;
        let found = match index.lines.get(blob) {
            Some(&at) => image_at(&mut file, at, blob)?,
            None => None,
        };
        if found.is_some() || rebuilt {
            return Ok(found);
        }
        // Not where (or what) the index says: the file was rewritten under the same name.
        *index = BlobIndex::default();
    }
}

/// Finds the image `blob` in `transcript` and decodes it: `(mime, bytes)`.
///
/// The whole transcript is searched, whatever its size: the first lookup indexes its images
/// line by line (lines over 28 MiB are skipped unparsed), later ones only read what was
/// appended since. An image whose decoded size exceeds `max_bytes` (itself capped at 20 MiB)
/// yields `None`. A truncated last line is tolerated. Images omp externalized to its blob
/// store (`<agent dir>/blobs/<sha256>`) are read from there, found by walking up to the
/// `sessions` directory the transcript lives under.
pub fn read_blob(
    transcript: &Path,
    blob: &str,
    max_bytes: u64,
) -> io::Result<Option<(String, Vec<u8>)>> {
    use base64::Engine;
    let max = max_bytes.min(MAX_BLOB);
    let Some((mime, data)) = locate_blob(transcript, blob)? else {
        return Ok(None);
    };
    if let Some(hash) = data.strip_prefix(BLOB_REF) {
        return read_external(transcript, hash, max).map(|b| b.map(|b| (mime, b)));
    }
    if decoded_len(&data) > max {
        return Ok(None);
    }
    Ok(base64::engine::general_purpose::STANDARD
        .decode(&data)
        .ok()
        .map(|b| (mime, b)))
}

/// Reads one line into `buf` (without its `\n`); a line over `cap` bytes is consumed but left
/// empty. Returns the bytes consumed (0 at end of input) and whether a `\n` ended the line.
fn read_capped_line(
    r: &mut impl BufRead,
    buf: &mut Vec<u8>,
    cap: usize,
) -> io::Result<(u64, bool)> {
    buf.clear();
    let mut read = 0;
    let mut over = false;
    loop {
        let chunk = r.fill_buf()?;
        if chunk.is_empty() {
            return Ok((read, false));
        }
        let (take, done) = match memchr::memchr(b'\n', chunk) {
            Some(i) => (i, true),
            None => (chunk.len(), false),
        };
        if !over {
            if buf.len() + take > cap {
                over = true;
                buf.clear();
            } else {
                buf.extend_from_slice(&chunk[..take]);
            }
        }
        let used = take + usize::from(done);
        r.consume(used);
        read += used as u64;
        if done {
            return Ok((read, true));
        }
    }
}

/// Unflattened text for one selected tree entry, or the first user prompt when `entry`
/// is absent. Read on demand without constructing another session tree. Never include
/// reasoning, tool arguments/results, arbitrary custom messages or image data.
pub fn read_prose(
    path: &Path,
    entry: Option<&str>,
    limit: usize,
) -> io::Result<Option<(String, bool)>> {
    if entry == Some("") {
        return Ok(None);
    }
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut reader = BufReader::with_capacity(SCAN_BUF, file.take(len));
    let mut buf = Vec::new();
    // The id can also occur in a parent pointer or a tool payload. The quick
    // rejection is never enough to select an entry: verify the top-level header.
    let needle = memchr::memmem::Finder::new(entry.unwrap_or("\"user\"").as_bytes());
    while read_capped_line(&mut reader, &mut buf, 8 * 1024 * 1024)?.0 != 0 {
        if needle.find(&buf).is_none() && memchr::memmem::find(&buf, b"\\u").is_none() {
            continue;
        }
        let Ok(header) = serde_json::from_slice::<EntryHeader<'_>>(&buf) else {
            continue;
        };
        if let Some(id) = entry
            && header.id.is_none_or(|s| s.0 != id)
        {
            continue;
        }
        let text = match header.kind.as_ref().map(|k| k.0.as_ref()) {
            Some("message") => {
                let Ok(m) = serde_json::from_slice::<MessageEntry>(&buf) else {
                    continue;
                };
                match m.message.role {
                    MessageRole::User => m.message.chips.label(text_of(m.message.content, "\n")),
                    MessageRole::Assistant if entry.is_some() => text_of(m.message.content, "\n"),
                    _ if entry.is_some() => return Ok(None),
                    _ => continue,
                }
            }
            Some("branch_summary" | "compaction") if entry.is_some() => {
                let Ok(m) = serde_json::from_slice::<BranchSummaryLine>(&buf) else {
                    continue;
                };
                m.summary.unwrap_or_default()
            }
            _ if entry.is_some() => return Ok(None),
            _ => continue,
        };
        if !text.trim().is_empty() {
            return Ok(Some(cap_bytes(text, limit)));
        }
        if entry.is_some() {
            break;
        }
    }
    Ok(None)
}

/// An externalized image: `<agent dir>/blobs/<hash>` beside the `sessions` ancestor.
fn read_external(transcript: &Path, hash: &str, max: u64) -> io::Result<Option<Vec<u8>>> {
    // omp only accepts canonical 64-hex hashes; anything else could escape the blob dir.
    if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Ok(None);
    }
    let Some(agent_dir) = transcript
        .ancestors()
        .find(|a| a.file_name().is_some_and(|n| n == "sessions"))
        .and_then(Path::parent)
    else {
        return Ok(None);
    };
    let path = agent_dir.join("blobs").join(hash);
    let file = match File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= max).then_some(bytes))
}

fn call_summary(args: &Value) -> String {
    ["command", "path", "pattern", "query", "url", "file", "i"]
        .iter()
        .filter_map(|k| args.get(k).and_then(Value::as_str))
        .find(|s| !s.trim().is_empty())
        .map(|s| one_line(s, 200))
        .unwrap_or_default()
}

/// Splits `text` around its `<irc>` blocks: each becomes a [`TranscriptItem::Irc`] (a bracketed
/// note line just before it rides along as its note), every other stretch goes through `other`.
fn push_split_irc(
    text: String,
    out: &mut Vec<TranscriptItem>,
    other: impl Fn(String) -> TranscriptItem,
) {
    let segs = segments(&text);
    if !segs
        .iter()
        .any(|s| matches!(s, Segment::Tagged(t) if t.name == "irc"))
    {
        out.push(other(text));
        return;
    }
    // `note`: a bracketed-note text segment waiting to see whether a block follows it.
    let mut note: Option<&str> = None;
    let mut rest = String::new();
    let flush = |rest: &mut String, out: &mut Vec<TranscriptItem>| {
        let t = rest.trim();
        if !t.is_empty() {
            out.push(other(t.to_owned()));
        }
        rest.clear();
    };
    for seg in &segs {
        let irc = match seg {
            Segment::Tagged(t) if t.name == "irc" => t,
            seg => {
                rest.extend(note.take());
                match seg {
                    Segment::Text(s) if bracket_note(s).is_some() => note = Some(s),
                    Segment::Text(s) => rest.push_str(s),
                    Segment::Tagged(t) => {
                        rest.push_str(t.raw);
                        rest.push('\n');
                    }
                }
                continue;
            }
        };
        flush(&mut rest, out);
        let (agent, body, annotation) = match irc.attr("agent") {
            Some(a) => (Some(a.to_owned()), irc.body, None),
            None => incoming_line(irc.body),
        };
        let note = match (note.take().and_then(bracket_note), annotation) {
            (Some(before), Some(after)) => Some(format!("{before} · {after}")),
            (before, after) => before.or(after).map(str::to_owned),
        };
        out.push(TranscriptItem::Irc {
            from: irc.attr("from").map(str::to_owned),
            agent,
            text: body.trim().to_owned(),
            note,
        });
    }
    rest.extend(note);
    flush(&mut rest, out);
}

/// An `irc:incoming` body opens with "Incoming IRC message from agent `X`:"; that line becomes
/// the agent.
fn incoming_line(body: &str) -> (Option<String>, &str, Option<&str>) {
    let body = body.trim_start();
    let (first, rest) = body.split_once('\n').unwrap_or((body, ""));
    let Some((agent, suffix)) = first
        .trim()
        .strip_prefix("Incoming IRC message from agent `")
        .and_then(|s| s.split_once('`'))
        .filter(|(agent, _)| !agent.is_empty())
    else {
        return (None, body, None);
    };
    let annotation = match suffix {
        ":" => None,
        "" => {
            let (line, tail) = rest.split_once('\n').unwrap_or((rest, ""));
            if let Some(note) = progress_note(line.trim()) {
                return (Some(agent.to_owned()), tail, Some(note));
            }
            return (None, body, None);
        }
        other => match progress_note(other.trim_start()) {
            Some(note) => Some(note),
            None => return (None, body, None),
        },
    };
    (Some(agent.to_owned()), rest, annotation)
}

fn progress_note(s: &str) -> Option<&str> {
    s.strip_prefix('(')?
        .strip_suffix("):")
        .filter(|note| note.starts_with("progress;"))
}

/// What the tree preview shows for one line: like [`map_line`], but for the tree's needs —
/// hidden entries become visible as notices instead of vanishing. The subagent transcript
/// behaviour of `map_line` itself is unchanged (hidden custom messages stay hidden there).
/// `custom_message` regardless of `display` → `Notice { kind: customType, text }` (advisor:
/// its qualifier + note text); `developer` and `custom`-role messages → `Notice`;
/// `branch_summary` → `Notice { kind: "branch_summary" }`; `compaction` → `Compaction`.
/// Assistant text/thinking/tool calls/error map exactly as in the transcript.
pub fn entry_items(line: &[u8]) -> Vec<TranscriptItem> {
    let mut out = Vec::new();
    map_entry(line, &mut out);
    out
}

/// Maps one transcript line to zero or more items; unknown/hidden/malformed lines add nothing.
fn map_line(line: &[u8], out: &mut Vec<TranscriptItem>) {
    match line_type(line) {
        Some("message") => map_message(line, out),
        Some("custom_message") => {
            let Some(m) = parse::<CustomMessage>(line, "custom_message") else {
                return;
            };
            if m.display != Some(true) {
                return;
            }
            let text = cap_bytes(text_of(m.content, "\n"), MAX_NOTICE).0;
            let kind = m.custom_type.unwrap_or_else(|| "message".into());
            if kind.starts_with("irc") {
                push_split_irc(text, out, |text| TranscriptItem::Notice {
                    kind: kind.clone(),
                    text,
                });
            } else {
                out.push(TranscriptItem::Notice { kind, text });
            }
        }
        Some("compaction") => {
            if let Some(c) = parse::<Compaction>(line, "compaction") {
                out.push(TranscriptItem::Compaction {
                    tokens_before: count(c.tokens_before),
                    tokens_after: count(c.tokens_after),
                    summary: cap_bytes(c.summary.unwrap_or_default(), MAX_SUMMARY).0,
                });
            }
        }
        Some("model_change") => {
            if let Some(model) = parse::<ModelChange>(line, "model_change").and_then(|m| m.model) {
                out.push(TranscriptItem::ModelChange { model });
            }
        }
        Some("custom") => {
            if tail::simple_str(line, "customType", 120) != Some("session_exit") {
                return;
            }
            let data = parse::<CustomLine>(line, "session_exit").and_then(|c| c.data);
            let reason = match data {
                Some(ExitData {
                    reason: Some(r),
                    kind: Some(k),
                }) => format!("{r} ({k})"),
                Some(ExitData {
                    reason: Some(r), ..
                }) => r,
                _ => "exit".to_owned(),
            };
            out.push(TranscriptItem::Exit { reason });
        }
        _ => {}
    }
}

/// Tree-preview variant of [`map_line`]: every entry kind yields what the preview pane shows,
/// WITHOUT adding `TranscriptItem` variants.
fn map_entry(line: &[u8], out: &mut Vec<TranscriptItem>) {
    match line_type(line) {
        Some("message") => map_entry_message(line, out),
        Some("custom_message") => {
            let Some(m) = parse::<CustomMessage>(line, "custom_message") else {
                return;
            };
            let kind = m.custom_type.clone().unwrap_or_else(|| "message".into());
            let text = if kind == "advisor" {
                advisor_entry_text(line)
            } else {
                cap_bytes(text_of(m.content, "\n"), MAX_NOTICE).0
            };
            if kind.starts_with("irc") {
                push_split_irc(text, out, |text| TranscriptItem::Notice {
                    kind: kind.clone(),
                    text,
                });
            } else {
                out.push(TranscriptItem::Notice { kind, text });
            }
        }
        Some("branch_summary") => {
            let summary = parse_branch_summary(line);
            out.push(TranscriptItem::Notice {
                kind: "branch_summary".to_owned(),
                text: summary,
            });
        }
        Some("compaction") => {
            if let Some(c) = parse::<Compaction>(line, "compaction") {
                out.push(TranscriptItem::Compaction {
                    tokens_before: count(c.tokens_before),
                    tokens_after: count(c.tokens_after),
                    summary: cap_bytes(c.summary.unwrap_or_default(), MAX_SUMMARY).0,
                });
            }
        }
        // Model/thinking/label/settings and everything else: the UI shows the row text.
        _ => {}
    }
}

/// `branch_summary` entry's `summary` string.
#[derive(Deserialize)]
struct BranchSummaryLine {
    summary: Option<String>,
}

fn parse_branch_summary(line: &[u8]) -> String {
    parse::<BranchSummaryLine>(line, "branch_summary")
        .and_then(|b| b.summary)
        .map(|s| cap_bytes(s, MAX_SUMMARY).0)
        .unwrap_or_default()
}

/// Advisor note text for a tree preview: the qualifier + note bodies omp's tree row shows.
fn advisor_entry_text(line: &[u8]) -> String {
    #[derive(Deserialize)]
    struct Details {
        #[serde(default)]
        notes: Vec<AdvisorNote>,
    }
    #[derive(Deserialize)]
    struct AdvisorNote {
        note: Option<String>,
        advisor: Option<String>,
        severity: Option<String>,
    }
    let details: Option<Details> = serde_json::from_slice::<Value>(line)
        .ok()
        .and_then(|v| v.get("details").cloned())
        .and_then(|d| serde_json::from_value(d).ok());
    let notes = details.map(|d| d.notes).unwrap_or_default();
    let mut texts = Vec::new();
    let mut advisors: Vec<String> = Vec::new();
    let mut severities: Vec<String> = Vec::new();
    for n in notes {
        if let Some(t) = n.note {
            texts.push(t);
        }
        if let Some(a) = n.advisor
            && !a.is_empty()
            && a != "default"
            && !advisors.contains(&a)
        {
            advisors.push(a);
        }
        if let Some(s) = n.severity
            && !s.is_empty()
            && !severities.contains(&s)
        {
            severities.push(s);
        }
    }
    let qualifier = advisors
        .into_iter()
        .chain(severities)
        .collect::<Vec<_>>()
        .join(", ");
    let body = texts.join(" ");
    let text = if qualifier.is_empty() {
        body
    } else if body.is_empty() {
        qualifier.clone()
    } else {
        format!("{qualifier}: {body}")
    };
    cap_bytes(text, MAX_NOTICE).0
}

/// Tree-preview message mapping: user/assistant/toolResult exactly as the transcript mapper;
/// `developer` and `custom`-role messages become `Notice` instead of staying hidden.
fn map_entry_message(line: &[u8], out: &mut Vec<TranscriptItem>) {
    let head = &line[..line.len().min(ROLE_PEEK)];
    let has = |role: &[u8]| memchr::memmem::find(head, role).is_some();
    if has(b"\"role\":\"developer\"") || has(b"\"role\":\"custom\"") {
        let parsed: Option<MessageEntry> = parse(line, "developer/custom");
        let Some(entry) = parsed else { return };
        let role = entry_role(line);
        let kind = role.unwrap_or_else(|| "developer".to_owned());
        let text = cap_bytes(text_of(entry.message.content, "\n"), MAX_NOTICE).0;
        out.push(TranscriptItem::Notice { kind, text });
        return;
    }
    map_message(line, out);
}

/// The `role` string of a `message` line (ids/roles never need unescaping).
fn entry_role(line: &[u8]) -> Option<String> {
    tail::simple_str(line, "role", ROLE_PEEK.min(line.len())).map(str::to_owned)
}

fn map_message(line: &[u8], out: &mut Vec<TranscriptItem>) {
    let head = &line[..line.len().min(ROLE_PEEK)];
    let has = |role: &[u8]| memchr::memmem::find(head, role).is_some();
    // The peek only skips hidden bookkeeping. A nested role (e.g. tool details) must
    // never turn a user message or tool output into an assistant reply.
    if !has(b"\"role\":\"assistant\"")
        && !has(b"\"role\":\"toolResult\"")
        && !has(b"\"role\":\"user\"")
    {
        return;
    }
    let Some(entry) = parse::<MessageEntry>(line, "message") else {
        return;
    };
    let m = entry.message;
    let at = m.timestamp.and_then(from_epoch_ms);
    match m.role {
        MessageRole::Other => {}
        MessageRole::User => {
            let from_agent = m.attribution.as_deref() == Some("agent");
            // Attachments ride on the first item the message yields.
            let images = Cell::new(images_of(m.content.as_ref()));
            push_split_irc(
                cap_bytes(m.chips.label(text_of(m.content, "\n")), MAX_TEXT).0,
                out,
                |text| TranscriptItem::User {
                    text,
                    from_agent,
                    at,
                    images: images.take(),
                },
            );
        }
        MessageRole::ToolResult => {
            let images = images_of(m.content.as_ref());
            let (text, truncated) = cap_bytes(text_of(m.content, "\n"), MAX_TOOL_RESULT);
            let details = m.details.and_then(bounded_details);
            out.push(TranscriptItem::ToolResult {
                call_id: m.tool_call_id.unwrap_or_default(),
                name: m.tool_name.unwrap_or_default(),
                text,
                is_error: m.is_error == Some(true),
                truncated,
                details,
                images,
            });
        }
        MessageRole::Assistant => {
            let model = match (&m.provider, &m.model) {
                (Some(p), Some(id)) => Some(format!("{p}/{id}")),
                (None, Some(id)) => Some(id.clone()),
                _ => None,
            };
            match m.content {
                Some(Content::Text(text)) => out.push(TranscriptItem::Assistant {
                    text: cap_bytes(text, MAX_TEXT).0,
                    model: model.clone(),
                    at,
                }),
                Some(Content::Parts(parts)) => {
                    for p in parts {
                        match p.kind.as_deref() {
                            Some("thinking") => {
                                if let Some(t) = p.thinking.filter(|t| !t.trim().is_empty()) {
                                    out.push(TranscriptItem::Thinking {
                                        text: cap_bytes(t, MAX_THINKING).0,
                                    });
                                }
                            }
                            Some("text") => {
                                if let Some(t) = p.text.filter(|t| !t.trim().is_empty()) {
                                    out.push(TranscriptItem::Assistant {
                                        text: cap_bytes(t, MAX_TEXT).0,
                                        model: model.clone(),
                                        at,
                                    });
                                }
                            }
                            Some("toolCall") => {
                                let args = p.arguments.unwrap_or(Value::Null);
                                let pretty =
                                    serde_json::to_string_pretty(&args).unwrap_or_default();
                                out.push(TranscriptItem::ToolCall {
                                    call_id: p.id.unwrap_or_default(),
                                    name: p.name.unwrap_or_default(),
                                    intent: p.intent.filter(|i| !i.trim().is_empty()),
                                    summary: call_summary(&args),
                                    args: cap_bytes(pretty, MAX_ARGS).0,
                                    args_value: structured_args(args),
                                });
                            }
                            _ => {}
                        }
                    }
                }
                None => {}
            }
            let failed = match m.stop_reason.as_deref() {
                Some("error") => Some("error"),
                Some("aborted") => Some("aborted"),
                _ => None,
            };
            if let Some(default) = failed {
                out.push(TranscriptItem::Error {
                    message: m
                        .error_message
                        .map_or_else(|| default.to_owned(), |e| cap_bytes(e, MAX_NOTICE).0),
                });
            }
        }
    }
}

/// The live leaf as of the last entry `tail`, or as of the whole file when `tail` is absent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeafAnchor {
    pub leaf: Option<String>,
    pub tail: Option<String>,
}

// Visit top-level metadata only; serde skips the message and other fields without materialising
// them. The newtype borrows ordinary strings and also accepts escaped ones without guessing.
#[derive(Deserialize)]
struct EntryId<'a>(#[serde(borrow)] Cow<'a, str>);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EntryHeader<'a> {
    #[serde(borrow)]
    id: Option<EntryId<'a>>,
    #[serde(borrow)]
    parent_id: Option<EntryId<'a>>,
    #[serde(borrow, default, deserialize_with = "present_leaf")]
    active_leaf_id: Option<Option<EntryId<'a>>>,
    #[serde(rename = "type", borrow)]
    kind: Option<EntryId<'a>>,
}

fn present_leaf<'de: 'a, 'a, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<EntryId<'a>>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

#[derive(Default)]
struct Journal {
    entries: Vec<Entry>,
    ids: HashMap<Box<str>, usize>,
    waiting_for_parent: HashMap<Box<str>, Vec<usize>>,
    last_self: Option<usize>,
}

struct Entry {
    parent: Option<usize>,
    effect: LeafEffect,
    offset: u64,
    /// Bytes including the newline; 0 for a line that exceeds the rendering cap.
    len: usize,
}

enum LeafEffect {
    Own,
    Empty,
    Other(Box<str>),
}

impl Journal {
    fn add(&mut self, header: EntryHeader<'_>, offset: u64, len: usize) {
        let Some(EntryId(id)) = header.id else { return };
        // The session header may carry a session UUID, not a journal entry id.
        if id.is_empty()
            || header
                .kind
                .is_none_or(|k| k.0 == "session" || k.0 == "title")
            || self.ids.contains_key(id.as_ref())
        {
            return;
        }
        let index = self.entries.len();
        let parent = header.parent_id.filter(|p| p.0 != id);
        let parent_index = parent
            .as_ref()
            .and_then(|p| self.ids.get(p.0.as_ref()).copied());
        if let (Some(EntryId(parent)), None) = (parent, parent_index) {
            self.waiting_for_parent
                .entry(parent.into_owned().into_boxed_str())
                .or_default()
                .push(index);
        }
        let effect = match header.active_leaf_id {
            Some(None) => LeafEffect::Empty,
            Some(Some(EntryId(leaf))) if leaf != id => {
                LeafEffect::Other(leaf.into_owned().into_boxed_str())
            }
            _ => {
                self.last_self = Some(index);
                LeafEffect::Own
            }
        };
        self.entries.push(Entry {
            parent: parent_index,
            effect,
            offset,
            len,
        });
        if let Some(children) = self.waiting_for_parent.remove(id.as_ref()) {
            for child in children {
                // A malformed cyclic chain is rooted rather than looping forever.
                let mut ancestor = Some(index);
                while let Some(i) = ancestor {
                    if i == child {
                        break;
                    }
                    ancestor = self.entries[i].parent;
                }
                if ancestor.is_none() {
                    self.entries[child].parent = Some(index);
                }
            }
        }
        self.ids.insert(id.into_owned().into_boxed_str(), index);
    }

    fn leaf(&self) -> Option<usize> {
        let (index, entry) = self.entries.iter().enumerate().next_back()?;
        match &entry.effect {
            LeafEffect::Own => Some(index),
            LeafEffect::Empty => None,
            LeafEffect::Other(id) => self.ids.get(id.as_ref()).copied().or(self.last_self),
        }
    }

    fn fold(&self, start: usize, mut leaf: Option<usize>) -> Option<usize> {
        for (index, entry) in self.entries.iter().enumerate().skip(start) {
            leaf = match &entry.effect {
                LeafEffect::Own => Some(index),
                LeafEffect::Empty => None,
                // An unreadable or missing target cannot replace the last known leaf.
                LeafEffect::Other(id) => self.ids.get(id.as_ref()).copied().or(leaf),
            };
        }
        leaf
    }
}

#[derive(Default)]
struct Anchors {
    latest: Option<LeafAnchor>,
    pending: bool,
}

impl Anchors {
    fn set(&mut self, anchor: LeafAnchor) -> bool {
        // An unpinned navigate reply is a new event even if it names the same leaf.
        if anchor.tail.is_some() && self.latest.as_ref() == Some(&anchor) {
            return false;
        }
        self.replace(anchor);
        true
    }

    fn replace(&mut self, anchor: LeafAnchor) {
        self.latest = Some(anchor);
        self.pending = true;
    }

    fn pending(&self) -> Option<&LeafAnchor> {
        self.latest.as_ref().filter(|_| self.pending)
    }
}

/// What was rendered of the active path: its newest entries, back to `first`.
#[derive(Clone, Copy)]
struct Rendered {
    /// The oldest rendered entry; `None` until an entry was rendered.
    first: Option<usize>,
    /// The next older entry of the path, not rendered yet; `None` at the path's first entry.
    next: Option<usize>,
    leaf: usize,
    /// Items the entries from `first` to `leaf` produced.
    items: usize,
}

/// What a [`TranscriptReader::refresh`] found.
#[derive(Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TranscriptUpdate {
    /// The path changed (or the file was replaced or shrank): `items` replace the previous list.
    pub reset: bool,
    /// Items from the active path, or just its newly appended suffix when not resetting.
    pub items: Vec<TranscriptItem>,
    /// Older items that go in front of the list: a reader with a window was asked for more
    /// ([`TranscriptReader::set_window`]). Empty when resetting.
    pub earlier: Vec<TranscriptItem>,
}

/// Entries a tail preview rendered (file offsets, oldest first) and the items they produced.
struct Adopt {
    offsets: Vec<u64>,
    items: usize,
}

/// Reads the lines of journal entries from the open transcript.
struct Spans {
    file: File,
    line: Vec<u8>,
    pos: Option<u64>,
}

impl Spans {
    fn map(&mut self, entry: &Entry, out: &mut Vec<TranscriptItem>) {
        if entry.len == 0 {
            return;
        }
        self.line.resize(entry.len, 0);
        let read = if self.pos == Some(entry.offset) {
            self.file.read_exact(&mut self.line)
        } else {
            self.file
                .seek(SeekFrom::Start(entry.offset))
                .and_then(|_| self.file.read_exact(&mut self.line))
        };
        match read {
            Ok(()) => {
                self.pos = Some(entry.offset + entry.len as u64);
                map_line(&self.line, out);
            }
            Err(e) => {
                self.pos = None;
                log::debug!(
                    "agents: cannot read transcript entry at {}: {e}",
                    entry.offset
                );
            }
        }
    }
}

/// Synchronous incremental reader behind [`TranscriptWatcher`]. It indexes journal entries,
/// waits for a partial line's newline, and renders only the active path (or its new suffix);
/// with a window ([`TranscriptReader::set_window`]) only the path's newest items.
pub struct TranscriptReader {
    tail: LineTail,
    journal: Journal,
    /// Number of entries when we last reached EOF, or `None` during initial indexing.
    seen_entries: Option<usize>,
    leaf: Option<usize>,
    published: Option<Rendered>,
    reset_pending: bool,
    anchors: Anchors,
    /// Items to render from the end of the path; `usize::MAX`: the whole path.
    want: usize,
    /// A tail preview to continue from once the index is complete.
    adopt: Option<Adopt>,
}

impl TranscriptReader {
    pub fn new(path: PathBuf) -> Self {
        TranscriptReader {
            tail: LineTail::new(path),
            journal: Journal::default(),
            seen_entries: None,
            leaf: None,
            published: None,
            reset_pending: false,
            anchors: Anchors::default(),
            want: usize::MAX,
            adopt: None,
        }
    }

    /// Queue the live leaf for the next refresh, once its tail has been read.
    pub fn anchor(&mut self, anchor: LeafAnchor) {
        self.anchors.set(anchor);
    }

    /// Render only the newest `items` items of the active path (at least; whole entries are
    /// rendered). Raising it makes the next refresh report the missing older items as
    /// [`TranscriptUpdate::earlier`]; lowering it does not drop anything. `usize::MAX` (the
    /// default) renders the whole path.
    pub fn set_window(&mut self, items: usize) {
        self.want = items.max(1);
    }

    /// The items reported so far start at the first entry of the active path.
    pub fn at_start(&self) -> bool {
        self.published.is_none_or(|p| p.next.is_none())
    }

    pub fn refresh(&mut self) -> io::Result<TranscriptUpdate> {
        self.refresh_until(&|| false)
    }

    fn refresh_until(&mut self, cancelled: &dyn Fn() -> bool) -> io::Result<TranscriptUpdate> {
        check_cancelled(cancelled)?;
        let mut file = crate::platform::open_regular_file(self.tail.path())?;
        loop {
            check_cancelled(cancelled)?;
            let chunk = self.tail.poll_file(&mut file)?;
            if chunk.reset {
                self.journal = Journal::default();
                self.leaf = None;
                self.published = None;
                self.seen_entries = None;
                self.reset_pending = true;
                self.anchors = Anchors::default();
            }
            if let Some(span) = chunk.skipped {
                // Index a dropped line without buffering it, so descendants can still reach its
                // parent. The span reader and tail use this same open file, even across a rename.
                let header = file.seek(SeekFrom::Start(span.start)).and_then(|_| {
                    let reader = BufReader::with_capacity(
                        SCAN_BUF,
                        CancelRead {
                            inner: (&mut file).take(span.end - span.start),
                            cancelled,
                        },
                    );
                    let mut de = serde_json::Deserializer::from_reader(reader);
                    let header = EntryHeader::deserialize(&mut de)?;
                    de.end()?;
                    Ok(header)
                });
                if let Err(e) = check_cancelled(cancelled) {
                    self.tail.rewind(span.start);
                    return Err(e);
                }
                match header {
                    Ok(header) => self.journal.add(header, span.start, 0),
                    Err(e) => {
                        log::debug!("agents: skipping unreadable oversized transcript entry: {e}")
                    }
                }
            }
            let mut start = 0;
            for end in memchr::memchr_iter(b'\n', &chunk.data) {
                let line = &chunk.data[start..end];
                if !line.is_empty()
                    && let Some(header) = parse::<EntryHeader>(line, "transcript entry")
                {
                    let len = end + 1 - start;
                    self.journal.add(
                        header,
                        chunk.offset + start as u64,
                        if line.len() <= tail::MAX_LINE { len } else { 0 },
                    );
                }
                start = end + 1;
            }
            if !chunk.more {
                break;
            }
        }
        let entries = self.journal.entries.len();
        if self.seen_entries != Some(entries) {
            self.leaf = match self.seen_entries {
                Some(start) => self.journal.fold(start, self.leaf),
                None => self.journal.leaf(),
            };
            self.seen_entries = Some(entries);
        }
        self.apply_anchor();
        if let Some(adopt) = self.adopt.take()
            && !self.adopt_preview(&adopt)
        {
            // The preview was not the end of the real path: what was shown is replaced.
            self.reset_pending = true;
        }
        self.render(file, cancelled)
    }

    /// Continue from a tail preview: its entries must be a consecutive run of the indexed path.
    fn adopt_preview(&mut self, adopt: &Adopt) -> bool {
        if self.published.is_some() {
            return false;
        }
        let entries = &self.journal.entries;
        let mut run: Option<(usize, usize)> = None;
        for offset in &adopt.offsets {
            // Entries are indexed in file order.
            let Ok(i) = entries.binary_search_by_key(offset, |e| e.offset) else {
                return false;
            };
            run = match run {
                None => Some((i, i)),
                Some((first, last)) if entries[i].parent == Some(last) => Some((first, i)),
                Some(_) => return false,
            };
        }
        let Some((first, leaf)) = run else {
            return false;
        };
        self.published = Some(Rendered {
            first: Some(first),
            next: entries[first].parent,
            leaf,
            items: adopt.items,
        });
        true
    }

    /// A tail preview resolved every id it depends on inside the region it read.
    fn preview_resolved(&self) -> bool {
        let journal = &self.journal;
        let from = match &self.anchors.latest {
            Some(anchor) => {
                // Still pending: the anchor's tail is not in the region.
                if self.anchors.pending
                    || anchor
                        .leaf
                        .as_ref()
                        .is_some_and(|id| !journal.ids.contains_key(id.as_str()))
                {
                    return false;
                }
                match &anchor.tail {
                    Some(tail) => match journal.ids.get(tail.as_str()) {
                        Some(&index) => index + 1,
                        None => return false,
                    },
                    None => journal.entries.len(),
                }
            }
            None => journal.entries.len().saturating_sub(1),
        };
        journal.entries[from..].iter().all(|e| match &e.effect {
            LeafEffect::Other(id) => journal.ids.contains_key(id.as_ref()),
            LeafEffect::Own | LeafEffect::Empty => true,
        })
    }

    /// One-shot switcher preview. Never build a full-file index just to hover a
    /// session. If the tail cannot resolve a branch jump, show no reply.
    pub fn recent_reply(path: &Path) -> Option<(String, Option<String>)> {
        let mut reader = Self::new(path.to_owned());
        reader.set_window(32);
        reader.tail.seek_start_window(512 * 1024).ok()?;
        let partial = reader.tail.offset() != 0;
        let update = reader.refresh().ok()?;
        if partial && !reader.preview_resolved() {
            return None;
        }
        update.items.into_iter().rev().find_map(|item| match item {
            TranscriptItem::Assistant { text, model, .. } if !text.trim().is_empty() => {
                Some((text, model))
            }
            _ => None,
        })
    }

    /// The newest items of the transcript, read from the last `region` bytes of the file only.
    /// `None` when the region is the whole file (the reader itself is as fast), yields nothing,
    /// or cannot tell the active leaf.
    fn preview(
        path: &Path,
        region: u64,
        want: usize,
        anchor: Option<&LeafAnchor>,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<(Vec<TranscriptItem>, Adopt)> {
        let mut reader = TranscriptReader::new(path.to_path_buf());
        reader.set_window(want);
        reader.tail.seek_start_window(region).ok()?;
        if reader.tail.offset() == 0 {
            return None;
        }
        if let Some(anchor) = anchor {
            reader.anchors.replace(anchor.clone());
        }
        let update = reader.refresh_until(cancelled).ok()?;
        let rendered = reader.published?;
        if update.items.is_empty() || !reader.preview_resolved() {
            return None;
        }
        let entries = &reader.journal.entries;
        let mut offsets = Vec::new();
        let mut at = Some(rendered.leaf);
        while let Some(i) = at {
            offsets.push(entries[i].offset);
            at = entries[i].parent.filter(|_| Some(i) != rendered.first);
        }
        offsets.reverse();
        let adopt = Adopt {
            offsets,
            items: update.items.len(),
        };
        Some((update.items, adopt))
    }

    fn apply_anchor(&mut self) {
        let Some(anchor) = self.anchors.pending() else {
            return;
        };
        let start = if let Some(tail) = &anchor.tail {
            let Some(&index) = self.journal.ids.get(tail.as_str()) else {
                return;
            };
            index + 1
        } else {
            self.journal.entries.len()
        };
        let leaf = match &anchor.leaf {
            Some(id) => self.journal.ids.get(id.as_str()).copied().map(Some),
            None => Some(None),
        };
        self.anchors.pending = false;
        let Some(leaf) = leaf else { return };
        self.leaf = self.journal.fold(start, leaf);
    }

    fn render(&mut self, file: File, cancelled: &dyn Fn() -> bool) -> io::Result<TranscriptUpdate> {
        let mut update = TranscriptUpdate {
            reset: self.reset_pending,
            ..TranscriptUpdate::default()
        };
        let entries = &self.journal.entries;
        // Parent links are immutable except for a missing parent that arrives late. Only the
        // path's first entry can acquire such a link; in that case the old path cannot be a
        // prefix. A window that stops short of it is unaffected.
        let old = self.published.filter(|p| {
            p.next.is_some() || p.first.is_none_or(|first| entries[first].parent.is_none())
        });
        // The entries appended to the old path, newest first.
        let mut suffix = Vec::new();
        let mut at = self.leaf.filter(|_| old.is_some());
        while let Some(i) = at {
            if old.is_some_and(|p| p.leaf == i) {
                break;
            }
            if suffix.len().is_multiple_of(256) {
                check_cancelled(cancelled)?;
            }
            suffix.push(i);
            at = entries[i].parent;
        }
        let mut spans = Spans {
            file,
            line: Vec::new(),
            pos: None,
        };
        let rendered = match (old, at, self.leaf) {
            (Some(old), Some(_), Some(leaf)) => {
                for (n, i) in suffix.into_iter().rev().enumerate() {
                    let entry = &entries[i];
                    if n.is_multiple_of(256) || entry.len > SCAN_BUF {
                        check_cancelled(cancelled)?;
                    }
                    spans.map(entry, &mut update.items);
                }
                let mut rendered = Rendered {
                    leaf,
                    items: old.items + update.items.len(),
                    ..old
                };
                update.earlier = self.backfill(&mut rendered, &mut spans, cancelled)?;
                Some(rendered)
            }
            (_, _, leaf) => {
                update.reset |= self.published.is_some();
                match leaf {
                    Some(leaf) => {
                        let mut rendered = Rendered {
                            first: None,
                            next: Some(leaf),
                            leaf,
                            items: 0,
                        };
                        update.items = self.backfill(&mut rendered, &mut spans, cancelled)?;
                        Some(rendered)
                    }
                    None => None,
                }
            }
        };
        check_cancelled(cancelled)?;
        self.published = rendered;
        self.reset_pending = false;
        Ok(update)
    }

    /// Renders older entries in front of `rendered` until it holds the wanted items or reaches
    /// the path's first entry. Returns their items, oldest first.
    fn backfill(
        &self,
        rendered: &mut Rendered,
        spans: &mut Spans,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Vec<TranscriptItem>> {
        /// Entries per step when few items are missing: an entry may render to nothing.
        const STEP: usize = 16;
        let entries = &self.journal.entries;
        // Newest batch first.
        let mut batches: Vec<Vec<TranscriptItem>> = Vec::new();
        let mut run = Vec::new();
        while rendered.items < self.want && rendered.next.is_some() {
            run.clear();
            let step = (self.want - rendered.items).max(STEP);
            let mut at = rendered.next;
            while let Some(i) = at
                && run.len() < step
            {
                if run.len().is_multiple_of(256) {
                    check_cancelled(cancelled)?;
                }
                run.push(i);
                at = entries[i].parent;
            }
            let mut batch = Vec::new();
            for (n, &i) in run.iter().rev().enumerate() {
                let entry = &entries[i];
                if n.is_multiple_of(256) || entry.len > SCAN_BUF {
                    check_cancelled(cancelled)?;
                }
                spans.map(entry, &mut batch);
            }
            rendered.first = run.last().copied().or(rendered.first);
            rendered.next = at;
            rendered.items += batch.len();
            batches.push(batch);
        }
        Ok(match batches.len() {
            0 | 1 => batches.pop().unwrap_or_default(),
            _ => batches.into_iter().rev().flatten().collect(),
        })
    }
}

fn check_cancelled(cancelled: &dyn Fn() -> bool) -> io::Result<()> {
    if cancelled() {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

struct CancelRead<'a, R> {
    inner: R,
    cancelled: &'a dyn Fn() -> bool,
}

impl<R: Read> Read for CancelRead<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // serde's byte iterator retries Interrupted. Use a different I/O error to stop the
        // streaming parse; refresh_until checks cancellation again before using the result.
        if (self.cancelled)() {
            return Err(io::Error::other("transcript refresh cancelled"));
        }
        self.inner.read(buf)
    }
}

/// The newest part of a followed transcript.
#[derive(Clone, Debug, Default)]
pub struct TranscriptWindow {
    /// Bumps when `items` were replaced or renumbered.
    pub epoch: u64,
    /// Position of `items[0]`, stable while `epoch` is: `0` exactly when `items` start at the
    /// transcript's first item, otherwise a large provisional number (the items before it were
    /// not read, so they cannot be counted).
    pub first: u64,
    pub items: Arc<Vec<TranscriptItem>>,
}

/// Where a window that does not start at the transcript's first item is numbered from: far more
/// than the items a transcript can hold in front of it.
const PROVISIONAL_FIRST: u64 = 1 << 40;

/// A tail preview reads this much of the end of the file, and the larger region when the smaller
/// one yields too little. A file shorter than `PREVIEW_FACTOR` regions is indexed outright.
const PREVIEW_REGIONS: [u64; 2] = [4 * 1024 * 1024, 32 * 1024 * 1024];
const PREVIEW_FACTOR: u64 = 2;
/// Items that make a preview worth showing without trying a larger region.
const PREVIEW_ENOUGH: usize = 24;

/// The newest items of a large transcript from its end alone, to show while the file is indexed.
fn tail_preview(
    path: &Path,
    regions: &[u64],
    want: usize,
    anchor: Option<&LeafAnchor>,
    cancelled: &dyn Fn() -> bool,
) -> Option<(Vec<TranscriptItem>, Adopt)> {
    let len = std::fs::metadata(path).ok()?.len();
    let mut best = None;
    for &region in regions {
        if cancelled() || len / PREVIEW_FACTOR < region {
            break;
        }
        let Some(found) = TranscriptReader::preview(path, region, want, anchor, cancelled) else {
            continue;
        };
        let enough = found.0.len() >= want.min(PREVIEW_ENOUGH);
        best = Some(found);
        if enough {
            break;
        }
    }
    best
}

#[derive(Default)]
struct Published {
    window: TranscriptWindow,
    /// Something was published (an empty list too).
    shown: bool,
}

impl Published {
    /// Shows a tail preview before the first refresh.
    fn preview(&mut self, items: Vec<TranscriptItem>) {
        self.window.items = Arc::new(items);
        self.window.first = PROVISIONAL_FIRST;
        self.shown = true;
    }

    /// Applies a refresh (`at_start`: the reader's items now begin at the path's first entry).
    /// True when readers have something new.
    fn apply(&mut self, update: TranscriptUpdate, at_start: bool) -> bool {
        let fresh = if at_start { 0 } else { PROVISIONAL_FIRST };
        let mut changed = !self.shown;
        self.shown = true;
        let w = &mut self.window;
        if update.reset {
            w.items = Arc::new(update.items);
            w.first = fresh;
            w.epoch += 1;
            return true;
        }
        let unnumbered = w.items.is_empty();
        if !update.earlier.is_empty() {
            let mut items = update.earlier;
            w.first = w.first.saturating_sub(items.len() as u64);
            let newer = std::mem::take(&mut w.items);
            items.extend(Arc::try_unwrap(newer).unwrap_or_else(|shared| (*shared).clone()));
            w.items = Arc::new(items);
            changed = true;
        }
        if !update.items.is_empty() {
            Arc::make_mut(&mut w.items).extend(update.items);
            changed = true;
        }
        if unnumbered {
            w.first = fresh;
        } else if at_start && w.first != 0 {
            // The whole path is here now: its real numbering replaces the provisional one.
            w.first = 0;
            w.epoch += 1;
            changed = true;
        }
        changed
    }
}

struct Control {
    anchors: Anchors,
    /// Items wanted from the end of the transcript; `usize::MAX`: all of it.
    want: usize,
}

struct Shared {
    latest: Mutex<Published>,
    revision: AtomicU64,
    stop: AtomicBool,
    control: Mutex<Control>,
    wake: Condvar,
}

/// Follows one transcript every 500 ms.
pub struct TranscriptWatcher {
    shared: Arc<Shared>,
    handle: Option<JoinHandle<()>>,
}

impl TranscriptWatcher {
    pub fn spawn(path: PathBuf, on_update: impl Fn() + Send + 'static) -> TranscriptWatcher {
        Self::spawn_anchored(path, None, on_update)
    }

    /// Start with a live anchor already queued, before publishing any items.
    pub fn spawn_anchored(
        path: PathBuf,
        anchor: Option<LeafAnchor>,
        on_update: impl Fn() + Send + 'static,
    ) -> TranscriptWatcher {
        Self::spawn_window(path, anchor, usize::MAX, on_update)
    }

    /// Follow only the newest `items` items (`usize::MAX`: the whole transcript): nothing in
    /// front of them is rendered or kept. For a large file they are first read from its end
    /// alone, so they are there before the file is indexed. Read the result with
    /// [`TranscriptWatcher::window`].
    pub fn spawn_window(
        path: PathBuf,
        anchor: Option<LeafAnchor>,
        items: usize,
        on_update: impl Fn() + Send + 'static,
    ) -> TranscriptWatcher {
        let mut control = Control {
            anchors: Anchors::default(),
            want: items.max(1),
        };
        if let Some(anchor) = anchor {
            control.anchors.replace(anchor);
        }
        let shared = Arc::new(Shared {
            latest: Mutex::default(),
            revision: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            control: Mutex::new(control),
            wake: Condvar::new(),
        });
        let worker = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("deck-transcript".into())
            .spawn(move || run(&worker, path, &on_update));
        let handle = match handle {
            Ok(h) => Some(h),
            Err(e) => {
                log::error!("cannot spawn transcript watcher thread: {e}");
                None
            }
        };
        TranscriptWatcher { shared, handle }
    }

    /// Change how many of the newest items are followed. Raising it brings the older ones in
    /// (the window's `first` goes down); lowering it drops nothing.
    pub fn set_window(&self, items: usize) {
        let items = items.max(1);
        let mut control = lock(&self.shared.control);
        if control.want != items {
            control.want = items;
            self.shared.wake.notify_one();
        }
    }

    /// The followed items: the whole root-to-leaf transcript unless a window was asked for. A
    /// branch jump can replace it.
    pub fn latest(&self) -> Arc<Vec<TranscriptItem>> {
        Arc::clone(&lock(&self.shared.latest).window.items)
    }

    /// Bumps on every transcript reset.
    pub fn epoch(&self) -> u64 {
        lock(&self.shared.latest).window.epoch
    }

    /// Read the reset epoch and the exact snapshot it describes together.
    pub fn latest_with_epoch(&self) -> (u64, Arc<Vec<TranscriptItem>>) {
        let latest = lock(&self.shared.latest);
        (latest.window.epoch, Arc::clone(&latest.window.items))
    }

    /// The followed items with their position and epoch, read together.
    pub fn window(&self) -> TranscriptWindow {
        lock(&self.shared.latest).window.clone()
    }

    /// Queue a live leaf and wake the watcher without waiting for the regular poll.
    pub fn anchor(&self, anchor: LeafAnchor) {
        if lock(&self.shared.control).anchors.set(anchor) {
            self.shared.wake.notify_one();
        }
    }

    /// Bumps on initial publication (even if empty) and every subsequent change.
    pub fn revision(&self) -> u64 {
        self.shared.revision.load(Ordering::Acquire)
    }
}

impl Drop for TranscriptWatcher {
    fn drop(&mut self) {
        {
            // Use the wake mutex when changing the predicate, so the waiter cannot miss it.
            let _control = lock(&self.shared.control);
            self.shared.stop.store(true, Ordering::Relaxed);
            self.shared.wake.notify_all();
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn run(shared: &Shared, path: PathBuf, on_update: &dyn Fn()) {
    let stopped = || shared.stop.load(Ordering::Relaxed);
    let mut reader = TranscriptReader::new(path.clone());
    let (mut want, anchor) = {
        let control = lock(&shared.control);
        (control.want, control.anchors.pending().cloned())
    };
    if want != usize::MAX
        && let Some((items, adopt)) =
            tail_preview(&path, &PREVIEW_REGIONS, want, anchor.as_ref(), &stopped)
    {
        if stopped() {
            return;
        }
        lock(&shared.latest).preview(items);
        shared.revision.fetch_add(1, Ordering::Release);
        reader.adopt = Some(adopt);
        on_update();
    }
    let mut warned = false;
    loop {
        {
            let mut control = lock(&shared.control);
            if stopped() {
                return;
            }
            if let Some(anchor) = control.anchors.pending().cloned() {
                control.anchors.pending = false;
                reader.anchors.replace(anchor);
            }
            want = control.want;
        }
        reader.set_window(want);
        match reader.refresh_until(&stopped) {
            _ if stopped() => return,
            Ok(update) => {
                warned = false;
                if update.reset && reader.anchors.latest.is_none() {
                    let mut control = lock(&shared.control);
                    if !control.anchors.pending {
                        control.anchors.latest = None;
                    }
                }
                let at_start = reader.at_start();
                let changed = {
                    let mut latest = lock(&shared.latest);
                    let changed = latest.apply(update, at_start);
                    if changed {
                        shared.revision.fetch_add(1, Ordering::Release);
                    }
                    changed
                };
                if changed {
                    on_update();
                }
            }
            Err(e) => {
                if !warned {
                    log::debug!("agents: cannot read transcript: {e}");
                    warned = true;
                }
            }
        }
        let mut control = lock(&shared.control);
        let deadline = std::time::Instant::now() + POLL;
        while !stopped() && !control.anchors.pending && control.want == want {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break;
            }
            control = shared
                .wake
                .wait_timeout(control, left)
                .map_or_else(|e| e.into_inner().0, |(g, _)| g);
        }
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;

    #[test]
    fn refresh_can_stop_during_indexing_or_rendering_without_publishing_a_partial_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let mut file = File::create(&path).unwrap();
        use std::io::Write as _;
        const COUNT: usize = 600;
        for i in 0..COUNT {
            let parent = i.checked_sub(1).map(|n| n.to_string());
            writeln!(
                file,
                r#"{{"type":"message","id":"{i}","parentId":{},"message":{{"role":"user","content":"prompt"}}}}"#,
                serde_json::json!(parent),
            )
            .unwrap();
        }
        drop(file);

        // After the pre-open check, stop at the first indexing chunk.
        let mut reader = TranscriptReader::new(path.clone());
        let checks = Cell::new(0);
        let cancel_after = |limit| {
            checks.set(checks.get() + 1);
            checks.get() >= limit
        };
        let err = reader.refresh_until(&|| cancel_after(2)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(reader.journal.entries.is_empty());

        // Count past indexing and the parent walk, then stop after rendering 256 entries.
        checks.set(0);
        let err = reader.refresh_until(&|| cancel_after(7)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(reader.seen_entries, Some(COUNT));
        assert!(reader.published.is_none());
        assert_eq!(reader.refresh().unwrap().items.len(), COUNT);
        assert_eq!(
            TranscriptReader::new(path).refresh().unwrap().items.len(),
            COUNT
        );
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;
    use std::io::Write as _;

    /// `count` prompts `p0..`, each the child of the one before (ids `0..`).
    fn chain(count: usize) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        File::create(&path).unwrap();
        for i in 0..count {
            append(&path, i);
        }
        (dir, path)
    }

    fn append(path: &Path, i: usize) {
        let parent = i.checked_sub(1).map(|n| n.to_string());
        let mut file = File::options().append(true).open(path).unwrap();
        writeln!(
            file,
            r#"{{"type":"message","id":"{i}","parentId":{},"message":{{"role":"user","content":"p{i}"}}}}"#,
            serde_json::json!(parent),
        )
        .unwrap();
    }

    fn texts(items: &[TranscriptItem]) -> Vec<String> {
        items
            .iter()
            .map(|item| match item {
                TranscriptItem::User { text, .. } => text.clone(),
                other => panic!("unexpected item: {other:?}"),
            })
            .collect()
    }

    fn names(range: std::ops::Range<usize>) -> Vec<String> {
        range.map(|i| format!("p{i}")).collect()
    }

    fn preview(path: &Path, region: u64, want: usize) -> Option<(Vec<TranscriptItem>, Adopt)> {
        tail_preview(path, &[region], want, None, &|| false)
    }

    #[test]
    fn the_end_of_a_file_is_previewed_and_the_index_continues_it() {
        let (_dir, path) = chain(400);
        let (items, adopt) = preview(&path, 8 * 1024, 30).unwrap();
        assert_eq!(texts(&items), names(370..400));

        let mut reader = TranscriptReader::new(path.clone());
        reader.set_window(30);
        reader.adopt = Some(adopt);
        // Nothing to add or replace: the preview was the end of the path.
        assert_eq!(reader.refresh().unwrap(), TranscriptUpdate::default());
        assert!(!reader.at_start());
        append(&path, 400);
        let update = reader.refresh().unwrap();
        assert!(!update.reset && update.earlier.is_empty());
        assert_eq!(texts(&update.items), ["p400"]);
        reader.set_window(50);
        let update = reader.refresh().unwrap();
        assert!(!update.reset && update.items.is_empty());
        assert_eq!(texts(&update.earlier), names(351..370));
    }

    #[test]
    fn a_preview_short_of_the_window_is_completed_from_the_index() {
        let (_dir, path) = chain(400);
        let (items, adopt) = preview(&path, 2 * 1024, 100).unwrap();
        let shown = items.len();
        assert!((1..100).contains(&shown), "{shown} items fit 2 KiB");
        assert_eq!(texts(&items), names(400 - shown..400));

        let mut reader = TranscriptReader::new(path);
        reader.set_window(100);
        reader.adopt = Some(adopt);
        let update = reader.refresh().unwrap();
        assert!(!update.reset && update.items.is_empty());
        assert_eq!(texts(&update.earlier), names(300..400 - shown));
    }

    #[test]
    fn a_protected_secret_is_labelled_in_the_message() {
        let mut out = Vec::new();
        map_message(
            r#"{"type":"message","id":"u","message":{"role":"user","content":[{"type":"text","text":"use  please"}],"richText":["use ",{"type":"secret","id":"e-znb","n":1,"ephemeral":true}," please"],"attribution":"user"}}"#.as_bytes(),
            &mut out,
        );
        assert_eq!(texts(&out), ["use 🔒 #1 please"]);
    }

    #[test]
    fn recent_reply_ignores_an_abandoned_branch_and_partial_writes() {
        let (_dir, path) = chain(1);
        let mut file = File::options().append(true).open(&path).unwrap();
        file.write_all(br#"{"type":"message","id":"a","parentId":"0","message":{"role":"assistant","content":[{"type":"text","text":"Kept answer"}]}}
{"type":"message","id":"b","parentId":"a","message":{"role":"assistant","content":[{"type":"text","text":"Abandoned answer"}]}}
{"type":"message","id":"c","parentId":"a","message":{"role":"user","content":"Try again"}}
{"type":"message","id":"d""#).unwrap();
        assert_eq!(
            TranscriptReader::recent_reply(&path).unwrap().0,
            "Kept answer"
        );
    }

    #[test]
    fn a_preview_is_refused_when_it_cannot_tell_the_leaf() {
        let (_dir, path) = chain(400);
        // The whole file is as quick to index.
        assert!(preview(&path, 1024 * 1024, 30).is_none());
        // A live leaf before the region.
        let anchor = LeafAnchor {
            leaf: Some("5".into()),
            tail: None,
        };
        assert!(tail_preview(&path, &[8 * 1024], 30, Some(&anchor), &|| false).is_none());
        // The file's last entry points at a leaf before the region.
        let mut file = File::options().append(true).open(&path).unwrap();
        writeln!(
            file,
            r#"{{"type":"model_usage","id":"usage","parentId":"399","activeLeafId":"5"}}"#
        )
        .unwrap();
        assert!(preview(&path, 8 * 1024, 30).is_none());
    }

    #[test]
    fn a_preview_that_is_not_the_end_of_the_path_is_replaced() {
        let (_dir, path) = chain(100);
        let mut reader = TranscriptReader::new(path);
        reader.set_window(20);
        reader.adopt = Some(Adopt {
            offsets: vec![3],
            items: 7,
        });
        let update = reader.refresh().unwrap();
        assert!(update.reset);
        assert_eq!(texts(&update.items), names(80..100));
    }

    #[test]
    fn positions_are_provisional_until_the_start_of_the_path_is_read() {
        let note = |text: &str| TranscriptItem::Notice {
            kind: "note".into(),
            text: text.into(),
        };
        let mut shown = Published::default();
        shown.preview(vec![note("c"), note("d")]);
        assert_eq!(shown.window.first, PROVISIONAL_FIRST);

        // Older items go in front; the items already shown keep their positions.
        let update = TranscriptUpdate {
            earlier: vec![note("b")],
            ..TranscriptUpdate::default()
        };
        assert!(shown.apply(update, false));
        assert_eq!(
            (shown.window.first, shown.window.epoch),
            (PROVISIONAL_FIRST - 1, 0)
        );
        assert!(!shown.apply(TranscriptUpdate::default(), false));

        // With the first item read, positions count from 0: a new epoch.
        let update = TranscriptUpdate {
            reset: false,
            items: vec![note("e")],
            earlier: vec![note("a")],
        };
        assert!(shown.apply(update, true));
        assert_eq!((shown.window.first, shown.window.epoch), (0, 1));
        assert_eq!(
            *shown.window.items,
            ["a", "b", "c", "d", "e"].map(note).to_vec()
        );
        assert!(!shown.apply(TranscriptUpdate::default(), true));
    }
}
