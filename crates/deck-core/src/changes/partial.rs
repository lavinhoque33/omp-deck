//! Moving single lines of a file's change into or out of the index, and committing what is
//! staged.
//!
//! The lines are the ones of a diff the user looked at. That diff is read again first and must be
//! the same one, so a pick made in an outdated one changes nothing. The change itself is a patch
//! `git apply --cached` puts on the index, which checks it once more under its lock; the file on
//! disk is never written.
//!
//! A commit is made from a copy of the index that is known to be what the user looked at. Anything
//! an agent or a shell stages while it is made, or while its hooks run, stays staged and is not
//! part of it ([`Staged`]).

use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::{
    Budget, ChangedFile, ChangesError, DIFF_FLAGS, DiffSide, FileDiff, MAX_DIFF_BYTES,
    READ_TIMEOUT, SCAN_TIMEOUT, WRITE_TIMEOUT, check_operand, failed, finish_diff, is_executable,
    literal, raw_diff, status, synth_content, verify_root,
};
use crate::{git, platform};

/// Hooks and a signing prompt run inside a commit.
const COMMIT_TIMEOUT: Duration = Duration::from_secs(600);

/// Changed lines of one file's diff, as inclusive ranges of line numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Picked {
    /// Lines the change takes away, by their number before it.
    pub removed: Vec<(u32, u32)>,
    /// Lines it adds, by their number after it.
    pub added: Vec<(u32, u32)>,
}

impl Picked {
    pub fn is_empty(&self) -> bool {
        self.removed.is_empty() && self.added.is_empty()
    }

    pub fn remove(&mut self, line: u32) {
        push(&mut self.removed, line);
    }

    pub fn add(&mut self, line: u32) {
        push(&mut self.added, line);
    }
}

/// Adds a line; those of a diff come in order.
fn push(ranges: &mut Vec<(u32, u32)>, line: u32) {
    match ranges.last_mut() {
        Some((_, end)) if end.checked_add(1) == Some(line) => *end = line,
        _ => ranges.push((line, line)),
    }
}

fn has(ranges: &[(u32, u32)], line: u32) -> bool {
    ranges.iter().any(|(a, b)| (*a..=*b).contains(&line))
}

/// Names a diff, to say later which one was looked at: by its `text`, or by
/// [`FileDiff::exact`] where the text does not show every byte.
pub fn fingerprint(text: &str, exact: Option<&str>) -> String {
    exact.map_or_else(|| digest(text.as_bytes()), str::to_owned)
}

pub(super) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

struct Line<'a> {
    /// Its number on its own side.
    nr: u32,
    text: &'a [u8],
    /// `\ No newline at end of file` follows.
    open: bool,
}

/// Lines both sides have, or lines one side has instead of the other's.
enum Run<'a> {
    Same(Vec<Line<'a>>),
    Changed {
        removed: Vec<Line<'a>>,
        added: Vec<Line<'a>>,
    },
}

struct Hunk<'a> {
    old: u32,
    new: u32,
    runs: Vec<Run<'a>>,
}

/// The diff of one file.
#[derive(Default)]
struct FilePatch<'a> {
    /// The mode of a file that is new or gone, if it is one.
    created: Option<&'a [u8]>,
    deleted: Option<&'a [u8]>,
    hunks: Vec<Hunk<'a>>,
}

fn by_file(why: &'static str) -> ChangesError {
    ChangesError::ByFileOnly(why)
}

const NO_LINES: &str = "it has no lines to choose from";

