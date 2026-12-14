//! App-side glue for the Changes panel: which repository it follows, the gateway topic that keeps
//! its listing current, diffs, the git writes (stage/unstage/discard/delete) and the
//! confirmations. The listing, the diffs and the writes run in the gateway; this module only asks
//! and shows.

use std::path::{Path, PathBuf};

use deck_core::changes::{ChangedFile, Changes, FileDiff};
use deck_service::controller::Delivery;
use deck_service::gateway::protocol::{
    Answer, Done, Mutation, Query, ReviewItem, ReviewReply, Topic, TopicValue,
};
use egui::Margin;

use super::{App, PendingConfirm};
use crate::changes_view::{
    self, ChangesAction, DiffModel, DiffPane, FileKey, LoadState, ShownDiff, ViewState,
};
use crate::confirm::Confirm;
use crate::review;
use crate::tabs::TabRole;
use crate::theme::{self, Palette};

/// Panel width until the user resizes it.
const DEFAULT_WIDTH: f32 = 460.0;
/// Paths listed in a confirmation before "and N more".
const CONFIRM_PATHS: usize = 12;
/// Shown while the gateway cannot be reached: the listing is the last one received.
const OFFLINE: &str =
    "The OmpDeck gateway is not reachable — this is the last list received; changes are paused.";

/// A destructive write waiting for the user's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WriteKind {
    Discard,
    DeleteUntracked,
}

pub(super) struct PendingWrite {
    kind: WriteKind,
    root: PathBuf,
    files: Vec<ChangedFile>,
}

#[derive(Default)]
pub(super) struct ChangesUi {
    pub(super) open: bool,
    pub(super) view: ViewState,
    /// Tab the listing belongs to.
    uid: Option<u64>,
    /// Folder the panel follows.
    cwd: Option<PathBuf>,
    /// The folder whose gateway topic this window is subscribed to.
    followed: Option<PathBuf>,
    /// Revision of the cached listing last shown.
    seen_rev: u64,
    diff_generation: u64,
    /// The offline notice is the one shown in the panel.
    offline_shown: bool,
    /// The session file whose `Topic::Checkpoints` this window is subscribed to.
    cp_followed: Option<PathBuf>,
    /// Revision of the checkpoint list last shown.
    cp_seen_rev: u64,
}

impl ChangesUi {
    /// Points the panel at `(uid, cwd)`. A different tab or folder drops the old listing, its
    /// root and selection at once and invalidates every request still in flight, so nothing of the
    /// old repository stays actionable and a late answer for it is ignored. Returns whether the
    /// target changed (the caller then follows the new folder's topic).
    fn retarget(&mut self, uid: u64, cwd: PathBuf) -> bool {
        let tab_changed = self.uid != Some(uid);
        let moved = self.cwd.as_ref() != Some(&cwd);
        if !tab_changed && !moved {
            return false;
        }
        self.uid = Some(uid);
        self.cwd = Some(cwd);
        self.view.clear_listing();
        self.view.notice = None;
        self.offline_shown = false;
        self.view.busy = None;
        self.view.load = LoadState::Loading;
        self.seen_rev = 0;
        self.diff_generation += 1;
        true
    }
}

/// A turn runs or a command is still on its way into the session: a rollback would race it.
/// `requests` keeps settled history, so only deliveries still in flight count.
fn agent_working(info: &deck_service::gateway::protocol::ControllerInfo) -> bool {
    info.busy || info.requests.iter().any(|r| !r.delivery.is_final())
}

/// The folder the panel follows: the active session tab's git folder (the worktree the agent is
/// followed into, else its live cwd: what the status bar shows), else the tab's stored cwd.
fn target_of(app: &App) -> Option<(u64, PathBuf)> {
    let t = app.tabs.get(app.active)?;
    let live = (t.role == TabRole::Session)
        .then(|| app.gw.status_of(t.target()))
        .flatten();
    Some((t.uid, git_folder(live, &t.cwd)))
}

/// The folder whose changes a tab's status stands for: the followed worktree, else omp's live
/// cwd, else the tab's stored cwd.
fn git_folder(status: Option<deck_core::status::SessionStatus>, tab_cwd: &Path) -> PathBuf {
    match status {
        Some(s) => match s.git_follow {
            Some(f) => f.dir,
            None if !s.cwd.as_os_str().is_empty() => s.cwd,
            None => tab_cwd.to_path_buf(),
        },
        None => tab_cwd.to_path_buf(),
    }
}

