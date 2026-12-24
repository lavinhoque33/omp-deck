//! Read-only access to a project's files for the file viewer: listing and searching a folder,
//! reading one file, and which of its lines git calls changed.
//!
//! Everything here blocks and belongs on a worker thread. Nothing is written, and nothing a
//! repository's config names is run.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use memchr::{memchr, memrchr};
use regex::bytes::RegexBuilder;

use crate::changes::hunk_numbers;
use crate::git;
use crate::platform::{self, FileStamp};

/// Files a listing has at most.
pub const MAX_FILES: usize = 100_000;
/// Matching lines a search returns at most, in all and of one file.
pub const MAX_HITS: usize = 2_000;
const MAX_FILE_HITS: usize = 200;
/// Matches found in one open file at most.
pub const MAX_MATCHES: usize = 20_000;
/// Larger files are neither shown nor searched.
pub const MAX_BYTES: u64 = 8 << 20;
/// A listed line is cut to about this many characters around its first match.
const SNIPPET: usize = 240;
const GIT_TIMEOUT: Duration = Duration::from_secs(20);
/// Folders skipped where no git tells what is a project's own.
const SKIPPED: [&str; 4] = ["node_modules", "target", "__pycache__", "venv"];

/// The files of a folder, relative to it with `/` between the parts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub paths: Vec<String>,
    /// There are more than [`MAX_FILES`].
    pub more: bool,
}

/// What to search for in the files.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Find {
    pub text: String,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// Index into [`Found::paths`].
    pub file: usize,
    /// From 1.
    pub line: u32,
    /// Bytes from the start of the line to its first match.
    pub column: usize,
    /// The line, shortened.
    pub text: String,
    /// The matches in `text`.
    pub spans: Vec<Range<usize>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The files with a match, in the listing's order.
    pub paths: Vec<String>,
    pub hits: Vec<Hit>,
    /// Something was left out: more matches, or more files than a listing takes.
    pub more: bool,
    /// Files too large to search.
    pub skipped: usize,
}

/// The files below `dir` that git does not ignore, or, outside a repository, all but hidden and
/// generated folders. Links are not among them.
pub fn list(dir: &Path, cancel: &AtomicBool) -> Listing {
    let args = [
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
        "--deduplicate",
    ];
    let git = git::run_bytes(git::command(dir, &args, true), GIT_TIMEOUT, 64 << 20)
        .ok()
        .filter(|out| out.code == Some(0));
    let Some(out) = git else {
        return walk(dir, cancel);
    };
    let mut paths: Vec<String> = out
        .stdout
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .filter_map(|p| Some(std::str::from_utf8(p).ok()?.to_owned()))
        .collect();
    paths.sort_unstable();
    let more = paths.len() > MAX_FILES;
    paths.truncate(MAX_FILES);
    Listing { paths, more }
}

fn walk(dir: &Path, cancel: &AtomicBool) -> Listing {
    let mut out = Listing::default();
    let mut dirs = vec![(dir.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return out;
            }
            let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else {
                continue;
            };
            if kind.is_dir() {
                if !name.starts_with('.') && !SKIPPED.contains(&name.as_str()) {
                    dirs.push((entry.path(), format!("{prefix}{name}/")));
                }
            } else if kind.is_file() {
                if out.paths.len() == MAX_FILES {
                    out.more = true;
                    out.paths.sort_unstable();
                    return out;
                }
                out.paths.push(format!("{prefix}{name}"));
            }
        }
    }
    out.paths.sort_unstable();
    out
}

/// The bytes of a regular file of at most [`MAX_BYTES`]; never waits on a pipe or a device.
fn bytes(path: &Path) -> Result<Vec<u8>, ReadError> {
    let meta = fs::metadata(path).map_err(ReadError::Io)?;
    if meta.is_dir() {
        return Err(ReadError::Folder);
    }
    if !meta.is_file() {
        return Err(ReadError::Special);
    }
    if meta.len() > MAX_BYTES {
        return Err(ReadError::Large(meta.len()));
    }
    let mut data = Vec::with_capacity(meta.len() as usize);
    fs::File::open(path)
        .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut data))
        .map_err(ReadError::Io)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(ReadError::Large(data.len() as u64));
    }
    Ok(data)
}

fn binary(data: &[u8]) -> bool {
    memchr(0, &data[..data.len().min(8000)]).is_some()
}

