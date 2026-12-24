//! Review comments that last: the per-repository list the gateway keeps on disk, and how a
//! comment finds its lines again after the file changed. The files marked as reviewed are kept
//! beside them ([`marks`]).
//!
//! A comment on the current file carries what it quoted and the lines around it. [`follow`]
//! looks both up in the file: the quote where its surroundings agree, else the gap between those
//! surroundings. The text the user wrote is never touched.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use super::{About, Comment, Loc, Place, Side, Span};

pub mod marks;

/// Lines kept above and below a comment to find it again.
const CONTEXT: usize = 3;
/// Files larger than this are not searched; the comment keeps its line numbers.
const MAX_FILE: u64 = 4 * 1024 * 1024;
/// How far the text under a comment may have grown for the lines around it still to belong
/// together.
const GROWTH: usize = 40;
/// How far the end of a range longer than its quote may have moved.
const DRIFT: usize = 200;
/// Longest comment, in bytes.
pub const MAX_BODY: usize = 16 * 1024;
/// Most comments of one repository.
pub const MAX_COMMENTS: usize = 500;
/// Most repositories with comments.
const MAX_ROOTS: usize = 200;
/// Comments of a folder that is gone are dropped after this long without a change to them.
const KEEP_GONE_MS: u64 = 90 * 24 * 60 * 60 * 1000;
/// Version of the file [`Store`] is saved in.
const VERSION: u32 = 1;

/// What stood around a comment's lines when they were last seen.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Around {
    /// The lines right above and below.
    pub before: Vec<String>,
    pub after: Vec<String>,
    /// The quoted text stood nowhere else in the file.
    pub unique: bool,
}

/// A comment the gateway keeps.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Saved {
    /// Unique in its repository's list, never reused.
    pub id: u64,
    /// `None`: a general comment.
    pub loc: Option<Loc>,
    #[serde(default)]
    pub around: Around,
    pub body: String,
    pub created_unix_ms: u64,
}

impl Saved {
    pub fn comment(&self) -> Comment {
        Comment {
            loc: self.loc.clone(),
            body: self.body.clone(),
        }
    }
}

/// A user's change to a repository's comments.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ReviewEdit {
    Add { loc: Option<Loc>, body: String },
    Body { id: u64, body: String },
    Remove(Vec<u64>),
}

/// A change to the store: the user's, or what following found.
#[derive(Clone, Debug)]
pub(crate) enum Change {
    Add {
        loc: Option<Loc>,
        around: Around,
        body: String,
    },
    Body {
        id: u64,
        body: String,
    },
    Remove(Vec<u64>),
    Moved(Vec<Moved>),
    Mark(marks::Marking),
}

/// Where following found comment `id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Moved {
    pub id: u64,
    pub loc: Loc,
    pub around: Around,
}

// ---------------------------------------------------------------------------------------------
// The store

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Root {
    path: PathBuf,
    touched_unix_ms: u64,
    next_id: u64,
    comments: Vec<Saved>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    marks: Vec<marks::Mark>,
}

impl Root {
    fn is_empty(&self) -> bool {
        self.comments.is_empty() && self.marks.is_empty()
    }
}

/// Every repository's comments, as saved.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Store {
    version: u32,
    roots: Vec<Root>,
}

impl Default for Store {
    fn default() -> Store {
        Store {
            version: VERSION,
            roots: Vec::new(),
        }
    }
}

impl Store {
    /// Reads `bytes`; a folder that is gone is left out once nobody touched its review for
    /// [`KEEP_GONE_MS`]. A file of another version is an error, so it is never overwritten.
    pub fn read(bytes: &[u8], now_unix_ms: u64) -> Result<Store, String> {
        let mut store: Store = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if store.version != VERSION {
            return Err(format!("unknown version {}", store.version));
        }
        store.roots.retain(|r| {
            !r.is_empty()
                && (now_unix_ms.saturating_sub(r.touched_unix_ms) < KEEP_GONE_MS || r.path.is_dir())
        });
        Ok(store)
    }