/// Confirmation text naming what is about to be lost.
pub(super) fn confirm_for(kind: WriteKind, files: &[ChangedFile]) -> Confirm {
    let n = files.len();
    let names: Vec<&str> = files
        .iter()
        .take(CONFIRM_PATHS)
        .map(|f| f.path.as_str())
        .collect();
    let more = n.saturating_sub(names.len());
    let mut list = names.join("\n");
    if more > 0 {
        list.push_str(&format!("\n… and {more} more"));
    }
    let noun = if n == 1 { "file" } else { "files" };
    match kind {
        WriteKind::Discard => Confirm {
            title: format!("Discard changes to {n} {noun}?"),
            body: format!(
                "The unstaged changes to these files are thrown away and cannot be recovered. Staged changes are kept.\n\n{list}"
            ),
            confirm_label: "Discard".to_owned(),
            danger: true,
        },
        WriteKind::DeleteUntracked => {
            let dirs = if files.iter().any(|f| f.is_dir) {
                " Untracked files inside a folder are deleted too; ignored files and nested repositories inside it are kept."
            } else {
                ""
            };
            Confirm {
                title: format!("Delete {n} untracked {noun}?"),
                body: format!(
                    "These files are not tracked by git and cannot be recovered.{dirs}\n\n{list}"
                ),
                confirm_label: "Delete".to_owned(),
                danger: true,
            }
        }
    }
}

impl App {
    /// Ctrl+Shift+G, the git chip, the palette: show or hide the panel (it replaces the agents
    /// dashboard, which would hide it).
    pub(super) fn toggle_changes_panel(&mut self) {
        if self.changes.open {
            self.changes.open = false;
            self.focus_pending = true;
            self.ctx.request_repaint();
        } else {
            self.open_changes_panel();
        }
    }

    /// Shows the panel (it replaces the agents dashboard, which would hide it).
    pub(super) fn open_changes_panel(&mut self) {
        if !self.changes.open {
            self.changes.open = true;
            // The next frame subscribes and reads the cache at once.
            self.changes.seen_rev = 0;
        }
        self.close_dashboard();
        self.focus_pending = true;
        self.ctx.request_repaint();
    }

    /// The panel's listing state while it is open on tab `uid`.
    pub(super) fn changes_load_of(&self, uid: u64) -> Option<LoadState> {
        (self.changes.open && self.changes.uid == Some(uid)).then(|| self.changes.view.load.clone())
    }

    /// Files in the panel's listing.
    pub(super) fn changes_file_count(&self) -> usize {
        self.changes.view.files.len()
    }

    /// Selects `path` (repository-relative) in the panel and loads its diff; false when the
    /// listing has no such file.
    pub(super) fn changes_select_path(&mut self, path: &str) -> bool {
        let found = self.changes.view.select_path(path);
        if found {
            self.changes_request_diff();
        }
        found
    }

    /// The panel can follow the active tab.
    pub(super) fn changes_available(&self) -> bool {
        self.tabs.get(self.active).is_some()
    }

    /// Stops following the folder's gateway topic (the gateway then stops watching it).
    fn unfollow_changes(&mut self) {
        if let Some(path) = self.changes.followed.take() {
            self.gw.unsubscribe(&Topic::Changes(path));
        }
        self.unfollow_checkpoints();
    }

    fn unfollow_checkpoints(&mut self) {
        if let Some(path) = self.changes.cp_followed.take() {
            self.gw.unsubscribe(&Topic::Checkpoints(path));
        }
    }

    /// While the Checkpoints section is shown: follow the tab's session file, take the newest
    /// list and say why a rollback is unavailable (a turn runs, the session is not live).
    fn drive_checkpoints(&mut self, uid: u64) {
        let tab = self.tabs.iter().find(|t| t.uid == uid);
        let session = tab.and_then(|t| t.session_path()).map(Path::to_path_buf);
        let blocked = match tab.map(|t| (t, self.gw.controller(t.target()))) {
            None => Some("No session tab".to_owned()),
            Some((t, _)) if t.terminal().is_exited() => {
                Some("The session has exited: resume it to roll back".to_owned())
            }
            Some((_, None)) => Some("The session is not running: open it to roll back".to_owned()),
            Some((_, Some(info))) if agent_working(&info) => {
                Some("The agent is working: roll back once its turn has ended".to_owned())
            }
            Some(_) => None,
        };
        let disabled = !self.cfg.checkpoints;
        let cp = &mut self.changes.view.checkpoints;
        cp.blocked = blocked;
        cp.disabled = disabled;
        cp.retarget(session.clone());
        if self.changes.cp_followed != session {
            self.unfollow_checkpoints();
            if let Some(s) = &session {
                self.gw.subscribe(Topic::Checkpoints(s.clone()));
            }
            self.changes.cp_followed = session.clone();
            self.changes.cp_seen_rev = 0;
        }
        let Some(session) = session else {
            return;
        };
        let topic = Topic::Checkpoints(session);
        let rev = self.gw.revision(&topic);
        if rev == 0 || rev == self.changes.cp_seen_rev {
            return;
        }
        self.changes.cp_seen_rev = rev;
        if let Some(TopicValue::Checkpoints(view)) = self.gw.topic(&topic) {
            let cp = &mut self.changes.view.checkpoints;
            // A checkpoint gone from the list takes its preview along.
            if let Some(seq) = cp.preview.seq()
                && !view.items.iter().any(|c| c.seq == seq)
            {
                cp.preview = crate::checkpoints_view::Preview::Idle;
            }
            cp.view = Some(view);
        }
    }

