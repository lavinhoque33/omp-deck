//! What a stretch of an agent's finished work changed, put together from the patches its own tools
//! recorded: the tool cards of a conversation, or the calls of an agent's transcript.
//!
//! Nothing here looks at the checkout, which may have changed since. What the record leaves out is
//! said ([`Gap`]) instead of guessed.

use std::{ops::Range, path::Path};

use deck_core::agents::TranscriptItem;
use serde_json::Value;

use crate::{
    changes_view::{DiffModel, FileKey, Section, ShownDiff},
    chat_view::{
        prop_value,
        snap::{SNode, Snap},
    },
};

/// Lines of one patch shown at most.
const MAX_LINES: usize = 20_000;
/// Bytes at which [`deck_core::agents`] cuts a string argument.
const MAX_ARGUMENT: usize = 16 * 1024;

/// The name of a file whose name was not recorded.
const UNKNOWN: &str = "(file not recorded)";

/// What became of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Added,
    /// Put down whole; whether it replaced a file was not recorded.
    Written,
    Modified,
    Deleted,
}

impl Op {
    pub fn word(self) -> &'static str {
        match self {
            Self::Added => "Added",
            Self::Written => "Written",
            Self::Modified => "Modified",
            Self::Deleted => "Deleted",
        }
    }

    /// What two changes of a file, one after the other, amount to.
    fn then(self, next: Self) -> Self {
        match (self, next) {
            (_, Self::Deleted) => Self::Deleted,
            (Self::Added | Self::Written, _) => self,
            _ => Self::Modified,
        }
    }
}

/// What the record of a patch leaves out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gap {
    /// A written file: whether it replaced one was not recorded.
    Whole,
    /// Only how many lines changed.
    Counts,
    Missing,
    /// The written text was cut when it was recorded.
    Cut,
    Long,
    /// A rewrite that was only proposed; another call applied or dropped it.
    Proposed,
    Deleted,
}

impl Gap {
    pub fn text(self) -> &'static str {
        match self {
            Self::Whole => {
                "The whole file as it was written. What it replaced, if anything, was not recorded."
            }
            Self::Counts => "Only the number of changed lines was recorded, not the lines.",
            Self::Missing => "The changed lines were not recorded.",
            Self::Cut => "The written text was cut when it was recorded.",
            Self::Long => "Only the first 20 000 lines are shown.",
            Self::Proposed => "Only proposed here. Whether it was applied is not recorded with it.",
            Self::Deleted => "The deleted lines were not recorded.",
        }
    }

    /// Whether lines are missing from the patch.
    pub fn incomplete(self) -> bool {
        self != Self::Whole
    }
}

/// One tool call's change of one file.
#[derive(Debug, PartialEq, Eq)]
pub struct Patch {
    /// The node or call id of the tool.
    pub tool: String,
    /// The tool as its card names it.
    pub by: String,
    pub gap: Option<Gap>,
    /// Its rows, headers included.
    pub rows: Range<usize>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct File {
    /// Relative to the folder the agent works in when it is below it.
    pub path: String,
    pub renamed_from: Option<String>,
    pub op: Op,
    pub added: u32,
    pub removed: u32,
    pub patches: Vec<Patch>,
    pub rows: Range<usize>,
}

impl File {
    pub fn incomplete(&self) -> bool {
        self.patches
            .iter()
            .any(|p| p.gap.is_some_and(Gap::incomplete))
    }
}

/// Changes whose patches are not here: a subagent's own transcript has them.
#[derive(Debug, PartialEq, Eq)]
pub struct Elsewhere {
    pub tool: String,
    pub name: String,
    pub added: u32,
    pub removed: u32,
}

/// A row that is not a line of a patch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Head {
    File(usize),
    /// `(file, patch)`: one of several patches of a file.
    Patch(usize, usize),
    Gap(Gap),
}

/// The changes of a stretch of work as one document.
pub struct Recorded {
    pub title: String,
    /// In the order they were first changed.
    pub files: Vec<File>,
    pub elsewhere: Vec<Elsewhere>,
    pub shown: ShownDiff,
    /// By row.
    heads: Vec<(usize, Head)>,
}

impl Recorded {
    pub fn heads(&self) -> &[(usize, Head)] {
        &self.heads
    }

    pub fn head(&self, row: usize) -> Option<Head> {
        let at = self
            .heads
            .binary_search_by_key(&row, |(row, _)| *row)
            .ok()?;
        Some(self.heads[at].1)
    }

    /// The file `row` belongs to.
    pub fn file_at(&self, row: usize) -> usize {
        self.files
            .partition_point(|file| file.rows.start <= row)
            .saturating_sub(1)
    }
}

/// A file while its patches are collected.
struct Draft {
    path: String,
    renamed_from: Option<String>,
    op: Op,
    added: u32,
    removed: u32,
    patches: Vec<(Patch, String)>,
}

/// Collects the patches of tool calls in the order they were made.
pub struct Recorder<'a> {
    dir: Option<&'a str>,
    /// Whether the changed lines are kept too, not only what changed and how much.
    full: bool,
    files: Vec<Draft>,
    elsewhere: Vec<Elsewhere>,
    written: u32,
}

/// The call a patch belongs to.
struct Call<'a> {
    tool: &'a str,
    by: String,
    op: Op,
    gap: Option<Gap>,
    renamed_from: Option<&'a str>,
}

impl<'a> Recorder<'a> {
    pub fn new(dir: &'a Path) -> Self {
        Self {
            dir: dir.to_str().filter(|dir| !dir.is_empty()),
            full: true,
            files: Vec::new(),
            elsewhere: Vec::new(),
            written: 0,
        }
    }

    /// Only which files changed, and by how many lines.
    pub fn counting(dir: &'a Path) -> Self {
        Self {
            full: false,
            ..Self::new(dir)
        }
    }

