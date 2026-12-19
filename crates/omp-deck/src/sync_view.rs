//! Project sync UI (pure: state in, actions out; the logic lives in `app/project_sync.rs` and
//! `deck_core::backup`): the Settings "Sync" page, the restore dialog, the sidebar's backup dialog
//! and the typed-path prompt.

use deck_core::backup::ConflictChoice;
use deck_core::config::SyncInterval;

use crate::backup_view::BackupAction;
use deck_core::backup::Destination;

/// The confirmation lists at most this many skipped files.
pub const PLAN_LIST_MAX: usize = 8;

/// Where project backups are stored and what to mind (the page and the backup dialog).
pub fn note(destination: Destination) -> &'static str {
    match destination {
        Destination::Drive => {
            "Stored in OmpDeck's private Google Drive app folder and counted toward your Drive \
             storage. A project's .omp folder may contain secrets (API tokens in config.yml, \
             mcp.json, secrets.yml)."
        }
        Destination::Server => {
            "Stored in the folder you chose on your server, readable by whoever can read that \
             folder. A project's .omp folder may contain secrets (API tokens in config.yml, \
             mcp.json, secrets.yml)."
        }
    }
}

// ------------------------------------------------------------------ shared cells

/// What measuring a project's `.omp` found.
#[derive(Clone, Debug, PartialEq)]
pub enum OmpCell {
    Loading,
    Missing,
    /// The folder is `$HOME`: its `.omp` is omp's global directory, not a project one.
    Global,
    /// The project's `.omp` is a symlink: never followed or backed up.
    Symlink,
    Present(String),
    Failed(String),
}

/// What measuring a project's sessions found.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionsCell {
    Loading,
    /// `0` sessions = nothing to back up.
    Ready {
        count: u64,
        /// Sessions not opted out (`count` minus the exclusions).
        included: u64,
        text: String,
    },
    Failed(String),
}

/// What measuring a project's omp memory bank found.
#[derive(Clone, Debug, PartialEq)]
pub enum MemoryCell {
    Loading,
    Missing,
    /// `text` is "size · N files"; `dir` is the bank folder (tooltip).
    Present {
        text: String,
        dir: String,
    },
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cells {
    pub omp: OmpCell,
    pub sessions: SessionsCell,
    pub memory: MemoryCell,
}

impl Cells {
    pub fn omp_usable(&self) -> bool {
        matches!(self.omp, OmpCell::Present(_))
    }

    /// At least one session is left to back up.
    pub fn sessions_usable(&self) -> bool {
        matches!(self.sessions, SessionsCell::Ready { included, .. } if included > 0)
    }

    /// The folder has sessions to choose from.
    pub fn sessions_choosable(&self) -> bool {
        matches!(self.sessions, SessionsCell::Ready { count, .. } if count > 0)
    }

    pub fn memory_usable(&self) -> bool {
        matches!(self.memory, MemoryCell::Present { .. })
    }

    pub fn omp_text(&self) -> (String, Option<&'static str>) {
        match &self.omp {
            OmpCell::Loading => ("measuring…".into(), None),
            OmpCell::Missing => (
                "no .omp folder".into(),
                Some("This folder has no .omp directory"),
            ),
            OmpCell::Global => (
                "global config".into(),
                Some(
                    "This is your home folder: its .omp is omp's global directory, not a project's",
                ),
            ),
            OmpCell::Present(t) => (t.clone(), None),
            OmpCell::Failed(e) => (
                format!("unreadable: {e}"),
                Some("The size could not be read"),
            ),
            OmpCell::Symlink => (
                "symlink".into(),
                Some(
                    "This project's .omp is a symlink; OmpDeck does not follow or back up symlinks",
                ),
            ),
        }
    }

    pub fn sessions_text(&self) -> (String, Option<&'static str>) {
        match &self.sessions {
            SessionsCell::Loading => ("measuring…".into(), None),
            SessionsCell::Ready { count: 0, .. } => (
                "no sessions".into(),
                Some("omp has no sessions for this folder"),
            ),
            SessionsCell::Ready {
                included: 0, text, ..
            } => (
                text.clone(),
                Some("Every session is opted out; use Choose… to include some"),
            ),
            SessionsCell::Ready { text, .. } => (text.clone(), None),
            SessionsCell::Failed(e) => (
                format!("unreadable: {e}"),
                Some("The sessions could not be read"),
            ),
        }
    }