    /// Asks the gateway what rolling back to `seq` changes (the first rows and the full count);
    /// `then` runs with the answer while the section still shows the same session.
    fn checkpoint_diff(
        &mut self,
        seq: u32,
        then: impl FnOnce(&mut App, Result<(Vec<deck_core::checkpoints::FileDelta>, u32), String>)
        + 'static,
    ) {
        let Some(session) = self.changes.view.checkpoints.session.clone() else {
            return;
        };
        let asked = session.clone();
        self.gw
            .query(Query::CheckpointDiff { session, seq }, move |app, r| {
                if app.changes.view.checkpoints.session.as_ref() != Some(&asked) {
                    return;
                }
                let r = match r {
                    Ok(Answer::CheckpointDiff { rows, total }) => Ok((rows, total)),
                    Ok(_) => Err("the gateway answered with something else".to_owned()),
                    Err(e) => Err(e),
                };
                then(app, r);
            });
    }

    /// Shows what rolling back to `seq` changes; with `confirm`, asks to roll back once the
    /// fresh count is in.
    fn load_checkpoint_diff(&mut self, seq: u32, confirm: bool) {
        use crate::checkpoints_view::Preview;
        if !confirm
            && matches!(self.changes.view.checkpoints.preview, Preview::Loading(s) if s == seq)
        {
            return;
        }
        self.changes.view.checkpoints.preview = Preview::Loading(seq);
        self.checkpoint_diff(seq, move |app, r| {
            let cp = &mut app.changes.view.checkpoints;
            let shown = cp.preview.seq() == Some(seq);
            match r {
                Ok((rows, total)) => {
                    if shown {
                        cp.preview = Preview::Ready(seq, rows, total);
                    }
                    if confirm {
                        app.confirm_rollback(seq, total as usize);
                    }
                }
                Err(e) => {
                    if confirm {
                        app.toasts.error(
                            &app.ctx,
                            format!("Could not compare with the checkpoint: {e}"),
                        );
                    }
                    if shown {
                        app.changes.view.checkpoints.preview = Preview::Failed(seq, e);
                    }
                }
            }
        });
    }

    fn preview_checkpoint(&mut self, seq: u32) {
        self.load_checkpoint_diff(seq, false);
    }

    /// "Roll back to here": compare afresh (the working tree may have moved since a preview),
    /// then confirm with the full count.
    fn ask_rollback(&mut self, seq: u32) {
        self.load_checkpoint_diff(seq, true);
    }

    fn confirm_rollback(&mut self, seq: u32, n: usize) {
        let cp = &self.changes.view.checkpoints;
        let (Some(uid), Some(session)) = (self.changes.uid, cp.session.clone()) else {
            return;
        };
        if let Some(why) = &cp.blocked {
            self.toasts.info(&self.ctx, why.clone());
            return;
        }
        let Some(c) = cp
            .view
            .as_ref()
            .and_then(|v| v.items.iter().find(|c| c.seq == seq))
        else {
            return;
        };
        self.confirm = Some((
            Confirm {
                title: "Roll back to this checkpoint?".to_owned(),
                body: crate::checkpoints_view::confirm_body(c, n),
                confirm_label: "Roll back".to_owned(),
                danger: true,
            },
            PendingConfirm::Rollback { uid, session, seq },
        ));
    }