/// What `find` looks for, or why its expression is not one.
fn pattern(find: &Find) -> Result<regex::bytes::Regex, String> {
    let pattern = if find.regex {
        find.text.clone()
    } else {
        regex::escape(&find.text)
    };
    let pattern = if find.word {
        format!(r"\b(?:{pattern})\b")
    } else {
        pattern
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!find.case)
        .multi_line(true)
        .crlf(true)
        .build()
        .map_err(|e| match e {
            regex::Error::Syntax(why) => why
                .lines()
                .last()
                .unwrap_or("The expression is not valid")
                .trim_start_matches("error: ")
                .to_owned(),
            _ => "The expression is too large".to_owned(),
        })
}

/// The lines below `dir` that match `find`.
pub fn search(dir: &Path, find: &Find, cancel: &AtomicBool) -> Result<Found, String> {
    let pattern = pattern(find)?;
    let listing = list(dir, cancel);
    let next = AtomicUsize::new(0);
    let total = AtomicUsize::new(0);
    let skipped = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 6));
    let mut files: Vec<(usize, FileHits)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut out = Vec::new();
                    while total.load(Ordering::Relaxed) <= MAX_HITS
                        && !cancel.load(Ordering::Relaxed)
                    {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(name) = listing.paths.get(i) else {
                            break;
                        };
                        let path = dir.join(name);
                        if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
                            continue;
                        }
                        let data = match bytes(&path) {
                            Ok(data) => data,
                            Err(ReadError::Large(_)) => {
                                skipped.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            Err(_) => continue,
                        };
                        if binary(&data) {
                            continue;
                        }
                        let hits = file_hits(&data, &pattern, cancel);
                        if !hits.lines.is_empty() {
                            total.fetch_add(hits.lines.len(), Ordering::Relaxed);
                            out.push((i, hits));
                        }
                    }
                    out
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap_or_default())
            .collect()
    });
    files.sort_unstable_by_key(|(i, _)| *i);
    let mut found = Found {
        more: listing.more || total.load(Ordering::Relaxed) > MAX_HITS,
        skipped: skipped.load(Ordering::Relaxed),
        ..Found::default()
    };
    for (i, hits) in files {
        let room = MAX_HITS - found.hits.len();
        if room == 0 {
            break;
        }
        let file = found.paths.len();
        found.paths.push(listing.paths[i].clone());
        found.more |= hits.more;
        found
            .hits
            .extend(hits.lines.into_iter().take(room).map(|h| Hit { file, ..h }));
    }
    Ok(found)
}

struct FileHits {
    lines: Vec<Hit>,
    more: bool,
}

/// The matching lines of a file; what there was once `cancel` is set.
fn file_hits(data: &[u8], pattern: &regex::bytes::Regex, cancel: &AtomicBool) -> FileHits {
    let mut out = FileHits {
        lines: Vec::new(),
        more: false,
    };
    let mut line = 1u32;
    let mut counted = 0;
    let mut spans: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    while !cancel.load(Ordering::Relaxed)
        && let Some(first) = (at <= data.len())
            .then(|| pattern.find_at(data, at))
            .flatten()
    {
        if first.is_empty() || data[first.start()] == b'\n' {
            // Nothing, or it starts with the line break itself.
            at = first.start() + 1;
            continue;
        }
        if out.lines.len() == MAX_FILE_HITS {
            out.more = true;
            break;
        }
        line += memchr::memchr_iter(b'\n', &data[counted..first.start()]).count() as u32;
        counted = first.start();
        let start = memrchr(b'\n', &data[..counted]).map_or(0, |i| i + 1);
        let end = memchr(b'\n', &data[counted..]).map_or(data.len(), |i| counted + i);
        // The other matches that can be on screen; a line may have millions.
        spans.clear();
        let mut next = Some(first);
        while let Some(m) = next
            && m.start() < end.min(counted + SNIPPET * 2)
        {
            if !m.is_empty() {
                spans.push(m.start() - start..m.end().min(end) - start);
            }
            at = m.end() + usize::from(m.is_empty());
            next = (at < end).then(|| pattern.find_at(data, at)).flatten();
        }
        out.lines.push(snippet(line, &data[start..end], &spans));
        at = at.max(end);
    }
    out
}

