//! App-side glue for the Changes panel: which repository it follows, the gateway topic that keeps
//! its listing current, diffs, the git writes (stage/unstage/discard/delete) and the
//! confirmations. The listing, the diffs and the writes run in the gateway; this module only asks
//! and shows.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use deck_core::changes::{ChangedFile, FileDiff, Picked};
use deck_service::controller::Delivery;
use deck_service::gateway::protocol::{
    Answer, CompareWith, Done, Mutation, Query, ReviewReply, Topic, TopicValue,
};
use deck_service::review::saved::ReviewEdit;
use deck_service::review::saved::marks::MarkFile;

use super::native_host::SaveSlot;
use super::{App, PendingConfirm};
use crate::changes_view::{
    ChangesAction, Commits, Compare, DiffModel, DiffPane, FileKey, LoadState, ShownDiff, ViewState,
};
use crate::confirm::Confirm;
use crate::gw::Gw;

/// Paths listed in a confirmation before "and N more".
const CONFIRM_PATHS: usize = 12;
/// What a gateway has to understand to keep marks of reviewed files.
const MARKS_LEVEL: u32 = 5;
/// What it has to understand to move single lines and to commit.
const COMMIT_LEVEL: u32 = 6;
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

/// A gateway topic this window is subscribed to, and the revision of it last taken.
#[derive(Default)]
pub(super) struct Follow {
    topic: Option<Topic>,
    seen: u64,
}

impl Follow {
    /// Subscribes to `topic` instead of the one followed so far; `None` only stops.
    pub(super) fn point(&mut self, gw: &Gw, topic: Option<Topic>) {
        if self.topic == topic {
            return;
        }
        if let Some(old) = &self.topic {
            gw.unsubscribe(old);
        }
        if let Some(new) = &topic {
            gw.subscribe(new.clone());
        }
        *self = Follow { topic, seen: 0 };
    }

    /// The topic's value when it is newer than the one taken before.
    pub(super) fn news(&mut self, gw: &Gw) -> Option<TopicValue> {
        let topic = self.topic.as_ref()?;
        let revision = gw.revision(topic);
        if revision == 0 || revision == self.seen {
            return None;
        }
        let value = gw.topic(topic)?;
        self.seen = revision;
        Some(value)
    }

    /// The value is taken again on the next frame.
    fn reread(&mut self) {
        self.seen = 0;
    }
}