    /// Every changed file, and the name it had when it was renamed.
    pub fn into_paths(self) -> Vec<(String, Option<String>)> {
        self.files
            .into_iter()
            .map(|f| (f.path, f.renamed_from))
            .collect()
    }

    /// Lines of written files whose cards do not count them as added.
    pub fn written(&self) -> u32 {
        self.written
    }

    /// Lines added and removed; `None` when a change does not say.
    pub fn lines(&self) -> Option<(u32, u32)> {
        let unknown = |f: &Draft| {
            f.patches
                .iter()
                .any(|(p, _)| matches!(p.gap, Some(Gap::Missing | Gap::Cut | Gap::Deleted)))
        };
        (!self.files.iter().any(unknown)).then(|| {
            self.files.iter().fold((0u32, 0u32), |(a, r), f| {
                (a.saturating_add(f.added), r.saturating_add(f.removed))
            })
        })
    }

    /// `path` relative to the working folder when it lies below it.
    fn name<'p>(&self, path: &'p str) -> &'p str {
        self.dir
            .and_then(|dir| path.strip_prefix(dir)?.strip_prefix(['/', '\\']))
            .filter(|rest| !rest.is_empty())
            .unwrap_or(path)
    }

    fn record(&mut self, call: &Call<'_>, path: &str, patch: Text) {
        // omp's own places (`agent://`, `out://`, …) are not files of the project.
        if path.is_empty() || path.contains("://") {
            return;
        }
        let path = self.name(path);
        let from = call
            .renamed_from
            .map(|from| self.name(from))
            .filter(|from| *from != path);
        let find = |files: &[Draft], path: &str| files.iter().position(|f| f.path == path);
        let at = find(&self.files, path).or_else(|| {
            let at = find(&self.files, from?)?;
            path.clone_into(&mut self.files[at].path);
            Some(at)
        });
        let file = match at {
            Some(at) => {
                let file = &mut self.files[at];
                file.op = file.op.then(call.op);
                file
            }
            None => {
                self.files.push(Draft {
                    path: path.to_owned(),
                    renamed_from: None,
                    op: call.op,
                    added: 0,
                    removed: 0,
                    patches: Vec::new(),
                });
                let last = self.files.len() - 1;
                &mut self.files[last]
            }
        };
        if let Some(from) = from
            && !matches!(file.op, Op::Added)
        {
            file.renamed_from.get_or_insert_with(|| from.to_owned());
        }
        if file.renamed_from.as_deref() == Some(&*file.path) {
            file.renamed_from = None;
        }
        file.added = file.added.saturating_add(patch.added);
        file.removed = file.removed.saturating_add(patch.removed);
        file.patches.push((
            Patch {
                tool: call.tool.to_owned(),
                by: call.by.clone(),
                gap: if patch.long {
                    Some(Gap::Long)
                } else {
                    call.gap
                },
                rows: 0..0,
            },
            patch.text,
        ));
    }

    fn text(&self) -> Text {
        Text {
            full: self.full,
            ..Text::default()
        }
    }

    // ---- the cards of a conversation ----

    /// Adds what `n`, a row of the conversation, and the tools inside it changed; whether they
    /// changed anything.
    pub fn node(&mut self, snap: &Snap, n: &SNode) -> bool {
        self.body(snap, n, None, None)
    }

    /// A tool's own body ends at a tool inside it, which is a call of its own.
    fn body(
        &mut self,
        snap: &Snap,
        n: &SNode,
        call: Option<&Call<'_>>,
        path: Option<&str>,
    ) -> bool {
        match n.kind.as_str() {
            "tool" => return self.tool(snap, n),
            "agent" => {
                return self.kids(snap, n, None, None) || self.elsewhere(n, counts(n));
            }
            "diff" => return call.is_some_and(|call| self.diff(n, call, path)),
            _ => {}
        }
        let section = call
            .filter(|_| n.kind == "section")
            .and_then(|call| Some((call, path_span(n.arr("head"))?)));
        if self.kids(snap, n, call, section.map(|(_, path)| path).or(path)) {
            return true;
        }
        let Some((call, path)) = section else {
            return false;
        };
        let (added, removed) = n
            .arr("head")
            .iter()
            .filter_map(|s| s.get("t")?.as_str())
            .filter(|t| *t != path)
            .fold((0, 0), |sum, t| add(sum, words(t)));
        self.counted(call, path, (added, removed))
    }

    fn kids(
        &mut self,
        snap: &Snap,
        n: &SNode,
        call: Option<&Call<'_>>,
        path: Option<&str>,
    ) -> bool {
        let mut found = false;
        for kid in snap.kids(n) {
            found |= self.body(snap, kid, call, path);
        }
        found
    }

    fn elsewhere(&mut self, n: &SNode, (added, removed): (u32, u32)) -> bool {
        if added == 0 && removed == 0 {
            return false;
        }
        let name = ["title", "name"]
            .into_iter()
            .filter_map(|key| n.get(key).map(prop_value))
            .find(|name| !name.trim().is_empty());
        self.elsewhere.push(Elsewhere {
            tool: n.id.clone(),
            name: name.unwrap_or_else(|| "An agent".to_owned()),
            added,
            removed,
        });
        true
    }

    /// A change of which only the number of lines is known.
    fn counted(&mut self, call: &Call<'_>, path: &str, (added, removed): (u32, u32)) -> bool {
        if added == 0 && removed == 0 {
            return false;
        }
        let call = Call {
            tool: call.tool,
            by: call.by.clone(),
            op: call.op,
            gap: Some(Gap::Counts),
            renamed_from: call.renamed_from,
        };
        let patch = Text {
            added,
            removed,
            ..Text::default()
        };
        self.record(&call, path, patch);
        true
    }

    fn tool(&mut self, snap: &Snap, n: &SNode) -> bool {
        let name = n.str("name").unwrap_or_default();
        let status = n.str("status").unwrap_or_default();
        let counts = counts(n);
        let patches = matches!(name, "apply_patch" | "patch" | "multiedit" | "ast_edit")
            || n.str("access") == Some("write");
        // An edit of several places fails as a whole when one of them does. Its card shows the
        // lines that went in all the same, and none when nothing did.
        let partly =
            status == "error" && matches!(name, "edit" | "patch" | "apply_patch" | "multiedit");
        // Any other call that failed, was cut off or still runs changed nothing yet.
        let over = !matches!(status, "error" | "cancelled" | "running" | "pending");
        let edits = matches!(name, "edit" | "write") || patches && counts != (0, 0);
        if !partly && !(over && edits) {
            return self.kids(snap, n, None, None) || (over && self.elsewhere(n, counts));
        }
        let title = n.get("title").map(prop_value).unwrap_or_default();
        let target = target(n);
        let renamed = n
            .arr("meta")
            .iter()
            .find_map(|m| Some(prop_value(m).strip_prefix("→ ")?.trim().to_owned()));
        let proposed = n
            .arr("badges")
            .iter()
            .any(|b| b.get("text").and_then(Value::as_str) == Some("proposed"));
        let call = Call {
            tool: &n.id,
            op: match (name, title.as_str()) {
                ("write", _) => Op::Written,
                // omp never translates these.
                (_, "Create") => Op::Added,
                (_, "Delete") => Op::Deleted,
                _ => Op::Modified,
            },
            by: match name {
                "edit" => "Edit".to_owned(),
                "write" => "Write".to_owned(),
                _ if title.trim().is_empty() => name.to_owned(),
                _ => title,
            },
            gap: proposed.then_some(Gap::Proposed),
            renamed_from: target.as_deref().filter(|_| renamed.is_some()),
        };
        let path = renamed.as_deref().or(target.as_deref());
        if self.kids(snap, n, Some(&call), path) {
            return true;
        }
        if partly {
            return false;
        }
        let Some(path) = path else {
            return self.elsewhere(n, counts);
        };
        if name == "write" {
            let mut codes = snap.kids(n).filter(|k| k.kind == "code");
            return match (codes.next(), codes.next()) {
                (Some(code), None) if counts.1 == 0 => {
                    let mut patch = self.text();
                    patch.whole(code.text());
                    if counts.0 == 0 {
                        self.written = self.written.saturating_add(patch.added);
                    }
                    let gap = Some(Gap::Whole);
                    self.record(&Call { gap, ..call }, path, patch);
                    true
                }
                _ if counts != (0, 0) => self.counted(&call, path, counts),
                _ => {
                    let gap = Some(Gap::Missing);
                    self.record(&Call { gap, ..call }, path, Text::default());
                    true
                }
            };
        }
        if self.counted(&call, path, counts) {
            return true;
        }
        // An empty new file and a mere rename have no lines to show.
        let gap = (call.op == Op::Deleted).then_some(Gap::Deleted);
        if call.op == Op::Modified && call.renamed_from.is_none() {
            return false;
        }
        self.record(&Call { gap, ..call }, path, Text::default());
        true
    }

    fn diff(&mut self, n: &SNode, call: &Call<'_>, inherited: Option<&str>) -> bool {
        let Some(path) = n.str("path").filter(|path| !path.is_empty()).or(inherited) else {
            return false;
        };
        let mut patch = self.text();
        let hunks = n.arr("hunks");
        if hunks.is_empty() {
            patch.unified(n.text());
        }
        let mut lines = Vec::new();
        for hunk in hunks {
            let start = |key| hunk.get(key).and_then(Value::as_u64).unwrap_or(1) as u32;
            lines.clear();
            lines.extend(
                hunk.get("lines")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|line| Some(marked(line.as_str()?))),
            );
            patch.hunk(start("oldStart"), start("newStart"), &lines);
        }
        if patch.added == 0 && patch.removed == 0 {
            return false;
        }
        self.record(call, path, patch);
        true
    }

    // ---- the calls of a transcript ----

    /// Adds what `call` changed. A call without its result was cut off.
    pub fn call(&mut self, call: &TranscriptItem, result: Option<&TranscriptItem>) {
        let TranscriptItem::ToolCall {
            call_id,
            name,
            args_value,
            ..
        } = call
        else {
            return;
        };
        let Some(TranscriptItem::ToolResult {
            is_error, details, ..
        }) = result
        else {
            return;
        };
        let details = details.as_ref();
        let argument = |keys: &[&str]| {
            let args = args_value.as_ref()?;
            keys.iter().find_map(|key| args.get(key)?.as_str())
        };
        let by = |by: &str| Call {
            tool: call_id,
            by: by.to_owned(),
            op: Op::Modified,
            gap: None,
            renamed_from: None,
        };
        match name.as_str() {
            "edit" | "patch" | "apply_patch" | "multiedit" => {
                let each = details
                    .and_then(|d| d.get("perFileResults")?.as_array())
                    .filter(|files| !files.is_empty());
                // Failed, unless only a part of it was turned down.
                let partly = || details.is_some_and(|d| d.get("rejected").is_some());
                if each.is_none() && *is_error && !partly() {
                    return;
                }
                let call = by("Edit");
                let single = argument(&["path", "file_path"]);
                match (each, details) {
                    (Some(files), _) => {
                        for file in files {
                            self.edited(&call, file, None);
                        }
                    }
                    (None, Some(file)) => self.edited(&call, file, single),
                    (None, None) => {
                        let gap = Some(Gap::Missing);
                        self.record(
                            &Call { gap, ..call },
                            single.unwrap_or(UNKNOWN),
                            Text::default(),
                        );
                    }
                }
            }
            "write" if !is_error => {
                let resolved = details.and_then(|d| d.get("resolvedPath")?.as_str());
                let Some(path) = argument(&["path", "file_path"])
                    .filter(|path| path.contains("://"))
                    .or(resolved)
                    .or_else(|| argument(&["path", "file_path"]))
                else {
                    return;
                };
                let mut patch = self.text();
                let gap = match argument(&["content"]) {
                    None => Gap::Missing,
                    Some(text) => {
                        let cut = text.len() + 4 > MAX_ARGUMENT && text.ends_with('…');
                        patch.whole(text.strip_suffix('…').filter(|_| cut).unwrap_or(text));
                        if cut { Gap::Cut } else { Gap::Whole }
                    }
                };
                let call = Call {
                    op: Op::Written,
                    gap: Some(gap),
                    ..by("Write")
                };
                self.record(&call, path, patch);
            }
            _ => {
                let Some(details) = details.filter(|d| d.get("applied") == Some(&true.into()))
                else {
                    return;
                };
                let call = Call {
                    gap: Some(Gap::Missing),
                    ..by("AST Edit")
                };
                for file in details
                    .get("fileReplacements")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(path) = file.get("path").and_then(Value::as_str) {
                        self.record(&call, path, Text::default());
                    }
                }
            }
        }
    }

    /// One file of an edit's result. `rejected` says which of its places were turned down; the
    /// diff has the others.
    fn edited(&mut self, call: &Call<'_>, file: &Value, path: Option<&str>) {
        let field = |key| file.get(key).and_then(Value::as_str);
        let nothing = file.get("rejected").is_some()
            && field("diff").is_some_and(|diff| diff.trim().is_empty());
        if nothing || file.get("isError") == Some(&true.into()) {
            return;
        }
        let path = field("path").or(path).unwrap_or(UNKNOWN);
        let op = match field("op") {
            Some("create") => Op::Added,
            Some("delete") => Op::Deleted,
            _ => Op::Modified,
        };
        let renamed_from = field("move").and(field("sourcePath"));
        let mut patch = self.text();
        let gap = match field("diff") {
            None => Some(Gap::Missing),
            Some(diff) => {
                patch.numbered(diff);
                let empty = patch.added == 0 && patch.removed == 0;
                match op {
                    _ if !empty => None,
                    Op::Deleted => Some(Gap::Deleted),
                    Op::Modified if renamed_from.is_none() => {
                        if diff.trim().is_empty() {
                            // The edit changed nothing.
                            return;
                        }
                        Some(Gap::Missing)
                    }
                    _ => None,
                }
            }
        };
        let call = Call {
            tool: call.tool,
            by: call.by.clone(),
            op,
            gap,
            renamed_from,
        };
        self.record(&call, path, patch);
    }

    // ---- the document ----

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.elsewhere.is_empty()
    }

    pub fn finish(self, title: String) -> Recorded {
        let mut text = String::new();
        let mut rows = 0;
        let mut heads = Vec::new();
        let mut line = |text: &mut String, head: Head, words: &str| {
            text.extend(words.chars().map(|c| if c.is_control() { ' ' } else { c }));
            text.push('\n');
            heads.push(head);
        };
        // Rows of heads are found while the text is put together; patches bring their own lines.
        let mut at = Vec::new();
        let files: Vec<File> = self
            .files
            .into_iter()
            .enumerate()
            .map(|(i, draft)| {
                let start = rows;
                let name = match &draft.renamed_from {
                    Some(from) => format!("{} {from} → {}", draft.op.word(), draft.path),
                    None => format!("{} {}", draft.op.word(), draft.path),
                };
                line(&mut text, Head::File(i), &name);
                at.push(rows);
                rows += 1;
                let several = draft.patches.len() > 1;
                let patches = draft
                    .patches
                    .into_iter()
                    .enumerate()
                    .map(|(j, (mut patch, lines))| {
                        let start = rows;
                        if several {
                            let name = format!("Recorded by {}", patch.by);
                            line(&mut text, Head::Patch(i, j), &name);
                            at.push(rows);
                            rows += 1;
                        }
                        if let Some(gap) = patch.gap {
                            line(&mut text, Head::Gap(gap), gap.text());
                            at.push(rows);
                            rows += 1;
                        }
                        rows += lines.bytes().filter(|b| *b == b'\n').count();
                        text.push_str(&lines);
                        patch.rows = start..rows;
                        patch
                    })
                    .collect();
                File {
                    path: draft.path,
                    renamed_from: draft.renamed_from,
                    op: draft.op,
                    added: draft.added,
                    removed: draft.removed,
                    patches,
                    rows: start..rows,
                }
            })
            .collect();
        let model = DiffModel::parse(text);
        debug_assert_eq!(model.rows().len(), rows);
        let sum = |of: fn(&File) -> u32| files.iter().map(of).fold(0, u32::saturating_add);
        Recorded {
            title,
            shown: ShownDiff {
                key: FileKey {
                    path: String::new(),
                    section: Section::Compared,
                },
                model,
                binary: false,
                truncated: files.iter().any(File::incomplete),
                added: sum(|f| f.added),
                removed: sum(|f| f.removed),
                change: None,
                exact: None,
            },
            files,
            elsewhere: self.elsewhere,
            heads: at.into_iter().zip(heads).collect(),
        }
    }
}