    /// The user confirmed: restore, if the tab still shows that session and it is still idle.
    pub(super) fn execute_rollback(&mut self, uid: u64, session: PathBuf, seq: u32) {
        let Some(t) = self.tabs.iter().find(|t| t.uid == uid) else {
            return;
        };
        if t.session_path() != Some(session.as_path()) {
            return;
        }
        let target = t.target().clone();
        if let Some(info) = self.gw.controller(&target)
            && agent_working(&info)
        {
            self.toasts.info(
                &self.ctx,
                "The agent started working: roll back once its turn has ended",
            );
            return;
        }
        self.changes.view.checkpoints.restoring = Some(seq);
        self.gw.mutate(
            Mutation::CheckpointRestore {
                target,
                session,
                seq,
            },
            move |app, r| {
                let cp = &mut app.changes.view.checkpoints;
                if cp.restoring == Some(seq) {
                    cp.restoring = None;
                }
                match r {
                    Ok(Done::CheckpointRestored { safety, changed }) => {
                        let files = if changed == 1 {
                            "1 file".to_owned()
                        } else {
                            format!("{changed} files")
                        };
                        let safety = safety
                            .map(|s| format!("; safety copy #{s} keeps the state before"))
                            .unwrap_or_default();
                        app.toasts
                            .success(&app.ctx, format!("Rolled back: {files} changed{safety}"));
                        // The listing and the preview are stale now.
                        app.changes.seen_rev = 0;
                        app.changes.view.checkpoints.preview =
                            crate::checkpoints_view::Preview::Idle;
                    }
                    Ok(_) => {}
                    Err(e) => app
                        .toasts
                        .error(&app.ctx, format!("Could not roll back: {e}")),
                }
            },
        );
    }

    /// Follows the gateway's listing of `cwd`; the gateway re-reads the repository on its own
    /// schedule and right after every write.
    fn follow_changes(&mut self, cwd: &Path) {
        if self.changes.followed.as_deref() == Some(cwd) {
            return;
        }
        self.unfollow_changes();
        self.gw.subscribe(Topic::Changes(cwd.to_path_buf()));
        self.changes.followed = Some(cwd.to_path_buf());
        self.changes.seen_rev = 0;
    }

    /// Per frame while the panel is open: follow the active tab's folder and show the newest
    /// listing the gateway published.
    pub(super) fn drive_changes(&mut self, _ctx: &egui::Context) {
        if !self.changes.open {
            self.unfollow_changes();
            return;
        }
        let Some((uid, cwd)) = target_of(self) else {
            self.unfollow_changes();
            let ch = &mut self.changes;
            if ch.uid.take().is_some() {
                ch.cwd = None;
                ch.view.clear_listing();
                ch.diff_generation += 1;
            }
            ch.view.load = LoadState::NoTab;
            return;
        };
        self.changes.retarget(uid, cwd.clone());
        self.follow_changes(&cwd);
        self.take_listing(&cwd);
        self.show_offline_notice();
        // Only while the section is on screen: the dashboard covers the panel.
        if self.changes.view.show_checkpoints && !self.dash.open && self.changes_available() {
            self.drive_checkpoints(uid);
        } else {
            self.unfollow_checkpoints();
        }
        // The banner and answer buttons of the tab's pending agent review request, if any.
        let ask = self
            .tabs
            .iter()
            .find(|t| t.uid == uid)
            .and_then(|t| self.agent_tools.ask_for(t.target()));
        if self.changes.view.ask.as_ref() != ask {
            self.changes.view.ask = ask.cloned();
        }
    }

    /// The panel is read-only while the gateway is away: say so, and take the notice back when
    /// it returns.
    fn show_offline_notice(&mut self) {
        let up = self.gw.is_up();
        let ch = &mut self.changes;
        if !up && ch.view.notice.is_none() {
            ch.view.notice = Some(OFFLINE.to_owned());
            ch.offline_shown = true;
        } else if up && ch.offline_shown {
            ch.offline_shown = false;
            if ch.view.notice.as_deref() == Some(OFFLINE) {
                ch.view.notice = None;
            }
        }
    }

    /// Applies the cached listing of `cwd` when it is newer than the one shown.
    fn take_listing(&mut self, cwd: &Path) {
        let topic = Topic::Changes(cwd.to_path_buf());
        let rev = self.gw.revision(&topic);
        if rev == 0 || rev == self.changes.seen_rev {
            return;
        }
        let Some(TopicValue::Changes(result)) = self.gw.topic(&topic) else {
            return;
        };
        self.changes.seen_rev = rev;
        match result {
            Ok(listing) => {
                let ch = &mut self.changes;
                if listing.as_ref().map(|c: &Changes| &c.root) != ch.view.root.as_ref() {
                    ch.view.selected = None;
                    ch.view.diff = DiffPane::Idle;
                }
                ch.view.apply_listing(listing);
                self.changes_request_diff();
            }
            Err(e) => {
                self.changes.view.clear_listing();
                self.changes.view.load = LoadState::Failed(e);
            }
        }
    }

