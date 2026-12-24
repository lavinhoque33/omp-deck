//! Incremental `.jsonl` tail shared by the summary scanner and the transcript reader, plus
//! the byte-level helpers used to prefilter lines before any JSON parsing.

use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use memchr::{memchr, memchr_iter, memmem};

use crate::platform::{self, FileId};

/// Bytes read per [`LineTail::poll`] call.
const MAX_READ: u64 = 8 * 1024 * 1024;
/// A single line longer than this (no newline inside) is dropped instead of buffered.
pub(super) const MAX_LINE: usize = 48 * 1024 * 1024;

/// Retained allocation estimate, allowing for allocator metadata and rounding.
pub(super) fn allocation_weight(bytes: usize) -> usize {
    if bytes == 0 {
        0
    } else {
        bytes.saturating_add(64)
    }
}

/// What one [`LineTail::poll`] produced.
pub(crate) struct Chunk {
    /// The file was replaced (different file identity) or shrank: the consumer must discard
    /// everything derived from earlier chunks before applying `data`.
    pub reset: bool,
    /// Zero or more complete lines (each terminated by `\n`).
    pub data: Vec<u8>,
    /// File offset of `data`, including when an oversized line was skipped ahead of it.
    pub offset: u64,
    /// Span of an oversized line that finished before `data`, not held in memory.
    pub skipped: Option<std::ops::Range<u64>>,
    /// More bytes are waiting; poll again.
    pub more: bool,
}

/// Follows an append-only file. An unterminated line costs two offsets, not its contents:
/// a stalled writer can leave megabytes of tool output per subagent indefinitely.
pub(crate) struct LineTail {
    path: PathBuf,
    id: Option<FileId>,
    /// End of the bytes already checked for newlines.
    offset: u64,
    /// First byte after the last newline, or `offset` if there is no partial line.
    line_start: u64,
    /// A replacement was observed but has not been reported to the consumer yet.
    reset_pending: bool,
}

