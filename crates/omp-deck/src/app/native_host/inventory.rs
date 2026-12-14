//! What the native session manager hub needs from the hosted desktop: the hub's own models, view
//! input and actions ([`crate::app::session_manager`]), forwarded. The three modes (Sessions,
//! Running, Resume) keep every rule, gate and request of the legacy window; the host draws.

use std::path::{Path, PathBuf};

use deck_core::sessions::SessionEntry;

use super::Desktop;
pub use crate::app::session_manager::native::{DestState, DestView, HubEdit, HubView, RenameView};
pub use crate::resume_model::{Flow, ForeignLoad, Pick, ResumeState, Source, Then};
pub use crate::running_model::{Flags, HubMode, KillPlan, RunCol, RunModel, RunRow, RunSort};
pub use crate::sessions_model::{
    Badge, Cells, Check, Column, Filter, LARGER_STEPS, Live, Model, OLDER_STEPS, Project, Row,
    Sort, StatsSlot, Totals, compact, plural, split_project_label, utc_stamp,
};
pub use crate::sessions_view::resume::{ResumeKeys, flow_text};
pub use crate::sessions_view::{
    ColumnSpec, Fact, OpProgress, RowKey, SessionsAction, ViewInput, bookmark_tip, column_specs,
    detail_facts,
};
pub use deck_core::mux::RunningSession;
pub use deck_core::omp::{ForeignSession, ForeignSource};

use crate::sessions_view::resume::{current, move_pick, pick_at, pick_pos};
use crate::sessions_view::{self, delete_selection, detail_key};

/// What a row key of the hub's selected session does, when anything.
fn key_action(desk: &Desktop, key: RowKey) -> Option<SessionsAction> {
    let view = desk.app.hub_view()?;
    detail_key(view.model, &view.input, key)
}

impl Desktop {
    /// The session manager hub is showing.
    pub fn inventory_open(&self) -> bool {
        self.app.sessions.open
    }

    /// Per frame while the hub is open: the order and cells of the lists. Call it before reading
    /// [`Desktop::inventory`].
    pub fn inventory_frame(&mut self) {
        self.app.hub_frame();
    }

    /// What the hub shows now; `None` while it is closed.
    pub fn inventory(&self) -> Option<HubView<'_>> {
        self.app.hub_view()
    }

    /// The hub's view-local state, for clicks on selection, scope, filters, sort and detail.
    pub fn inventory_edit(&mut self) -> Option<HubEdit<'_>> {
        self.app.hub_edit()
    }

    /// Runs one action of the hub as its legacy window would.
    pub fn inventory_action(&mut self, action: SessionsAction) {
        self.app.hub_apply(action);
    }

    /// Closes the hub.
    pub fn inventory_close(&mut self) {
        self.app.hub_close();
    }

    /// The listed session in `path` as the sidebar's entry (for opening it in a tab).
    pub fn inventory_entry(&self, path: &Path) -> Option<SessionEntry> {
        self.app.hub_entry(path)
    }

    /// The action of Delete on the checked sessions, when it applies.
    pub fn inventory_delete_key(&self) -> Option<SessionsAction> {
        let view = self.app.hub_view()?;
        delete_selection(view.model, &view.input)
    }

    /// The action of Ctrl+R / Alt+K / Alt+Shift+K / Ctrl+D on the session whose details are open.
    pub fn inventory_detail_key(&self, key: RowKey) -> Option<SessionsAction> {
        key_action(self, key)
    }

    /// Resume mode's keys, with the legacy window's rules; the actions they ask for are run.
    pub fn inventory_resume_keys(&mut self, keys: ResumeKeys) {
        self.app.hub_resume_keys(keys);
    }

    /// The row of the resume list at `pos` picked (a click).
    pub fn inventory_pick(&mut self, pos: usize) {
        let Some(edit) = self.app.hub_edit() else {
            return;
        };
        if let Some(pick) = pick_at(edit.model, edit.resume, pos) {
            edit.resume.pick = Some(pick);
        }
    }

    /// The position of the pick in the resume list.
    pub fn inventory_pick_pos(&self) -> Option<usize> {
        let view = self.app.hub_view()?;
        pick_pos(view.model, view.resume)
    }

    /// Moves the resume pick by `step` rows.
    pub fn inventory_move_pick(&mut self, step: isize) {
        if let Some(edit) = self.app.hub_edit() {
            move_pick(edit.model, edit.resume, step);
        }
    }

    /// What the primary / secondary buttons of the picked resume entry do.
    pub fn inventory_resume_actions(
        &self,
    ) -> Option<(Option<SessionsAction>, Option<SessionsAction>)> {
        let view = self.app.hub_view()?;
        let cur = current(view.model, view.resume)?;
        Some((
            sessions_view::resume::resume_action(cur, &view.input),
            sessions_view::resume::open_action(cur, &view.input),
        ))
    }

    /// The tooltip of "Resume here".
    pub fn inventory_resume_tip(&self) -> Option<String> {
        let view = self.app.hub_view()?;
        Some(sessions_view::resume::resume_tip(&view.input))
    }

    /// The rename dialog's new title was confirmed.
    pub fn inventory_rename(&mut self, title: String) {
        self.app.hub_rename_confirm(title);
    }

    pub fn inventory_rename_cancel(&mut self) {
        self.app.hub_rename_cancel();
    }

    /// The destination dialog's text changed.
    pub fn inventory_dest_text(&mut self, text: String) {
        self.app.hub_dest_text(text);
    }

    /// A folder the picker chose since the last call: the host shows it in its text box.
    pub fn inventory_dest_picked(&mut self) -> Option<String> {
        self.app.hub_dest_picked()
    }

    pub fn inventory_dest_browse(&mut self) {
        self.app.hub_dest_browse();
    }

    pub fn inventory_dest_confirm(&mut self) {
        self.app.hub_dest_confirm();
    }

    pub fn inventory_dest_cancel(&mut self) {
        self.app.hub_dest_cancel();
    }

    /// The sessions the folder menu of a bulk Copy to… offers: every project that exists,
    /// ordered by lowercase label, as `(cwd, label)`.
    pub fn inventory_targets(&self) -> Vec<(PathBuf, String)> {
        let Some(view) = self.app.hub_view() else {
            return Vec::new();
        };
        let mut v: Vec<_> = view
            .model
            .projects()
            .iter()
            .filter(|p| !p.missing)
            .map(|p| (p.cwd.clone(), p.label.clone()))
            .collect();
        v.sort_by_key(|(_, l)| l.to_lowercase());
        v
    }
}

