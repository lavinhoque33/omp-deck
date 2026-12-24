//! The session manager hub: a large modal window with a projects pane, a sortable table of every
//! persisted omp session (sizes, usage, status), a detail pane and the bulk-action footer.
//!
//! All data and rules live in [`crate::sessions_model`]; this module only lays out and paints,
//! mutating the model for view-local state (scope, filter, sort, selection, detail) and returning
//! [`SessionsAction`]s for everything that touches the outside world.

pub(crate) mod resume;

use std::path::PathBuf;
use std::time::SystemTime;

use crate::app::human_size;
use crate::resume_model::{ResumeState, Source, Then};
use crate::running_model::HubMode;
use crate::sessions_model::{Column, Model, Row, StatsSlot, compact, plural, utc_stamp};
use crate::sidebar::format_age;
use crate::transfer::TransferKind;
use crate::usage_fmt::money;
use deck_core::omp::ForeignSource;

#[derive(Default)]
pub struct ViewState {
    pub resume: ResumeState,
}

/// What the app tells the view each frame.
pub struct ViewInput<'a> {
    /// A scan is running.
    pub scanning: bool,
    /// At least one scan finished (before that the table shows a spinner).
    pub loaded: bool,
    /// Which view of the hub is showing.
    pub mode: HubMode,
    /// A bulk operation in flight.
    pub op: Option<&'a OpProgress>,
    /// A dialog is open above the hub: it owns Esc.
    pub blocked: bool,
    pub now: SystemTime,
    /// omp is installed (delete / copy / move need it).
    pub omp: bool,
    /// Stopping a running session is possible (a session backend exists).
    pub can_stop: bool,
    /// Resume mode: the title of the tab "Resume here" acts on, or why there is none.
    pub here: Result<&'a str, &'static str>,
}

pub struct OpProgress {
    /// "Deleting", "Copying", "Moving", "Stopping".
    pub verb: &'static str,
    pub done: usize,
    pub total: usize,
}

#[derive(Debug)]
pub enum SessionsAction {
    Close,
    Refresh,
    /// Open the session in a tab (the hub closes).
    Open(PathBuf),
    Delete(Vec<PathBuf>),
    /// Copy / move to a project (`dest: None` = ask for a folder first).
    Transfer {
        kind: TransferKind,
        paths: Vec<PathBuf>,
        dest: Option<PathBuf>,
    },
    Stop(Vec<PathBuf>),
    /// The Sessions | Running switch.
    SetMode(HubMode),
    /// Kill these backend sessions (by mux name) after a confirmation.
    KillRunning(Vec<String>),
    CopyText {
        text: String,
        what: &'static str,
    },
    /// Put the link of the session with this id on the clipboard.
    CopyLink(String),
    OpenFolder(PathBuf),
    /// Reveal the session file in the file manager (opens its folder).
    Reveal(PathBuf),
    /// Bookmark the session `id` (`pinned: true`) or remove its bookmark — omp's session pins.
    Pin {
        id: String,
        pinned: bool,
    },
    /// Ask for a new title of the session in this file.
    Rename(PathBuf),
    /// Resume the omp session in this file into the tab the manager was opened from.
    ResumeHere(PathBuf),
    /// Resume mode lists another source now.
    SetSource(Source),
    /// Read the Claude Code / Codex list again.
    ReloadForeign(ForeignSource),
    /// Import the foreign session `id` (it ran in `cwd`), then resume it here or open it.
    ImportForeign {
        source: ForeignSource,
        id: String,
        cwd: String,
        then: Then,
    },
}

/// omp's resume-picker keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKey {
    Rename,
    Bookmark,
    RemoveBookmark,
    Delete,
}

/// What `key` does to the session `row`.
pub(crate) fn row_key_action(
    key: RowKey,
    row: &Row,
    input: &ViewInput<'_>,
) -> Option<SessionsAction> {
    if !input.omp {
        return None;
    }
    let idle = input.op.is_none();
    match key {
        RowKey::Bookmark | RowKey::RemoveBookmark => {
            Some(bookmark_action(row, key == RowKey::Bookmark))
        }
        RowKey::Rename => idle.then(|| SessionsAction::Rename(row.path().to_path_buf())),
        RowKey::Delete => idle.then(|| SessionsAction::Delete(vec![row.path().to_path_buf()])),
    }
}

/// Bookmark `row` (`on`) or remove its bookmark.
pub(crate) fn bookmark_action(row: &Row, on: bool) -> SessionsAction {
    SessionsAction::Pin {
        id: row.entry.id.clone(),
        pinned: on,
    }
}

/// Hover text of a bookmark toggle on `row`.
pub fn bookmark_tip(row: &Row) -> &'static str {
    if row.bookmarked {
        "Remove the bookmark (Alt+Shift+K)"
    } else {
        "Bookmark: listed first and under Bookmarks (Alt+K)"
    }
}

/// What a row key does to the session whose details are open.
pub(crate) fn detail_key(
    model: &Model,
    input: &ViewInput<'_>,
    key: RowKey,
) -> Option<SessionsAction> {
    let row = model.detail.as_deref().and_then(|p| model.row_by_path(p))?;
    row_key_action(key, row, input)
}