/// A patch as unified text, put together hunk by hunk.
#[derive(Default)]
struct Text {
    full: bool,
    text: String,
    lines: usize,
    added: u32,
    removed: u32,
    long: bool,
}

impl Text {
    /// Every hunk gets the line counts it really has: some records have none, or none that hold.
    fn hunk(&mut self, old: u32, new: u32, lines: &[(char, &str)]) {
        let count = |lines: &[(char, &str)], marker: char| {
            lines.iter().filter(|(m, _)| *m == marker).count() as u32
        };
        self.added = self.added.saturating_add(count(lines, '+'));
        self.removed = self.removed.saturating_add(count(lines, '-'));
        if !self.full || lines.is_empty() {
            return;
        }
        let room = MAX_LINES - self.lines;
        self.long |= lines.len() > room;
        let lines = &lines[..lines.len().min(room)];
        if lines.is_empty() {
            return;
        }
        self.lines += lines.len();
        let shared = count(lines, ' ');
        self.text.push_str(&format!(
            "@@ -{old},{} +{new},{} @@\n",
            shared + count(lines, '-'),
            shared + count(lines, '+'),
        ));
        for (marker, line) in lines {
            self.text.push(*marker);
            self.text.push_str(line);
            self.text.push('\n');
        }
    }

    /// A file put down whole.
    fn whole(&mut self, content: &str) {
        let lines: Vec<_> = content.lines().map(|line| ('+', line)).collect();
        self.hunk(0, 1, &lines);
    }