/// A matching line, cut to a readable length around its first match.
fn snippet(line: u32, raw: &[u8], spans: &[Range<usize>]) -> Hit {
    let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
    let column = spans.first().map_or(0, |s| s.start);
    let indent = raw.iter().take_while(|b| b.is_ascii_whitespace()).count();
    let mut from = indent.min(column);
    if column - from > SNIPPET / 2 {
        from = column - SNIPPET / 3;
        while from < column && raw[from] & 0xC0 == 0x80 {
            from += 1;
        }
    }
    let to = raw.len().min(from + SNIPPET * 2);
    let mut text = String::new();
    if from > indent {
        text.push('…');
    }
    // Lossy pieces keep the spans on the bytes they were found at.
    let mut out = Vec::with_capacity(spans.len());
    let mut at = from;
    for span in spans {
        let (a, b) = (span.start.clamp(at, to), span.end.clamp(at, to));
        text.push_str(&String::from_utf8_lossy(&raw[at..a]));
        let start = text.len();
        text.push_str(&String::from_utf8_lossy(&raw[a..b]));
        if start < text.len() {
            out.push(start..text.len());
        }
        at = b;
    }
    text.push_str(&String::from_utf8_lossy(&raw[at..to]));
    if let Some((end, _)) = text.char_indices().nth(SNIPPET) {
        text.truncate(end);
        out.retain(|s| s.start < end);
        if let Some(last) = out.last_mut() {
            last.end = last.end.min(end);
        }
        text.push('…');
    }
    Hit {
        file: 0,
        line,
        column,
        text,
        spans: out,
    }
}

/// Why a file is not shown.
#[derive(Debug)]
pub enum ReadError {
    Io(std::io::Error),
    Folder,
    /// A pipe, a socket or a device.
    Special,
    Large(u64),
    Binary,
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) if e.kind() == std::io::ErrorKind::NotFound => {
                f.write_str("This file does not exist any more")
            }
            Self::Io(e) => write!(f, "Could not read the file: {e}"),
            Self::Folder => f.write_str("This is a folder"),
            Self::Special => f.write_str("This is not a regular file"),
            Self::Large(bytes) => write!(
                f,
                "This file is too large to show here ({} MB)",
                bytes.div_ceil(1 << 20)
            ),
            Self::Binary => f.write_str("This is a binary file"),
        }
    }
}

/// A change within this time of the last one may leave the same stamp.
const SETTLED: Duration = Duration::from_secs(2);

/// Tells one state of a file from the next, whatever its modification time says. `None`: only
/// its contents do.
pub fn stamp(path: &Path) -> Option<FileStamp> {
    stamp_at(path, SystemTime::now())
}

fn stamp_at(path: &Path, now: SystemTime) -> Option<FileStamp> {
    if platform::is_link(&fs::symlink_metadata(path).ok()?) {
        return None;
    }
    platform::file_stamp(path, &fs::metadata(path).ok()?).filter(|s| s.settled(now, SETTLED))
}

/// The text of a file, by line.
#[derive(Clone, Debug)]
pub struct Text {
    text: String,
    /// Where each line starts; what ends the last one is not a line.
    starts: Vec<u32>,
    /// Characters of the longest line.
    pub widest: usize,
    /// Not UTF-8: some characters are shown as replacements.
    pub lossy: bool,
    /// Of the file before it was read.
    pub stamp: Option<FileStamp>,
}

/// Whatever the file they are from.
impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text && self.lossy == other.lossy
    }
}

impl Eq for Text {}

impl Text {
    pub fn new(text: String, lossy: bool, stamp: Option<FileStamp>) -> Self {
        let mut starts = vec![0u32];
        starts.extend(memchr::memchr_iter(b'\n', text.as_bytes()).map(|i| i as u32 + 1));
        if starts.len() > 1 && starts.last() == Some(&(text.len() as u32)) {
            starts.pop();
        }
        let mut text = Self {
            text,
            starts,
            widest: 0,
            lossy,
            stamp,
        };
        text.widest = text.lines().map(|l| l.chars().count()).max().unwrap_or(0);
        text
    }

    pub fn len(&self) -> usize {
        self.starts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Line `i` from 0, without its ending.
    pub fn line(&self, i: usize) -> Option<&str> {
        let start = *self.starts.get(i)? as usize;
        let end = (self.starts.get(i + 1)).map_or(self.text.len(), |&next| next as usize);
        let line = &self.text[start..end];
        let line = line.strip_suffix('\n').unwrap_or(line);
        Some(line.strip_suffix('\r').unwrap_or(line))
    }

    pub fn lines(&self) -> impl Iterator<Item = &str> {
        (0..self.len()).filter_map(|i| self.line(i))
    }

    /// Where `find` matches: the line from 0 and the bytes in it. At most [`MAX_MATCHES`], and
    /// none of an expression that is not valid.
    pub fn matches(&self, find: &Find) -> Vec<(usize, Range<usize>)> {
        let Ok(pattern) = pattern(find) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut line = 0;
        // Over the whole text at once: a search of each line for itself takes many times as long.
        for m in pattern.find_iter(self.text.as_bytes()) {
            let next = |line: usize| self.starts.get(line + 1).map(|&at| at as usize);
            while next(line).is_some_and(|at| at <= m.start()) {
                line += 1;
            }
            let Some(text) = self.line(line) else {
                break;
            };
            let start = self.starts[line] as usize;
            // The part on the line it starts on. An expression may match a part of a character.
            let (a, b) = (m.start() - start, (m.end() - start).min(text.len()));
            if a < b && text.is_char_boundary(a) && text.is_char_boundary(b) {
                out.push((line, a..b));
                if out.len() == MAX_MATCHES {
                    break;
                }
            }
        }
        out
    }
}

pub fn read(path: &Path) -> Result<Text, ReadError> {
    let stamp = stamp(path);
    let data = bytes(path)?;
    if binary(&data) {
        return Err(ReadError::Binary);
    }
    let (text, lossy) = match String::from_utf8(data) {
        Ok(text) => (text, false),
        Err(e) => (String::from_utf8_lossy(e.as_bytes()).into_owned(), true),
    };
    let text = match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_owned(),
        None => text,
    };
    Ok(Text::new(text, lossy, stamp))
}