    /// The place of `root`, made when there is none.
    fn place(&mut self, root: &Path, now_unix_ms: u64) -> Result<&mut Root, &'static str> {
        if let Some(i) = self.roots.iter().position(|r| r.path == root) {
            return Ok(&mut self.roots[i]);
        }
        // JSON holds text only: such a folder could never be saved.
        if root.to_str().is_none() {
            return Err("a review cannot be kept for a folder with this name");
        }
        if self.roots.len() >= MAX_ROOTS {
            // Marks alone make room for another repository, comments never do.
            let oldest = (0..self.roots.len())
                .filter(|&i| self.roots[i].comments.is_empty())
                .min_by_key(|&i| self.roots[i].touched_unix_ms)
                .ok_or("too many repositories have review comments; send or delete some")?;
            self.roots.swap_remove(oldest);
        }
        self.roots.push(Root {
            path: root.to_path_buf(),
            touched_unix_ms: now_unix_ms,
            next_id: 1,
            comments: Vec::new(),
            marks: Vec::new(),
        });
        let last = self.roots.len() - 1;
        Ok(&mut self.roots[last])
    }

    pub fn of(&self, root: &Path) -> &[Saved] {
        self.roots
            .iter()
            .find(|r| r.path == root)
            .map_or(&[], |r| &r.comments)
    }

    /// Applies one change; whether it changed anything.
    pub fn apply(
        &mut self,
        root: &Path,
        change: Change,
        now_unix_ms: u64,
    ) -> Result<bool, &'static str> {
        const GONE: &str = "that comment is gone";
        let i = self.roots.iter().position(|r| r.path == root);
        let changed = match change {
            Change::Add { loc, around, body } => {
                let body = checked(&body)?;
                let r = self.place(root, now_unix_ms)?;
                if r.comments.len() >= MAX_COMMENTS {
                    return Err(
                        "this repository has 500 review comments already; send or delete some",
                    );
                }
                r.comments.push(Saved {
                    // Never an id handed out before, even across an emptied list.
                    id: r.next_id.max(now_unix_ms),
                    loc,
                    around,
                    body,
                    created_unix_ms: now_unix_ms,
                });
                r.next_id = r.next_id.max(now_unix_ms) + 1;
                r.touched_unix_ms = now_unix_ms;
                return Ok(true);
            }
            Change::Body { id, body } => {
                let body = checked(&body)?;
                let c = i
                    .and_then(|i| self.roots[i].comments.iter_mut().find(|c| c.id == id))
                    .ok_or(GONE)?;
                let changed = c.body != body;
                c.body = body;
                changed
            }
            Change::Remove(ids) => {
                let Some(i) = i else { return Ok(false) };
                let r = &mut self.roots[i];
                let before = r.comments.len();
                r.comments.retain(|c| !ids.contains(&c.id));
                let changed = before != r.comments.len();
                if r.is_empty() {
                    self.roots.swap_remove(i);
                    return Ok(changed);
                }
                changed
            }
            Change::Mark(marking) => {
                if i.is_none() && !marking.reviewed {
                    return Ok(false);
                }
                let r = self.place(root, now_unix_ms)?;
                let changed = r.mark(marking, now_unix_ms);
                if changed {
                    r.touched_unix_ms = now_unix_ms;
                }
                let empty = r.is_empty();
                if empty {
                    self.roots.retain(|r| r.path != root);
                }
                return Ok(changed);
            }
            Change::Moved(moved) => {
                let Some(i) = i else { return Ok(false) };
                let mut changed = false;
                for m in moved {
                    if let Some(c) = self.roots[i].comments.iter_mut().find(|c| c.id == m.id)
                        && (c.loc.as_ref() != Some(&m.loc) || c.around != m.around)
                    {
                        c.loc = Some(m.loc);
                        c.around = m.around;
                        changed = true;
                    }
                }
                // Not the user's doing: `touched_unix_ms` stays.
                return Ok(changed);
            }
        };
        if changed && let Some(i) = i {
            self.roots[i].touched_unix_ms = now_unix_ms;
        }
        Ok(changed)
    }
}