fn parse(diff: &[u8]) -> Result<FilePatch<'_>, ChangesError> {
    let odd = || by_file("its diff could not be read line by line");
    let mut patch = FilePatch::default();
    let mut files = 0;
    // Lines of the hunk that are still to come, and the numbers of the next ones.
    let (mut left_old, mut left_new) = (0u32, 0u32);
    let (mut old, mut new) = (0u32, 0u32);
    for line in diff.split_inclusive(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        if left_old > 0 || left_new > 0 {
            let runs = &mut patch.hunks.last_mut().ok_or_else(odd)?.runs;
            let (&kind, text) = line.split_first().ok_or_else(odd)?;
            let (takes_old, takes_new) = match kind {
                b' ' => (true, true),
                b'-' => (true, false),
                b'+' => (false, true),
                b'\\' => {
                    open_last(runs);
                    continue;
                }
                _ => return Err(odd()),
            };
            let line = |nr| Line {
                nr,
                text,
                open: false,
            };
            match (kind, runs.last_mut()) {
                (b' ', Some(Run::Same(lines))) => lines.push(line(old)),
                (b' ', _) => runs.push(Run::Same(vec![line(old)])),
                (b'-', Some(Run::Changed { removed, added })) if added.is_empty() => {
                    removed.push(line(old));
                }
                (b'-', _) => runs.push(Run::Changed {
                    removed: vec![line(old)],
                    added: Vec::new(),
                }),
                (_, Some(Run::Changed { added, .. })) => added.push(line(new)),
                (..) => runs.push(Run::Changed {
                    removed: Vec::new(),
                    added: vec![line(new)],
                }),
            }
            let step = |on: bool, left: &mut u32, nr: &mut u32| -> Option<()> {
                if on {
                    *left = left.checked_sub(1)?;
                    *nr = nr.checked_add(1)?;
                }
                Some(())
            };
            step(takes_old, &mut left_old, &mut old).ok_or_else(odd)?;
            step(takes_new, &mut left_new, &mut new).ok_or_else(odd)?;
        } else if line.starts_with(b"@@ ") {
            let (a, b, c, d) = std::str::from_utf8(line)
                .ok()
                .or_else(|| {
                    // The heading after the numbers may be cut inside a character.
                    let end = line.windows(3).skip(3).position(|w| w == b" @@")? + 6;
                    std::str::from_utf8(&line[..end]).ok()
                })
                .and_then(hunk_numbers)
                .ok_or_else(odd)?;
            (old, left_old, new, left_new) = (a, b, c, d);
            patch.hunks.push(Hunk {
                old: a,
                new: c,
                runs: Vec::new(),
            });
        } else if line.starts_with(b"\\") {
            open_last(&mut patch.hunks.last_mut().ok_or_else(odd)?.runs);
        } else if line.starts_with(b"diff ") {
            files += 1;
        } else if let Some(mode) = line.strip_prefix(b"new file mode ") {
            patch.created = Some(mode);
        } else if let Some(mode) = line.strip_prefix(b"deleted file mode ") {
            patch.deleted = Some(mode);
        }
        let special = |mode: &[u8]| mode == b"120000" || mode == b"160000";
        if line.starts_with(b"index ") && special(line.rsplit(|&b| b == b' ').next().unwrap_or(&[]))
            || [patch.created, patch.deleted]
                .into_iter()
                .flatten()
                .any(special)
        {
            return Err(by_file("it is a link or a submodule"));
        }
    }
    if files != 1 {
        return Err(by_file(if files == 0 {
            NO_LINES
        } else {
            "its kind changed too"
        }));
    }
    if left_old > 0 || left_new > 0 {
        return Err(odd());
    }
    Ok(patch)
}

/// The line read last ends without a line break.
fn open_last(runs: &mut [Run<'_>]) {
    let last = match runs.last_mut() {
        Some(Run::Same(lines)) => lines.last_mut(),
        Some(Run::Changed { removed, added }) if added.is_empty() => removed.last_mut(),
        Some(Run::Changed { added, .. }) => added.last_mut(),
        None => None,
    };
    if let Some(line) = last {
        line.open = true;
    }
}

/// `@@ -a[,b] +c[,d] @@…` → `(a, b, c, d)`.
pub(crate) fn hunk_numbers(line: &str) -> Option<(u32, u32, u32, u32)> {
    let (old, rest) = line.strip_prefix("@@ -")?.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let range = |s: &str| -> Option<(u32, u32)> {
        match s.split_once(',') {
            Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
            None => Some((s.parse().ok()?, 1)),
        }
    };
    let ((a, b), (c, d)) = (range(old)?, range(new)?);
    Some((a, b, c, d))
}

/// A line of the patch to apply. `Keep` and `Drop` are lines of the index.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Keep,
    Drop,
    Put,
}

