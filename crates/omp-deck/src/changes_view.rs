//! The Changes panel: view state, the file sections, and the virtualised diff viewer.
//!
//! The pure parts (section grouping, selection following a refreshed listing, the diff row model
//! with old/new line numbers) are unit-tested; `show` only paints them. The app glue (workers,
//! refresh rules, confirmations) lives in `app/changes.rs`.

use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::path::PathBuf;

use deck_core::changes::{
    BranchBase, Change, ChangedFile, Changes, DiffSide, History, Picked, Scope,
};
use deck_service::gateway::protocol::Compared;
use deck_service::review::saved::marks::{FileMark, MarkFile, Standing};

use crate::review::{About, MAX_QUOTE_LINES, Place, Saved, Side, Span};

/// Columns of a diff line that are laid out; the rest is cut with an ellipsis (minified files).
const MAX_COLS: usize = 1000;

/// `./a/b/` → `a/b`: how a requested path and a listed path are compared.
fn norm_path(p: &str) -> &str {
    p.trim_start_matches("./").trim_end_matches('/')
}

/// An agent's pending review request on the panel's session (`ompdeck_request_review`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewAsk {
    pub request: u64,
    pub summary: Option<String>,
    /// Repository-relative paths the agent asks about.
    pub paths: Vec<String>,
    /// The answer is on its way to the gateway: the answer buttons wait.
    pub sending: bool,
}

impl ReviewAsk {
    /// The agent named `path` (a listed file's repository-relative path).
    pub fn requests(&self, path: &str) -> bool {
        let path = norm_path(path);
        self.paths.iter().any(|p| norm_path(p) == path)
    }
}

// ------------------------------------------------------------------ what is compared

/// Which changes the panel shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Compare {
    #[default]
    Uncommitted,
    /// Everything since the branch left its base.
    Branch,
    Commit {
        id: String,
        short: String,
        subject: String,
    },
}

impl Compare {
    /// Where a comment about `about` is shown first.
    pub fn of(about: &About) -> Compare {
        match about {
            About::Uncommitted => Compare::Uncommitted,
            About::Branch { .. } => Compare::Branch,
            About::Commit { id, short, subject } => Compare::Commit {
                id: id.clone(),
                short: short.clone(),
                subject: subject.clone(),
            },
        }
    }

    /// Whether comments about `about` can sit in these diffs: a commit's lines are the
    /// commit's, everything else is the file as it is now.
    pub fn shows(&self, about: &About) -> bool {
        match (self, about) {
            (Compare::Commit { id, .. }, About::Commit { id: other, .. }) => id == other,
            (Compare::Commit { .. }, _) | (_, About::Commit { .. }) => false,
            _ => true,
        }
    }
}

/// The commits offered to compare with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Commits {
    #[default]
    Loading,
    Ready(History),
    Failed(String),
}

// ------------------------------------------------------------------ sections

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Conflicted,
    Staged,
    Changes,
    Untracked,
    /// A branch's or commit's files: read-only, nothing to stage or discard.
    Compared,
}

impl Section {
    pub const ALL: [Section; 4] = [
        Section::Conflicted,
        Section::Staged,
        Section::Changes,
        Section::Untracked,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Section::Conflicted => "Conflicted",
            Section::Staged => "Staged",
            Section::Changes => "Changes",
            Section::Untracked => "Untracked",
            Section::Compared => "Changed",
        }
    }

    /// Which diff of the uncommitted changes shows this section's files.
    pub fn side(self) -> DiffSide {
        match self {
            Section::Staged => DiffSide::Staged,
            Section::Conflicted | Section::Changes | Section::Compared => DiffSide::Unstaged,
            Section::Untracked => DiffSide::Untracked,
        }
    }

    fn slot(self) -> usize {
        match self {
            Section::Conflicted => 0,
            Section::Staged => 1,
            Section::Changes | Section::Compared => 2,
            Section::Untracked => 3,
        }
    }
}

/// A file as shown in one section (a file with staged and unstaged edits is in two).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileKey {
    pub path: String,
    pub section: Section,
}

/// One non-empty section: indices into the listing, sorted by path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub section: Section,
    pub files: Vec<usize>,
}

/// Splits a listing into its non-empty sections, in display order.
pub fn group(files: &[ChangedFile]) -> Vec<Group> {
    let mut out: Vec<Group> = Section::ALL
        .iter()
        .map(|&section| Group {
            section,
            files: Vec::new(),
        })
        .collect();
    for (i, f) in files.iter().enumerate() {
        if f.conflicted {
            out[Section::Conflicted.slot()].files.push(i);
        } else if f.untracked {
            out[Section::Untracked.slot()].files.push(i);
        } else {
            if f.staged.is_some() {
                out[Section::Staged.slot()].files.push(i);
            }
            if f.unstaged.is_some() {
                out[Section::Changes.slot()].files.push(i);
            }
        }
    }
    for g in &mut out {
        g.files.sort_by(|&a, &b| files[a].path.cmp(&files[b].path));
    }
    out.retain(|g| !g.files.is_empty());
    out
}

/// The files of a branch or commit: one section, sorted by path.
fn group_compared(files: &[ChangedFile]) -> Vec<Group> {
    if files.is_empty() {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..files.len()).collect();
    order.sort_by(|&a, &b| files[a].path.cmp(&files[b].path));
    vec![Group {
        section: Section::Compared,
        files: order,
    }]
}

/// Index of the file `key` names, when the listing still has it in that section.
pub fn find(groups: &[Group], files: &[ChangedFile], key: &FileKey) -> Option<usize> {
    groups
        .iter()
        .filter(|g| g.section == key.section)
        .flat_map(|g| g.files.iter().copied())
        .find(|&i| files[i].path == key.path)
}

/// The selection after a refresh: the same file and section, else the same path in another
/// section (it was staged or unstaged), else nothing.
pub fn follow_selection(
    groups: &[Group],
    files: &[ChangedFile],
    prev: Option<&FileKey>,
) -> Option<FileKey> {
    let prev = prev?;
    if find(groups, files, prev).is_some() {
        return Some(prev.clone());
    }
    groups.iter().find_map(|g| {
        g.files
            .iter()
            .find(|&&i| files[i].path == prev.path)
            .map(|_| FileKey {
                path: prev.path.clone(),
                section: g.section,
            })
    })
}

/// The change letter shown for `file` in `section`.
pub fn letter(file: &ChangedFile, section: Section) -> char {
    let change = match section {
        Section::Conflicted => return '!',
        Section::Untracked => return '?',
        Section::Compared if file.untracked => return '?',
        Section::Staged => file.staged,
        Section::Changes | Section::Compared => file.unstaged,
    };
    match change {
        Some(Change::Modified) | None => 'M',
        Some(Change::Added) => 'A',
        Some(Change::Deleted) => 'D',
        Some(Change::Renamed) => 'R',
        Some(Change::Copied) => 'C',
        Some(Change::TypeChanged) => 'T',
    }
}

// ------------------------------------------------------------------ diff row model

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    /// `diff --git`, rename / mode lines.
    Meta,
    Hunk,
    Context,
    Add,
    Del,
    /// `\ No newline at end of file`.
    NoNewline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub kind: RowKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    start: usize,
    end: usize,
}