    fn changes_request_diff(&mut self) {
        let ch = &mut self.changes;
        let (Some(file), Some(key), Some(root)) = (
            ch.view.selected_file().cloned(),
            ch.view.selected.clone(),
            ch.view.root.clone(),
        ) else {
            return;
        };
        ch.diff_generation += 1;
        let generation = ch.diff_generation;
        let same = matches!(&ch.view.diff, DiffPane::Ready(d) if d.key == key);
        if !same {
            ch.view.diff = DiffPane::Loading;
        }
        let side = key.section.side();
        self.gw
            .query(Query::Diff { root, file, side }, move |app, r| {
                let result = match r {
                    Ok(Answer::Diff(d)) => Ok(d),
                    Ok(_) => Err("the gateway answered with something else".to_owned()),
                    Err(e) => Err(e),
                };
                app.on_changes_diff(generation, key, result);
            });
    }

    fn on_changes_diff(&mut self, generation: u64, key: FileKey, result: Result<FileDiff, String>) {
        if generation != self.changes.diff_generation
            || self.changes.view.selected.as_ref() != Some(&key)
        {
            return;
        }
        let view = &mut self.changes.view;
        match result {
            Err(e) => view.diff = DiffPane::Failed(e),
            Ok(d) => {
                if let DiffPane::Ready(shown) = &mut view.diff
                    && shown.key == key
                    && shown.model.source() == d.text
                {
                    (shown.binary, shown.truncated) = (d.binary, d.truncated);
                    (shown.added, shown.removed) = (d.added, d.removed);
                } else {
                    view.diff = DiffPane::Ready(Box::new(ShownDiff {
                        key,
                        model: DiffModel::parse(d.text),
                        binary: d.binary,
                        truncated: d.truncated,
                        added: d.added,
                        removed: d.removed,
                    }));
                }
            }
        }
    }

    fn on_changes_patch(&mut self, result: Result<String, String>) {
        match result {
            Ok(patch) if patch.trim().is_empty() => {
                self.toasts
                    .info(&self.ctx, "No staged or unstaged changes to copy");
            }
            Ok(patch) => self.copy_text(&patch, "diff"),
            Err(e) => {
                self.toasts
                    .error(&self.ctx, format!("Could not build the diff: {e}"));
            }
        }
    }

    /// Selected files of the current listing (a stale index is skipped).
    fn changes_files(&self, ids: &[usize]) -> Vec<ChangedFile> {
        ids.iter()
            .filter_map(|&i| self.changes.view.files.get(i).cloned())
            .collect()
    }

    /// Sends a git write to the gateway. The listing follows from the gateway's own refresh.
    fn changes_write(
        &mut self,
        label: &'static str,
        files: Vec<ChangedFile>,
        op: fn(PathBuf, Vec<ChangedFile>) -> Mutation,
    ) {
        let Some(root) = self.changes.view.root.clone() else {
            return;
        };
        if files.is_empty() || self.changes.view.busy.is_some() {
            return;
        }
        self.changes.view.busy = Some(format!("{label}…"));
        self.gw.mutate(op(root.clone(), files), move |app, r| {
            if app.changes.view.root.as_deref() != Some(root.as_path()) {
                return;
            }
            app.changes.view.busy = None;
            match r {
                Ok(_) => app.changes.view.notice = None,
                Err(e) => {
                    app.toasts.error(&app.ctx, format!("{label} failed: {e}"));
                    app.changes.view.notice = Some(format!("{label} failed: {e}"));
                }
            }
            // The gateway re-lists after a write; read what it already has.
            app.changes.seen_rev = 0;
        });
    }

    fn ask_changes_write(&mut self, kind: WriteKind, ids: &[usize]) {
        let files = self.changes_files(ids);
        let Some(root) = self.changes.view.root.clone() else {
            return;
        };
        if files.is_empty() || self.confirm.is_some() {
            return;
        }
        self.confirm = Some((
            confirm_for(kind, &files),
            PendingConfirm::Changes(PendingWrite { kind, root, files }),
        ));
    }