/// The patch that moves the picked lines into the index, or (`back`) what they stand for out of
/// it. `None` when no line of it is picked.
fn build(patch: &FilePatch<'_>, picked: &Picked, back: bool, name: &str) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    let mut shift = 0i64;
    let mut whole = true;
    for hunk in &patch.hunks {
        let mut out: Vec<(Op, &[u8], bool)> = Vec::new();
        let mut touched = false;
        for run in &hunk.runs {
            let (removed, added) = match run {
                Run::Same(lines) => {
                    out.extend(lines.iter().map(|l| (Op::Keep, l.text, l.open)));
                    continue;
                }
                Run::Changed { removed, added } => (removed, added),
            };
            // The index has the lines of one side; those of the other one can come in. Line by
            // line, so a pair that is picked stays where it was between its neighbours.
            let (here, there) = if back {
                ((added, &picked.added), (removed, &picked.removed))
            } else {
                ((removed, &picked.removed), (added, &picked.added))
            };
            for i in 0..here.0.len().max(there.0.len()) {
                if let Some(l) = here.0.get(i) {
                    let on = has(here.1, l.nr);
                    (touched, whole) = (touched || on, whole && on);
                    out.push((if on { Op::Drop } else { Op::Keep }, l.text, l.open));
                }
                if let Some(l) = there.0.get(i) {
                    let on = has(there.1, l.nr);
                    (touched, whole) = (touched || on, whole && on);
                    if on {
                        out.push((Op::Put, l.text, l.open));
                    }
                }
            }
        }
        if !touched {
            continue;
        }
        // Only the last line can be without a line break; one that is followed now gets it.
        let last = out.iter().rposition(|(op, ..)| *op != Op::Drop);
        let count = |op| out.iter().filter(|(o, ..)| *o == op).count() as i64;
        let (kept, dropped, put) = (count(Op::Keep), count(Op::Drop), count(Op::Put));
        let start = i64::from(if back { hunk.new } else { hunk.old });
        let (before, after) = (kept + dropped, kept + put);
        // A side without lines names the line before them.
        let first = start + i64::from(before == 0) + shift - i64::from(after == 0);
        body.extend_from_slice(format!("@@ -{start},{before} +{first},{after} @@\n").as_bytes());
        shift += after - before;
        for (i, (op, text, open)) in out.iter().enumerate() {
            let followed = last.is_some_and(|last| i < last);
            let mut line = |mark: u8, open: bool| {
                body.push(mark);
                body.extend_from_slice(text);
                body.push(b'\n');
                if open {
                    body.extend_from_slice(b"\\ No newline at end of file\n");
                }
            };
            match op {
                Op::Keep if *open && followed => {
                    line(b'-', true);
                    line(b'+', false);
                }
                Op::Keep => line(b' ', *open),
                Op::Drop => line(b'-', *open),
                Op::Put => line(b'+', *open && !followed),
            }
        }
    }
    if body.is_empty() {
        return None;
    }
    // A file that is new or gone on that side is so as a whole.
    let (absent, gone) = if back {
        (patch.deleted, patch.created.filter(|_| whole))
    } else {
        (patch.created, patch.deleted.filter(|_| whole))
    };
    let (a, b) = (quoted("a/", name), quoted("b/", name));
    let mut out = format!("diff --git {a} {b}\n").into_bytes();
    for (what, mode) in [("new", absent), ("deleted", gone)] {
        if let Some(mode) = mode {
            out.extend_from_slice(format!("{what} file mode ").as_bytes());
            out.extend_from_slice(mode);
            out.push(b'\n');
        }
    }
    let nothing = "/dev/null".to_owned();
    let from = if absent.is_some() { &nothing } else { &a };
    let to = if gone.is_some() { &nothing } else { &b };
    out.extend_from_slice(format!("--- {from}\n+++ {to}\n").as_bytes());
    out.extend_from_slice(&body);
    Some(out)
}