    pub fn memory_text(&self) -> (String, Option<&str>) {
        match &self.memory {
            MemoryCell::Loading => ("measuring…".into(), None),
            MemoryCell::Missing => (
                "no memory".into(),
                Some("No omp memory for this folder yet"),
            ),
            MemoryCell::Present { text, dir } => (text.clone(), Some(dir.as_str())),
            MemoryCell::Failed(e) => (
                format!("unreadable: {e}"),
                Some("The size could not be read"),
            ),
        }
    }
}

/// A running job's label and fraction.
#[derive(Clone, Debug, PartialEq)]
pub struct ProgView {
    pub label: String,
    pub fraction: Option<f32>,
}

// ------------------------------------------------------------------ the page

/// The last backup of a row.
#[derive(Clone, Debug, PartialEq)]
pub enum LastView {
    Never,
    /// "2h ago", tooltip with the exact time and host.
    At {
        text: String,
        tip: String,
        /// ".omp entries left out of the last backup" ("<path>: <reason>").
        skipped: Vec<String>,
    },
    Failed(String),
}

pub struct RowView {
    pub display: String,
    pub full: String,
    pub omp_on: bool,
    pub sessions_on: bool,
    pub memory_on: bool,
    pub cells: Cells,
    pub last: LastView,
    /// This row's job is running.
    pub busy: Option<ProgView>,
}

#[derive(Debug, PartialEq)]
pub enum SyncAction {
    /// The page was drawn this frame (the app measures sizes when it newly appears).
    Visible,
    /// The destination strip (sign-in, or opening Settings → Backup).
    Backup(BackupAction),
    Add,
    Change(usize),
    Remove(usize),
    SetOmp(usize, bool),
    SetSessions(usize, bool),
    SetMemory(usize, bool),
    BackUp(usize),
    SetInterval(SyncInterval),
    OpenRestore,
    ChooseSessions(usize),
    OpenManager,
}

// ------------------------------------------------------------------ typed-path prompt

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathPurpose {
    Add,
    Change(usize),
}

pub struct PathPrompt {
    pub purpose: PathPurpose,
    pub text: String,
    pub error: Option<String>,
    pub checking: bool,
}

impl PathPrompt {
    pub fn new(purpose: PathPurpose) -> PathPrompt {
        PathPrompt {
            purpose,
            text: String::new(),
            error: None,
            checking: false,
        }
    }
}

pub enum PathAnswer {
    Open,
    Cancel,
    Confirm(String),
}

// ------------------------------------------------------------------ sidebar backup dialog

pub struct BackupDialog {
    pub path: std::path::PathBuf,
    pub display: String,
    pub omp: bool,
    pub sessions: bool,
    pub memory: bool,
    pub keep: bool,
    /// Sessions this backup leaves out; local to the dialog (seeded from the folder's Sync row).
    pub excluded_ids: std::collections::BTreeSet<String>,
    /// How many of the folder's sessions `excluded_ids` leaves out (derived each frame).
    pub excluded: usize,
}

pub enum BackupAnswer {
    Open,
    Cancel,
    Run,
    /// Open the session chooser for this backup (the dialog stays open).
    ChooseSessions,
}

// ------------------------------------------------------------------ restore dialog

/// One uploaded version of a project.
pub struct VersionRow {
    /// Index into the app's backup list.
    pub backup: usize,
    pub when: String,
    /// ".omp 24 KiB · 3 sessions 1.2 MB".
    pub summary: String,
    /// The uploaded file's size.
    pub bytes: u64,
    pub has_omp: bool,
    pub has_sessions: bool,
    pub has_memory: bool,
}

/// A project at the backup destination: every version of one (host, path).
pub struct CloudProject {
    pub name: String,
    pub path: String,
    pub host: String,
    pub this_pc: bool,
    /// Newest first.
    pub versions: Vec<VersionRow>,
}

pub enum ListState {
    Loading,
    Failed(String),
    Ready(Vec<CloudProject>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetStatus {
    Unknown,
    Exists,
    Missing,
}

/// What the confirmation step shows.
pub struct PlanView {
    pub target: String,
    pub create_target: bool,
    pub omp_exists: bool,
    pub omp_overwritten_total: usize,
    /// The first few overwritten paths.
    pub omp_overwritten: Vec<String>,
    pub omp_added: usize,
    /// ".omp files that will NOT be written" ("<path>: <reason>").
    pub omp_skipped: Vec<String>,
    /// The target already has omp memory files.
    pub memory_exists: bool,
    /// Names of the memory files that will be overwritten.
    pub memory_overwritten: Vec<String>,
    pub memory_added: usize,
    /// Memory files that will NOT be written ("<name>: <reason>").
    pub memory_skipped: Vec<String>,
    /// Sessions that cannot be restored: (id, "<title>: <reason>").
    pub session_problems: Vec<(String, String)>,
    /// How many sessions the backup holds (`None` = the backup has none).
    pub sessions: Option<usize>,
    /// Backed-up sessions the user left out of this restore (ids of the plan's sessions).
    pub excluded: std::collections::BTreeSet<String>,
    /// Backed-up sessions whose id already exists in the sessions root, with the user's choice.
    pub conflicts: Vec<ConflictRow>,
    pub safety: String,
}

/// One backed-up session that already exists locally.
pub struct ConflictRow {
    pub id: String,
    pub title: String,
    pub backup_unix: i64,
    /// The newest local copy's mtime.
    pub local_unix: i64,
    /// The local copy's folder, `~`-abbreviated; `None` when it is the restore target.
    pub local_dir: Option<String>,
    pub running: bool,
    /// Every local copy's file (to stop the sessions that run them).
    pub paths: Vec<std::path::PathBuf>,
    pub choice: ConflictChoice,
}

impl PlanView {
    pub fn danger(&self) -> bool {
        self.omp_danger() || self.memory_danger() || self.sessions_overwritten() > 0
    }

    /// Something would be written: Restore is offered.
    pub fn any_work(&self) -> bool {
        self.sessions.is_none()
            || self.included() > 0
            || self.omp_overwritten_total + self.omp_added > 0
            || !self.memory_overwritten.is_empty()
            || self.memory_added > 0
    }

    /// Sessions of the backup that are restored (not left out).
    pub fn included(&self) -> usize {
        self.sessions
            .unwrap_or(0)
            .saturating_sub(self.excluded.len())
    }

    /// The conflicts of the sessions that are restored.
    pub fn included_conflicts(&self) -> impl Iterator<Item = &ConflictRow> {
        self.conflicts
            .iter()
            .filter(|c| !self.excluded.contains(&c.id))
    }

    pub fn sessions_overwritten(&self) -> usize {
        self.included_conflicts()
            .filter(|c| c.choice == ConflictChoice::Overwrite)
            .count()
    }

    pub fn omp_danger(&self) -> bool {
        self.omp_exists && self.omp_overwritten_total > 0
    }

    pub fn memory_danger(&self) -> bool {
        self.memory_exists && !self.memory_overwritten.is_empty()
    }

    /// Sets the choice of the conflict of session `id` (`None` = every conflict of a session that
    /// is restored, the "All" pills).
    pub fn set_choice(&mut self, id: Option<&str>, choice: ConflictChoice) {
        let excluded = &self.excluded;
        for row in &mut self.conflicts {
            if id.is_none_or(|id| row.id == id) && !excluded.contains(&row.id) {
                row.choice = choice;
            }
        }
    }
}

pub struct ReportView {
    pub summary: String,
    pub failures: Vec<(String, String)>,
    /// ".omp files that were not written" ("<path>: <reason>").
    pub notes: Vec<String>,
    /// Memory files that were not written ("<name>: <reason>").
    pub memory_notes: Vec<String>,
    /// Why memory was not restored at all (the other parts were).
    pub memory_error: Option<String>,
}

pub enum Step {
    Pick,
    /// Downloading and checking.
    Preparing,
    Confirm(PlanView),
    Applying,
    Report(ReportView),
}

pub struct RestoreDialog {
    pub step: Step,
    pub list: ListState,
    /// (project, version) within `list`.
    pub sel: Option<(usize, usize)>,
    pub target: String,
    /// Restoring from the sidebar: the target folder is the project's and cannot change.
    pub target_fixed: bool,
    pub target_status: TargetStatus,
    pub omp: bool,
    pub sessions: bool,
    pub memory: bool,
    /// omp was found (sessions are restored through it).
    pub omp_available: bool,
    pub picker: bool,
    pub picking: bool,
    /// The user pressed Cancel during the apply step.
    pub cancelling: bool,
    /// Why the last prepare failed (shown in the dialog before any confirmation).
    pub error: Option<String>,
}

impl RestoreDialog {
    pub fn new(
        target_fixed: bool,
        target: String,
        omp_available: bool,
        picker: bool,
    ) -> RestoreDialog {
        RestoreDialog {
            step: Step::Pick,
            list: ListState::Loading,
            sel: None,
            target,
            target_fixed,
            target_status: TargetStatus::Unknown,
            omp: false,
            sessions: false,
            memory: false,
            omp_available,
            picker,
            picking: false,
            cancelling: false,
            error: None,
        }
    }

    pub fn version(&self) -> Option<&VersionRow> {
        let ListState::Ready(projects) = &self.list else {
            return None;
        };
        let (p, v) = self.sel?;
        projects.get(p)?.versions.get(v)
    }

    pub fn can_continue(&self, lane_busy: bool) -> bool {
        !lane_busy
            && self.version().is_some()
            && (self.omp || self.sessions || self.memory)
            && !self.target.trim().is_empty()
    }
}

#[derive(Debug, PartialEq)]
pub enum RestoreAction {
    Cancel,
    Retry,
    Browse,
    /// The target text was edited.
    TargetEdited,
    Select(usize, usize),
    /// Delete the version (project, version) from the destination (asks first).
    Delete(usize, usize),
    Continue,
    /// Open the chooser of the sessions this restore brings back (confirm step).
    ChooseSessions,
    Confirm,
    Close,
}

pub fn report_has_problems(r: &ReportView) -> bool {
    !r.failures.is_empty()
        || !r.notes.is_empty()
        || !r.memory_notes.is_empty()
        || r.memory_error.is_some()
}

pub const CONFLICT_CHOICES: [(ConflictChoice, &str, &str); 3] = [
    (
        ConflictChoice::KeepLocal,
        "Keep current",
        "Leave the local session as it is; nothing is written",
    ),
    (
        ConflictChoice::Overwrite,
        "Overwrite",
        "Replace the local session with the backup",
    ),
    (
        ConflictChoice::KeepBoth,
        "Keep both",
        "Restore the backup as a separate session with a new id",
    ),
];

// ------------------------------------------------------------------ sessions to back up

/// One session in the "Sessions to back up" / "Sessions to restore" list.
pub struct SessionItem {
    pub id: String,
    pub title: String,
    /// Lower-cased title and id, for the filter box.
    pub haystack: String,
    pub age: String,
    pub size: String,
    pub bytes: u64,
    /// Checked = backed up.
    pub on: bool,
}

/// Whose exclusion set the chooser edits on Save.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SessionsTarget {
    /// The folder's row in the Sync table.
    Row,
    /// The open sidebar backup dialog (this one backup only).
    Backup,
    /// The confirm step of the open restore dialog (checked = restored).
    Restore,
}

impl SessionsTarget {
    /// (title, subtitle, folder label, closing note).
    pub fn wording(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            SessionsTarget::Row | SessionsTarget::Backup => (
                "Sessions to back up",
                "New sessions are included automatically",
                "Folder",
                "New sessions are backed up automatically.",
            ),
            SessionsTarget::Restore => (
                "Sessions to restore",
                "Only the checked sessions are restored",
                "Into",
                "Sessions left out stay in the backup; nothing local is touched for them.",
            ),
        }
    }
}

pub struct SessionsDialog {
    pub path: std::path::PathBuf,
    pub display: String,
    pub items: Vec<SessionItem>,
    pub target: SessionsTarget,
    filter: String,
}

pub enum SessionsAnswer {
    Open,
    Cancel,
    Save,
}

impl SessionsDialog {
    pub fn new(
        path: std::path::PathBuf,
        display: String,
        items: Vec<SessionItem>,
        target: SessionsTarget,
    ) -> Self {
        SessionsDialog {
            path,
            display,
            items,
            target,
            filter: String::new(),
        }
    }