/// What happened to a line since the last commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Added,
    Changed,
    /// Lines were removed below it; line 0 stands for the start of the file.
    Removed,
}

/// The lines (from 1) of a file with uncommitted changes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    /// git does not know the file yet.
    pub untracked: bool,
    lines: HashMap<u32, Mark>,
    /// Where each change starts, in order.
    pub starts: Vec<u32>,
}

impl Marks {
    pub fn of(&self, line: u32) -> Option<Mark> {
        self.lines.get(&line).copied()
    }

    fn parse(diff: &str) -> Self {
        let mut marks = Self::default();
        for (_, old, start, new) in diff.lines().filter_map(hunk_numbers) {
            if new == 0 {
                // Not over the mark of a line that is there.
                marks.lines.entry(start).or_insert(Mark::Removed);
            } else {
                let mark = if old == 0 { Mark::Added } else { Mark::Changed };
                for line in start..start.saturating_add(new) {
                    marks.lines.insert(line, mark);
                }
            }
            marks.starts.push(start.max(1));
        }
        marks
    }
}

/// The uncommitted changes of `path`; nothing marked where git has nothing to say.
pub fn marks(path: &Path) -> Marks {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Marks::default();
    };
    let git = |args: &[&str]| {
        let mut args: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
        args.push(name);
        let out = git::run_bytes(git::command(dir, &args, true), GIT_TIMEOUT, MAX_BYTES * 3);
        out.ok()
            .filter(|out| out.code == Some(0))
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let status = git(&["--literal-pathspecs", "status", "--porcelain", "--"]);
    match status.as_deref() {
        Some(status) if status.starts_with("??") => Marks {
            untracked: true,
            ..Marks::default()
        },
        Some(status) if !status.trim().is_empty() => git(&[
            "--literal-pathspecs",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "-U0",
            "HEAD",
            "--",
        ])
        .map(|diff| Marks::parse(&diff))
        .unwrap_or_default(),
        _ => Marks::default(),
    }
}

/// A place in a file as people and tools write it: `path:12`, `path:12:5`, `path:12-20`,
/// `path#L12`. The line is from 1.
pub fn place(text: &str) -> (&str, Option<u32>) {
    let text = text.trim();
    fn number(s: &str) -> Option<(u32, &str)> {
        let digits = s.bytes().take_while(u8::is_ascii_digit).count();
        let n = s[..digits].parse::<u32>().ok().filter(|&n| n > 0)?;
        Some((n, &s[digits..]))
    }
    if let Some((path, at)) = text.split_once("#L")
        && let Some((line, _)) = number(at)
    {
        return (path, Some(line));
    }
    for (i, _) in text.match_indices(':') {
        // Not a drive letter.
        if i > 1
            && let Some((line, rest)) = number(&text[i + 1..])
            && (rest.is_empty() || rest.starts_with([':', '-', ',']))
        {
            return (&text[..i], Some(line));
        }
    }
    (text.strip_suffix(':').unwrap_or(text), None)
}

/// The file `text` names, seen from `dir`, if there is one, and the line it says.
pub fn named(dir: &Path, text: &str) -> Option<(PathBuf, Option<u32>)> {
    let (path, line) = place(text);
    if path.is_empty() {
        return None;
    }
    // A file may really be called like that.
    let whole = dir.join(text.trim());
    if line.is_some() && whole.is_file() {
        return Some((whole, None));
    }
    let path = dir.join(path);
    path.is_file().then_some((path, line))
}

#[cfg(test)]
mod tests;