    /// The user confirmed a discard / delete: run it unless the panel moved to another repository.
    pub(super) fn execute_changes_write(&mut self, w: PendingWrite) {
        if self.changes.view.root.as_deref() != Some(w.root.as_path()) {
            self.toasts.error(
                &self.ctx,
                "The repository changed while the question was open; nothing was changed"
                    .to_owned(),
            );
            return;
        }
        match w.kind {
            WriteKind::Discard => {
                self.changes_write("Discard", w.files, |root, files| Mutation::Discard {
                    root,
                    files,
                });
            }
            WriteKind::DeleteUntracked => {
                self.changes_write("Delete", w.files, |root, files| Mutation::DeleteUntracked {
                    root,
                    files,
                });
            }
        }
    }

    pub(super) fn apply_changes_action(&mut self, action: ChangesAction) {
        match action {
            ChangesAction::Select(key) => {
                if self.changes.view.selected.as_ref() != Some(&key) {
                    self.changes.view.selected = Some(key);
                    self.changes.view.diff = DiffPane::Loading;
                    self.changes_request_diff();
                }
            }
            ChangesAction::Stage(ids) => {
                let files = self.changes_files(&ids);
                self.changes_write("Stage", files, |root, files| Mutation::Stage {
                    root,
                    files,
                });
            }
            ChangesAction::Unstage(ids) => {
                let files = self.changes_files(&ids);
                self.changes_write("Unstage", files, |root, files| Mutation::Unstage {
                    root,
                    files,
                });
            }
            ChangesAction::Discard(ids) => self.ask_changes_write(WriteKind::Discard, &ids),
            ChangesAction::DeleteUntracked(ids) => {
                self.ask_changes_write(WriteKind::DeleteUntracked, &ids);
            }
            ChangesAction::OpenFolder(i) => {
                if let (Some(root), Some(f)) = (
                    self.changes.view.root.clone(),
                    self.changes.view.files.get(i),
                ) {
                    let full = root.join(&f.os_path);
                    let dir = if f.is_dir {
                        full
                    } else {
                        full.parent().map_or(root, Path::to_path_buf)
                    };
                    self.open_dir(dir);
                }
            }
            ChangesAction::CopyPath(i) => {
                if let (Some(root), Some(f)) =
                    (&self.changes.view.root, self.changes.view.files.get(i))
                {
                    let text = root.join(&f.os_path).display().to_string();
                    self.copy_text(&text, "path");
                }
            }
            ChangesAction::CopyDiff => {
                if let Some(root) = self.changes.view.root.clone() {
                    self.gw.query(Query::Patch { root }, |app, r| {
                        let result = match r {
                            Ok(Answer::Patch(p)) => Ok(p),
                            Ok(_) => Err("the gateway answered with something else".to_owned()),
                            Err(e) => Err(e),
                        };
                        app.on_changes_patch(result);
                    });
                }
            }
            ChangesAction::Refresh => {
                self.changes.seen_rev = 0;
                self.changes_request_diff();
            }
            ChangesAction::InsertReview => self.hand_review(false),
            ChangesAction::SendReview => self.hand_review(true),
            ChangesAction::ReturnReview => self.answer_review(None),
            ChangesAction::NoComments => self.answer_review(Some(ReviewReply::NoComments)),
            ChangesAction::DismissReview => self.answer_review(Some(ReviewReply::Dismissed)),
            ChangesAction::ToggleCheckpoints => {
                let v = &mut self.changes.view;
                v.show_checkpoints = !v.show_checkpoints;
            }
            ChangesAction::PreviewCheckpoint(seq) => self.preview_checkpoint(seq),
            ChangesAction::RollBack(seq) => self.ask_rollback(seq),
            ChangesAction::Close => {
                self.changes.open = false;
                self.focus_pending = true;
            }
        }
    }

    /// **Insert into omp** / **Send**: the gateway builds the prompt from the current diff and
    /// queues it on the panel's tab. The review is cleared only when the controller reports the
    /// request delivered; every refusal (omp busy, a dialog open, draft declined, no bracketed
    /// paste) keeps it.
    fn hand_review(&mut self, send: bool) {
        let (Some(uid), Some(root)) = (self.changes.uid, self.changes.view.root.clone()) else {
            return;
        };
        let comments = self
            .changes
            .view
            .reviews
            .of(&root)
            .map(|r| r.comments().to_vec())
            .unwrap_or_default();
        let Some(target) = self
            .tabs
            .iter()
            .find(|t| t.uid == uid)
            .map(|t| t.target().clone())
        else {
            self.toasts
                .error(&self.ctx, "The session tab was closed; nothing was sent");
            return;
        };
        let (items, general) = match self.review_items(&comments) {
            Ok(v) => v,
            Err(e) => {
                self.toasts.error(&self.ctx, e);
                return;
            }
        };
        let ids: Vec<u64> = comments.iter().map(|c| c.id).collect();
        self.gw.mutate(
            Mutation::Review {
                target,
                root: root.clone(),
                comments: items,
                general,
                send,
            },
            move |app, result| match result {
                Ok(Done::Submitted(r)) if matches!(r.delivery, Delivery::Delivered) => {
                    app.review_delivered(&root, &ids, send);
                }
                // Any other end (refused, declined, cancelled): the controller's own report says
                // why, and the comments stay in the review.
                Ok(_) => {}
                Err(e) => app.toasts.error(&app.ctx, format!("Nothing was sent: {e}")),
            },
        );
    }