    /// Ids of the unchecked sessions: what the row stores.
    pub fn excluded_ids(&self) -> std::collections::BTreeSet<String> {
        self.items
            .iter()
            .filter(|s| !s.on)
            .map(|s| s.id.clone())
            .collect()
    }

    /// (checked sessions, their bytes).
    pub fn selected(&self) -> (usize, u64) {
        self.items
            .iter()
            .filter(|s| s.on)
            .fold((0, 0), |(n, b), s| (n + 1, b + s.bytes))
    }

    /// The text the list is filtered by (case-insensitive, trimmed).
    pub fn set_filter(&mut self, text: &str) {
        self.filter = text.to_owned();
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// The sessions the filter shows, with their index in `items`.
    pub fn visible(&self) -> impl Iterator<Item = (usize, &SessionItem)> {
        let needle = self.filter.trim().to_lowercase();
        self.items
            .iter()
            .enumerate()
            .filter(move |(_, s)| needle.is_empty() || s.haystack.contains(&needle))
    }

    /// All / None apply to the sessions the filter shows.
    pub fn set_visible(&mut self, on: bool) {
        let needle = self.filter.trim().to_lowercase();
        for s in &mut self.items {
            if needle.is_empty() || s.haystack.contains(&needle) {
                s.on = on;
            }
        }
    }
}

// ------------------------------------------------------------------ cloud backup manager

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManagerStep {
    Browse,
    /// "Delete permanently?" with the totals.
    Confirm,
    Deleting,
}

pub struct ManagerDialog {
    pub step: ManagerStep,
    pub list: ListState,
    /// Checked versions, by index into the app's backup list.
    pub checked: std::collections::HashSet<usize>,
    /// The user pressed Cancel while deleting.
    pub cancelling: bool,
}

#[derive(Debug, PartialEq)]
pub enum ManagerAction {
    /// Close (browse), stop deleting (deleting).
    Cancel,
    Refresh,
    Toggle(usize, bool),
    ToggleGroup(usize, bool),
    /// Go to the confirmation.
    AskDelete,
    /// Back from the confirmation to the list.
    Back,
    Delete,
}

impl ManagerDialog {
    pub fn new() -> ManagerDialog {
        ManagerDialog {
            step: ManagerStep::Browse,
            list: ListState::Loading,
            checked: std::collections::HashSet::new(),
            cancelling: false,
        }
    }