/// A parsed unified diff: rows with old/new line numbers over the original text, plus a cache of
/// the laid-out galleys of the rows that were visible.
pub struct DiffModel {
    text: String,
    rows: Vec<Row>,

    /// Longest line in columns (capped).
    max_cols: usize,
}

fn parse_range(s: &str) -> Option<(u32, u32)> {
    match s.split_once(',') {
        Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
        None => Some((s.parse().ok()?, 1)),
    }
}

/// `@@ -a[,b] +c[,d] @@` → `(a, b, c, d)`.
fn parse_hunk(line: &str) -> Option<(u32, u32, u32, u32)> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let (a, b) = parse_range(old)?;
    let (c, d) = parse_range(new)?;
    Some((a, b, c, d))
}

impl DiffModel {
    pub fn parse(text: String) -> DiffModel {
        let mut rows = Vec::new();
        let (mut old_n, mut new_n) = (0u32, 0u32);
        let (mut rem_old, mut rem_new) = (0u32, 0u32);
        let mut loose = false; // inside a combined (`@@@`) conflict diff: no numbering
        let mut max_cols = 0usize;
        let mut pos = 0usize;
        for raw in text.split_inclusive('\n') {
            let start = pos;
            pos += raw.len();
            let line = raw.strip_suffix('\n').unwrap_or(raw);
            let line = line.strip_suffix('\r').unwrap_or(line);
            let end = start + line.len();
            let first = line.as_bytes().first().copied();
            let mut row = |kind, old, new| {
                rows.push(Row {
                    kind,
                    old,
                    new,
                    start,
                    end,
                });
            };
            if rem_old > 0 || rem_new > 0 {
                match first {
                    Some(b'+') => {
                        row(RowKind::Add, None, Some(new_n));
                        new_n += 1;
                        rem_new = rem_new.saturating_sub(1);
                    }
                    Some(b'-') => {
                        row(RowKind::Del, Some(old_n), None);
                        old_n += 1;
                        rem_old = rem_old.saturating_sub(1);
                    }
                    Some(b' ') | None => {
                        row(RowKind::Context, Some(old_n), Some(new_n));
                        old_n += 1;
                        new_n += 1;
                        rem_old = rem_old.saturating_sub(1);
                        rem_new = rem_new.saturating_sub(1);
                    }
                    Some(b'\\') => row(RowKind::NoNewline, None, None),
                    Some(_) => {
                        // Counts promised more lines than came: treat as header text.
                        rem_old = 0;
                        rem_new = 0;
                        row(RowKind::Meta, None, None);
                    }
                }
            } else if let Some((a, b, c, d)) = parse_hunk(line) {
                loose = false;
                (old_n, new_n, rem_old, rem_new) = (a, c, b, d);
                row(RowKind::Hunk, None, None);
            } else if line.starts_with("@@@") {
                loose = true;
                row(RowKind::Hunk, None, None);
            } else if line.starts_with("diff ") {
                loose = false;
                row(RowKind::Meta, None, None);
            } else if first == Some(b'\\') {
                row(RowKind::NoNewline, None, None);
            } else if loose {
                let prefix = &line.as_bytes()[..line.len().min(2)];
                let kind = if prefix.contains(&b'+') {
                    RowKind::Add
                } else if prefix.contains(&b'-') {
                    RowKind::Del
                } else {
                    RowKind::Context
                };
                row(kind, None, None);
            } else if line.starts_with("index ")
                || line.starts_with("--- ")
                || line.starts_with("+++ ")
            {
                // The panel header names the file; these lines add nothing.
                continue;
            } else {
                row(RowKind::Meta, None, None);
            }
            max_cols = max_cols.max(line.chars().take(MAX_COLS + 1).count().min(MAX_COLS));
        }
        DiffModel {
            text,
            rows,
            max_cols,
        }
    }