impl LineTail {
    pub fn new(path: PathBuf) -> Self {
        LineTail {
            path,
            id: None,
            offset: 0,
            line_start: 0,
            reset_pending: false,
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Bytes consumed so far (where a fresh tail starts after [`LineTail::seek_start_window`]).
    pub(super) fn offset(&self) -> u64 {
        self.offset
    }

    pub(super) fn heap_weight(&self) -> usize {
        allocation_weight(self.path.capacity())
    }

    /// Positions a fresh tail at `max(0, len − window)`, skipping the first partial line so
    /// polling starts on a line boundary. No-op once the tail has seen a file (including
    /// after a reset, which replays from the top like the scan core). A missing file is left
    /// for [`LineTail::poll`] to report.
    pub(crate) fn seek_start_window(&mut self, window: u64) -> io::Result<()> {
        if self.id.is_some() {
            return Ok(());
        }
        let mut file = platform::open_regular_file(&self.path)?;
        let md = file.metadata()?;
        let id = platform::file_identity(&file)?;
        let len = md.len();
        if len <= window {
            self.id = Some(id);
            return Ok(());
        }
        // At a line boundary already when the byte before the window is a newline; otherwise
        // scan forward to the next one and start past it (the cut line is dropped).
        file.seek(SeekFrom::Start(len - window - 1))?;
        let mut one = [0u8; 1];
        if file.read_exact(&mut one).is_err() || one[0] == b'\n' {
            self.id = Some(id);
            self.rewind(len - window);
            return Ok(());
        }
        let mut pos = len - window;
        let mut buf = [0u8; 8192];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            if let Some(i) = memchr(b'\n', &buf[..n]) {
                pos += i as u64 + 1;
                break;
            }
            pos += n as u64;
        }
        self.id = Some(id);
        self.rewind(pos);
        Ok(())
    }

    pub fn poll(&mut self) -> io::Result<Chunk> {
        // Regular files only: a FIFO is never opened, a link never followed (`platform`).
        let mut file = platform::open_regular_file(&self.path)?;
        self.poll_file(&mut file)
    }

    /// Replay a line and any later bytes from a chunk the consumer could not finish.
    pub(super) fn rewind(&mut self, offset: u64) {
        self.offset = offset;
        self.line_start = offset;
    }

    /// Poll a file already open for reading; the transcript reader also seeks to entry spans.
    pub(super) fn poll_file(&mut self, file: &mut std::fs::File) -> io::Result<Chunk> {
        let md = file.metadata()?;
        let id = platform::file_identity(file)?;
        let len = md.len();
        if self.id != Some(id) || len < self.offset {
            // Latch the reset until a successful poll, including if a truncated file
            // grows past the old offset before a failed read can be retried.
            self.reset_pending |= self.id.is_some() || self.offset > 0;
            self.id = Some(id);
            self.rewind(0);
        }
        if len <= self.offset {
            return Ok(Chunk {
                reset: std::mem::take(&mut self.reset_pending),
                data: Vec::new(),
                offset: self.offset,
                skipped: None,
                more: false,
            });
        }
        let want = (len - self.offset).min(MAX_READ);
        file.seek(SeekFrom::Start(self.offset))?;
        let mut data = Vec::with_capacity(want as usize);
        file.take(want).read_to_end(&mut data)?;
        let end = self.offset + data.len() as u64;
        let mut offset = self.line_start;
        let mut skipped = None;
        if let Some(last) = memchr::memrchr(b'\n', &data) {
            data.truncate(last + 1);
            let prefix = self.offset - offset;
            if prefix > MAX_LINE as u64 {
                // Descendants can still use the skipped entry's header via a span read.
                let first = memchr(b'\n', &data).expect("last newline found");
                let next = self.offset + first as u64 + 1;
                skipped = Some(offset..next);
                data.drain(..=first);
                offset = next;
            } else if prefix != 0 {
                // Read a split record's prefix just once, when the newline arrives. Commit
                // neither cursor until this succeeds (a concurrent truncate can return EOF).
                file.seek(SeekFrom::Start(offset))?;
                let mut joined = Vec::with_capacity(prefix as usize + data.len());
                file.take(prefix).read_to_end(&mut joined)?;
                if joined.len() as u64 != prefix {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                joined.extend_from_slice(&data);
                data = joined;
            }
            self.line_start = self.offset + last as u64 + 1;
        } else {
            data = Vec::new();
        }
        self.offset = end;
        Ok(Chunk {
            reset: std::mem::take(&mut self.reset_pending),
            data,
            offset,
            skipped,
            more: end < len,
        })
    }
}

/// Complete lines of `data` without their terminators (empty lines skipped).
pub(crate) fn lines(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut start = 0;
    memchr_iter(b'\n', data)
        .map(move |end| {
            let line = &data[start..end];
            start = end + 1;
            line.strip_suffix(b"\r").unwrap_or(line)
        })
        .filter(|l| !l.is_empty())
}

/// `{"type":"<kind>"…` → `kind` (borrowed from the line).
pub(crate) fn line_type(line: &[u8]) -> Option<&str> {
    let rest = line.strip_prefix(b"{\"type\":\"")?;
    let end = memchr(b'"', rest.get(..40.min(rest.len()))?)?;
    std::str::from_utf8(&rest[..end]).ok()
}

/// Value of the first `"<key>":"…"` string found in the first `limit` bytes, when it contains
/// no escapes (ids, tool names and roles never do).
pub(crate) fn simple_str<'a>(line: &'a [u8], key: &str, limit: usize) -> Option<&'a str> {
    let needle = format!("\"{key}\":\"");
    let head = &line[..limit.min(line.len())];
    let at = memmem::find(head, needle.as_bytes())? + needle.len();
    let rest = &line[at..];
    let end = memchr(b'"', rest)?;
    if rest[..end].contains(&b'\\') {
        return None;
    }
    std::str::from_utf8(&rest[..end]).ok()
}