    /// Unified text. The counts of its headers are not relied on for the lines of a hunk; they
    /// only tell a file's `---` and `+++` from changed lines that look the same.
    fn unified(&mut self, text: &str) {
        use crate::chat_view::parse_diff_hunk;
        let mut at = (1, 1);
        // Lines of either side the hunk still promises.
        let mut left = (0u32, 0u32);
        let mut lines = Vec::new();
        let mut rest = text.lines();
        while let Some(line) = rest.next() {
            if let Some((old, olds, new, news)) = parse_diff_hunk(line) {
                self.hunk(at.0, at.1, &lines);
                lines.clear();
                at = (old, new);
                left = (olds, news);
                continue;
            }
            if line.starts_with("--- ") && (left.0 == 0 || left.1 == 0) {
                let mut after = rest.clone();
                if after.next().is_some_and(|l| l.starts_with("+++ "))
                    && after.next().is_some_and(|l| parse_diff_hunk(l).is_some())
                {
                    // The next hunk closes this one.
                    rest.next();
                    continue;
                }
            }
            // A shared blank line may have lost its marker.
            let blank = line.is_empty() && left.0 > 0 && left.1 > 0;
            if !blank && !line.starts_with(['+', '-', ' ', '\\']) {
                left = (0, 0);
                continue;
            }
            let (marker, line) = marked(line);
            if matches!(marker, '-' | ' ') {
                left.0 = left.0.saturating_sub(1);
            }
            if matches!(marker, '+' | ' ') {
                left.1 = left.1.saturating_sub(1);
            }
            lines.push((marker, line));
        }
        self.hunk(at.0, at.1, &lines);
    }