    /// (checked versions, their total size).
    pub fn totals(&self) -> (usize, u64) {
        let ListState::Ready(groups) = &self.list else {
            return (0, 0);
        };
        groups
            .iter()
            .flat_map(|g| &g.versions)
            .filter(|v| self.checked.contains(&v.backup))
            .fold((0, 0), |(n, b), v| (n + 1, b + v.bytes))
    }

    pub fn set_version(&mut self, backup: usize, on: bool) {
        if on {
            self.checked.insert(backup);
        } else {
            self.checked.remove(&backup);
        }
    }

    pub fn set_group(&mut self, group: usize, on: bool) {
        let ListState::Ready(groups) = &self.list else {
            return;
        };
        let Some(g) = groups.get(group) else {
            return;
        };
        for v in &g.versions {
            if on {
                self.checked.insert(v.backup);
            } else {
                self.checked.remove(&v.backup);
            }
        }
    }

    /// Replaces the list. Selections are indices into the app's list, which a refresh renumbers,
    /// so they are dropped.
    pub fn set_list(&mut self, list: ListState) {
        self.checked.clear();
        self.list = list;
    }
}

impl Default for ManagerDialog {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(exists: bool, overwritten: usize) -> PlanView {
        PlanView {
            target: "~/x".into(),
            create_target: false,
            omp_exists: exists,
            omp_overwritten_total: overwritten,
            omp_overwritten: Vec::new(),
            omp_added: 0,
            omp_skipped: Vec::new(),
            memory_exists: false,
            memory_overwritten: Vec::new(),
            memory_added: 0,
            memory_skipped: Vec::new(),
            session_problems: Vec::new(),
            sessions: None,
            excluded: Default::default(),
            conflicts: Vec::new(),
            safety: String::new(),
        }
    }