    /// Answers the agent's review request shown in the panel with `plain` ("no comments" /
    /// dismissed), or with `None` the review's comments. The comments leave the review once the
    /// gateway took them; a failure keeps everything for another try.
    fn answer_review(&mut self, plain: Option<ReviewReply>) {
        let Some(request) = self
            .changes
            .view
            .ask
            .as_ref()
            .filter(|a| !a.sending)
            .map(|a| a.request)
        else {
            return;
        };
        let Some(target) = self.agent_tools.asker(request).cloned() else {
            return;
        };
        let mut handed: Option<(PathBuf, Vec<u64>)> = None;
        let reply = if let Some(r) = plain {
            r
        } else {
            let Some(root) = self.changes.view.root.clone() else {
                return;
            };
            let list = self
                .changes
                .view
                .reviews
                .of(&root)
                .map(|r| r.comments().to_vec())
                .unwrap_or_default();
            if list.is_empty() {
                return;
            }
            let (items, general) = match self.review_items(&list) {
                Ok(v) => v,
                Err(e) => {
                    self.toasts.error(&self.ctx, e);
                    return;
                }
            };
            handed = Some((root, list.iter().map(|c| c.id).collect()));
            ReviewReply::Comments {
                comments: items,
                general,
            }
        };
        let done = match (&reply, &handed) {
            (ReviewReply::Comments { .. }, Some((_, ids))) if ids.len() == 1 => {
                "Returned 1 review comment to the agent".to_owned()
            }
            (ReviewReply::Comments { .. }, Some((_, ids))) => {
                format!("Returned {} review comments to the agent", ids.len())
            }
            (ReviewReply::Dismissed, _) => "Dismissed the agent's review request".to_owned(),
            _ => "Told the agent you had no comments".to_owned(),
        };
        self.agent_tools.set_sending(request, true);
        if let Some(a) = self.changes.view.ask.as_mut() {
            a.sending = true;
        }
        self.gw.mutate(
            Mutation::AgentReviewReply {
                request,
                target,
                reply,
            },
            move |app, result| match result {
                Ok(_) => {
                    if let Some((root, ids)) = handed {
                        app.changes.view.reviews.of_mut(&root).remove_all(&ids);
                    }
                    app.review_answered(request);
                    app.toasts.success(&app.ctx, done);
                }
                Err(e) => {
                    app.agent_tools.set_sending(request, false);
                    app.toasts
                        .error(&app.ctx, format!("The review did not reach the agent: {e}"));
                }
            },
        );
    }

    /// The gateway's view of `comments`: line comments as items on the listed files, general
    /// comments joined into the one general text.
    fn review_items(
        &self,
        comments: &[review::Comment],
    ) -> Result<(Vec<ReviewItem>, Option<String>), String> {
        let mut items = Vec::new();
        let mut general: Vec<&str> = Vec::new();
        for c in comments {
            let Some(loc) = &c.loc else {
                general.push(&c.body);
                continue;
            };
            let file = self
                .changes
                .view
                .files
                .iter()
                .find(|f| f.path == loc.path)
                .ok_or_else(|| {
                    format!(
                        "{} has no changes any more — delete its comment to continue",
                        loc.path
                    )
                })?;
            items.push(ReviewItem {
                file: file.clone(),
                side: loc.section.side(),
                start: loc.span.start,
                end: loc.span.end,
                line_side: Some(loc.span.side),
                text: c.body.clone(),
            });
        }
        let general = (!general.is_empty()).then(|| general.join("\n\n"));
        Ok((items, general))
    }

    /// The controller delivered a review: those comments are in omp's hands now (delivered
    /// bytes, not proof that omp acted on them).
    fn review_delivered(&mut self, root: &Path, ids: &[u64], send: bool) {
        let n = ids.len();
        self.changes.view.reviews.of_mut(root).remove_all(ids);
        let what = if n == 1 {
            "1 review comment".to_owned()
        } else {
            format!("{n} review comments")
        };
        let msg = if send {
            format!("Sent {what} to omp")
        } else {
            format!("Inserted {what} into omp's composer")
        };
        self.toasts.success(&self.ctx, msg);
    }