    pub fn display_columns(&self) -> (usize, usize) {
        (self.max_cols, MAX_COLS)
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn text_of(&self, row: &Row) -> &str {
        &self.text[row.start..row.end]
    }

    pub fn source(&self) -> &str {
        &self.text
    }

    /// Side and line number of a row a comment can point at: added/context rows on the new
    /// side, deleted rows on the old one; headers and unnumbered (conflict) rows are not.
    pub fn commentable(&self, i: usize) -> Option<(Side, u32)> {
        let r = self.rows.get(i)?;
        match r.kind {
            RowKind::Add | RowKind::Context => r.new.map(|n| (Side::New, n)),
            RowKind::Del => r.old.map(|n| (Side::Old, n)),
            _ => None,
        }
    }

    /// Whether row `i` is the row of `line` on `side`.
    pub fn is_row(&self, i: usize, side: Side, line: u32) -> bool {
        self.commentable(i) == Some((side, line))
    }

    pub fn find_row(&self, side: Side, line: u32) -> Option<usize> {
        (0..self.rows.len()).find(|&i| self.is_row(i, side, line))
    }

    /// The rows a comment on `span` sits on: the quoted text nearest its line numbers (another
    /// section's diff numbers the same lines differently). Text that is no longer in the file
    /// falls back to the numbers.
    pub fn locate(&self, span: &Span, place: Place) -> Option<RangeInclusive<usize>> {
        let side: Vec<(usize, u32)> = (0..self.rows.len())
            .filter_map(|i| match self.commentable(i)? {
                (s, line) if s == span.side => Some((i, line)),
                _ => None,
            })
            .collect();
        let n = span.quote.len();
        let text = |&(row, _): &(usize, u32)| {
            let text = self.text_of(&self.rows[row]);
            text.get(1..).unwrap_or("")
        };
        // The row of line `end`, or the last one before it this diff shows.
        let last = |from: usize, end: u32| {
            side[from..]
                .iter()
                .take_while(|(_, l)| *l <= end)
                .last()
                .map_or(side[from].0, |(row, _)| *row)
        };
        if n > 0
            && let Some(j) = side
                .windows(n)
                .enumerate()
                .filter(|(_, w)| {
                    w[n - 1].1 - w[0].1 == n as u32 - 1
                        && w.iter().zip(&span.quote).all(|(r, q)| text(r) == q)
                })
                .map(|(j, _)| j)
                .min_by_key(|&j| side[j].1.abs_diff(span.start))
        {
            return Some(side[j].0..=last(j, side[j].1 + (span.end - span.start)));
        }
        if n > 0 && place == Place::Exact {
            return None;
        }
        let from = side
            .iter()
            .position(|(_, l)| (span.start..=span.end).contains(l))?;
        Some(side[from].0..=last(from, span.end))
    }

    /// The lines between rows `a` and `b` (either order) on their common side, with their quoted
    /// text. `None` when a row cannot be commented, the rows are on different sides, or the diff
    /// leaves lines out between them. Rows of the other side in between (a deleted line inside a
    /// new-side range) are not part of it.
    pub fn select(&self, a: usize, b: usize) -> Option<Span> {
        let (side, _) = self.commentable(a)?;
        if self.commentable(b)?.0 != side {
            return None;
        }
        let (mut start, mut end, mut count) = (None, 0, 0usize);
        let mut quote = Vec::new();
        for r in a.min(b)..=a.max(b) {
            let Some((s, line)) = self.commentable(r) else {
                continue;
            };
            if s != side {
                continue;
            }
            if count > 0 && line != end + 1 {
                return None;
            }
            start.get_or_insert(line);
            end = line;
            count += 1;
            if quote.len() < MAX_QUOTE_LINES {
                let text = self.text_of(&self.rows[r]);
                quote.push(text.get(1..).unwrap_or("").to_owned());
            }
        }
        Some(Span {
            side,
            start: start?,
            end,
            quote,
            more: count > MAX_QUOTE_LINES,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The rows below the hunk header at `row`, up to the next one.
    pub fn hunk(&self, row: usize) -> std::ops::Range<usize> {
        let start = row + 1;
        let rest = self.rows.get(start..).unwrap_or_default();
        let ends = |r: &Row| matches!(r.kind, RowKind::Hunk | RowKind::Meta);
        start
            ..rest
                .iter()
                .position(ends)
                .map_or(self.rows.len(), |i| start + i)
    }

    /// The changed lines among `rows`, which are in order.
    pub fn picked(&self, rows: impl Iterator<Item = usize>) -> Picked {
        let mut picked = Picked::default();
        for r in rows.filter_map(|i| self.rows.get(i)) {
            match (r.kind, r.old, r.new) {
                (RowKind::Del, Some(line), _) => picked.remove(line),
                (RowKind::Add, _, Some(line)) => picked.add(line),
                _ => {}
            }
        }
        picked
    }
}

// ------------------------------------------------------------------ view state

/// What the panel has to say about the listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    /// No terminal tab is active.
    NoTab,
    Loading,
    NotRepo,
    Failed(String),
    Ready,
}

/// A loaded diff with the facts the placeholders need.
pub struct ShownDiff {
    pub key: FileKey,
    pub model: DiffModel,
    pub binary: bool,
    pub truncated: bool,
    pub added: u32,
    pub removed: u32,
    /// Which change it shows, when the gateway said.
    pub change: Option<String>,
    /// [`FileDiff::exact`](deck_core::changes::FileDiff::exact).
    pub exact: Option<String>,
}

pub enum DiffPane {
    /// Nothing selected.
    Idle,
    Loading,
    Ready(Box<ShownDiff>),
    Failed(String),
}

pub struct ViewState {
    pub listing_revision: u64,
    pub load: LoadState,
    pub compare: Compare,
    /// What a branch or commit is compared with, for its diffs; `None` until listed.
    pub scope: Option<Scope>,
    /// The base of [`Compare::Branch`], once listed.
    pub base: Option<BranchBase>,
    pub commits: Commits,
    pub root: Option<PathBuf>,
    pub branch: Option<String>,
    pub files: Vec<ChangedFile>,
    pub groups: Vec<Group>,
    pub selected: Option<FileKey>,
    pub diff: DiffPane,
    pub collapsed: HashSet<Section>,
    /// A write (stage, discard …) is running: the action buttons are disabled.
    pub busy: Option<String>,
    /// The last write's failure.
    pub notice: Option<String>,
    /// The saved review comments of `root`, and a number that changes with them.
    pub review: Vec<Saved>,
    pub review_revision: u64,
    /// The listed files with a mark, by path.
    marks: HashMap<String, Vec<(DiffSide, Standing)>>,
    /// A number that changes with the marks.
    pub marks_revision: u64,
    /// Rows of the listing that are reviewed.
    pub reviewed: usize,
    /// Files that are reviewed are left out of the list.
    pub hide_reviewed: bool,
    /// The gateway said it keeps marks. One of an older version, still at work, does not.
    pub can_mark: bool,
    /// The gateway said it moves single lines and commits.
    pub can_commit: bool,
    /// Names what the listing shows as staged ([`Changes::index`]).
    pub index: Option<String>,
    /// The mark of the shown file the gateway has not answered.
    marking: Option<Marking>,
    marks_asked: u64,
    /// The shown file is reviewed and the user wants to go on: see [`Self::take_advance`].
    advance: bool,
    /// An agent's pending review request on this session: the banner and the answer buttons.
    pub ask: Option<ReviewAsk>,
    /// The Checkpoints section replaces the file list and diff.
    pub show_checkpoints: bool,
    pub checkpoints: crate::checkpoints_view::State,
}

/// A mark of the shown file on its way.
struct Marking {
    key: FileKey,
    nr: u64,
    /// Go on to the next file once it is saved.
    advance: bool,
}

impl Default for ViewState {
    fn default() -> Self {
        ViewState {
            listing_revision: 0,
            load: LoadState::NoTab,
            compare: Compare::default(),
            scope: None,
            base: None,
            commits: Commits::default(),
            root: None,
            branch: None,
            files: Vec::new(),
            groups: Vec::new(),
            selected: None,
            diff: DiffPane::Idle,
            collapsed: HashSet::new(),
            busy: None,
            notice: None,
            review: Vec::new(),
            review_revision: 0,
            marks: HashMap::new(),
            marks_revision: 0,
            reviewed: 0,
            hide_reviewed: false,
            can_mark: false,
            can_commit: false,
            index: None,
            marking: None,
            marks_asked: 0,
            advance: false,
            ask: None,
            show_checkpoints: false,
            checkpoints: crate::checkpoints_view::State::default(),
        }
    }
}

impl ViewState {
    /// Takes a finished listing; the selection follows its file when it moved sections.
    pub fn apply_listing(&mut self, listing: Option<Changes>) {
        match listing {
            None => {
                self.load = LoadState::NotRepo;
                self.clear_listing();
            }
            Some(c) => {
                (self.root, self.branch) = (Some(c.root), c.branch);
                self.index = Some(c.index).filter(|i| !i.is_empty());
                (self.scope, self.base) = (None, None);
                self.groups = group(&c.files);
                self.listed(c.files);
            }
        }
    }

    /// Takes the files of a branch or commit.
    pub fn apply_compared(&mut self, c: Compared) {
        self.root = Some(c.root);
        if let Some(base) = &c.base {
            self.branch.clone_from(&base.branch);
        }
        (self.scope, self.base) = (Some(c.scope), c.base);
        self.groups = group_compared(&c.files);
        self.listed(c.files);
    }

    fn listed(&mut self, files: Vec<ChangedFile>) {
        self.listing_revision = self.listing_revision.wrapping_add(1);
        self.load = LoadState::Ready;
        self.files = files;
        self.count_reviewed();
        self.selected = follow_selection(&self.groups, &self.files, self.selected.as_ref());
        if self.selected.is_none() {
            self.diff = DiffPane::Idle;
        }
    }

    /// Takes the marks the gateway published for this listing; whether the shown file stands
    /// differently now.
    pub fn set_marks(&mut self, marks: Vec<FileMark>) -> bool {
        let mut by_path = HashMap::<String, Vec<_>>::with_capacity(marks.len());
        for m in marks {
            let sides = by_path.entry(m.path).or_default();
            sides.push((m.side, m.standing));
        }
        if by_path == self.marks {
            return false;
        }
        let shown = |st: &ViewState| Some(st.standing(st.selected.as_ref()?));
        let before = shown(self);
        self.marks = by_path;
        self.count_reviewed();
        before != shown(self)
    }

    fn count_reviewed(&mut self) {
        self.marks_revision = self.marks_revision.wrapping_add(1);
        self.reviewed = self
            .groups
            .iter()
            .flat_map(|g| g.files.iter().map(|&i| (g.section, i)))
            .filter(|&(section, i)| self.is_reviewed(section, i))
            .count();
    }

    /// Rows of the listing; a file with staged and unstaged edits has two.
    pub fn rows(&self) -> usize {
        self.groups.iter().map(|g| g.files.len()).sum()
    }

    fn mark(&self, path: &str, section: Section) -> Option<Standing> {
        let side = section.side();
        let marks = self.marks.get(path)?;
        marks.iter().find(|(s, _)| *s == side).map(|(_, m)| *m)
    }

    /// Whether the file was reviewed, and as it is now; `None` when it never was.
    pub fn standing(&self, key: &FileKey) -> Option<Standing> {
        self.mark(&key.path, key.section)
    }

    /// The change `file` of `section` shows is reviewed.
    pub fn is_reviewed(&self, section: Section, file: usize) -> bool {
        self.mark(&self.files[file].path, section) == Some(Standing::Reviewed)
    }

    /// The first file after the selected one that is not reviewed, in the list's order and from
    /// the top again after its end. Only files `among` the ones asked for count.
    pub fn next_unreviewed(&self, among: impl Fn(&ChangedFile) -> bool) -> Option<FileKey> {
        let rows = || (self.groups.iter()).flat_map(|g| g.files.iter().map(|&i| (g.section, i)));
        let selected = self.selected.as_ref();
        let is_selected = |(section, i): (Section, usize)| {
            selected.is_some_and(|k| k.section == section && k.path == self.files[i].path)
        };
        let after = rows().position(is_selected).map_or(0, |at| at + 1);
        rows()
            .skip(after)
            .chain(rows().take(after))
            .find(|&row @ (section, i)| {
                !is_selected(row) && !self.is_reviewed(section, i) && among(&self.files[i])
            })
            .map(|(section, i)| FileKey {
                path: self.files[i].path.clone(),
                section,
            })
    }

    /// How many files of `section` the list leaves out because they are reviewed.
    pub fn hidden(&self, section: Section) -> usize {
        if !self.hide_reviewed {
            return 0;
        }
        let mut groups = self.groups.iter().filter(|g| g.section == section);
        groups.next().map_or(0, |g| {
            let files = g.files.iter();
            files.filter(|&&i| self.is_reviewed(section, i)).count()
        })
    }

    /// What the button for a whole section does: the `destructive` one, or the other. `None`
    /// where there is none, and while the list leaves files of the section out: the button would
    /// act on them too.
    pub fn group_action(&self, section: Section, destructive: bool) -> Option<ChangesAction> {
        if self.hidden(section) > 0 {
            return None;
        }
        let act = match (section, destructive) {
            (Section::Staged, false) => ChangesAction::Unstage,
            (Section::Conflicted | Section::Changes | Section::Untracked, false) => {
                ChangesAction::Stage
            }
            (Section::Changes, true) => ChangesAction::Discard,
            (Section::Untracked, true) => ChangesAction::DeleteUntracked,
            _ => return None,
        };
        let group = self.groups.iter().find(|g| g.section == section)?;
        Some(act(group.files.clone()))
    }

    /// Why the shown file cannot be marked as reviewed. Only a change that is on screen can.
    pub fn unmarkable(&self) -> Option<&'static str> {
        match &self.diff {
            DiffPane::Ready(d) if Some(&d.key) == self.selected.as_ref() => (d.change.is_none())
                .then_some(
                    "Too large to tell a later change apart, so it cannot be marked as reviewed",
                ),
            DiffPane::Failed(_) => {
                Some("Its changes could not be read, so there is nothing to mark")
            }
            DiffPane::Idle => Some("Select a file first"),
            _ => Some("Its changes are still loading"),
        }
    }

    /// The verb for moving single lines of the shown diff into or out of the index; `None` where
    /// only the whole file can be, or nothing at all.
    pub fn moves_lines(&self) -> Option<&'static str> {
        let DiffPane::Ready(shown) = &self.diff else {
            return None;
        };
        let file = self.selected_file().filter(|_| {
            self.can_commit
                && self.busy.is_none()
                && self.selected.as_ref() == Some(&shown.key)
                && !shown.binary
                && !shown.truncated
        })?;
        match shown.key.section {
            Section::Staged => Some("Unstage"),
            Section::Changes => Some("Stage"),
            Section::Untracked if !file.is_dir => Some("Stage"),
            _ => None,
        }
    }

    /// Files a commit made now would have.
    pub fn staged_files(&self) -> usize {
        let staged = |g: &&Group| g.section == Section::Staged;
        self.groups.iter().find(staged).map_or(0, |g| g.files.len())
    }

    /// Why nothing can be committed right now.
    pub fn uncommittable(&self) -> Option<&'static str> {
        if self.groups.iter().any(|g| g.section == Section::Conflicted) {
            Some("Resolve the conflicts first, then stage those files")
        } else if self.staged_files() == 0 {
            Some("Nothing is staged")
        } else if self.busy.is_some() {
            Some("Another operation is running")
        } else {
            None
        }
    }