    /// omp's compact form: `+12|added`, `-12|removed`, ` 12|context`, with a blank or `…` line
    /// between two places of the file. Added lines carry their new numbers, others their old.
    fn numbered(&mut self, diff: &str) {
        let mut lines: Vec<(char, &str)> = Vec::new();
        let mut at = (1, 1);
        // How many lines the places before this one added.
        let mut shift = 0i64;
        let mut close = |text: &mut Self, lines: &mut Vec<(char, &str)>, at: (u32, u32)| {
            text.hunk(at.0, at.1, lines);
            for (marker, _) in lines.drain(..) {
                shift += match marker {
                    '+' => 1,
                    '-' => -1,
                    _ => 0,
                };
            }
            shift
        };
        let mut before = 0;
        for line in diff.lines() {
            let parsed = numbered_line(line);
            let Some((marker, number, text)) =
                parsed.filter(|(m, _, text)| *m != ' ' || !matches!(*text, "..." | "…"))
            else {
                if parsed.is_some() || matches!(line.trim(), "" | "..." | "…") {
                    before = close(self, &mut lines, at);
                }
                continue;
            };
            if lines.is_empty() {
                let other = |n: u32, by: i64| (i64::from(n) + by).max(1) as u32;
                at = if marker == '+' {
                    (other(number, -before), number)
                } else {
                    (number, other(number, before))
                };
            }
            lines.push((marker, text));
        }
        close(self, &mut lines, at);
    }
}

fn numbered_line(line: &str) -> Option<(char, u32, &str)> {
    let marker = line.chars().next().filter(|c| "+- ".contains(*c))?;
    let (number, text) = line[1..].split_once('|')?;
    Some((marker, number.trim_start().parse().ok()?, text))
}

/// A line of a patch as its marker and what follows. An empty line is an empty shared one.
fn marked(line: &str) -> (char, &str) {
    match line.chars().next() {
        Some(marker @ ('+' | '-' | ' ' | '\\')) => (marker, &line[1..]),
        _ => (' ', line),
    }
}

fn add(a: (u32, u32), b: (u32, u32)) -> (u32, u32) {
    (a.0.saturating_add(b.0), a.1.saturating_add(b.1))
}

/// Lines added and removed by the facts of a card.
fn counts(n: &SNode) -> (u32, u32) {
    n.arr("meta")
        .iter()
        .map(|meta| words(&prop_value(meta)))
        .fold((0, 0), add)
}

/// Lines added and removed as a tool's facts say them: `+8 −1`.
pub fn words(text: &str) -> (u32, u32) {
    let number = |w: &str| {
        w.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| w.parse::<u32>().ok())
            .flatten()
    };
    text.split(' ').fold((0, 0), |(added, removed), word| {
        if let Some(n) = word.strip_prefix('+').and_then(number) {
            (added + n, removed)
        } else if let Some(n) = word
            .strip_prefix('\u{2212}')
            .or_else(|| word.strip_prefix('-'))
            .and_then(number)
        {
            (added, removed + n)
        } else {
            (added, removed)
        }
    })
}

/// The span of a heading that names a file.
fn path_span(spans: &[Value]) -> Option<&str> {
    spans.iter().find_map(|span| {
        span.get("s")?
            .as_str()?
            .split_whitespace()
            .any(|style| style == "path")
            .then(|| span.get("t")?.as_str())
            .flatten()
    })
}