    /// Open a folder with the desktop's file manager off the UI thread.
    fn open_dir(&mut self, dir: PathBuf) {
        self.gw.native(
            move || deck_core::platform::open_path(dir.as_os_str()).map_err(|e| e.to_string()),
            |app, r| {
                if let Err(e) = r {
                    app.toasts
                        .error(&app.ctx, format!("Could not open the folder: {e}"));
                }
            },
        );
    }

    pub(super) fn show_changes_panel(&mut self, ui: &mut egui::Ui) {
        if !self.changes.open || !self.changes_available() || self.dash.open {
            return;
        }
        let pal = Palette::of_ui(ui);
        let stored = self.cfg.changes_panel_width;
        let width = if stored > 0.0 { stored } else { DEFAULT_WIDTH };
        let shown = egui::Panel::right("changes")
            .resizable(true)
            .default_size(width)
            .size_range(320.0..=900.0)
            .show_separator_line(theme::skin::right_panel_separator_line())
            .frame(theme::skin::right_panel_frame(
                pal,
                Margin::symmetric(12, 12),
            ))
            .show(ui, |ui| changes_view::show(ui, &mut self.changes.view));
        // A comment editor owns the keyboard: the terminal must not take it back while the user
        // types (every other place that asks for terminal focus runs before this, or on a click).
        if self.changes.view.editor.as_ref().is_some_and(|e| e.active) {
            self.focus_pending = false;
        }
        for a in shown.inner {
            self.apply_changes_action(a);
        }
        let now = shown.response.rect.width();
        if (now - width).abs() > 1.0 && !ui.input(|i| i.pointer.any_down()) {
            self.cfg.changes_panel_width = now;
            self.dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::changes::Change;
    use std::ffi::OsString;

    fn loaded(root: &str) -> ChangesUi {
        let mut ch = ChangesUi::default();
        assert!(ch.retarget(1, PathBuf::from(root)));
        ch.view.apply_listing(Some(Changes {
            root: PathBuf::from(root),
            branch: Some("main".into()),
            files: vec![ChangedFile {
                path: "a.txt".into(),
                os_path: OsString::from("a.txt"),
                orig_path: None,
                staged: None,
                unstaged: Some(Change::Modified),
                untracked: false,
                conflicted: false,
                is_dir: false,
            }],
        }));
        ch
    }

    #[test]
    fn a_cwd_move_drops_the_old_repository_and_invalidates_requests() {
        let mut ch = loaded("/repo-a");
        assert_eq!(ch.view.load, LoadState::Ready);
        ch.seen_rev = 7;
        let diff = ch.diff_generation;

        assert!(
            ch.retarget(1, PathBuf::from("/repo-b")),
            "same tab, new folder"
        );
        assert_eq!(ch.view.load, LoadState::Loading);
        assert!(ch.view.root.is_none() && ch.view.files.is_empty());
        assert!(ch.view.selected.is_none());
        assert_eq!(ch.seen_rev, 0, "the new folder's listing is read afresh");
        assert!(ch.diff_generation > diff);
    }

    #[test]
    fn the_same_target_changes_nothing() {
        let mut ch = loaded("/repo-a");
        ch.seen_rev = 4;
        assert!(!ch.retarget(1, PathBuf::from("/repo-a")));
        assert_eq!(ch.view.load, LoadState::Ready);
        assert_eq!(ch.seen_rev, 4);
        assert_eq!(ch.view.files.len(), 1);
    }

    #[test]
    fn panel_shows_the_followed_worktree_over_omps_folder() {
        use deck_core::status::{GitFollow, GitFollowSource, SessionStatus};
        let tab = Path::new("/repo/stored");
        let live = SessionStatus {
            cwd: "/repo".into(),
            ..SessionStatus::default()
        };
        assert_eq!(git_folder(Some(live.clone()), tab), PathBuf::from("/repo"));
        let followed = SessionStatus {
            git_follow: Some(GitFollow {
                dir: "/tmp/wt".into(),
                source: GitFollowSource::Commands,
            }),
            ..live
        };
        assert_eq!(git_folder(Some(followed), tab), PathBuf::from("/tmp/wt"));
        assert_eq!(git_folder(None, tab), tab);
        assert_eq!(git_folder(Some(SessionStatus::default()), tab), tab);
    }
}