    /// Marks the shown file or takes its mark back, before the gateway has saved it. Returns what
    /// to ask it for and the number to report its answer with ([`Self::marked`]); nothing while
    /// the last mark of this file is on its way or when it stands like that already. With
    /// `advance` the window goes on to the next file once it is saved.
    pub fn mark_shown(
        &mut self,
        reviewed: bool,
        advance: bool,
    ) -> Result<Option<(u64, Vec<MarkFile>)>, &'static str> {
        let Some(key) = self.selected.clone() else {
            return Ok(None);
        };
        if self.marking.as_ref().is_some_and(|m| m.key == key) {
            return Ok(None);
        }
        if (self.standing(&key) == Some(Standing::Reviewed)) == reviewed {
            self.advance |= advance;
            return Ok(None);
        }
        if reviewed && let Some(why) = self.unmarkable() {
            return Err(why);
        }
        let files = self.mark_files(std::slice::from_ref(&key), reviewed);
        if files.is_empty() {
            return Ok(None);
        }
        self.marks_asked += 1;
        self.marking = Some(Marking {
            key,
            nr: self.marks_asked,
            advance,
        });
        Ok(Some((self.marks_asked, files)))
    }

    /// The gateway answered mark `nr`. One the user has left behind moves nothing any more.
    pub fn marked(&mut self, nr: u64, saved: bool) {
        if let Some(mark) = self.marking.take_if(|m| m.nr == nr) {
            self.advance |= saved && mark.advance && self.selected.as_ref() == Some(&mark.key);
        }
    }

    /// Whether to go on to the next file now.
    pub fn take_advance(&mut self) -> bool {
        std::mem::take(&mut self.advance)
    }

    /// Whatever is still on its way does not move the selection.
    pub fn stay(&mut self) {
        self.marking = None;
        self.advance = false;
    }

    /// The user goes to `key`; false when it is the shown one.
    pub fn select(&mut self, key: FileKey) -> bool {
        self.stay();
        if self.selected.as_ref() == Some(&key) {
            return false;
        }
        self.selected = Some(key);
        self.diff = DiffPane::Loading;
        true
    }

    /// Shows `keys` as marked before the gateway has saved it, and returns what to ask it for.
    pub fn mark_files(&mut self, keys: &[FileKey], reviewed: bool) -> Vec<MarkFile> {
        let mut asked = Vec::with_capacity(keys.len());
        for key in keys {
            let Some(i) = find(&self.groups, &self.files, key) else {
                continue;
            };
            self.marking.take_if(|m| m.key == *key);
            let seen = match &self.diff {
                DiffPane::Ready(d) if d.key == *key => d.change.clone(),
                _ => None,
            };
            let side = key.section.side();
            asked.push(MarkFile {
                file: self.files[i].clone(),
                side,
                seen,
            });
            let marks = self.marks.entry(key.path.clone()).or_default();
            marks.retain(|(s, _)| *s != side);
            if reviewed {
                marks.push((side, Standing::Reviewed));
            }
        }
        self.count_reviewed();
        asked
    }

    pub fn clear_listing(&mut self) {
        self.root = None;
        self.branch = None;
        self.set_review(Vec::new());
        self.clear_files();
        self.selected = None;
        self.diff = DiffPane::Idle;
    }

    fn clear_files(&mut self) {
        self.stay();
        self.listing_revision = self.listing_revision.wrapping_add(1);
        (self.scope, self.base) = (None, None);
        self.index = None;
        self.files.clear();
        self.groups.clear();
        self.marks.clear();
        self.count_reviewed();
    }

    /// The same repository is about to be listed differently: the selected file stays.
    pub fn relist(&mut self, compare: Compare) {
        self.compare = compare;
        self.clear_files();
        self.load = LoadState::Loading;
        self.diff = if self.selected.is_some() {
            DiffPane::Loading
        } else {
            DiffPane::Idle
        };
    }

    pub fn set_review(&mut self, comments: Vec<Saved>) {
        if self.review != comments {
            self.review = comments;
            self.review_revision = self.review_revision.wrapping_add(1);
        }
    }

    pub fn comment(&self, id: u64) -> Option<&Saved> {
        self.review.iter().find(|c| c.id == id)
    }

    /// What a comment made in the shown diff is about; `None` while nothing is listed.
    pub fn about(&self) -> Option<About> {
        Some(match &self.compare {
            Compare::Uncommitted => About::Uncommitted,
            Compare::Branch => About::Branch {
                base: self.base.as_ref()?.base.clone(),
            },
            Compare::Commit { id, short, subject } => About::Commit {
                id: id.clone(),
                short: short.clone(),
                subject: subject.clone(),
            },
        })
    }

    /// The sections listing `path`.
    pub fn sections_of<'a>(&'a self, path: &'a str) -> impl Iterator<Item = Section> + 'a {
        self.groups
            .iter()
            .filter(move |g| g.files.iter().any(|&i| self.files[i].path == path))
            .map(|g| g.section)
    }

    pub fn selected_file(&self) -> Option<&ChangedFile> {
        let key = self.selected.as_ref()?;
        find(&self.groups, &self.files, key).map(|i| &self.files[i])
    }

    /// Selects `path` (repository-relative) in the first section listing it, expanding that
    /// section; false when the listing has no such file.
    pub fn select_path(&mut self, path: &str) -> bool {
        let want = norm_path(path);
        let Some(key) = self.groups.iter().find_map(|g| {
            g.files
                .iter()
                .find(|&&i| norm_path(&self.files[i].path) == want)
                .map(|&i| FileKey {
                    path: self.files[i].path.clone(),
                    section: g.section,
                })
        }) else {
            return false;
        };
        self.collapsed.remove(&key.section);
        self.select(key);
        true
    }
}