/// Entry timestamp: early in `message`-style lines, last field of `custom` lines.
pub(crate) fn line_timestamp(line: &[u8]) -> Option<SystemTime> {
    const KEY: &[u8] = b"\"timestamp\":\"";
    let head = &line[..line.len().min(400)];
    let at = memmem::find(head, KEY).or_else(|| {
        let from = line.len().saturating_sub(96);
        memmem::rfind(&line[from..], KEY).map(|i| i + from)
    })?;
    parse_iso(line.get(at + KEY.len()..)?)
}

/// Whether a `toolResult` line failed and when the call returned (the entry's own time waits for
/// the calls before it).
///
/// omp writes `isError` after the content and the details, and only plain facts behind it
/// (`useless`, `noop`, `timestamp`, `prunedAt`). So the last one in the line is the result's own,
/// whatever its details hold; inside a text the quotes are escaped and do not match.
pub(crate) fn result_end(line: &[u8]) -> (bool, Option<SystemTime>) {
    const ERROR: &[u8] = b"\"isError\":";
    const TIME: &[u8] = b"\"timestamp\":";
    let flag = memmem::rfind(line, ERROR).map(|i| i + ERROR.len());
    let error = flag.is_some_and(|i| line[i..].starts_with(b"true"));
    let rest = &line[flag.unwrap_or(line.len().saturating_sub(160))..];
    let at = memmem::find(rest, TIME).and_then(|i| {
        let digits = &rest[i + TIME.len()..];
        let end = digits.iter().take_while(|b| b.is_ascii_digit()).count();
        from_epoch_ms(std::str::from_utf8(&digits[..end]).ok()?.parse().ok()?)
    });
    (error, at)
}

/// `2026-10-21T14:19:13.489Z` (prefix of `s`) → `SystemTime`.
pub(crate) fn parse_iso(s: &[u8]) -> Option<SystemTime> {
    fn num(b: &[u8]) -> Option<i64> {
        if b.is_empty() || !b.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(b).ok()?.parse().ok()
    }
    if s.len() < 19 || s[4] != b'-' || s[7] != b'-' || !matches!(s[10], b'T' | b' ') {
        return None;
    }
    let (y, m, d) = (num(&s[0..4])?, num(&s[5..7])?, num(&s[8..10])?);
    let (hh, mm, ss) = (num(&s[11..13])?, num(&s[14..16])?, num(&s[17..19])?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let mut nanos = 0u32;
    if s.get(19) == Some(&b'.') {
        let digits: Vec<u8> = s[20..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .take(9)
            .copied()
            .collect();
        if !digits.is_empty() {
            nanos = num(&digits)? as u32 * 10u32.pow(9 - digits.len() as u32);
        }
    }
    // days from civil (Howard Hinnant)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hh * 3600 + mm * 60 + ss;
    let secs = u64::try_from(secs).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::new(secs, nanos))
}

/// Epoch milliseconds → `SystemTime`; `None` for negative, non-finite, or absurd (beyond year
/// 9999, which not every platform's `SystemTime` can hold) values.
pub(crate) fn from_epoch_ms(ms: f64) -> Option<SystemTime> {
    const MAX_MS: f64 = 253_402_300_799_999.0;
    if !ms.is_finite() || !(0.0..=MAX_MS).contains(&ms) {
        return None;
    }
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(ms as u64))
}

/// `s` cut to at most `max` bytes on a char boundary; reports whether it was cut.
pub(crate) fn cap_bytes(mut s: String, max: usize) -> (String, bool) {
    if s.len() <= max {
        return (s, false);
    }
    let mut cut = max;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    s.truncate(cut);
    // Truncating alone leaves the entire source allocation in long-lived transcript rows.
    s.shrink_to_fit();
    (s, true)
}

/// First `max` chars of the first non-empty line of `s`, with `…` if cut.
pub(crate) fn one_line(s: &str, max: usize) -> String {
    let line = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    match line.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line.to_owned(),
    }
}