    pub(super) fn conflict_row(id: &str, choice: ConflictChoice) -> ConflictRow {
        ConflictRow {
            id: id.into(),
            title: format!("session {id}"),
            backup_unix: 2_000,
            local_unix: 1_000,
            local_dir: Some("~/other".into()),
            running: true,
            paths: vec![format!("/s/{id}.jsonl").into()],
            choice,
        }
    }

    #[test]
    fn only_overwriting_a_session_makes_the_restore_dangerous() {
        let mut p = plan(false, 0);
        p.conflicts = vec![conflict_row("a", ConflictChoice::KeepLocal)];
        assert!(!p.danger());
        p.conflicts[0].choice = ConflictChoice::KeepBoth;
        assert!(!p.danger());
        p.conflicts[0].choice = ConflictChoice::Overwrite;
        assert!(p.danger());
    }

    #[test]
    fn left_out_sessions_neither_count_nor_endanger_and_leaving_out_all_disables_restore() {
        let mut p = plan(false, 0);
        p.sessions = Some(2);
        p.conflicts = vec![conflict_row("a", ConflictChoice::Overwrite)];
        assert!(p.danger() && p.any_work());
        p.excluded = ["a".to_owned()].into();
        assert!(!p.danger(), "the overwritten session is not restored");
        assert_eq!((p.included(), p.included_conflicts().count()), (1, 0));
        assert!(p.any_work());
        p.excluded.insert("b".into());
        assert!(!p.any_work(), "nothing left to write");
        p.omp_added = 1;
        assert!(p.any_work(), ".omp files are still restored");
    }