#[derive(Default)]
pub(super) struct ChangesUi {
    pub(super) open: bool,
    pub(super) view: ViewState,
    /// Tab the listing belongs to.
    uid: Option<u64>,
    /// Folder the panel follows.
    cwd: Option<PathBuf>,
    /// The file to select once the listing has come.
    pub(super) want: Option<PathBuf>,
    /// What the folders looked at in this run are compared with, unless their uncommitted
    /// changes are shown.
    compares: HashMap<PathBuf, Compare>,
    /// The folder's listing, for the comparison shown.
    listing: Follow,
    /// The saved comments of the listed repository.
    comments: Follow,
    /// The files of the listing marked as reviewed.
    marks: Follow,
    /// The checkpoints of the tab's session.
    checkpoints: Follow,
    diff_generation: u64,
    /// The offline notice is the one shown in the panel.
    offline_shown: bool,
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
        self.want = None;
        self.view.clear_listing();
        self.view.compare = self
            .cwd
            .as_ref()
            .and_then(|cwd| self.compares.get(cwd))
            .cloned()
            .unwrap_or_default();
        self.view.commits = Commits::default();
        self.view.notice = None;
        self.offline_shown = false;
        self.view.busy = None;
        self.view.load = LoadState::Loading;
        self.listing.reread();
        self.diff_generation += 1;
        true
    }

    /// Shows other changes of the same folder.
    fn compare(&mut self, compare: Compare) {
        let Some(cwd) = self.cwd.clone().filter(|_| self.view.compare != compare) else {
            return;
        };
        if compare == Compare::Uncommitted {
            self.compares.remove(&cwd);
        } else {
            self.compares.insert(cwd, compare.clone());
        }
        self.view.relist(compare);
        self.diff_generation += 1;
    }

    /// The topic that lists what is shown.
    fn listing_topic(&self) -> Option<Topic> {
        let dir = self.cwd.clone()?;
        Some(match &self.view.compare {
            Compare::Uncommitted => Topic::Changes(dir),
            Compare::Branch => Topic::Compared {
                dir,
                with: CompareWith::Base,
            },
            Compare::Commit { id, .. } => Topic::Compared {
                dir,
                with: CompareWith::Commit(id.clone()),
            },
        })
    }

    /// The topic with the marks of what is shown.
    fn marks_topic(&self) -> Option<Topic> {
        if !self.view.can_mark {
            return None;
        }
        Some(match self.listing_topic()? {
            Topic::Compared { dir, with } => Topic::Marks {
                dir,
                with: Some(with),
            },
            _ => Topic::Marks {
                dir: self.cwd.clone()?,
                with: None,
            },
        })
    }

    /// Shows a listing the gateway published; whether the shown diff has to be asked for again.
    fn take_listing(&mut self, value: TopicValue) -> bool {
        let before = self.view.root.clone();
        if self.view.load != LoadState::Ready {
            // A listing that failed took its marks with it, and they may not have changed since.
            self.marks.reread();
        }
        let failure = match value {
            TopicValue::Changes(Ok(listing)) => {
                self.leave_root(&before, listing.as_ref().map(|c| &c.root));
                self.view.apply_listing(listing);
                self.select_wanted();
                return true;
            }
            TopicValue::Compared(Some(Ok(listing))) => {
                self.leave_root(&before, Some(&listing.root));
                self.view.apply_compared(listing);
                return true;
            }
            TopicValue::Changes(Err(e)) | TopicValue::Compared(Some(Err(e))) => e,
            _ => return false,
        };
        if self.view.compare == Compare::Uncommitted {
            self.view.clear_listing();
        } else {
            // The repository is still there; another comparison may work.
            self.view.relist(self.view.compare.clone());
            self.view.diff = DiffPane::Idle;
        }
        self.view.load = LoadState::Failed(failure);
        false
    }

    /// Selects the file the user came for, once it is listed.
    fn select_wanted(&mut self) {
        let Some(want) = &self.want else {
            return;
        };
        let listed = (self.view.files.iter())
            .filter(|f| want.ends_with(&f.os_path))
            .max_by_key(|f| f.path.len())
            .map(|f| f.path.clone());
        if let Some(path) = listed {
            self.view.select_path(&path);
            self.want = None;
        }
    }

    /// The listing moved to another repository: nothing of the old one stays.
    fn leave_root(&mut self, old: &Option<PathBuf>, new: Option<&PathBuf>) {
        if old.as_ref() != new {
            self.view.selected = None;
            self.view.diff = DiffPane::Idle;
            self.view.set_review(Vec::new());
        }
    }
}

/// A turn runs or a command is still on its way into the session: a rollback would race it.
/// `requests` keeps settled history, so only deliveries still in flight count.
fn agent_working(info: &deck_service::gateway::protocol::ControllerInfo) -> bool {
    info.busy || info.requests.iter().any(|r| !r.delivery.is_final())
}

/// The folder the panel follows: the active session tab's git folder (the worktree the agent is
/// followed into, else its live cwd: what the status bar shows), else the tab's stored cwd.
pub(super) fn target_of(app: &App) -> Option<(u64, PathBuf)> {
    let t = app.tabs.get(app.active)?;
    Some((t.uid, git_folder(app.status_snapshot().as_deref(), &t.cwd)))
}