// ------------------------------------------------------------------ painting

/// What the user asked for this frame; indices point into `ViewState::files`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangesAction {
    Select(FileKey),
    Stage(Vec<usize>),
    Unstage(Vec<usize>),
    Discard(Vec<usize>),
    DeleteUntracked(Vec<usize>),
    /// Stage these lines of the shown diff, or unstage them when it is a staged one.
    MoveLines(Picked),
    /// Read the file as it is now in the Files panel, at a line.
    OpenFile(usize, Option<u32>),
    OpenFolder(usize),
    CopyPath(usize),
    CopyDiff,
    Refresh,
    /// Show other changes: a branch's, a commit's, the uncommitted ones.
    Compare(Compare),
    /// Mark these files of the list as reviewed, or take their marks back.
    Mark(Vec<FileKey>, bool),
    /// Mark the shown file, or take its mark back. With `advance` the next file follows once the
    /// mark is saved.
    MarkShown {
        reviewed: bool,
        advance: bool,
    },
    /// Leave reviewed files out of the list, or show them again.
    ToggleReviewed,
    /// Read the commits to choose from.
    LoadCommits,
    /// Paste the review into omp's composer (keeps a draft, never submits).
    InsertReview,
    /// Clear the composer, paste the review and submit it.
    SendReview,
    /// Hand the review's comments to the agent that requested the review.
    ReturnReview,
    /// Answer the agent's review request with "no comments".
    NoComments,
    /// Decline the agent's review request.
    DismissReview,
    /// Show or hide the Checkpoints section.
    ToggleCheckpoints,
    /// Show what rolling back to checkpoint `seq` would change.
    PreviewCheckpoint(u32),
    /// Ask to roll the working tree back to checkpoint `seq`.
    RollBack(u32),
    Close,
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;
    fn file(
        path: &str,
        staged: Option<Change>,
        unstaged: Option<Change>,
        untracked: bool,
        conflicted: bool,
    ) -> ChangedFile {
        ChangedFile {
            path: path.to_owned(),
            os_path: OsString::from(path),
            orig_path: None,
            staged,
            unstaged,
            untracked,
            conflicted,
            is_dir: false,
        }
    }

    fn listing(files: Vec<ChangedFile>) -> Changes {
        Changes {
            root: PathBuf::from("/repo"),
            branch: Some("main".into()),
            files,
            index: "i".into(),
        }
    }

    fn key(path: &str, section: Section) -> FileKey {
        FileKey {
            path: path.into(),
            section,
        }
    }

    fn reviewed(path: &str, section: Section) -> FileMark {
        FileMark {
            path: path.into(),
            side: section.side(),
            standing: Standing::Reviewed,
        }
    }

    fn shown(key: &FileKey, change: Option<&str>) -> DiffPane {
        DiffPane::Ready(Box::new(ShownDiff {
            key: key.clone(),
            model: DiffModel::parse(String::new()),
            binary: true,
            truncated: false,
            added: 0,
            removed: 0,
            change: change.map(str::to_owned),
            exact: None,
        }))
    }

    #[test]
    fn a_hunk_ends_at_the_next_and_only_changed_lines_are_picked() {
        let text = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,3 +1,3 @@\n 1\n-2\n+two\n 3\n\
                    @@ -9,2 +9,3 @@\n 9\n+9b\n 10\n\\ No newline at end of file\n";
        let model = DiffModel::parse(text.to_owned());
        let heads: Vec<usize> = (0..model.rows().len())
            .filter(|&i| model.rows()[i].kind == RowKind::Hunk)
            .collect();
        let lines = |rows: std::ops::Range<usize>| {
            let p = model.picked(rows);
            let list = |v: &[(u32, u32)]| v.to_vec();
            (list(&p.removed), list(&p.added))
        };
        assert_eq!(lines(model.hunk(heads[0])), (vec![(2, 2)], vec![(2, 2)]));
        assert_eq!(lines(model.hunk(heads[1])), (vec![], vec![(10, 10)]));
        assert_eq!(
            lines(0..model.rows().len()),
            (vec![(2, 2)], vec![(2, 2), (10, 10)])
        );
        assert!(model.picked(heads[0]..heads[0] + 2).is_empty());
    }

    #[test]
    fn single_lines_move_only_where_the_diff_on_screen_is_whole_and_current() {
        let m = Some(Change::Modified);
        let mut st = ViewState {
            can_commit: true,
            ..Default::default()
        };
        st.apply_listing(Some(listing(vec![
            file("both", m, m, false, false),
            file("clash", m, m, false, true),
            file("new", None, None, true, false),
        ])));
        assert_eq!(st.staged_files(), 1);
        assert!(st.uncommittable().is_some());
        let mut verb = |section, path| {
            let key = key(path, section);
            let DiffPane::Ready(mut d) = shown(&key, None) else {
                unreachable!()
            };
            d.binary = false;
            st.selected = Some(key);
            st.diff = DiffPane::Ready(d);
            st.moves_lines()
        };
        assert_eq!(verb(Section::Staged, "both"), Some("Unstage"));
        assert_eq!(verb(Section::Changes, "both"), Some("Stage"));
        assert_eq!(verb(Section::Untracked, "new"), Some("Stage"));
        assert_eq!(verb(Section::Conflicted, "clash"), None);
        assert_eq!(verb(Section::Changes, "both"), Some("Stage"));
        // Another file is selected and its diff has not arrived.
        st.selected = Some(key("both", Section::Staged));
        assert_eq!(st.moves_lines(), None);
        st.selected = Some(key("both", Section::Changes));
        if let DiffPane::Ready(d) = &mut st.diff {
            d.truncated = true;
        }
        assert_eq!(st.moves_lines(), None);
    }

    #[test]
    fn a_group_button_never_acts_on_files_the_list_leaves_out() {
        let (m, a) = (Some(Change::Modified), Some(Change::Added));
        let mut st = ViewState::default();
        st.apply_listing(Some(listing(vec![
            file("clash", m, m, false, true),
            file("clash2", m, m, false, true),
            file("s1", a, None, false, false),
            file("s2", a, None, false, false),
            file("w1", None, m, false, false),
            file("w2", None, m, false, false),
            file("n1", None, None, true, false),
            file("n2", None, None, true, false),
        ])));
        type Act = fn(Vec<usize>) -> ChangesAction;
        let actions: [(Section, bool, Act, [usize; 2], &str); 6] = [
            (
                Section::Conflicted,
                false,
                ChangesAction::Stage,
                [0, 1],
                "clash",
            ),
            (Section::Staged, false, ChangesAction::Unstage, [2, 3], "s1"),
            (Section::Changes, false, ChangesAction::Stage, [4, 5], "w1"),
            (Section::Changes, true, ChangesAction::Discard, [4, 5], "w1"),
            (
                Section::Untracked,
                false,
                ChangesAction::Stage,
                [6, 7],
                "n1",
            ),
            (
                Section::Untracked,
                true,
                ChangesAction::DeleteUntracked,
                [6, 7],
                "n1",
            ),
        ];
        for (section, destructive, act, files, name) in actions {
            let whole = Some(act(files.to_vec()));
            st.set_marks(vec![reviewed(name, section)]);
            st.hide_reviewed = false;
            assert_eq!(st.group_action(section, destructive), whole);
            assert_eq!(st.hidden(section), 0);
            st.hide_reviewed = true;
            assert_eq!(st.group_action(section, destructive), None);
            assert_eq!(st.hidden(section), 1);
            // Nothing of this section is left out.
            st.set_marks(vec![]);
            assert_eq!(st.group_action(section, destructive), whole);
        }
        assert_eq!(st.group_action(Section::Staged, true), None);
        assert_eq!(st.group_action(Section::Conflicted, true), None);
    }

    /// Two changed files, the first one shown.
    fn reviewing() -> (ViewState, FileKey, FileKey) {
        let m = Some(Change::Modified);
        let mut st = ViewState::default();
        st.apply_listing(Some(listing(vec![
            file("a", None, m, false, false),
            file("b", None, m, false, false),
        ])));
        let (a, b) = (key("a", Section::Changes), key("b", Section::Changes));
        assert!(st.select(a.clone()));
        (st, a, b)
    }

    #[test]
    fn only_a_change_on_screen_is_marked() {
        let (mut st, a, b) = reviewing();
        for diff in [
            DiffPane::Loading,
            DiffPane::Failed("gone".into()),
            shown(&a, None),
            shown(&b, Some("other")),
        ] {
            st.diff = diff;
            assert!(st.mark_shown(true, true).is_err());
            assert_eq!((st.standing(&a), st.take_advance()), (None, false));
        }
        st.diff = shown(&a, Some("id"));
        let (_, files) = st.mark_shown(true, true).unwrap().unwrap();
        assert_eq!(files[0].seen.as_deref(), Some("id"));
        assert_eq!(st.standing(&a), Some(Standing::Reviewed));
        // A mark can be taken back without its diff.
        let (mut st, a, _) = reviewing();
        st.set_marks(vec![reviewed("a", Section::Changes)]);
        assert!(st.mark_shown(false, false).unwrap().is_some());
        assert_eq!(st.standing(&a), None);
    }

    #[test]
    fn the_next_file_follows_a_saved_mark_only() {
        let start = || {
            let (mut st, a, b) = reviewing();
            st.diff = shown(&a, Some("id"));
            let (nr, _) = st.mark_shown(true, true).unwrap().unwrap();
            assert!(!st.take_advance(), "not saved yet");
            // Pressed again meanwhile.
            assert!(st.mark_shown(true, true).unwrap().is_none());
            assert!(!st.take_advance());
            (st, nr, a, b)
        };
        let (mut st, nr, _, b) = start();
        st.marked(nr, true);
        assert!(st.take_advance() && !st.take_advance());
        assert_eq!(st.next_unreviewed(|_| true), Some(b));
        // On a reviewed file there is nothing to save.
        assert!(st.mark_shown(true, true).unwrap().is_none());
        assert!(st.take_advance());

        let (mut st, nr, ..) = start();
        st.marked(nr, false);
        assert!(!st.take_advance(), "refused");

        // The user went elsewhere, also when they came back since.
        let (mut st, nr, a, b) = start();
        st.select(b);
        st.select(a.clone());
        st.marked(nr, true);
        assert!(!st.take_advance());
        // Took the mark back in the list, or looks at another comparison.
        let (mut st, nr, a, _) = start();
        st.mark_files(&[a], false);
        st.marked(nr, true);
        assert!(!st.take_advance());
        let (mut st, nr, ..) = start();
        st.relist(Compare::Branch);
        st.marked(nr, true);
        assert!(!st.take_advance());
    }

    #[test]
    fn an_agent_path_selects_its_file_in_a_collapsed_section() {
        let mut st = ViewState::default();
        st.apply_listing(Some(listing(vec![
            file("src/a.rs", None, Some(Change::Modified), false, false),
            file("new/", None, None, true, false),
        ])));
        st.collapsed.insert(Section::Changes);
        assert!(st.select_path("./src/a.rs"));
        assert_eq!(
            st.selected,
            Some(FileKey {
                path: "src/a.rs".into(),
                section: Section::Changes
            })
        );
        assert!(!st.collapsed.contains(&Section::Changes));
        assert!(!st.select_path("src/missing.rs"));
        let ask = ReviewAsk {
            request: 1,
            summary: None,
            paths: vec!["./new".into()],
            sending: false,
        };
        assert!(ask.requests("new/") && !ask.requests("src/a.rs"));
    }

    #[test]
    fn sections_split_a_mixed_listing_and_count_both_sides_of_a_file() {
        let files = vec![
            file(
                "b.rs",
                Some(Change::Modified),
                Some(Change::Modified),
                false,
                false,
            ),
            file("a.rs", None, Some(Change::Deleted), false, false),
            file("new.txt", None, None, true, false),
            file("m.rs", Some(Change::Renamed), None, false, false),
            file(
                "clash.rs",
                Some(Change::Modified),
                Some(Change::Modified),
                false,
                true,
            ),
        ];
        let groups = group(&files);
        let shape: Vec<(Section, Vec<&str>)> = groups
            .iter()
            .map(|g| {
                (
                    g.section,
                    g.files.iter().map(|&i| files[i].path.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            shape,
            vec![
                (Section::Conflicted, vec!["clash.rs"]),
                (Section::Staged, vec!["b.rs", "m.rs"]),
                (Section::Changes, vec!["a.rs", "b.rs"]),
                (Section::Untracked, vec!["new.txt"]),
            ]
        );
    }

    #[test]
    fn empty_sections_are_left_out() {
        let files = vec![file("x", None, Some(Change::Modified), false, false)];
        let groups = group(&files);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].section, Section::Changes);
        assert!(group(&[]).is_empty());
    }

    #[test]
    fn selection_follows_a_file_to_the_section_it_moved_to() {
        let mut st = ViewState::default();
        st.apply_listing(Some(listing(vec![file(
            "a.rs",
            None,
            Some(Change::Modified),
            false,
            false,
        )])));
        st.selected = Some(FileKey {
            path: "a.rs".into(),
            section: Section::Changes,
        });
        // Staged: the unstaged side is gone.
        st.apply_listing(Some(listing(vec![file(
            "a.rs",
            Some(Change::Modified),
            None,
            false,
            false,
        )])));
        assert_eq!(
            st.selected,
            Some(FileKey {
                path: "a.rs".into(),
                section: Section::Staged
            })
        );
        // Committed: nothing left to select, the diff pane resets.
        st.apply_listing(Some(listing(Vec::new())));
        assert_eq!(st.selected, None);
        assert!(matches!(st.diff, DiffPane::Idle));
    }

    #[test]
    fn not_a_repo_drops_the_listing() {
        let mut st = ViewState::default();
        st.apply_listing(Some(listing(vec![file("a", None, None, true, false)])));
        st.apply_listing(None);
        assert_eq!(st.load, LoadState::NotRepo);
        assert!(st.files.is_empty() && st.groups.is_empty() && st.root.is_none());
    }

    #[test]
    fn diff_rows_carry_old_and_new_line_numbers() {
        let text = "diff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n@@ -3,4 +3,4 @@ fn x()\n ctx\n-old\n+new\n+newer\n tail\n";
        let m = DiffModel::parse(text.to_owned());
        let rows: Vec<(RowKind, Option<u32>, Option<u32>, &str)> = m
            .rows()
            .iter()
            .map(|r| (r.kind, r.old, r.new, m.text_of(r)))
            .collect();
        assert_eq!(
            rows,
            vec![
                (RowKind::Meta, None, None, "diff --git a/f b/f"),
                (RowKind::Hunk, None, None, "@@ -3,4 +3,4 @@ fn x()"),
                (RowKind::Context, Some(3), Some(3), " ctx"),
                (RowKind::Del, Some(4), None, "-old"),
                (RowKind::Add, None, Some(4), "+new"),
                (RowKind::Add, None, Some(5), "+newer"),
                (RowKind::Context, Some(5), Some(6), " tail"),
            ]
        );
    }

    #[test]
    fn a_removed_line_starting_with_dashes_is_not_mistaken_for_a_file_header() {
        let text = "@@ -1,2 +1,1 @@\n--- not a header\n keep\n";
        let m = DiffModel::parse(text.to_owned());
        assert_eq!(m.rows().len(), 3);
        assert_eq!(m.rows()[1].kind, RowKind::Del);
        assert_eq!(m.rows()[1].old, Some(1));
        assert_eq!(m.rows()[2].new, Some(1));
    }

    #[test]
    fn several_hunks_and_files_restart_numbering_and_crlf_is_dropped() {
        let text = "diff --git a/x b/x\n@@ -1 +1 @@\n-a\r\n+b\r\n\\ No newline at end of file\n@@ -10,0 +11,2 @@\n+p\n+q\ndiff --git a/y b/y\nnew file mode 100644\n@@ -0,0 +1 @@\n+z\n";
        let m = DiffModel::parse(text.to_owned());
        let kinds: Vec<RowKind> = m.rows().iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            vec![
                RowKind::Meta,
                RowKind::Hunk,
                RowKind::Del,
                RowKind::Add,
                RowKind::NoNewline,
                RowKind::Hunk,
                RowKind::Add,
                RowKind::Add,
                RowKind::Meta,
                RowKind::Meta,
                RowKind::Hunk,
                RowKind::Add,
            ]
        );
        assert_eq!(m.text_of(&m.rows()[2]), "-a");
        assert_eq!(m.rows()[6].new, Some(11));
        assert_eq!(m.rows()[7].new, Some(12));
        assert_eq!(m.rows()[11].new, Some(1));
    }

    #[test]
    fn empty_text_has_no_rows() {
        assert!(DiffModel::parse(String::new()).is_empty());
    }

    #[test]
    fn combined_conflict_diffs_are_shown_without_numbers() {
        let text = "diff --cc f\n@@@ -1,2 -1,2 +1,4 @@@\n  a\n++<<<<<<< x\n +b\n- c\n";
        let m = DiffModel::parse(text.to_owned());
        let kinds: Vec<RowKind> = m.rows().iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            vec![
                RowKind::Meta,
                RowKind::Hunk,
                RowKind::Context,
                RowKind::Add,
                RowKind::Add,
                RowKind::Del,
            ]
        );
        assert!(m.rows().iter().all(|r| r.old.is_none() && r.new.is_none()));
    }

    #[test]
    fn letters_name_the_change_of_each_section() {
        let f = file(
            "a",
            Some(Change::Added),
            Some(Change::Deleted),
            false,
            false,
        );
        assert_eq!(letter(&f, Section::Staged), 'A');
        assert_eq!(letter(&f, Section::Changes), 'D');
        assert_eq!(letter(&f, Section::Untracked), '?');
        assert_eq!(letter(&f, Section::Conflicted), '!');
    }

    fn diff_text() -> String {
        "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -3,4 +3,4 @@ fn x()\n ctx\n-old\n+new\n+newer\n tail\n"
            .to_owned()
    }

    #[test]
    fn rows_belong_to_the_side_their_line_number_refers_to() {
        let m = DiffModel::parse(diff_text());
        // rows: 0 diff, 1 hunk, 2 ctx(3/3), 3 -old(4), 4 +new(4), 5 +newer(5), 6 tail(5/6)
        assert_eq!(m.commentable(0), None);
        assert_eq!(m.commentable(1), None);
        assert_eq!(m.commentable(2), Some((Side::New, 3)));
        assert_eq!(m.commentable(3), Some((Side::Old, 4)));
        assert_eq!(m.commentable(4), Some((Side::New, 4)));
        assert_eq!(m.commentable(6), Some((Side::New, 6)));
        assert_eq!(m.find_row(Side::Old, 4), Some(3));
        assert_eq!(m.find_row(Side::New, 4), Some(4));
        assert!(m.is_row(5, Side::New, 5) && !m.is_row(5, Side::Old, 5));
    }

    #[test]
    fn a_range_stays_on_one_side_and_skips_the_other_sides_rows() {
        let m = DiffModel::parse(diff_text());
        let s = m.select(4, 5).unwrap();
        assert_eq!((s.side, s.start, s.end), (Side::New, 4, 5));
        assert_eq!(s.quote, ["new", "newer"]);
        // The deleted row inside the range is not part of a new-side range.
        let s = m.select(6, 2).unwrap();
        assert_eq!((s.side, s.start, s.end), (Side::New, 3, 6));
        assert_eq!(s.quote, ["ctx", "new", "newer", "tail"]);
        // Old side: just the deleted line.
        let s = m.select(3, 3).unwrap();
        assert_eq!((s.side, s.start, s.end), (Side::Old, 4, 4));
        assert_eq!(s.quote, ["old"]);
        // Across sides, or onto a hunk/meta row: no range.
        assert_eq!(m.select(3, 4), None);
        assert_eq!(m.select(2, 1), None);
        assert_eq!(m.select(0, 2), None);
        // Neither do lines the diff leaves out become part of one.
        let gap = DiffModel::parse("@@ -1,1 +1,2 @@\n a\n+b\n@@ -9,1 +10,1 @@\n c\n".to_owned());
        assert!(gap.select(1, 2).is_some());
        assert_eq!(gap.select(2, 4), None);
    }

    #[test]
    fn long_ranges_quote_twelve_lines_and_say_there_is_more() {
        let mut text = String::from("@@ -0,0 +1,20 @@\n");
        for i in 0..20 {
            text.push_str(&format!("+line {i}\n"));
        }
        let m = DiffModel::parse(text);
        let s = m.select(1, 20).unwrap();
        assert_eq!((s.start, s.end), (1, 20));
        assert_eq!(s.quote.len(), crate::review::MAX_QUOTE_LINES);
        assert_eq!(s.quote[11], "line 11");
        assert!(s.more);
        assert!(!m.select(1, 12).unwrap().more);
    }

    #[test]
    fn combined_conflict_rows_cannot_be_commented() {
        let m =
            DiffModel::parse("diff --cc f\n@@@ -1,2 -1,2 +1,4 @@@\n  a\n++<<<<<<< x\n".to_owned());
        assert!((0..m.rows().len()).all(|i| m.commentable(i).is_none()));
    }

    fn quoted(start: u32, end: u32, quote: &[&str], side: Side) -> Span {
        Span {
            side,
            start,
            end,
            quote: quote.iter().map(|s| (*s).to_owned()).collect(),
            more: false,
        }
    }

    #[test]
    fn a_comment_finds_its_text_in_a_diff_that_numbers_lines_differently() {
        let m = DiffModel::parse(
            "@@ -1,4 +1,5 @@\n same\n-old\n+x\n+twin\n mid\n+twin\n@@ -40,1 +41,2 @@\n tail\n+end\n"
                .to_owned(),
        );
        // rows: 0 hunk, 1 same(1), 2 -old(2), 3 +x(2), 4 +twin(3), 5 mid(4), 6 +twin(5), 7 hunk,
        // 8 tail(41), 9 end(42)
        let at = |s: &Span, place| m.locate(s, place).map(|r| (*r.start(), *r.end()));
        let exact = |s: &Span| at(s, Place::Exact);
        assert_eq!(exact(&quoted(9, 9, &["mid"], Side::New)), Some((5, 5)));
        assert_eq!(exact(&quoted(3, 3, &["twin"], Side::New)), Some((4, 4)));
        assert_eq!(exact(&quoted(5, 5, &["twin"], Side::New)), Some((6, 6)));
        assert_eq!(exact(&quoted(7, 7, &["old"], Side::Old)), Some((2, 2)));
        assert_eq!(exact(&quoted(7, 7, &["old"], Side::New)), None);
        // Lines the diff skips between are not one range.
        assert_eq!(exact(&quoted(5, 6, &["twin", "tail"], Side::New)), None);
        // A longer range than its quote ends where its last line is.
        assert_eq!(exact(&quoted(2, 4, &["x"], Side::New)), Some((3, 5)));
        // Edited or deleted text: the lines' numbers.
        let gone = quoted(4, 4, &["was here"], Side::New);
        assert_eq!(exact(&gone), None);
        assert_eq!(at(&gone, Place::Edited), Some((5, 5)));
        assert_eq!(at(&quoted(20, 21, &["z"], Side::New), Place::Gone), None);
    }

    #[test]
    fn commit_comments_and_current_ones_never_mix() {
        let commit = |id: &str| About::Commit {
            id: id.into(),
            short: id.into(),
            subject: String::new(),
        };
        let branch = About::Branch {
            base: "main".into(),
        };
        for shown in [Compare::Uncommitted, Compare::Branch] {
            assert!(shown.shows(&About::Uncommitted) && shown.shows(&branch));
            assert!(!shown.shows(&commit("a")));
        }
        let shown = Compare::of(&commit("a"));
        assert!(shown.shows(&commit("a")));
        assert!(!shown.shows(&commit("b")) && !shown.shows(&branch));
    }

    #[test]
    fn a_compared_listing_is_one_read_only_section_and_keeps_the_selected_file() {
        let mut st = ViewState::default();
        st.apply_listing(Some(listing(vec![file(
            "b.rs",
            Some(Change::Modified),
            None,
            false,
            false,
        )])));
        assert!(st.select_path("b.rs"));
        st.compare = Compare::Branch;
        assert_eq!(st.about(), None, "nothing listed yet");
        st.apply_compared(Compared {
            root: "/repo".into(),
            scope: Scope::Since("abc".into()),
            base: Some(BranchBase {
                branch: Some("topic".into()),
                base: "main".into(),
                from: "abc".into(),
            }),
            files: vec![
                file("b.rs", None, Some(Change::Modified), false, false),
                file("a.rs", None, None, true, false),
            ],
        });
        assert_eq!(st.groups.len(), 1);
        assert_eq!(st.groups[0].files, [1, 0]);
        assert_eq!(letter(&st.files[1], Section::Compared), '?');
        assert_eq!(
            st.selected.as_ref().map(|k| (&*k.path, k.section)),
            Some(("b.rs", Section::Compared))
        );
        assert_eq!(st.branch.as_deref(), Some("topic"));
        assert_eq!(
            st.about(),
            Some(About::Branch {
                base: "main".into()
            })
        );
        // Back to the uncommitted changes.
        st.compare = Compare::Uncommitted;
        st.apply_listing(Some(listing(Vec::new())));
        assert!(st.scope.is_none() && st.base.is_none() && st.selected.is_none());
    }
}