/// A path as patches name it.
fn quoted(side: &str, name: &str) -> String {
    if !name.contains(|c: char| c.is_ascii_control() || c == '"' || c == '\\') {
        return format!("{side}{name}");
    }
    let mut out = format!("\"{side}");
    for c in name.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c.is_ascii_control() => out.push_str(&format!("\\{:03o}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Stages the picked lines of `file`'s change on `side`, or unstages them when that is the
/// staged one. `seen` is the [`fingerprint`] of the diff they were picked in: any other diff than
/// that one changes nothing.
pub fn move_lines(
    root: &Path,
    file: &ChangedFile,
    side: DiffSide,
    seen: &str,
    picked: &Picked,
) -> Result<(), ChangesError> {
    check_operand(&file.os_path)?;
    let Some(name) = file.os_path.to_str() else {
        return Err(by_file("its name is not plain text"));
    };
    if file.conflicted {
        return Err(by_file("it has conflicts to resolve"));
    }
    verify_root(root)?;
    let back = side == DiffSide::Staged;
    let raw = match side {
        DiffSide::Untracked => untracked(root, file, seen)?,
        DiffSide::Staged | DiffSide::Unstaged => {
            let raw = raw_diff(root, file, side)?;
            let shown = finish_diff(&raw);
            if shown.binary {
                return Err(by_file(NO_LINES));
            }
            if shown.fingerprint() != seen {
                return Err(ChangesError::Stale);
            }
            if shown.truncated {
                return Err(by_file("its diff is too long to be shown whole"));
            }
            raw
        }
    };
    let patch = build(&parse(&raw)?, picked, back, name).ok_or_else(|| by_file(NO_LINES))?;
    apply(root, &patch)
}

/// Puts `patch` on the index, when the index still has the lines it starts from.
fn apply(root: &Path, patch: &[u8]) -> Result<(), ChangesError> {
    let input = temporary(patch)?;
    let args: [&OsStr; 5] = [
        "apply".as_ref(),
        "--cached".as_ref(),
        "--whitespace=nowarn".as_ref(),
        "--no-ignore-whitespace".as_ref(),
        input.path().as_os_str(),
    ];
    let out = git::run_bytes(
        literal(git::command(root, &args, false)),
        WRITE_TIMEOUT,
        1 << 20,
    )?;
    if out.ok() {
        Ok(())
    } else {
        Err(failed("git apply", &out))
    }
}

/// The diff of an untracked file from its bytes, when it is the one that was `seen`.
fn untracked(root: &Path, file: &ChangedFile, seen: &str) -> Result<Vec<u8>, ChangesError> {
    if file.is_dir {
        return Err(by_file("it is a folder"));
    }
    // Read once, and never through a link: these bytes are compared and staged.
    let mut source =
        platform::open_regular_file(&root.join(&file.os_path)).map_err(|e| match e.kind() {
            ErrorKind::InvalidInput => by_file("it is a link or not a regular file"),
            ErrorKind::NotFound => ChangesError::Stale,
            _ => ChangesError::Io(e),
        })?;
    let mode = if is_executable(&source.metadata()?) {
        "100755"
    } else {
        "100644"
    };
    let mut content = Vec::new();
    (&mut source)
        .take(MAX_DIFF_BYTES as u64 + 1)
        .read_to_end(&mut content)?;
    let (mut text, mut budget, mut shown) = <(String, Budget, FileDiff)>::default();
    if synth_content(
        &file.os_path,
        mode,
        &content,
        &mut text,
        &mut budget,
        &mut shown,
    ) {
        return Err(by_file(NO_LINES));
    }
    if fingerprint(&text, shown.exact.as_deref()) != seen {
        return Err(ChangesError::Stale);
    }
    if budget.truncated {
        return Err(by_file("its diff is too long to be shown whole"));
    }
    let head = text.find("\n@@ ").ok_or_else(|| by_file(NO_LINES))? + 1;
    let start = head + text[head..].find('\n').map_or(0, |i| i + 1);
    let mut raw = text.as_bytes()[..start].to_vec();
    for line in content.split_inclusive(|&b| b == b'\n') {
        raw.push(b'+');
        raw.extend_from_slice(line);
        if !line.ends_with(b"\n") {
            raw.extend_from_slice(b"\n\\ No newline at end of file\n");
        }
    }
    // What `git add` would store may not be what is in the file.
    let stored = |filters: &[&str]| -> Result<Vec<u8>, ChangesError> {
        let mut args: Vec<&OsStr> = vec!["hash-object".as_ref()];
        args.extend(filters.iter().map(OsStr::new));
        args.extend([OsStr::new("--"), file.os_path.as_os_str()]);
        let out = git::run_bytes(git::command(root, &args, true), READ_TIMEOUT, 1 << 16)?;
        if out.ok() {
            Ok(out.stdout)
        } else {
            Err(failed("git hash-object", &out))
        }
    };
    if stored(&[])? != stored(&["--no-filters"])? {
        return Err(by_file(
            "git stores it differently from how it is on disk (line endings or a filter)",
        ));
    }
    Ok(raw)
}

fn temporary(content: &[u8]) -> std::io::Result<tempfile::NamedTempFile> {
    let mut file = tempfile::Builder::new()
        .prefix("omp-deck-git-")
        .tempfile()?;
    file.write_all(content)?;
    file.flush()?;
    Ok(file)
}

/// Commits what is staged and nothing else, and returns the commit's short id. `index` is
/// [`Changes::index`](super::Changes::index) of the listing the user looked at: anything else
/// staged since, or another branch or commit checked out, commits nothing. Hooks and signing run
/// as git is set up.
pub fn commit(root: &Path, message: &str, index: &str) -> Result<String, ChangesError> {
    let message = message.trim();
    if message.is_empty() {
        return Err(ChangesError::Git {
            command: "git commit".into(),
            stderr: "the message is empty".into(),
        });
    }
    verify_root(root)?;
    Staged::take(root, index)?.commit(message)
}

/// The git commands whose output says on top of what a commit is made: the commit, the branch,
/// and a merge or cherry-pick this commit would conclude.
const PLACE: [&str; 4] = [
    "rev-parse -q --verify HEAD",
    "symbolic-ref -q HEAD",
    "rev-parse -q --verify MERGE_HEAD",
    "rev-parse -q --verify CHERRY_PICK_HEAD",
];
const MOVED: &str = "omp-deck: HEAD moved";

/// What the user saw staged, on top of what they saw checked out.
///
/// `git commit` runs with a copy of the index (`GIT_INDEX_FILE`, which hooks get for
/// `git commit <path>` too), so nothing staged later gets into it. The copy is of no use on top of
/// another commit: it would take that commit's changes back. Git notes the commit it builds on
/// when it starts and puts the new one in place only while the branch is still there. Between the
/// two it runs the message editor, and the one used here checks the place instead.
struct Staged<'a> {
    root: &'a Path,
    dir: tempfile::TempDir,
    place: String,
}

impl<'a> Staged<'a> {
    fn take(root: &'a Path, index: &str) -> Result<Self, ChangesError> {
        let mut place = Vec::new();
        for command in PLACE {
            let args: Vec<&str> = command.split(' ').collect();
            let out = git::run_bytes(git::command(root, &args, true), READ_TIMEOUT, 1 << 16)?;
            place.push(String::from_utf8_lossy(&out.stdout).trim().to_owned());
        }
        let real = git::run_bytes(
            git::command(root, &["rev-parse", "--git-path", "index"], true),
            READ_TIMEOUT,
            1 << 16,
        )?;
        if !real.ok() {
            return Err(failed("git rev-parse", &real));
        }
        let real = String::from_utf8_lossy(&real.stdout);
        let real = root.join(git::native(real.trim_end_matches(['\n', '\r'])));
        let staged = Self {
            root,
            dir: tempfile::Builder::new()
                .prefix("omp-deck-commit-")
                .tempdir()?,
            place: place.join(" "),
        };
        match std::fs::copy(&real, staged.index()) {
            // Git takes files as old as the index for possibly changed; keep its age.
            Ok(_) => std::fs::File::options()
                .write(true)
                .open(staged.index())?
                .set_modified(std::fs::metadata(&real)?.modified()?)?,
            // Nothing was ever staged.
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let (_, _, seen) = status(root, Some(&staged.index()))?;
        if seen == index {
            Ok(staged)
        } else {
            Err(ChangesError::StagedChanged)
        }
    }

    fn index(&self) -> PathBuf {
        self.dir.path().join("index")
    }

    fn git<S: AsRef<OsStr>>(&self, args: &[S], read_only: bool) -> Command {
        let mut cmd = git::command(self.root, args, read_only);
        cmd.env("GIT_INDEX_FILE", self.index());
        cmd
    }

    /// The tree the copy stands for; `None` while it has conflicts.
    fn tree(&self) -> Option<String> {
        let out = git::run_bytes(self.git(&["write-tree"], false), WRITE_TIMEOUT, 1 << 16).ok()?;
        out.ok()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    fn commit(self, message: &str) -> Result<String, ChangesError> {
        let before = self.tree();
        let input = temporary(format!("{message}\n").as_bytes())?;
        let args: [&OsStr; 7] = [
            "commit".as_ref(),
            "--quiet".as_ref(),
            "--cleanup=whitespace".as_ref(),
            "--no-status".as_ref(),
            "--edit".as_ref(),
            "-F".as_ref(),
            input.path().as_os_str(),
        ];
        let place = PLACE.map(|command| format!("$(git {command})")).join(" ");
        let mut cmd = self.git(&args, false);
        cmd.env("OMP_DECK_PLACE", &self.place).env(
            "GIT_EDITOR",
            format!(
                "test \"{place}\" = \"$OMP_DECK_PLACE\" || {{ echo '{MOVED}' >&2; exit 1; }}; :"
            ),
        );
        let out = git::run_bytes(cmd, COMMIT_TIMEOUT, 1 << 20)?;
        if !out.ok() {
            return Err(if out.stderr.contains(MOVED) {
                ChangesError::StagedChanged
            } else {
                failed("git commit", &out)
            });
        }
        let id = git::run_bytes(
            git::command(self.root, &["rev-parse", "--short", "HEAD"], true),
            READ_TIMEOUT,
            1 << 16,
        )?;
        if let (Some(before), Some(after)) = (before, self.tree())
            && before != after
        {
            self.carry(&before, &after);
        }
        Ok(String::from_utf8_lossy(&id.stdout).trim().to_owned())
    }

    /// A hook staged something (a formatter that adds what it changed), which is in the commit and
    /// in the copy. Stages it in the user's index as well, except where that has something else by
    /// now.
    fn carry(&self, before: &str, after: &str) {
        let diff = |extra: &[&OsStr]| -> Result<Vec<u8>, ChangesError> {
            let mut args: Vec<OsString> = DIFF_FLAGS.iter().map(OsString::from).collect();
            args.extend(["--binary", "--full-index", "--no-renames"].map(OsString::from));
            args.extend([before, after].map(OsString::from));
            args.extend(extra.iter().map(OsString::from));
            let out = git::run_bytes(
                literal(git::command(self.root, &args, true)),
                SCAN_TIMEOUT,
                64 << 20,
            )?;
            if out.ok() {
                Ok(out.stdout)
            } else {
                Err(failed("git diff", &out))
            }
        };
        if diff(&[]).and_then(|patch| apply(self.root, &patch)).is_ok() {
            return;
        }
        let names = match diff(&["--name-only".as_ref(), "-z".as_ref()]) {
            Ok(names) => names,
            Err(e) => return log::warn!("what a commit hook staged is not in the index: {e}"),
        };
        for name in names.split(|&b| b == 0).filter(|n| !n.is_empty()) {
            let name = super::os_string(name);
            if let Err(e) = diff(&["--".as_ref(), &name]).and_then(|patch| apply(self.root, &patch))
            {
                log::warn!(
                    "what a commit hook staged of {} is not in the index: {e}",
                    name.display()
                );
            }
        }
    }
}

#[cfg(test)]
mod tests;