/// The folder whose changes a tab's status stands for: the followed worktree, else omp's live
/// cwd, else the tab's stored cwd.
fn git_folder(status: Option<&deck_core::status::SessionStatus>, tab_cwd: &Path) -> PathBuf {
    let live = status.map(|s| s.git_follow.as_ref().map_or(&s.cwd, |f| &f.dir));
    live.filter(|dir| !dir.as_os_str().is_empty())
        .map_or(tab_cwd, |dir| dir)
        .to_path_buf()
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
            self.ctx.request_repaint();
        } else {
            self.open_changes_panel();
        }
    }

    /// Shows the panel (it replaces the agents dashboard, which would hide it).
    pub(super) fn open_changes_panel(&mut self) {
        self.changes.open = true;
        self.browser.open = false;
        self.files.open = false;
        self.close_dashboard();
        self.ctx.request_repaint();
    }

    /// Shows the panel for an agent's request, which is about the uncommitted changes of the
    /// session on screen.
    pub(super) fn open_changes_for_agent(&mut self) {
        self.open_changes_panel();
        if let Some((uid, cwd)) = target_of(self) {
            self.changes.retarget(uid, cwd);
            self.changes.compare(Compare::Uncommitted);
        }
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

    /// Stops following the panel's gateway topics (the gateway then stops watching them).
    fn unfollow_changes(&mut self) {
        let ch = &mut self.changes;
        for followed in [
            &mut ch.listing,
            &mut ch.comments,
            &mut ch.marks,
            &mut ch.checkpoints,
        ] {
            followed.point(&self.gw, None);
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
        let followed = &mut self.changes.checkpoints;
        followed.point(&self.gw, session.map(Topic::Checkpoints));
        if let Some(TopicValue::Checkpoints(view)) = followed.news(&self.gw) {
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
                        app.changes.listing.reread();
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

    /// Follows the listing of what is shown and the repository's saved comments, and takes what
    /// is new. The gateway re-reads the repository on its own schedule and right after every
    /// write.
    fn follow_changes(&mut self) {
        let ch = &mut self.changes;
        ch.listing.point(&self.gw, ch.listing_topic());
        let mut diff = false;
        if let Some(value) = ch.listing.news(&self.gw) {
            diff = ch.take_listing(value);
        }
        // An older gateway hangs up on what it does not know. Without a link its version is not
        // known: what was so before stands.
        if self.gw.is_up() {
            let level = self.gw.level();
            ch.view.can_mark = level >= MARKS_LEVEL;
            ch.view.can_commit = level >= COMMIT_LEVEL;
        }
        ch.marks.point(&self.gw, ch.marks_topic());
        if !ch.view.can_mark {
            ch.view.set_marks(Vec::new());
        }
        // Marks belong to a listing: they wait for it.
        if ch.view.load == LoadState::Ready
            && let Some(TopicValue::Marks(marks)) = ch.marks.news(&self.gw)
        {
            // The shown file is not what was reviewed any more: read it again.
            diff |= ch.view.set_marks(marks);
        }
        ch.comments
            .point(&self.gw, ch.view.root.clone().map(Topic::Review));
        if let Some(TopicValue::Review(comments)) = ch.comments.news(&self.gw) {
            // Comments move when their file changes, which the listing may not show.
            diff |= !ch.view.review.is_empty() && ch.view.review != comments;
            ch.view.set_review(comments);
        }
        if diff {
            self.changes_request_diff();
        }
    }

    /// Per frame while the panel is open: follow the active tab's folder and show the newest
    /// listing the gateway published.
    pub(super) fn drive_changes(&mut self, _ctx: &crate::runtime::Runtime) {
        if !self.changes.open {
            self.unfollow_changes();
            self.changes.view.stay();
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
        self.changes.retarget(uid, cwd);
        self.follow_changes();
        self.show_offline_notice();
        // Only while the section is on screen: the dashboard covers the panel.
        if self.changes.view.show_checkpoints && !self.dash.open && self.changes_available() {
            self.drive_checkpoints(uid);
        } else {
            self.changes.checkpoints.point(&self.gw, None);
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
        let query = match ch.view.scope.clone() {
            Some(scope) => Query::ScopedDiff { root, file, scope },
            None => Query::Diff {
                root,
                file,
                side: key.section.side(),
            },
        };
        self.gw.query(query, move |app, r| {
            let result = match r {
                Ok(Answer::Diff(d)) => Ok(d),
                Ok(_) => Err("the gateway answered with something else".to_owned()),
                Err(e) => Err(e),
            };
            app.on_changes_diff(generation, key, result);
        });
    }

    /// Reads the commits the panel's folder can be compared with; the ones known stay on screen.
    fn load_commits(&mut self) {
        let Some(dir) = self.changes.cwd.clone() else {
            return;
        };
        if matches!(self.changes.view.commits, Commits::Failed(_)) {
            self.changes.view.commits = Commits::Loading;
        }
        let asked = dir.clone();
        let history = Query::History { dir, below: false };
        self.gw.query(history, move |app, r| {
            if app.changes.cwd.as_ref() != Some(&asked) {
                return;
            }
            app.changes.view.commits = match r {
                Ok(Answer::History(h)) => Commits::Ready(h),
                Ok(_) => Commits::Failed("the gateway answered with something else".to_owned()),
                Err(e) => Commits::Failed(e),
            };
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
                    (shown.change, shown.exact) = (d.change, d.exact);
                } else {
                    view.diff = DiffPane::Ready(Box::new(ShownDiff {
                        key,
                        model: DiffModel::parse(d.text),
                        binary: d.binary,
                        truncated: d.truncated,
                        added: d.added,
                        removed: d.removed,
                        change: d.change,
                        exact: d.exact,
                    }));
                }
            }
        }
    }

    fn on_changes_patch(&mut self, result: Result<String, String>) {
        match result {
            Ok(patch) if patch.trim().is_empty() => {
                self.toasts.info(&self.ctx, "No changes to copy");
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
        if !files.is_empty() {
            self.git_write(label, root.clone(), op(root, files));
        }
    }

    /// Stages picked lines of the diff on screen, or unstages them.
    fn move_lines(&mut self, picked: Picked) {
        let view = &self.changes.view;
        let (Some(label), Some(root), Some(file), DiffPane::Ready(shown)) = (
            view.moves_lines(),
            view.root.clone(),
            view.selected_file().cloned(),
            &view.diff,
        ) else {
            return;
        };
        if picked.is_empty() {
            self.toasts
                .info(&self.ctx, "The selection has no changed lines");
            return;
        }
        let op = Mutation::MoveLines {
            root: root.clone(),
            file,
            side: shown.key.section.side(),
            seen: deck_core::changes::fingerprint(shown.model.source(), shown.exact.as_deref()),
            picked,
        };
        self.git_write(label, root, op);
    }

    /// Commits what the listing shows as staged. The outcome arrives in the returned slot.
    pub(super) fn commit_staged(&mut self, message: String) -> SaveSlot {
        let slot = SaveSlot::default();
        let view = &mut self.changes.view;
        let refused = |why: &str| Some(Err(why.to_owned()));
        if let Some(why) = view.uncommittable() {
            *slot.borrow_mut() = refused(why);
            return slot;
        }
        let (Some(root), Some(index)) = (view.root.clone(), view.index.clone()) else {
            *slot.borrow_mut() = refused("The changes are still loading");
            return slot;
        };
        view.busy = Some("Committing…".to_owned());
        let done = Rc::clone(&slot);
        let commit = Mutation::Commit {
            root: root.clone(),
            message,
            index,
        };
        self.gw.mutate(commit, move |app, r| {
            if app.changes.view.root.as_deref() == Some(root.as_path()) {
                app.changes.view.busy = None;
                app.changes.listing.reread();
            }
            *done.borrow_mut() = Some(match r {
                Ok(Done::Committed(id)) => {
                    app.toasts.success(&app.ctx, format!("Committed as {id}"));
                    Ok(())
                }
                Ok(_) => Ok(()),
                Err(e) => Err(e),
            });
            app.ctx.request_repaint();
        });
        slot
    }

    fn git_write(&mut self, label: &'static str, root: PathBuf, op: Mutation) {
        if self.changes.view.busy.is_some() {
            return;
        }
        self.changes.view.busy = Some(format!("{label}…"));
        self.gw.mutate(op, move |app, r| {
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
            app.changes.listing.reread();
            app.changes_request_diff();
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
                if self.changes.view.select(key) {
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
            ChangesAction::MoveLines(picked) => self.move_lines(picked),
            ChangesAction::Discard(ids) => self.ask_changes_write(WriteKind::Discard, &ids),
            ChangesAction::DeleteUntracked(ids) => {
                self.ask_changes_write(WriteKind::DeleteUntracked, &ids);
            }
            ChangesAction::OpenFile(i, line) => {
                let v = &self.changes.view;
                if let (Some(root), Some(f)) = (&v.root, v.files.get(i)) {
                    // A commit's lines are not those of the file as it is now.
                    let line = line.filter(|_| !matches!(v.compare, Compare::Commit { .. }));
                    let path = root.join(&f.os_path);
                    self.show_file(path, line);
                }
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
                let v = &self.changes.view;
                if let Some(root) = v.root.clone() {
                    let query = match v.scope.clone() {
                        Some(scope) => Query::ScopedPatch { root, scope },
                        None => Query::Patch { root },
                    };
                    self.gw.query(query, |app, r| {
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
                self.changes.listing.reread();
                self.changes_request_diff();
            }
            ChangesAction::Compare(compare) => self.changes.compare(compare),
            ChangesAction::LoadCommits => self.load_commits(),
            ChangesAction::Mark(keys, reviewed) => {
                let files = self.changes.view.mark_files(&keys, reviewed);
                self.save_marks(files, reviewed, None);
            }
            ChangesAction::MarkShown { reviewed, advance } => {
                match self.changes.view.mark_shown(reviewed, advance) {
                    Ok(Some((nr, files))) => self.save_marks(files, reviewed, Some(nr)),
                    Ok(None) => {}
                    Err(why) => self.toasts.info(&self.ctx, why),
                }
            }
            ChangesAction::ToggleReviewed => {
                let v = &mut self.changes.view;
                v.hide_reviewed = !v.hide_reviewed;
                v.marks_revision = v.marks_revision.wrapping_add(1);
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
            }
        }
    }

    /// Has the gateway save marks the view shows already. It refuses a file that is not what its
    /// diff on screen shows; the marks are then as they were. `shown` is the number of a mark of
    /// the shown file.
    fn save_marks(&mut self, files: Vec<MarkFile>, reviewed: bool, shown: Option<u64>) {
        let view = &self.changes.view;
        let Some(root) = view.root.clone().filter(|_| !files.is_empty()) else {
            return;
        };
        let mark = Mutation::MarkReviewed {
            root,
            scope: view.scope.clone(),
            files,
            reviewed,
        };
        self.gw.mutate(mark, move |app, r| {
            if let Some(nr) = shown {
                app.changes.view.marked(nr, r.is_ok());
                app.ctx.request_repaint();
            }
            if let Err(e) = r {
                app.toasts.error(&app.ctx, format!("Not marked: {e}"));
                app.changes.marks.reread();
                app.changes_request_diff();
            }
        });
    }

    /// Saves a comment of `root`'s review: a new one at `loc`, or the text of comment `id`. The
    /// outcome arrives in the returned slot; the gateway publishes the list itself.
    pub(super) fn save_comment(&mut self, root: &Path, edit: ReviewEdit) -> SaveSlot {
        let slot = SaveSlot::default();
        let done = Rc::clone(&slot);
        self.gw.mutate(
            Mutation::ReviewEdit {
                root: root.to_path_buf(),
                edit,
            },
            move |_, r| {
                *done.borrow_mut() = Some(r.map(|_| ()));
            },
        );
        slot
    }

    pub(super) fn remove_comments(&mut self, ids: Vec<u64>) {
        let Some(root) = self.changes.view.root.clone() else {
            return;
        };
        self.gw.mutate(
            Mutation::ReviewEdit {
                root,
                edit: ReviewEdit::Remove(ids),
            },
            |app, r| {
                if let Err(e) = r {
                    app.toasts
                        .error(&app.ctx, format!("The comment is still there: {e}"));
                }
            },
        );
    }

    fn review_ids(&self) -> Vec<u64> {
        self.changes.view.review.iter().map(|c| c.id).collect()
    }

    /// **Insert into omp** / **Send**: the gateway builds the prompt from the saved comments and
    /// queues it on the panel's tab. It removes them only when the controller reports the request
    /// delivered; every refusal (omp busy, a dialog open, draft declined, no bracketed paste)
    /// keeps them.
    fn hand_review(&mut self, send: bool) {
        let (Some(uid), Some(root)) = (self.changes.uid, self.changes.view.root.clone()) else {
            return;
        };
        let ids = self.review_ids();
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
        let n = ids.len();
        self.gw.mutate(
            Mutation::ReviewSend {
                target,
                root,
                ids,
                send,
            },
            move |app, result| match result {
                Ok(Done::Submitted(r)) if matches!(r.delivery, Delivery::Delivered) => {
                    app.review_delivered(n, send);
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
        let reply = if let Some(r) = plain {
            r
        } else {
            let (Some(root), ids) = (self.changes.view.root.clone(), self.review_ids()) else {
                return;
            };
            if ids.is_empty() {
                return;
            }
            ReviewReply::Saved { root, ids }
        };
        let done = match &reply {
            ReviewReply::Saved { ids, .. } => {
                format!("Returned {} to the agent", comments_text(ids.len()))
            }
            ReviewReply::Dismissed => "Dismissed the agent's review request".to_owned(),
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

    /// The controller delivered a review of `n` comments: they are in omp's hands now (delivered
    /// bytes, not proof that omp acted on them).
    fn review_delivered(&mut self, n: usize, send: bool) {
        let what = comments_text(n);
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
}

fn comments_text(n: usize) -> String {
    if n == 1 {
        "1 review comment".to_owned()
    } else {
        format!("{n} review comments")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::changes::{Change, Changes};
    use std::ffi::OsString;

    fn loaded(root: &str) -> ChangesUi {
        let mut ch = ChangesUi::default();
        assert!(ch.retarget(1, PathBuf::from(root)));
        ch.view.apply_listing(Some(Changes {
            root: PathBuf::from(root),
            branch: Some("main".into()),
            index: String::new(),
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
        ch.listing.seen = 7;
        let diff = ch.diff_generation;

        assert!(
            ch.retarget(1, PathBuf::from("/repo-b")),
            "same tab, new folder"
        );
        assert_eq!(ch.view.load, LoadState::Loading);
        assert!(ch.view.root.is_none() && ch.view.files.is_empty());
        assert!(ch.view.selected.is_none());
        assert_eq!(
            ch.listing.seen, 0,
            "the new folder's listing is read afresh"
        );
        assert!(ch.diff_generation > diff);
    }

    #[test]
    fn marks_are_asked_for_once_a_gateway_keeps_them() {
        let mut ch = loaded("/repo-a");
        assert!(ch.listing_topic().is_some() && ch.marks_topic().is_none());
        ch.view.can_mark = true;
        let of = |ch: &ChangesUi| match ch.marks_topic() {
            Some(Topic::Marks { dir, with }) => (dir, with),
            _ => panic!("no marks"),
        };
        assert_eq!(of(&ch), (PathBuf::from("/repo-a"), None));
        ch.compare(Compare::Branch);
        assert_eq!(of(&ch), ("/repo-a".into(), Some(CompareWith::Base)));
        // It stands for the next folder too.
        ch.retarget(1, "/repo-b".into());
        assert_eq!(of(&ch), ("/repo-b".into(), None));
    }

    #[test]
    fn the_same_target_changes_nothing() {
        let mut ch = loaded("/repo-a");
        ch.listing.seen = 4;
        assert!(!ch.retarget(1, PathBuf::from("/repo-a")));
        assert_eq!(ch.view.load, LoadState::Ready);
        assert_eq!(ch.listing.seen, 4);
        assert_eq!(ch.view.files.len(), 1);
    }

    #[test]
    fn a_folder_keeps_what_it_is_compared_with_while_another_tab_is_shown() {
        let mut ch = loaded("/repo-a");
        ch.view.select_path("a.txt");
        ch.compare(Compare::Branch);
        assert_eq!(ch.view.load, LoadState::Loading);
        assert!(ch.view.files.is_empty() && ch.view.root.is_some());
        assert!(ch.view.selected.is_some(), "the file is looked for again");
        assert!(matches!(
            ch.listing_topic(),
            Some(Topic::Compared {
                with: CompareWith::Base,
                ..
            })
        ));
        assert!(ch.retarget(2, PathBuf::from("/repo-b")));
        assert_eq!(ch.view.compare, Compare::Uncommitted);
        assert!(matches!(ch.listing_topic(), Some(Topic::Changes(_))));
        assert!(ch.retarget(1, PathBuf::from("/repo-a")));
        assert_eq!(ch.view.compare, Compare::Branch);
        // No base to compare with: the repository stays, another comparison can be picked.
        ch.view.root = Some("/repo-a".into());
        ch.take_listing(TopicValue::Compared(Some(Err("no base".into()))));
        assert_eq!(ch.view.load, LoadState::Failed("no base".into()));
        assert!(ch.view.root.is_some());
        ch.compare(Compare::Uncommitted);
        assert!(ch.compares.is_empty());
    }

    #[test]
    fn panel_shows_the_followed_worktree_over_omps_folder() {
        use deck_core::status::{GitFollow, GitFollowSource, SessionStatus};
        let tab = Path::new("/repo/stored");
        let live = SessionStatus {
            cwd: "/repo".into(),
            ..SessionStatus::default()
        };
        assert_eq!(git_folder(Some(&live), tab), PathBuf::from("/repo"));
        let followed = SessionStatus {
            git_follow: Some(GitFollow {
                dir: "/tmp/wt".into(),
                source: GitFollowSource::Commands,
            }),
            ..live
        };
        assert_eq!(git_folder(Some(&followed), tab), PathBuf::from("/tmp/wt"));
        assert_eq!(git_folder(None, tab), tab);
        assert_eq!(git_folder(Some(&SessionStatus::default()), tab), tab);
    }
}