    #[test]
    fn overwriting_an_existing_omp_is_dangerous_only_with_overlap() {
        assert!(plan(true, 2).danger());
        assert!(!plan(true, 0).danger());
        assert!(!plan(false, 0).danger());
    }

    #[test]
    fn overwriting_existing_memory_is_dangerous_only_with_overlap() {
        let mut p = plan(false, 0);
        assert!(!p.danger());
        p.memory_exists = true;
        assert!(!p.danger(), "nothing overlaps");
        p.memory_overwritten = vec!["product.md".into()];
        assert!(p.danger());
        p.memory_exists = false;
        assert!(!p.danger());
    }

    fn item(id: &str, title: &str, bytes: u64, on: bool) -> SessionItem {
        SessionItem {
            id: id.into(),
            title: title.into(),
            haystack: format!("{title} {id}").to_lowercase(),
            age: String::new(),
            size: String::new(),
            bytes,
            on,
        }
    }

    #[test]
    fn sessions_dialog_stores_the_unchecked_and_all_none_follow_the_filter() {
        let mut d = SessionsDialog::new(
            "/w/app".into(),
            "~/app".into(),
            vec![
                item("a", "Fix parser", 10, true),
                item("b", "Write docs", 20, false),
                item("c", "Fix lexer", 30, true),
            ],
            SessionsTarget::Row,
        );
        assert_eq!(d.excluded_ids().into_iter().collect::<Vec<_>>(), ["b"]);
        assert_eq!(d.selected(), (2, 40));
        d.filter = " FIX ".into();
        d.set_visible(false);
        assert_eq!(d.excluded_ids().len(), 3, "only the shown rows changed");
        d.set_visible(true);
        assert_eq!(d.excluded_ids().into_iter().collect::<Vec<_>>(), ["b"]);
        d.filter.clear();
        d.set_visible(true);
        assert!(d.excluded_ids().is_empty());
    }

    fn version(backup: usize, bytes: u64) -> VersionRow {
        VersionRow {
            backup,
            when: "t".into(),
            summary: String::new(),
            bytes,
            has_omp: true,
            has_sessions: false,
            has_memory: false,
        }
    }

    #[test]
    fn manager_selection_totals_groups_and_resets_on_refresh() {
        let mut d = ManagerDialog::new();
        d.set_list(ListState::Ready(vec![
            CloudProject {
                name: "app".into(),
                path: "/w/app".into(),
                host: "h".into(),
                this_pc: true,
                versions: vec![version(3, 100), version(1, 50)],
            },
            CloudProject {
                name: "app".into(),
                path: "/w/app".into(),
                host: "other".into(),
                this_pc: false,
                versions: vec![version(0, 7)],
            },
        ]));
        assert_eq!(d.totals(), (0, 0));
        d.set_group(0, true);
        assert_eq!(d.totals(), (2, 150));
        d.set_version(0, true);
        assert_eq!(d.totals(), (3, 157));
        d.set_version(3, false);
        assert_eq!(d.totals(), (2, 57));
        d.set_group(0, false);
        assert_eq!(d.totals(), (1, 7));
        d.set_list(ListState::Loading);
        assert_eq!(d.totals(), (0, 0), "indices are renumbered by a refresh");
    }

    #[test]
    fn continue_needs_a_version_a_part_and_a_target() {
        let mut d = RestoreDialog::new(false, "/tmp/x".into(), true, false);
        assert!(!d.can_continue(false));
        d.list = ListState::Ready(vec![CloudProject {
            name: "app".into(),
            path: "/w/app".into(),
            host: "h".into(),
            this_pc: true,
            versions: vec![VersionRow {
                backup: 0,
                when: "now".into(),
                summary: String::new(),
                bytes: 0,
                has_omp: true,
                has_sessions: false,
                has_memory: false,
            }],
        }]);
        d.sel = Some((0, 0));
        assert!(!d.can_continue(false), "no part chosen yet");
        d.omp = true;
        assert!(d.can_continue(false));
        assert!(!d.can_continue(true), "the lane is busy");
        d.target = "  ".into();
        assert!(!d.can_continue(false));
    }
}