/// The Delete key: remove the checked sessions (when omp is there and nothing else is running).
pub(crate) fn delete_selection(model: &Model, input: &ViewInput<'_>) -> Option<SessionsAction> {
    (input.omp && input.op.is_none() && !model.sel.is_empty())
        .then(|| SessionsAction::Delete(selected_paths(model)))
}

pub(crate) fn selected_paths(model: &Model) -> Vec<PathBuf> {
    model
        .selected_rows()
        .iter()
        .map(|r| r.entry.path.clone())
        .collect()
}

/// A Sessions table column as a host that measures its own cells lays it out.
#[derive(Clone, Copy, Debug)]
pub struct ColumnSpec {
    pub col: Column,
    pub label: &'static str,
    pub tip: &'static str,
    /// Numbers: aligned to the right edge.
    pub right: bool,
    /// Place in the order columns are dropped when the table is too narrow (`0` = never).
    pub drop: u8,
}

/// Every column of the Sessions table in order (`Project` only over several projects).
pub fn column_specs(all_projects: bool) -> Vec<ColumnSpec> {
    let c = |col, label, tip, right, drop| ColumnSpec {
        col,
        label,
        tip,
        right,
        drop,
    };
    let mut v = vec![c(
        Column::Title,
        "Session",
        "Title, else the first prompt",
        false,
        0,
    )];
    if all_projects {
        v.push(c(
            Column::Project,
            "Project",
            "Folder the session ran in",
            false,
            5,
        ));
    }
    v.extend([
        c(
            Column::Size,
            "Size",
            "Session file + subagent transcripts + artifacts (what deleting frees)",
            true,
            0,
        ),
        c(
            Column::Ram,
            "RAM",
            "Memory of the running omp process tree",
            true,
            7,
        ),
        c(
            Column::Messages,
            "Msgs",
            "Your prompts · assistant turns (hover for subagents)",
            true,
            9,
        ),
        c(
            Column::Tokens,
            "Tokens",
            "Input / output tokens of the session itself",
            true,
            10,
        ),
        c(Column::Cost, "Cost", "Session + its subagents", true, 0),
        c(
            Column::Model,
            "Model",
            "Most used model (hover a row for the full name)",
            false,
            2,
        ),
        c(Column::Created, "Created", "Age of the session", true, 1),
        c(
            Column::Activity,
            "Active",
            "Time since the last entry",
            true,
            8,
        ),
        c(Column::Status, "Status", "Badges", false, 6),
    ]);
    v
}

#[derive(Clone, Debug, PartialEq)]
pub enum Fact {
    Section(&'static str),
    Pair(&'static str, String),
    /// A muted note (the statistics are still being read).
    Note(String),
    /// A failure note.
    Failure(String),
}

/// Time, memory, size and usage of a session as text.
pub fn detail_facts(row: &Row, now: SystemTime) -> Vec<Fact> {
    let e = &row.entry;
    let pair = |key, value: String| Fact::Pair(key, value);
    let mut out = vec![
        Fact::Section("Time"),
        pair(
            "Created",
            e.created.map_or_else(
                || "unknown".to_owned(),
                |c| format!("{} ({} ago)", utc_stamp(c), format_age(now, c)),
            ),
        ),
        pair(
            "Last activity",
            format!(
                "{} ({} ago)",
                utc_stamp(row.activity()),
                format_age(now, row.activity())
            ),
        ),
    ];
    if let Some(m) = row.ram {
        out.push(Fact::Section("Running"));
        out.push(pair(
            "Memory",
            format!(
                "{} · {}",
                human_size(m.bytes),
                plural(m.processes as usize, "process", "processes")
            ),
        ));
    }
    out.push(Fact::Section("Size on disk"));
    out.push(pair("Total", human_size(e.total_bytes())));
    out.push(pair("Session file", human_size(e.jsonl_bytes)));
    out.push(pair(
        "Artifacts",
        format!(
            "{} in {} files",
            human_size(e.artifact_bytes),
            e.artifact_files
        ),
    ));
    out.push(pair("Subagents", e.subagents.to_string()));
    out.push(Fact::Section("Usage"));
    match &row.stats {
        StatsSlot::Ready(s) => {
            out.push(pair("Prompts", s.user_messages.to_string()));
            out.push(pair("Turns", s.assistant_turns.to_string()));
            out.push(pair(
                "Tokens",
                format!(
                    "{} in · {} out",
                    compact(s.input_tokens),
                    compact(s.output_tokens)
                ),
            ));
            out.push(pair(
                "Cache",
                format!(
                    "{} read · {} write",
                    compact(s.cache_read_tokens),
                    compact(s.cache_write_tokens)
                ),
            ));
            out.push(pair(
                "Cost",
                format!(
                    "{} session + {} subagents",
                    money(s.cost),
                    money(s.subagent_cost)
                ),
            ));
            out.push(pair("Compactions", s.compactions.to_string()));
            out.push(pair(
                "Models",
                if s.models.is_empty() {
                    "—".to_owned()
                } else {
                    s.models.join("\n")
                },
            ));
        }
        StatsSlot::Pending => out.push(Fact::Note("Reading the transcript…".to_owned())),
        StatsSlot::Failed(err) => out.push(Fact::Failure(format!("Could not read it: {err}"))),
    }
    out
}