/// Bytes as the hub prints them (`12.3 MB`).
pub fn human_size(bytes: u64) -> String {
    crate::app::human_size(bytes)
}

/// What keeps a running session alive, as the Backend column prints it.
pub fn backend_label(row: &RunRow) -> &'static str {
    deck_service::backend::kind_label(row.raw.backend)
}

fn first_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

/// The text of an omp session in Resume mode's list.
pub struct OmpLines {
    pub title: String,
    /// First prompt (with the project in front over several projects).
    pub sub: String,
    pub activity: String,
    /// No title and no prompt: drawn muted.
    pub stub: bool,
}

pub fn omp_lines(row: &Row, all_projects: bool) -> OmpLines {
    let prompt = row
        .entry
        .first_prompt
        .as_deref()
        .map_or("", first_line)
        .trim();
    // A session titled by its first prompt would show the same text twice.
    let prompt = if prompt == row.cells.title {
        ""
    } else {
        prompt
    };
    OmpLines {
        title: row.cells.title.clone(),
        sub: if all_projects {
            format!("{} · {}", row.cells.project, prompt)
        } else {
            prompt.to_owned()
        },
        activity: row.cells.activity.clone(),
        stub: row.entry.is_stub(),
    }
}

/// The text of a Claude Code / Codex session in Resume mode's list.
pub struct ForeignLines {
    pub title: String,
    /// Folder (home abbreviated) and message count.
    pub folder: String,
    pub first: String,
    pub age: String,
}

pub fn foreign_lines(s: &ForeignSession) -> ForeignLines {
    let now = std::time::SystemTime::now();
    let modified = std::time::UNIX_EPOCH
        + std::time::Duration::from_millis(u64::try_from(s.modified).unwrap_or(0));
    let title = s
        .title
        .as_deref()
        .map(first_line)
        .filter(|t| !t.is_empty())
        .or_else(|| s.first_message.as_deref().map(first_line))
        .filter(|t| !t.is_empty())
        .unwrap_or("(untitled)");
    let messages = s.message_count.map_or_else(String::new, |n| {
        format!(" · {}", plural(n as usize, "message", "messages"))
    });
    ForeignLines {
        title: title.to_owned(),
        folder: format!(
            "{}{messages}",
            deck_core::sessions::abbreviate_home(Path::new(&s.cwd))
        ),
        first: s.first_message.as_deref().map_or("", first_line).to_owned(),
        age: crate::sidebar::format_age(now, modified),
    }
}