/// The trimmed body, when it may be saved.
fn checked(body: &str) -> Result<String, &'static str> {
    let body = body.trim();
    if body.is_empty() {
        Err("a comment needs some text")
    } else if body.len() > MAX_BODY {
        Err("the comment is too long (16 KiB at most)")
    } else {
        Ok(body.to_owned())
    }
}

/// Whether `loc` names lines of a file inside the repository.
pub(crate) fn check_loc(loc: &Loc) -> Result<(), &'static str> {
    let path = Path::new(&loc.path);
    let inside = !loc.path.is_empty()
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if !inside || loc.path.len() > 4096 {
        return Err("a review comment needs a path inside the repository");
    }
    let s = &loc.span;
    if s.start == 0 || s.end < s.start {
        return Err("a review comment needs a line range starting at 1");
    }
    if s.quote.len() > super::MAX_QUOTE_LINES || s.quote.iter().any(|l| l.len() > MAX_BODY) {
        return Err("the quoted lines are too long to keep");
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Following

/// When a file last changed, as far as following cares.
pub(crate) type Stamp = Option<(SystemTime, u64)>;
/// The files of a repository that comments were last looked up in.
pub(crate) type Stamps = BTreeMap<String, Stamp>;

/// The comment sits on lines of the current file, so it can move with them.
fn follows(loc: &Loc) -> bool {
    loc.span.side == Side::New
        && !matches!(loc.about, About::Commit { .. })
        && !loc.span.quote.is_empty()
        // A name that is not text cannot be opened by its shown path.
        && !loc.path.contains('\u{FFFD}')
}

/// The current file at `rel`: its stamp and, when it can be searched, its text. A deleted file
/// has no stamp and no lines.
enum File {
    Text(Stamp, String),
    /// Too large, a folder, a link: line numbers stay as they are.
    Opaque,
}

fn stamp(root: &Path, rel: &str) -> Option<Stamp> {
    match std::fs::symlink_metadata(root.join(rel)) {
        Ok(m) if m.is_file() && m.len() <= MAX_FILE => Some(Some((m.modified().ok()?, m.len()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(None),
        _ => None,
    }
}

fn read(root: &Path, rel: &str) -> File {
    let Some(stamp) = stamp(root, rel) else {
        return File::Opaque;
    };
    if stamp.is_none() {
        return File::Text(None, String::new());
    }
    match std::fs::read(root.join(rel)) {
        Ok(bytes) => File::Text(stamp, String::from_utf8_lossy(&bytes).into_owned()),
        Err(_) => File::Opaque,
    }
}

/// Looks the comments of `root` up in the files on disk. Files whose stamp is still the one in
/// `seen` are skipped. Returns what moved and the stamps to pass next time. Blocking.
pub(crate) fn follow(root: &Path, comments: &[Saved], seen: &Stamps) -> (Vec<Moved>, Stamps) {
    let mut stamps = Stamps::new();
    let mut moved = Vec::new();
    let paths: HashSet<&str> = comments
        .iter()
        .filter_map(|c| c.loc.as_ref())
        .filter(|l| follows(l))
        .map(|l| l.path.as_str())
        .collect();
    for path in paths {
        if let (Some(old), Some(now)) = (seen.get(path), stamp(root, path))
            && *old == now
        {
            stamps.insert(path.to_owned(), now);
            continue;
        }
        let File::Text(at, text) = read(root, path) else {
            continue;
        };
        stamps.insert(path.to_owned(), at);
        let lines: Vec<&str> = text.lines().collect();
        for c in comments {
            let Some(loc) = c.loc.as_ref().filter(|l| l.path == path && follows(l)) else {
                continue;
            };
            let (loc, around) = step(loc, &c.around, &lines);
            if c.loc.as_ref() != Some(&loc) || c.around != around {
                moved.push(Moved {
                    id: c.id,
                    loc,
                    around,
                });
            }
        }
    }
    (moved, stamps)
}

/// `loc` and its surroundings in the file as it is now.
fn step(loc: &Loc, around: &Around, lines: &[&str]) -> (Loc, Around) {
    let (start, end, place) = locate(&loc.span, around, lines);
    let loc = Loc {
        span: Span {
            start,
            end,
            ..loc.span.clone()
        },
        place,
        ..loc.clone()
    };
    // The surroundings are renewed only while the comment's own text vouches for the spot.
    let around = if place == Place::Exact {
        surroundings(&loc.span, lines)
    } else {
        around.clone()
    };
    (loc, around)
}

fn surroundings(span: &Span, lines: &[&str]) -> Around {
    let own = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect();
    let first = (span.start as usize).saturating_sub(1).min(lines.len());
    let last = (span.end as usize).min(lines.len());
    Around {
        before: own(&lines[first.saturating_sub(CONTEXT)..first]),
        after: own(&lines[last..(last + CONTEXT).min(lines.len())]),
        unique: matches(&span.quote, lines).nth(1).is_none(),
    }
}

/// Ties a new comment to the file on disk: the diff it was made in may show an older version (the
/// index), so the quoted lines nearest its numbers win. Blocking.
pub(crate) fn settle(root: &Path, loc: Loc) -> (Loc, Around) {
    let bare = Around::default();
    if !follows(&loc) {
        return (loc, bare);
    }
    let File::Text(_, text) = read(root, &loc.path) else {
        return (loc, bare);
    };
    let lines: Vec<&str> = text.lines().collect();
    let old = loc.span.start as usize - 1;
    let len = loc.span.quote.len();
    let nearest = matches(&loc.span.quote, &lines).min_by_key(|i| i.abs_diff(old));
    match nearest {
        Some(i) => {
            let loc = moved_to(&loc, i, len, lines.len());
            let around = surroundings(&loc.span, &lines);
            (loc, around)
        }
        None => step(&loc, &bare, &lines),
    }
}

fn moved_to(loc: &Loc, i: usize, quoted: usize, total: usize) -> Loc {
    let range = (loc.span.end - loc.span.start) as usize + 1;
    let end = (i + range.max(quoted)).min(total);
    Loc {
        span: Span {
            start: i as u32 + 1,
            end: end as u32,
            ..loc.span.clone()
        },
        place: Place::Exact,
        ..loc.clone()
    }
}

/// The positions where `quote` stands in `lines`: exactly, else ignoring indentation.
fn matches<'a>(quote: &'a [String], lines: &'a [&'a str]) -> impl Iterator<Item = usize> + 'a {
    let find = move |exact: bool| {
        lines
            .windows(quote.len())
            .enumerate()
            .filter(move |(_, w)| {
                w.iter()
                    .zip(quote)
                    .all(|(a, b)| if exact { a == b } else { a.trim() == b.trim() })
            })
            .map(|(i, _)| i)
    };
    let exact = find(true).next().is_some();
    find(exact)
}

/// How much a line says about where it stands: nothing (blank), little (`}`), something.
fn weight(line: &str) -> usize {
    if line.trim().is_empty() {
        0
    } else if line.chars().filter(|c| c.is_alphanumeric()).take(3).count() < 3 {
        1
    } else {
        2
    }
}

/// How well the lines right above position `at` agree with `around.before`.
fn above(around: &Around, lines: &[&str], at: usize) -> usize {
    around
        .before
        .iter()
        .rev()
        .zip(lines[..at].iter().rev())
        .take_while(|(a, b)| a.trim() == b.trim())
        .map(|(a, _)| weight(a))
        .sum()
}

/// How well the lines from position `at` on agree with `around.after`.
fn below(around: &Around, lines: &[&str], at: usize) -> usize {
    around
        .after
        .iter()
        .zip(&lines[at.min(lines.len())..])
        .take_while(|(a, b)| a.trim() == b.trim())
        .map(|(a, _)| weight(a))
        .sum()
}

/// The lines (1-based, inclusive) `span` stands on in `lines` now, and what became of them.
fn locate(span: &Span, around: &Around, lines: &[&str]) -> (u32, u32, Place) {
    let total = lines.len();
    let quoted = span.quote.len();
    let range = ((span.end - span.start) as usize + 1).max(quoted);
    let old = span.start as usize - 1;
    if total == 0 {
        return (span.start, span.end, Place::Gone);
    }
    let shown = |from: usize, to: usize, place: Place| {
        let from = from.min(total - 1);
        let to = to.clamp(from + 1, total);
        (from as u32 + 1, to as u32, place)
    };
    // The end of a range longer than its quote: where the lines below it are, if nearby.
    let end_from = |i: usize| {
        let expected = i + range;
        if range == quoted || around.after.iter().all(|l| weight(l) == 0) {
            return expected;
        }
        let full: usize = around.after.iter().map(|l| weight(l)).sum();
        (i + quoted..=(expected + DRIFT).min(total))
            .filter(|&r| below(around, lines, r) == full)
            .min_by_key(|r| r.abs_diff(expected))
            .unwrap_or(expected)
    };

    // Where the surroundings are.
    let best = |score: &dyn Fn(usize) -> usize, near: usize| {
        (0..=total)
            .map(|p| (score(p), Reverse(p.abs_diff(near)), p))
            .filter(|(s, ..)| *s > 0)
            .max()
            .map(|(s, _, p)| (s, p))
    };
    let top = best(&|p| above(around, lines, p), old);
    let bottom = best(&|p| below(around, lines, p), old + range);
    let gap = match (top, bottom) {
        (Some((a, p)), Some((b, r))) if p <= r && r - p <= range + GROWTH => Some((a + b, p, r)),
        _ => None,
    };
    let support = match (gap, top, bottom) {
        (Some((s, ..)), ..) => s,
        (None, a, b) => a.map_or(0, |t| t.0).max(b.map_or(0, |t| t.0)),
    };

    let spots: Vec<usize> = matches(&span.quote, lines).collect();
    let score = |i: usize| above(around, lines, i) + below(around, lines, i + range);
    if let Some((_, p, r)) = gap
        && let Some(&i) = spots
            .iter()
            .filter(|&&i| p <= i && i + quoted <= r)
            .max_by_key(|&&i| (score(i), Reverse(i.abs_diff(old))))
    {
        return shown(i, end_from(i), Place::Exact);
    }
    let strong = span.quote.iter().any(|l| weight(l) == 2);
    if let Some(&i) = spots
        .iter()
        .max_by_key(|&&i| (score(i), Reverse(i.abs_diff(old))))
    {
        let known: usize = around
            .before
            .iter()
            .chain(&around.after)
            .map(|l| weight(l))
            .sum();
        let needed = if strong { 2 } else { known.div_ceil(2).max(1) };
        let vouched = score(i) >= needed && score(i) >= support;
        // Text that stood twice may be the other copy now.
        let only = strong && around.unique && spots.len() == 1;
        // Nothing around it to go by (the quote was the whole file, or blank lines around it).
        let unmoved = known == 0 && i == old;
        if vouched || only || unmoved {
            return shown(i, end_from(i), Place::Exact);
        }
    }

    match (gap, top, bottom) {
        (Some((_, p, r)), ..) if p == r => shown(p, p + 1, Place::Gone),
        (Some((_, p, r)), ..) => shown(p, r, Place::Edited),
        (None, Some((a, p)), b) if b.is_none_or(|(b, _)| a >= b) => {
            shown(p, p + range, Place::Edited)
        }
        (None, _, Some((_, r))) => shown(r.saturating_sub(range), r, Place::Edited),
        _ => shown(old, old + range, Place::Edited),
    }
}

#[cfg(test)]
mod tests;
