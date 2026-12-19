//! The Changes panel: view state, the file sections, and the virtualised diff viewer.
//!
//! The pure parts (section grouping, selection following a refreshed listing, the diff row model
//! with old/new line numbers) are unit-tested; `show` only paints them. The app glue (workers,
//! refresh rules, confirmations) lives in `app/changes.rs`.

use std::collections::HashSet;
use std::path::PathBuf;

use deck_core::changes::{Change, ChangedFile, Changes, DiffSide};

use crate::review::{Loc, MAX_QUOTE_LINES, Reviews, Side, Span};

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

// ------------------------------------------------------------------ sections

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Conflicted,
    Staged,
    Changes,
    Untracked,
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
        }
    }

    /// Which diff shows this section's files.
    pub fn side(self) -> DiffSide {
        match self {
            Section::Staged => DiffSide::Staged,
            Section::Conflicted | Section::Changes => DiffSide::Unstaged,
            Section::Untracked => DiffSide::Untracked,
        }
    }

    fn slot(self) -> usize {
        match self {
            Section::Conflicted => 0,
            Section::Staged => 1,
            Section::Changes => 2,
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
        Section::Staged => file.staged,
        Section::Changes => file.unstaged,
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

    /// The lines between rows `a` and `b` (either order) on their common side, with their quoted
    /// text. `None` when a row cannot be commented or the rows are on different sides. Rows of the
    /// other side in between (a deleted line inside a new-side range) are not part of it.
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
}

pub enum DiffPane {
    /// Nothing selected.
    Idle,
    Loading,
    Ready(Box<ShownDiff>),
    Failed(String),
}

/// A comment being written (or an existing one being edited).
pub struct Editor {
    pub kind: EditKind,
    pub draft: String,

    /// The text edit takes (or is about to take) keyboard input this frame.
    pub active: bool,
}

impl Editor {
    pub fn new(kind: EditKind) -> Editor {
        Editor {
            kind,
            draft: String::new(),
            active: true,
        }
    }
}

pub enum EditKind {
    /// A new comment under a diff row; `at_row` is the row of the range's last line, `anchor_row`
    /// the row the range started at.
    Line {
        loc: Loc,
        at_row: usize,
        anchor_row: usize,
    },
    /// A new general comment (edited in the Review section).
    General,
    /// The body of comment `id` (edited in the Review section).
    Existing(u64),
}

pub struct ViewState {
    pub listing_revision: u64,
    pub load: LoadState,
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
    /// Review comments per repository root; they outlive refreshes, file and tab switches.
    pub reviews: Reviews,
    /// The comment being written or edited (one at a time).
    pub editor: Option<Editor>,
    /// Row of the last plain click in the shown diff: where a Shift+click range starts.
    pub anchor: Option<usize>,
    /// The "Review (N)" list is expanded.
    pub review_open: bool,
    /// An agent's pending review request on this session: the banner and the answer buttons.
    pub ask: Option<ReviewAsk>,
    /// The Checkpoints section replaces the file list and diff.
    pub show_checkpoints: bool,
    pub checkpoints: crate::checkpoints_view::State,
}

impl Default for ViewState {
    fn default() -> Self {
        ViewState {
            listing_revision: 0,
            load: LoadState::NoTab,
            root: None,
            branch: None,
            files: Vec::new(),
            groups: Vec::new(),
            selected: None,
            diff: DiffPane::Idle,
            collapsed: HashSet::new(),
            busy: None,
            notice: None,
            reviews: Reviews::default(),
            editor: None,
            anchor: None,
            review_open: true,
            ask: None,
            show_checkpoints: false,
            checkpoints: crate::checkpoints_view::State::default(),
        }
    }
}

impl ViewState {
    /// Takes a finished listing; the selection follows its file when it moved sections.
    pub fn apply_listing(&mut self, listing: Option<Changes>) {
        {
            self.listing_revision = self.listing_revision.wrapping_add(1);
        }
        match listing {
            None => {
                self.load = LoadState::NotRepo;
                self.clear_listing();
            }
            Some(c) => {
                self.load = LoadState::Ready;
                self.root = Some(c.root);
                self.branch = c.branch;
                self.files = c.files;
                self.groups = group(&self.files);
                self.selected = follow_selection(&self.groups, &self.files, self.selected.as_ref());
                if self.selected.is_none() {
                    self.diff = DiffPane::Idle;
                }
            }
        }
    }

    pub fn clear_listing(&mut self) {
        {
            self.listing_revision = self.listing_revision.wrapping_add(1);
        }
        self.root = None;
        self.branch = None;
        self.files.clear();
        self.groups.clear();
        self.selected = None;
        self.diff = DiffPane::Idle;
        self.editor = None;
        self.anchor = None;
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
        if self.selected.as_ref() != Some(&key) {
            self.selected = Some(key);
            self.diff = DiffPane::Loading;
        }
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
    OpenFolder(usize),
    CopyPath(usize),
    CopyDiff,
    Refresh,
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
    use crate::review::Review;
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
        }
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

    #[test]
    fn comments_survive_refreshes_and_file_switches_but_the_open_editor_does_not() {
        let mut st = ViewState::default();
        st.apply_listing(Some(listing(vec![file("a", None, None, true, false)])));
        let root = st.root.clone().unwrap();
        st.reviews.of_mut(&root).add(None, "keep me").unwrap();
        st.editor = Some(Editor::new(EditKind::General));
        st.apply_listing(Some(listing(vec![file("a", None, None, true, false)])));
        st.selected = Some(FileKey {
            path: "a".into(),
            section: Section::Untracked,
        });
        assert_eq!(st.reviews.of(&root).map(Review::len), Some(1));
        assert!(st.editor.is_some());
        st.clear_listing();
        assert!(st.editor.is_none());
        assert_eq!(st.reviews.of(&root).map(Review::len), Some(1));
    }
}
