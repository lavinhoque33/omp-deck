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
    pub fn can_start_worktree(&self) -> bool {
        self.app.omp_found() && self.app.wt.dialog.is_none()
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
                title: format!("{} {} to project", d.kind.verb(), d.subject.label()),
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
    pub fn worktree_status(&self, s: &SessionEntry) -> Option<String> {
        if let Some(mark) = self.app.wt.finishing.get(&s.cwd) {
            return Some(mark.label());
        }
        self.app
            .cfg
            .parked_branches
            .iter()
            .find(|r| r.sessions.contains(&s.id))
            .map(|r| format!("Parked · {}", r.branch))
    }
    pub fn worktree_menu(&self, s: &SessionEntry, open: bool, items: &mut Vec<(&'static str, A)>) {
        if let Some(wt) = self.app.linked_worktree(&s.cwd) {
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