/// The file a card names, without the line it points at.
fn target(n: &SNode) -> Option<String> {
    if let Some(path) = n.str("path").filter(|path| !path.is_empty()) {
        return Some(path.to_owned());
    }
    if n.str("targetKind").is_some_and(|kind| kind != "path") {
        return None;
    }
    let target = n
        .str("target")
        .or_else(|| path_span(n.arr("target")))
        .map(without_line)
        .filter(|target| !target.is_empty());
    target
        .or_else(|| n.str("href")?.strip_prefix("file://")?.split('#').next())
        .map(str::to_owned)
}

/// `src/a.rs:12` or `src/a.rs:12:3` as `src/a.rs`.
fn without_line(path: &str) -> &str {
    let mut path = path;
    for _ in 0..2 {
        match path.rsplit_once(':') {
            Some((rest, line))
                if !rest.is_empty()
                    && !line.is_empty()
                    && line.bytes().all(|b| b.is_ascii_digit() || b == b'-') =>
            {
                path = rest;
            }
            _ => break,
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, name: &str, args: Value) -> TranscriptItem {
        TranscriptItem::ToolCall {
            call_id: id.into(),
            name: name.into(),
            intent: None,
            summary: String::new(),
            args: String::new(),
            args_value: Some(args),
        }
    }

    fn result(name: &str, details: Option<Value>) -> TranscriptItem {
        TranscriptItem::ToolResult {
            call_id: String::new(),
            name: name.into(),
            text: String::new(),
            is_error: false,
            truncated: false,
            details,
            images: Vec::new(),
        }
    }

    fn recorded(calls: &[(&str, &str, Value, Option<Value>)]) -> Recorded {
        let mut recorder = Recorder::new(Path::new("/work/app"));
        for (id, name, args, details) in calls {
            recorder.call(
                &call(id, name, args.clone()),
                Some(&result(name, details.clone())),
            );
        }
        recorder.finish("Work".into())
    }

    /// A conversation with `nodes` as its rows.
    fn snap(nodes: Value) -> Snap {
        use deck_tsp::{mirror::Mirror, stream::Verb, stream::encode_message};
        let mut mirror = Mirror::new();
        let mut feed = |verb, body: Value| {
            let body = serde_json::to_vec(&body).unwrap();
            mirror.feed(&encode_message(verb, &[], &body), std::time::Instant::now());
        };
        feed(
            Verb::Open,
            json!({"id":"s","mode":"inline","role":"omp.session"}),
        );
        let mut ops = vec![json!(["add","main","s",null,{"id":"main","k":"col"}])];
        ops.extend(
            nodes
                .as_array()
                .unwrap()
                .iter()
                .map(|n| json!(["add", n["id"], "main", null, n])),
        );
        feed(Verb::Frame, json!({"sf":"s","s":1,"ops":ops}));
        let mut snap = Snap::default();
        let doc = mirror.document();
        snap.sync(doc, doc.revision(), 0);
        snap
    }

    #[test]
    fn numbered_diffs_place_both_sides_after_earlier_places_moved_lines() {
        let mut text = Text {
            full: true,
            ..Text::default()
        };
        text.numbered(" 5|a\n+6|b\n+7|c\n 6|d\n\n-20|old\n+22|new\n…\n+31|end\n");
        assert_eq!(
            text.text,
            "@@ -5,2 +5,4 @@\n a\n+b\n+c\n d\n@@ -20,1 +22,1 @@\n-old\n+new\n@@ -29,0 +31,1 @@\n+end\n"
        );
        assert_eq!((text.added, text.removed), (4, 1));
    }

    #[test]
    fn a_files_header_is_no_change_and_a_line_that_looks_like_one_is() {
        let read = |text: &str| {
            let mut patch = Text {
                full: true,
                ..Text::default()
            };
            patch.unified(text);
            (patch.text, patch.added, patch.removed)
        };
        let one = "@@ -1,2 +1,2 @@\n a\n-b\n+c\n";
        let two = "@@ -9,1 +9,2 @@\n x\n+y\n";
        let header = "--- a/one.rs\n+++ b/one.rs\n";
        let git = "diff --git a/one.rs b/one.rs\nindex 12ab..34cd 100644\n";
        let whole = format!("{one}{two}");
        for text in [
            format!("{git}{header}{one}{two}"),
            format!("{header}{one}{two}"),
            // A second header, with and without git's lines before it.
            format!("{header}{one}{header}{two}"),
            format!("{git}{header}{one}{git}{header}{two}"),
        ] {
            assert_eq!(read(&text), (whole.clone(), 2, 1), "{text}");
        }

        // `-- a` was replaced by `++ b`, right before the next place of the file.
        let literal = "@@ -4,1 +4,1 @@\n--- a\n+++ b\n";
        let text = format!("{header}{literal}{two}");
        assert_eq!(read(&text), (format!("{literal}{two}"), 2, 1));
        // Only lines that are gone, or nothing after them: not a header either.
        assert_eq!(read("@@ -4 +3,0 @@\n--- a\n").2, 1);
        assert_eq!(read("@@ -1 +1 @@\n x\n--- a\n+++ b\n").1, 1);

        // Counts that do not hold neither hide a header nor lose a line.
        let (text, added, removed) = read(&format!("@@ -9 +9 @@\n+z\n k\n+l\n{header}{one}"));
        assert_eq!((added, removed), (3, 1));
        assert_eq!(text, format!("@@ -9,1 +9,3 @@\n+z\n k\n+l\n{one}"));
    }

    #[test]
    fn a_partly_failed_edit_keeps_what_went_in() {
        let failed = |details: Value| {
            let TranscriptItem::ToolResult { call_id, name, .. } = result("edit", None) else {
                unreachable!()
            };
            TranscriptItem::ToolResult {
                call_id,
                name,
                text: String::new(),
                is_error: true,
                truncated: false,
                details: Some(details),
                images: Vec::new(),
            }
        };
        let files = |recorder: Recorder<'_>| -> Vec<_> {
            let work = recorder.finish("Work".into());
            assert!(work.elsewhere.is_empty());
            let of = |f: File| (f.path, f.added, f.removed, f.patches[0].gap);
            work.files.into_iter().map(of).collect()
        };
        let from = |details: Value| {
            let mut recorder = Recorder::new(Path::new("/work/app"));
            let edit = call("1", "edit", json!({"path":"src/a.rs"}));
            recorder.call(&edit, Some(&failed(details)));
            files(recorder)
        };
        let a = ("src/a.rs".to_owned(), 1, 1, None);
        // Of several files: one whole, one in part, one not at all, one refused outright.
        let several = json!({"diff":"","perFileResults":[
            {"path":"/work/app/src/a.rs","op":"update","diff":"-4|x\n+4|y"},
            {"path":"/work/app/src/b.rs","op":"update","diff":"+7|z","rejected":"1 of 2"},
            {"path":"/work/app/src/c.rs","op":"delete","diff":"","rejected":"1 of 1"},
            {"path":"/work/app/src/d.rs","op":"update","diff":"-1|x","isError":true},
        ]});
        let b = ("src/b.rs".to_owned(), 1, 0, None);
        assert_eq!(from(several), [a.clone(), b.clone()]);
        // One file, in part; one whose diff was too long to keep; one that failed altogether.
        assert_eq!(
            from(json!({"diff":"-4|x\n+4|y","rejected":"1 of 2"})),
            std::slice::from_ref(&a)
        );
        assert_eq!(
            from(json!({"rejected":"1 of 2"})),
            [("src/a.rs".to_owned(), 0, 0, Some(Gap::Missing))]
        );
        assert_eq!(from(json!({"diff":"","rejected":"1 of 1"})), []);
        assert_eq!(from(json!({"diff":"","errorKind":"no-match"})), []);

        // The same from cards, as omp 19.8 draws them.
        let head = |path: &str, words: &str| json!([{"t":path,"s":"path"},{"t":words}]);
        let snap = snap(json!([
            {"id":"m","k":"tool","p":{"name":"edit","title":"Edit","status":"error","tone":"error",
                "meta":["+2 \u{2212}1"]},
             "c":[{"id":"m/a","k":"section","p":{"head":head("src/a.rs", "+1 \u{2212}1")},
                    "c":[{"id":"m/a/d","k":"diff","p":{"text":"@@ -4 +4 @@\n-x\n+y"}}]},
                  {"id":"m/b","k":"section","p":{"tone":"error","head":head("src/b.rs", "+1")},
                    "c":[{"id":"m/b/d","k":"diff","p":{"text":"@@ -7,0 +7 @@\n+z"}},
                         {"id":"m/b/e","k":"text","p":{"text":"1 of 2 was rejected"}}]},
                  {"id":"m/c","k":"section","p":{"tone":"error","head":head("src/c.rs", "rejected")},
                    "c":[{"id":"m/c/e","k":"text","p":{"text":"1 of 1 was rejected"}}]}]},
            // Nothing went in, or it is not known yet: facts alone say nothing.
            {"id":"f","k":"tool","p":{"name":"edit","status":"error","target":"src/d.rs","meta":["+9 \u{2212}0"]}},
            {"id":"r","k":"tool","p":{"name":"edit","status":"running","target":"src/e.rs"},
             "c":[{"id":"r/d","k":"diff","p":{"text":"@@ -1 +1 @@\n-x\n+y"}}]},
        ]));
        let mut recorder = Recorder::new(Path::new("/work/app"));
        for n in snap.kids(snap.region("main").unwrap()) {
            recorder.node(&snap, n);
        }
        assert_eq!(files(recorder), [a, b]);
    }

    #[test]
    fn a_files_patches_stay_together_under_what_they_amount_to() {
        let edit =
            |path: &str, op: &str, diff: &str| Some(json!({"path":path,"op":op,"diff":diff}));
        let work = recorded(&[
            (
                "1",
                "edit",
                json!({}),
                edit("/work/app/new.rs", "create", "+1|a\n+2|b"),
            ),
            (
                "2",
                "edit",
                json!({}),
                edit("/work/app/old.rs", "update", "-3|x\n+3|y"),
            ),
            (
                "3",
                "edit",
                json!({}),
                edit("/work/app/new.rs", "update", "-2|b"),
            ),
            (
                "4",
                "edit",
                json!({}),
                Some(
                    json!({"path":"/work/app/moved.rs","sourcePath":"/work/app/old.rs",
                    "move":"/work/app/moved.rs","op":"update","diff":""}),
                ),
            ),
            (
                "5",
                "edit",
                json!({}),
                edit("/work/app/gone.rs", "delete", ""),
            ),
        ]);
        let files: Vec<_> = work
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.op, f.added, f.removed, f.patches.len()))
            .collect();
        assert_eq!(
            files,
            [
                ("new.rs", Op::Added, 2, 1, 2),
                ("moved.rs", Op::Modified, 1, 1, 2),
                ("gone.rs", Op::Deleted, 0, 0, 1),
            ]
        );
        assert_eq!(work.files[1].renamed_from.as_deref(), Some("old.rs"));
        assert_eq!(work.files[2].patches[0].gap, Some(Gap::Deleted));
        assert!(work.files[2].incomplete() && !work.files[0].incomplete());

        // The document is one, and every row knows whose it is.
        let model = &work.shown.model;
        assert_eq!(work.files.last().unwrap().rows.end, model.rows().len());
        let first = &work.files[0];
        assert_eq!(work.head(first.rows.start), Some(Head::File(0)));
        assert_eq!(
            work.head(first.patches[1].rows.start),
            Some(Head::Patch(0, 1))
        );
        assert_eq!(work.file_at(work.files[1].rows.start - 1), 0);
        assert_eq!(work.file_at(work.files[1].rows.start), 1);
        let second = &model.rows()[first.patches[1].rows.clone()];
        let removed = second.iter().find(|r| r.old.is_some()).unwrap();
        assert_eq!((removed.old, model.text_of(removed)), (Some(2), "-b"));
    }

    #[test]
    fn what_a_transcript_left_out_is_said() {
        let long = format!("{}…", "x".repeat(MAX_ARGUMENT - 3));
        let work = recorded(&[
            (
                "1",
                "write",
                json!({"path":"a.txt","content":"one\ntwo\n"}),
                Some(json!({"resolvedPath":"/work/app/a.txt"})),
            ),
            ("2", "write", json!({"path":"b.txt","content":long}), None),
            (
                "3",
                "write",
                json!({"path":"agent://X","content":"hi"}),
                None,
            ),
            // The diff was too large to keep.
            (
                "4",
                "edit",
                json!({}),
                Some(json!({"path":"/work/app/c.rs","op":"update"})),
            ),
            (
                "5",
                "ast_edit",
                json!({}),
                Some(json!({"applied":false,"fileReplacements":[{"path":"d.rs","count":1}]})),
            ),
            (
                "6",
                "resolve",
                json!({}),
                Some(json!({"applied":true,"fileReplacements":[{"path":"d.rs","count":1}]})),
            ),
        ]);
        let gaps: Vec<_> = work
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.op, f.patches[0].gap))
            .collect();
        assert_eq!(
            gaps,
            [
                ("a.txt", Op::Written, Some(Gap::Whole)),
                ("b.txt", Op::Written, Some(Gap::Cut)),
                ("c.rs", Op::Modified, Some(Gap::Missing)),
                ("d.rs", Op::Modified, Some(Gap::Missing)),
            ]
        );
        assert_eq!(work.files[0].added, 2);
        assert!(!work.files[0].incomplete() && work.files[1].incomplete());
    }

    #[test]
    fn cards_give_their_own_patches_and_name_the_agents_that_keep_theirs() {
        let snap = snap(json!([
            {"id":"e","k":"tool","p":{"name":"edit","title":"Edit","status":"done",
                "target":"src/a.rs:4","targetKind":"path","meta":["+1 \u{2212}1"]},
             "c":[{"id":"e/d","k":"diff","p":{"path":"/work/app/src/a.rs",
                "hunks":[{"oldStart":4,"newStart":4,"lines":["-x","+y"]}]}}]},
            {"id":"w","k":"tool","p":{"name":"write","title":"Write","status":"done",
                "target":"src/b.rs","targetKind":"path","meta":["2 lines"]},
             "c":[{"id":"w/c","k":"code","p":{"text":"one\ntwo"}}]},
            {"id":"f","k":"tool","p":{"name":"edit","status":"error","target":"src/c.rs","meta":["+9 \u{2212}0"]}},
            {"id":"t","k":"tool","p":{"name":"task","status":"done"},
             "c":[{"id":"t/a","k":"agent","p":{"title":"Fixer","status":"done","meta":["+7 \u{2212}2"]}},
                  {"id":"t/b","k":"agent","p":{"title":"Editor","status":"done","meta":["+1 \u{2212}0"]},
                   "c":[{"id":"t/b/e","k":"tool","p":{"name":"edit","title":"Create","status":"done",
                        "target":"src/a.rs"},
                     "c":[{"id":"t/b/e/d","k":"diff","p":{"text":"@@ -9 +9 @@\n+z\n k"}}]}]}]},
            {"id":"s","k":"tool","p":{"name":"bash","status":"done"},
             "c":[{"id":"s/d","k":"diff","p":{"text":"@@ -1 +1 @@\n+not a change"}}]},
            {"id":"p","k":"tool","p":{"name":"ast_edit","title":"AST Edit","status":"done",
                "target":"src/d.rs","meta":["+1 \u{2212}1"],"badges":[{"text":"proposed"}]},
             "c":[{"id":"p/d","k":"diff","p":{"path":"src/d.rs","text":"@@ -2 +2 @@\n-a\n+b"}}]},
        ]));
        let main = snap.region("main").unwrap();
        let mut recorder = Recorder::new(Path::new("/work/app"));
        let mut paths = Recorder::counting(Path::new("/work/app"));
        for n in snap.kids(main) {
            recorder.node(&snap, n);
            paths.node(&snap, n);
        }
        assert_eq!(paths.into_paths().len(), 3);
        let work = recorder.finish("Work".into());
        let files: Vec<_> = work
            .files
            .iter()
            .map(|f| {
                let tools: Vec<_> = f.patches.iter().map(|p| p.tool.as_str()).collect();
                (f.path.as_str(), f.op, f.added, f.removed, tools)
            })
            .collect();
        assert_eq!(
            files,
            [
                ("src/a.rs", Op::Modified, 2, 1, vec!["e", "t/b/e"]),
                ("src/b.rs", Op::Written, 2, 0, vec!["w"]),
                ("src/d.rs", Op::Modified, 1, 1, vec!["p"]),
            ]
        );
        assert_eq!(work.files[2].patches[0].gap, Some(Gap::Proposed));
        assert_eq!(
            work.elsewhere,
            [Elsewhere {
                tool: "t/a".into(),
                name: "Fixer".into(),
                added: 7,
                removed: 2
            }]
        );
    }

    #[test]
    fn change_words_read_both_minus_signs_and_ignore_other_facts() {
        assert_eq!(words("+184 \u{2212}41 · 11m24s · $0.58"), (184, 41));
        assert_eq!(words("+3 -1"), (3, 1));
        assert_eq!(words("4 lines -v +x"), (0, 0));
    }
}
