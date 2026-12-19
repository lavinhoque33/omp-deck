use super::Desktop;
use crate::{
    sidebar::SidebarAction as A, transfer::FolderOutcome as Folder, worktree_dialog::Outcome,
};
use deck_core::sessions::SessionEntry;

pub struct Destination<'a> {
    pub title: String,
    pub branch: Option<&'a str>,
    pub base: &'a str,
    pub current: Option<&'a str>,
    pub branch_check: Option<Result<(), &'a str>>,
    pub folder_check: Option<Result<(), &'a str>>,
    pub automatic: bool,
    pub loading: bool,
    pub location: Option<&'a str>,
    pub message: &'a str,
    pub ready: bool,
    pub browsing: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DestinationField {
    Branch,
    Location,
    Automatic,
}
impl Desktop {
    pub fn sidebar_blocked(&self, action: &A) -> Option<&'static str> {
        match action {
            A::BackupProject(_) | A::RestoreProject(_) => self.project_backup_blocked(),
            A::NewWorktree(_) if !self.can_start_worktree() => {
                Some("Worktrees require omp and a connected gateway.")
            }
            A::Delete(e) | A::Transfer { entry: e, .. } if self.app.moving.contains(&e.path) => {
                Some("A transfer or deletion is already in progress.")
            }
            A::Bookmark { .. }
            | A::Delete(_)
            | A::Transfer { .. }
            | A::FinishWorktree(_)
            | A::MoveToWorktree(_)
                if !self.app.omp_found() =>
            {
                Some("Requires omp and a connected gateway.")
            }
            A::Stop(_) | A::Restart(_) | A::StopRunning { .. }
                if !self.app.backends_available() =>
            {
                Some("No session backend is available.")
            }
            A::FinishWorktree(w) if self.app.wt.finishing.contains_key(&w.path) => {
                Some("A finish is already in progress.")
            }
            A::CancelFinish(path) if self.app.finish_job(path).is_none() => {
                Some("This window does not own that finish.")
            }
            A::SwitchView { uid, view } if !self.can_switch_tab(*uid, *view) => {
                Some("Switching views requires an idle session and an available backend.")
            }
            _ => None,
        }
    }
    pub fn parking_label(&self, name: &str) -> Option<String> {
        use deck_service::gateway::running::ParkingStatus;
        let running = self.running()?;
        Some(match running.parking_of(name)? {
            ParkingStatus::Countdown { deadline_unix_ms } => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64;
                let ms = deadline_unix_ms.saturating_sub(now);
                if ms == 0 {
                    "Checking parking safety…".into()
                } else {
                    self.wake_after(std::time::Duration::from_millis((ms - 1) % 1000 + 1));
                    let secs = ms.div_ceil(1000);
                    format!("Park in {}:{:02}", secs / 60, secs % 60)
                }
            }
            ParkingStatus::Checking => "Checking parking safety…".into(),
            ParkingStatus::Stopping => "Parking…".into(),
            ParkingStatus::Unsupported => "Older control extension · parking unavailable".into(),
            ParkingStatus::WaitingForIdle => running
                .park_refusal_of(name)
                .map_or_else(|| "Waiting for idle".into(), |r| format!("Not parked: {r}")),
            ParkingStatus::NotScheduled => "Open and detach to schedule parking".into(),
        })
    }

    pub fn can_start_worktree(&self) -> bool {
        self.app.omp_found() && self.app.wt.dialog.is_none()
    }
    pub fn destination_source(&self) -> Option<&std::path::Path> {
        Some(&self.app.folder_dialog.as_ref()?.subject.cwd)
    }
    pub fn destination_open(&self) -> bool {
        self.app.folder_dialog.is_some() || self.app.wt.dialog.is_some()
    }
    pub fn destination(&mut self) -> Option<Destination<'_>> {
        let app = &mut self.app;
        if app.wt.dialog.is_some() {
            app.validate_worktree(&app.ctx.clone());
        }
        if let Some(d) = &app.folder_dialog {
            let (text, valid) = d.native();
            return Some(Destination {
                title: format!("{} “{}” to project", d.kind.verb(), d.subject.label()),
                branch: None,
                base: "",
                current: None,
                branch_check: None,
                folder_check: None,
                automatic: false,
                loading: false,
                location: Some(text),
                message: valid.err().unwrap_or_default(),
                ready: valid.is_ok(),
                browsing: d.browsing,
            });
        }
        Some(app.wt.dialog.as_ref()?.native())
    }
    pub fn destination_edit(&mut self, field: DestinationField, value: String) {
        let a = &mut self.app;
        if let Some(d) = &mut a.folder_dialog {
            if field == DestinationField::Location {
                d.set_text(value, a.home.as_deref());
                a.dispatch_folder_check();
            }
        } else if let Some(d) = &mut a.wt.dialog {
            d.edit_native(field, value);
        }
    }
    pub fn destination_bases(&self) -> impl Iterator<Item = &str> {
        self.app.wt.dialog.iter().flat_map(|d| d.bases())
    }
    pub fn destination_base(&mut self, index: usize) {
        if let Some(d) = &mut self.app.wt.dialog {
            d.select_base(index);
        }
    }
    pub fn destination_browse(&mut self) {
        if let Some(d) = &self.app.wt.dialog {
            if !d.browsing {
                self.app.apply_worktree(Outcome::Browse);
            }
        } else {
            self.app.apply_folder_outcome(Folder::Browse);
        }
    }
    pub fn picker_available(&self) -> bool {
        self.app.picker_available
    }
    pub fn destination_finish(&mut self, ok: bool) {
        if ok
            && (self.app.folder_dialog.as_ref().is_some_and(|d| d.browsing)
                || self.app.wt.dialog.as_ref().is_some_and(|d| d.browsing))
        {
            return;
        }
        if let Some(d) = &self.app.folder_dialog {
            let outcome = if ok {
                let Ok(path) = d.native().1 else { return };
                Folder::Confirm(path.to_owned())
            } else {
                Folder::Cancel
            };
            self.app.apply_folder_outcome(outcome);
        } else if let Some(d) = &self.app.wt.dialog {
            let outcome = if ok {
                let Some(plan) = d.plan() else { return };
                Outcome::Confirm(plan)
            } else {
                Outcome::Cancel
            };
            self.app.apply_worktree(outcome);
        }
    }
    pub fn worktree_status(
        &self,
        s: &SessionEntry,
        tree: Option<&deck_core::worktree::Worktree>,
    ) -> Option<String> {
        if let Some(mark) = self.app.wt.finishing.get(tree.map_or(&s.cwd, |w| &w.path)) {
            return Some(mark.label());
        }
        self.app
            .cfg
            .parked_branches
            .iter()
            .find(|r| r.sessions.contains(&s.id))
            .map(|r| format!("Parked · {}", r.branch))
    }
    pub fn worktree_menu(
        &self,
        s: &SessionEntry,
        tree: Option<&deck_core::worktree::Worktree>,
        open: bool,
        items: &mut Vec<(&'static str, A)>,
    ) {
        if let Some(wt) = tree.cloned().or_else(|| self.app.linked_worktree(&s.cwd)) {
            let mark = self.app.wt.finishing.get(&wt.path);
            if self.app.finish_job(&wt.path).is_some() {
                items.push(("Cancel finish", A::CancelFinish(wt.path.clone())));
            } else if mark.is_none() && self.app.omp_found() {
                items.push(("Finish worktree…", A::FinishWorktree(wt.clone())));
            }
            let remove = if self.app.wt.parkable.contains(&wt.path) {
                "Remove or park worktree…"
            } else {
                "Remove worktree…"
            };
            items.push((remove, A::RemoveWorktree(wt)));
        } else if let Some(r) = self.app.parked_of(s) {
            let checked = self
                .app
                .wt
                .park_states
                .iter()
                .find(|p| p.primary == r.primary && p.branch == r.branch)
                .and_then(|p| p.checked_out.as_ref());
            if checked == Some(&r.primary) {
                items.push(("Switch main checkout back…", A::SwitchMainBack(s.clone())));
            } else if checked.is_none() {
                if self.app.omp_found() {
                    items.push(("Continue in worktree…", A::ContinueInWorktree(s.clone())));
                }
                items.push(("Continue in main checkout…", A::ContinueInMain(s.clone())));
            }
        } else if open && self.app.omp_found() {
            items.push(("Move to new worktree…", A::MoveToWorktree(s.clone())));
        }
    }
}
