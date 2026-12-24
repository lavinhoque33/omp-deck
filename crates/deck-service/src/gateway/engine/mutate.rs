//! Journaled mutations: validation before the journal, admission (dedup, reused and expired
//! keys), execution over the real executors (inline, on the controllers, or on worker jobs with
//! progress, cancellation and the one-at-a-time backup lane) and the final outcome.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::deferred::{ResumePlan, resume_plan};
use super::lane::NOT_CANCELLABLE;
use super::relay_update;
use super::schedules::{ApplyPlan, Staged, check_app};
use super::sessions::{LaunchJob, Owner};
use super::{Engine, Fin, JobState, Msg, Sched, Sink, lock};
use crate::controller::{
    Command, Rejected, RequestKey, ServiceEpoch, SessionTarget, Submission, Submitted,
};
use crate::gateway::desktop;
use crate::gateway::go_back;
use crate::gateway::jobs::{self, JobCtx};
use crate::gateway::journal::Admission;
use crate::gateway::protocol::{
    Accepted, Answer, Done, GatewayError, LaneJob, LaneKind, LaneOrigin, LaunchSpec, Mutation,
    Outcome, Progress, Role, ServerEvent, SessionRole, Tool, UpdatePhase,
};
use crate::review::saved::{ReviewEdit, check_loc};
use crate::settings::{Field, SettingsError, Snapshot};
use deck_core::backup::Destination;
use deck_core::changes;
use deck_core::config::SessionView;
use deck_core::ctl::CtlCommand;

/// Progress events of one job are sent at most this often.
const PROGRESS_EVERY: Duration = Duration::from_millis(150);
pub(super) const DEVICE_NAVIGATE_JOB: &str = "device-navigate";

/// What finishing a job also does.
pub(super) enum Post {
    None,
    /// Rescan the sessions and poll the backends.
    Refresh,
    /// [`Post::Refresh`] after a pin write: clients re-read the pins.
    Pins,
    /// A device's fork/copy outcome waits until it names a resumable session.
    RefreshCreated,
    /// Recompute the changes of this repository (when followed).
    Changes(PathBuf),
    /// Release a rollback's session/repository reservations and reload checkpoint/git views.
    CheckpointRestore(PathBuf),
    /// Reload the destinations' records (sign-in, server, backups).
    Accounts,
    OmpAccounts(String),
    /// A model's limits may have changed: running sessions re-read them.
    Limits,
    /// The result is the app-update state after the job.
    AppView,
    /// A plugin change succeeded: reload this session's plugins once it is idle.
    ReloadPlugins(SessionTarget),
}

/// Throttled progress reports of a worker job (`key`), or of the running automatic project
/// folder (`None`).
pub(super) struct Reporter {
    tx: std::sync::mpsc::Sender<Msg>,
    key: Option<RequestKey>,
    last: Mutex<Option<Instant>>,
}

impl Reporter {
    pub(super) fn new(tx: std::sync::mpsc::Sender<Msg>, key: Option<RequestKey>) -> Reporter {
        Reporter {
            tx,
            key,
            last: Mutex::new(None),
        }
    }

    pub(super) fn report(&self, progress: Progress) {
        let now = Instant::now();
        {
            let mut last = lock(&self.last);
            let finished = progress.total.is_some_and(|t| progress.done >= t);
            if !finished && last.is_some_and(|t| now.saturating_duration_since(t) < PROGRESS_EVERY)
            {
                return;
            }
            *last = Some(now);
        }
        let fin = match &self.key {
            Some(key) => Fin::Progress {
                key: key.clone(),
                progress,
            },
            None => Sched::AutoProgress(progress).into(),
        };
        send(&self.tx, fin);
    }
}

pub(super) fn send(tx: &std::sync::mpsc::Sender<Msg>, fin: Fin) {
    let _ = tx.send(Msg::Fin(Box::new(fin)));
}

/// What a request job holding the backup lane does ([`Engine::lane_claim`]).
pub(super) struct LaneClaim {
    kind: LaneKind,
    label: String,
}

/// Mutations that hold the backup lane.
fn uses_lane(op: &Mutation) -> bool {
    matches!(
        op,
        Mutation::DriveLoginFinish(_)
            | Mutation::DriveSignOut
            | Mutation::Backup { .. }
            | Mutation::PrepareRestore(_)
            | Mutation::DeleteBackup(_)
            | Mutation::DeleteBackups(_)
            | Mutation::ApplyRestore(_)
            | Mutation::ServerConnect { .. }
            | Mutation::ServerForget
            | Mutation::ProjectBackup { .. }
            | Mutation::ProjectDeleteBackup(_)
            | Mutation::ProjectDeleteBackups(_)
            | Mutation::ProjectPrepareRestore { .. }
            | Mutation::ProjectApplyRestore { .. }
            | Mutation::BackupConnectOnDesktop
    )
}

impl Engine {
    fn is_device(&self, conn: u64) -> bool {
        self.conns
            .get(&conn)
            .is_some_and(|c| matches!(c.sink, Sink::Device(_)))
    }

    fn created_file_post(&self, conn: u64) -> Post {
        if self.is_device(conn) {
            Post::RefreshCreated
        } else {
            Post::Refresh
        }
    }

    /// `work`: the hash deciding "same work" for a repeated key (a device's request in device
    /// terms); `None` hashes `op`.
    pub(super) fn on_mutate(
        &mut self,
        conn: u64,
        id: u64,
        key: RequestKey,
        epoch: ServiceEpoch,
        op: Mutation,
        work: Option<String>,
    ) {
        let Some(c) = self.conns.get(&conn) else {
            return;
        };
        if c.is(Role::Supervisor) {
            self.reply(
                conn,
                id,
                Err(GatewayError::Refused(
                    "the supervisor cannot change anything".to_owned(),
                )),
            );
            return;
        }
        if key.client != c.client_id {
            self.reply(
                conn,
                id,
                Err(GatewayError::Refused(super::FOREIGN_KEY.to_owned())),
            );
            return;
        }
        if epoch != self.epoch {
            self.reply(
                conn,
                id,
                Err(GatewayError::StaleEpoch {
                    current: self.epoch,
                }),
            );
            return;
        }
        if matches!(
            op,
            Mutation::AgentToolDone { .. } | Mutation::AgentReviewReply { .. }
        ) && !c.is(Role::Gui)
        {
            self.reply(
                conn,
                id,
                Err(GatewayError::Refused(
                    "Only a GUI can answer an agent request".to_owned(),
                )),
            );
            return;
        }
        // A key seen before is answered from its record (duplicate, reused or expired) without
        // re-validating against state that changed since it was accepted.
        let known = !matches!(self.journal.lookup(&key), Ok(None));
        if !known {
            if let Some(m) = &self.barrier
                && !op.allowed_in_maintenance()
            {
                self.reply(conn, id, Err(GatewayError::Maintenance(m.clone())));
                return;
            }
            if let Some(e) = self.precheck(&key, &op) {
                self.reply(conn, id, Err(e));
                return;
            }
        }
        match self.journal.admit(&key, &op, work, self.epoch) {
            Err(e) => self.reply(
                conn,
                id,
                Err(GatewayError::Failed(format!(
                    "the journal could not record this: {e}"
                ))),
            ),
            Ok(Admission::Accepted) => self.execute(conn, id, key, op),
            Ok(other) => {
                let submitted = match &op {
                    Mutation::Submit { target, .. } => self
                        .sess
                        .find(&target.key)
                        .and_then(|i| self.sess.managed[i].ctl.request_by_key(&key))
                        .map(|r| Submitted {
                            id: r.id,
                            duplicate: true,
                        }),
                    _ => None,
                };
                self.answer_known(conn, id, key, other, submitted);
            }
        }
    }

    /// Answers a key the journal knew: its record (duplicate), or why it cannot be used.
    pub(super) fn answer_known(
        &mut self,
        conn: u64,
        id: u64,
        key: RequestKey,
        known: Admission,
        submitted: Option<Submitted>,
    ) {
        match known {
            Admission::Duplicate(Outcome::Rejected(r)) => {
                self.reply(conn, id, Err(GatewayError::Rejected(r)));
            }
            Admission::Duplicate(outcome) => {
                self.reply(
                    conn,
                    id,
                    Ok(Answer::Accepted(Accepted {
                        key: key.clone(),
                        duplicate: true,
                        submitted,
                    })),
                );
                if outcome.is_final() {
                    self.to_client(&key.client.clone(), &ServerEvent::Outcome { key, outcome });
                }
            }
            Admission::KeyReused => self.reply(conn, id, Err(GatewayError::KeyReused)),
            Admission::Expired => self.reply(conn, id, Err(GatewayError::Expired)),
            // Not a known key: never passed here.
            Admission::Accepted => {}
        }
    }

    /// Refusals decided before anything is journaled (a retry re-evaluates them).
    fn precheck(&self, key: &RequestKey, op: &Mutation) -> Option<GatewayError> {
        let refused = |s: &str| Some(GatewayError::Refused(s.to_owned()));
        if let Some(t) = op.target()
            && let Err(e) = self.check_target(t)
        {
            return Some(e);
        }
        if let Some(target) = op.target()
            && self.checkpoint_restore_busy(target)
        {
            return Some(GatewayError::Refused(
                "a checkpoint rollback is running for this session".to_owned(),
            ));
        }
        let managed = |t: &crate::controller::SessionTarget| {
            self.sess.find(&t.key).map(|i| &self.sess.managed[i])
        };
        if !matches!(
            op,
            Mutation::Stop(_) | Mutation::Kill(_) | Mutation::Restart { .. }
        ) && op
            .target()
            .and_then(managed)
            .is_some_and(|m| m.parking_in_flight())
        {
            return refused("omp is ending this session; try again once it did");
        }
        if uses_lane(op)
            && let Some(busy) = self.backup_lane.job()
        {
            return Some(GatewayError::Refused(format!(
                "Another backup job is running ({}); try again.",
                busy.label
            )));
        }
        if super::remote::is_mobile(op) {
            return self.mobile_precheck(op);
        }
        match op {
            Mutation::Launch(spec) if spec.argv.is_empty() => refused("there is nothing to run"),
            Mutation::CheckpointRestore {
                target, session, ..
            } => self.checkpoint_restore_refusal(target, session),
            Mutation::Close {
                target,
                kill_direct: false,
            } => match managed(target) {
                Some(m) if m.is_direct() && !m.exited() => {
                    refused("a direct program ends with its session: close it with kill")
                }
                _ => None,
            },
            Mutation::Answer { target, id, .. } => {
                match managed(target).and_then(|m| m.ctl.request(*id)) {
                    None => refused("no such request"),
                    Some(r)
                        if r.key.client != key.client
                            && self.worktree.owner(&r.key) != Some(key.client.as_str())
                            && self.defer.owner(&r.key) != Some(key.client.as_str()) =>
                    {
                        refused("only the client that sent the command can answer it")
                    }
                    Some(_) => None,
                }
            }
            Mutation::WorktreeNew { .. }
            | Mutation::WorktreeMoveSession { .. }
            | Mutation::WorktreeFinish { .. }
            | Mutation::WorktreeRetire { .. }
            | Mutation::WorktreeContinue { .. } => self.worktree_precheck(op),
            Mutation::ResumeHere {
                target,
                file,
                force,
            } => {
                if !file.is_absolute() {
                    return refused("a session file path must be absolute");
                }
                managed(target)
                    .filter(|m| {
                        resume_plan(m.ctl.activity(), m.ctl.is_busy(), *force) == ResumePlan::Refuse
                    })
                    .map(|_| GatewayError::Rejected(Rejected::Busy))
            }
            Mutation::SessionRename { title, .. } if title.trim().is_empty() => {
                refused("a session needs a title")
            }
            Mutation::Ctl {
                command: deck_core::ctl::CtlCommand::ParkIdle { .. },
                ..
            } => refused("only the gateway can park a detached session"),
            Mutation::Ctl {
                command: deck_core::ctl::CtlCommand::EditorDraft { .. },
                ..
            } => refused("editor drafts cannot be journaled"),
            Mutation::Ctl { target, .. } => match managed(target) {
                Some(m) if m.ctl_key.is_none() => refused("this session runs without live control"),
                _ => None,
            },
            Mutation::ForkAt { file, .. } => self
                .runs_without_ctl(file)
                .then_some(GatewayError::NoLiveControl),
            Mutation::ApplyRestore(h) | Mutation::DiscardRestore(h) => self
                .handles
                .restore_owner(*h)
                .filter(|o| *o != key.client)
                .and_then(|_| refused(jobs::NOT_YOUR_RESTORE)),
            Mutation::ProjectApplyRestore { handle: h, .. }
            | Mutation::ProjectDiscardRestore(h) => self
                .handles
                .project_restore_owner(*h)
                .filter(|o| *o != key.client)
                .and_then(|_| refused(jobs::NOT_YOUR_RESTORE)),
            Mutation::AnswerUi {
                target,
                request,
                answer,
            } => match managed(target) {
                None => None,
                Some(m) => match self.pending_ui(m, *request) {
                    Err(e) => Some(e),
                    Ok(None) => None,
                    Ok(Some(ui)) => crate::ui_answer::value_for(&ui, answer)
                        .err()
                        .map(|e| GatewayError::Refused(e.to_string())),
                },
            },
            Mutation::Review {
                comments, general, ..
            } => {
                if comments
                    .iter()
                    .any(|c| c.start == 0 || c.end < c.start || c.text.trim().is_empty())
                {
                    refused("each review comment needs text and a line range starting at 1")
                } else if comments.is_empty()
                    && general.as_deref().is_none_or(|g| g.trim().is_empty())
                {
                    refused("There are no review comments yet")
                } else {
                    None
                }
            }
            Mutation::ReviewSend { ids, .. } if ids.is_empty() => {
                refused("There are no review comments yet")
            }
            Mutation::ReviewEdit {
                edit: ReviewEdit::Add { loc: Some(loc), .. },
                ..
            } => check_loc(loc).err().and_then(refused),
            Mutation::MarkReviewed { files, .. } if files.is_empty() => {
                refused("There is no file to mark")
            }
            Mutation::BackupConnectOnDesktop
                if self.cfg.backup_destination != Destination::Drive =>
            {
                refused("set up the backup server in the desktop app (Settings, Backup)")
            }
            Mutation::BackupConnectOnDesktop if self.service.creds.is_none() => {
                refused("Google Drive is not available")
            }
            Mutation::OpenSessionLink { session, .. }
                if deck_core::links::session_link(session).is_none() =>
            {
                refused("not a session link")
            }
            Mutation::BackupConnectOnDesktop
            | Mutation::OpenOnDesktop { .. }
            | Mutation::OpenSessionLink { .. }
                if !self.desktop_reachable() =>
            {
                refused("needs desktop")
            }
            Mutation::Settings(edit)
                if edit.changes.iter().any(|s| s.field() == Field::GatewayMode) =>
            {
                refused("change the gateway mode with SetGatewayMode")
            }
            Mutation::WorktreeRemove {
                worktree,
                stop,
                moved,
                ..
            } => {
                for t in stop {
                    if let Err(e) = self.check_target(t) {
                        return Some(e);
                    }
                }
                // `moved` sessions are only exempted here, never acted on: their `/move` started
                // a new generation, so they are matched by session, not by exact target.
                self.sess
                    .managed
                    .iter()
                    .find(|m| {
                        let target = m.ctl.target();
                        !m.exited()
                            && m.current_cwd().starts_with(&worktree.path)
                            && !stop.iter().any(|t| t == target)
                            && !moved.iter().any(|t| t.key == target.key)
                    })
                    .map(|_| {
                        GatewayError::Refused(
                            "another session still runs in this worktree".to_owned(),
                        )
                    })
            }
            Mutation::RunTool(Tool::Update(_)) | Mutation::OmpUpdateCheck if self.omp.is_none() => {
                refused("omp was not found")
            }
            Mutation::OmpLogin { .. } => self.auth.login_refusal(self.omp.is_some()),
            Mutation::OmpLogout { .. } | Mutation::OmpAccountsRefresh if self.omp.is_none() => {
                refused("omp was not found")
            }
            Mutation::UsageRefresh | Mutation::UsageResetSpend { .. } if self.omp.is_none() => {
                refused("omp was not found")
            }
            Mutation::AppUpdateDownload | Mutation::AppUpdateInstall => {
                self.sched.download_refusal()
            }
            Mutation::AppUpdateApply => self.sched.apply_refusal(),
            Mutation::AppRollback => self.sched.rollback_refusal().or_else(|| {
                let opening = self
                    .agent_tools
                    .opening()
                    .then_some("An agent is opening a session");
                self.unfinished().or(opening).map(|what| {
                    GatewayError::Refused(format!("{what}. Try again when that is done."))
                })
            }),
            Mutation::RelayUpdate => self.sched.relay.refusal(self.sched.release_version()),
            // Only the client's own jobs; another client's keys are refused before any lookup.
            Mutation::CancelJob(k) if k.client != key.client => {
                Some(GatewayError::Refused(super::FOREIGN_KEY.to_owned()))
            }
            Mutation::CancelJob(k) => match self.jobs.get(k) {
                None => Some(GatewayError::NoSuchJob),
                Some(j) if j.cancel.is_none() => refused(NOT_CANCELLABLE),
                Some(_) => None,
            },
            Mutation::CancelBackupJob => self.backup_lane.cancel_refusal().and_then(refused),
            _ => None,
        }
    }

    // ---- job bookkeeping ----------------------------------------------------------------------

    pub(super) fn accepted(&self, conn: u64, id: u64, key: &RequestKey) {
        self.reply(
            conn,
            id,
            Ok(Answer::Accepted(Accepted {
                key: key.clone(),
                duplicate: false,
                submitted: None,
            })),
        );
    }

    /// Lists an accepted mutation as a running job (without a worker of its own).
    pub(super) fn track(&mut self, key: &RequestKey, label: &'static str, post: Post) {
        self.jobs.insert(
            key.clone(),
            JobState {
                label,
                progress: None,
                cancel: None,
                post,
            },
        );
        self.dirty.gateway = true;
    }

    /// Runs `f` on a worker as the job of `key`.
    pub(super) fn job<F>(
        &mut self,
        key: RequestKey,
        label: &'static str,
        lane: Option<LaneClaim>,
        cancellable: bool,
        post: Post,
        f: F,
    ) where
        F: FnOnce(&JobCtx, &AtomicBool, &(dyn Fn(Progress) + Sync)) -> Result<Done, GatewayError>
            + Send
            + 'static,
    {
        self.job_worker(
            key,
            label,
            lane,
            cancellable,
            post,
            move |key, ctx, cancel, progress| Fin::Mutation {
                key,
                result: f(ctx, cancel, progress).map(Box::new),
            },
        );
    }

    fn job_worker(
        &mut self,
        key: RequestKey,
        label: &'static str,
        lane: Option<LaneClaim>,
        cancellable: bool,
        post: Post,
        f: impl FnOnce(RequestKey, &JobCtx, &AtomicBool, &(dyn Fn(Progress) + Sync)) -> Fin
        + Send
        + 'static,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(claim) = lane {
            let origin = self.lane_origin(&key.client);
            self.claim_lane(
                LaneJob {
                    label: claim.label,
                    kind: claim.kind,
                    origin,
                    started_unix_ms: crate::gateway::unix_ms(),
                    progress: None,
                    pass: None,
                    cancellable,
                    cancelling: false,
                },
                cancel.clone(),
                Some(key.clone()),
            );
        }
        self.jobs.insert(
            key.clone(),
            JobState {
                label,
                progress: None,
                cancel: cancellable.then(|| cancel.clone()),
                post,
            },
        );
        self.dirty.gateway = true;
        let ctx = self.job_ctx();
        let tx = self.tx.clone();
        self.spawn_worker(label, move || {
            let reporter = Reporter::new(tx, Some(key.clone()));
            f(key, &ctx, &cancel, &|p| reporter.report(p))
        });
    }

    /// Records the final outcome and tells the client's links.
    pub(super) fn finish_journal(&mut self, key: &RequestKey, outcome: Outcome) {
        self.journal.finish(key, outcome.clone());
        self.to_client(
            &key.client,
            &ServerEvent::Outcome {
                key: key.clone(),
                outcome,
            },
        );
    }

    /// [`Engine::job_finished`] with a failure.
    pub(super) fn job_failed(&mut self, key: RequestKey, e: GatewayError) {
        self.job_finished(key, Err::<Box<Done>, _>(e));
    }

    pub(super) fn job_finished(
        &mut self,
        key: RequestKey,
        result: Result<impl Into<Box<Done>>, GatewayError>,
    ) {
        // A model change that ended another way than through its reply (the session closed).
        self.defer.model_changes.remove(&key);
        self.defer.steers.remove(&key);
        self.defer.checked.remove(&key);

        let mut result = result.map(Into::into);
        if let Some(state) = self.jobs.get_mut(&key)
            && matches!(state.post, Post::RefreshCreated)
        {
            state.post = Post::Refresh;
            if let Ok(done) = &mut result
                && let Done::Path(path) = &mut **done
            {
                let path = std::mem::take(path);
                state.post = Post::None;
                self.sessions_watch.refresh_now();
                self.running.poke();
                self.await_created_file(key, path);
                return;
            }
        }
        let mut cancelled = false;
        let state = self.jobs.remove(&key);
        if let Some(s) = state {
            if self.backup_lane.release(Some(&key)) {
                self.dirty.backup = true;
            }
            cancelled = s.cancel.is_some_and(|c| c.load(Ordering::Relaxed));
            match s.post {
                Post::None => {}
                Post::Refresh | Post::RefreshCreated => {
                    self.sessions_watch.refresh_now();
                    self.running.poke();
                }
                Post::Pins => {
                    self.sessions_watch.refresh_now();
                    self.running.poke();
                    // Even a failure may have written: omp replaces the file before it answers.
                    self.bookmarks.revision += 1;
                }
                Post::Changes(root) => self.refresh_changes(&root),
                Post::CheckpointRestore(session) => self.finish_checkpoint_restore(&key, &session),
                Post::Accounts => self.load_accounts(),
                Post::OmpAccounts(store) => {
                    self.load_omp_accounts();
                    if result.is_ok() {
                        self.omp_auth_changed(&store);
                    }
                }
                Post::Limits => {
                    if result.is_ok() {
                        self.broadcast_ctl(CtlCommand::RefreshLimits);
                    }
                }
                Post::AppView => {
                    if let Ok(done) = &mut result {
                        **done = Done::AppUpdate(self.sched.app_view());
                    }
                    self.dirty.app = true;
                }
                Post::ReloadPlugins(target) => {
                    if result.is_ok() {
                        self.queue_reload(&target, &key.client);
                    }
                }
            }
        }
        let outcome = match result {
            Ok(done) => Outcome::Done(done),
            Err(GatewayError::Cancelled) => Outcome::Cancelled,
            Err(_) if cancelled => Outcome::Cancelled,
            Err(GatewayError::Rejected(r)) => Outcome::Rejected(r),
            Err(e) => Outcome::Failed(e.to_string()),
        };
        self.finish_journal(&key, outcome);
        self.dirty.gateway = true;
    }

    pub(super) fn job_progress(&mut self, key: RequestKey, progress: Progress) {
        let Some(j) = self.jobs.get_mut(&key) else {
            return;
        };
        j.progress = Some(progress.clone());
        if self.backup_lane.progress(Some(&key), progress.clone()) {
            self.dirty.backup = true;
        }
        if matches!(j.post, Post::AppView) {
            self.sched.download_progress(&progress);
            self.dirty.app = true;
        }
        self.dirty.gateway = true;
        self.to_client(
            &key.client.clone(),
            &ServerEvent::Progress { key, progress },
        );
    }

    /// The same journaled job switches from a cancellable download to a non-cancellable apply.
    pub(super) fn continue_app_install(&mut self, key: RequestKey, result: Result<Staged, String>) {
        let cancelled = self
            .jobs
            .get_mut(&key)
            .and_then(|job| job.cancel.take())
            .is_some_and(|cancel| cancel.load(Ordering::Relaxed));
        if cancelled {
            if let Ok(staged) = result {
                let _ = std::fs::remove_dir_all(staged.dir);
            }
            self.on_schedule_fin(Sched::AppDownloaded(Err(
                deck_core::selfupdate::UpdateError::Cancelled.to_string(),
            )));
            self.job_failed(key, GatewayError::Cancelled);
            return;
        }
        match result {
            Ok(staged) => {
                if let Some(plan) = self.sched.install_plan(staged) {
                    self.dirty.gateway = true;
                    self.dirty.app = true;
                    self.spawn_app_apply(key, plan);
                } else {
                    self.job_failed(
                        key,
                        GatewayError::Failed(
                            "the downloaded update is no longer available".to_owned(),
                        ),
                    );
                }
            }
            Err(error) => {
                self.on_schedule_fin(Sched::AppDownloaded(Err(error.clone())));
                self.job_failed(key, GatewayError::Failed(error));
            }
        }
    }

    fn spawn_app_apply(&self, key: RequestKey, plan: ApplyPlan) {
        let tx = self.tx.clone();
        let flags = go_back::profile_flags(&self.profile);
        self.spawn_worker("app-update-apply", move || {
            let result = deck_core::selfupdate::previous::install(
                &plan.kind,
                &plan.file,
                &plan.version,
                &flags,
            );
            // A failed apply (including a manual command naming the file) keeps the download.
            let installed = if result.is_ok() {
                let _ = std::fs::remove_dir_all(plan.dir);
                &plan.version
            } else {
                &plan.installed
            };
            let kept = go_back::kept_version(&plan.kind, installed);
            let (result, outcome) = install_outcome(result);
            send(&tx, Sched::AppApplied { result, kept }.into());
            Fin::Mutation {
                key,
                result: outcome,
            }
        });
    }

    // ---- backup lane ----------------------------------------------------------------------

    /// Puts `job` on the backup lane (free: lane jobs are prechecked against it).
    pub(super) fn claim_lane(
        &mut self,
        job: LaneJob,
        cancel: Arc<AtomicBool>,
        key: Option<RequestKey>,
    ) {
        self.backup_lane.claim(job, cancel, key);
        self.dirty.backup = true;
    }

    /// Who started a request job of `client`.
    fn lane_origin(&self, client: &str) -> LaneOrigin {
        if !super::remote::is_device_id(client) {
            return LaneOrigin::Desktop;
        }
        let name = self
            .mobile
            .registry()
            .and_then(|r| r.get(client))
            .map_or_else(|| "Paired device".to_owned(), |d| d.name.clone());
        LaneOrigin::Device(name)
    }

    /// What lane mutation `op` does (`None`: it does not use the lane).
    fn lane_claim(&self, op: &Mutation) -> Option<LaneClaim> {
        let home = |p: &std::path::Path| deck_core::sessions::abbreviate_home(p);
        let deleting = |count: usize| match count {
            1 => "Deleting a backup".to_owned(),
            n => format!("Deleting {n} backups"),
        };
        let (kind, label) = match op {
            Mutation::DriveLoginFinish(_) => {
                (LaneKind::Account, "Signing in to Google Drive".to_owned())
            }
            Mutation::DriveSignOut => (LaneKind::Account, "Signing out of Google Drive".to_owned()),
            Mutation::BackupConnectOnDesktop => (
                LaneKind::Account,
                "Connecting Google Drive on the desktop".to_owned(),
            ),
            Mutation::ServerConnect { .. } => (
                LaneKind::Account,
                "Connecting to the backup server".to_owned(),
            ),
            Mutation::ServerForget => {
                (LaneKind::Account, "Forgetting the backup server".to_owned())
            }
            Mutation::Backup { .. } => (LaneKind::ConfigBackup, "Backing up settings".to_owned()),
            Mutation::PrepareRestore(_) => (
                LaneKind::ConfigRestore,
                "Preparing settings restore".to_owned(),
            ),
            Mutation::ApplyRestore(_) => (LaneKind::ConfigRestore, "Restoring settings".to_owned()),
            Mutation::DeleteBackup(_) => (LaneKind::ConfigDelete { count: 1 }, deleting(1)),
            Mutation::DeleteBackups(v) => {
                (LaneKind::ConfigDelete { count: v.len() }, deleting(v.len()))
            }
            Mutation::ProjectDeleteBackup(_) => (LaneKind::ProjectDelete { count: 1 }, deleting(1)),
            Mutation::ProjectDeleteBackups(v) => (
                LaneKind::ProjectDelete { count: v.len() },
                deleting(v.len()),
            ),
            Mutation::ProjectBackup { project, .. } => (
                LaneKind::ProjectBackup {
                    project: project.clone(),
                },
                format!("Backing up {}", home(project)),
            ),
            Mutation::ProjectPrepareRestore { target, .. } => (
                LaneKind::ProjectRestore {
                    target: target.clone(),
                },
                format!("Preparing restore into {}", home(target)),
            ),
            Mutation::ProjectApplyRestore { handle, .. } => {
                match self.handles.project_restore_target(*handle) {
                    Some(target) => {
                        let label = format!("Restoring into {}", home(&target));
                        (LaneKind::ProjectRestore { target }, label)
                    }
                    // Gone: the job answers that itself.
                    None => (
                        LaneKind::ProjectRestore {
                            target: PathBuf::new(),
                        },
                        "Restoring a project".to_owned(),
                    ),
                }
            }
            _ => return None,
        };
        Some(LaneClaim { kind, label })
    }

    /// A settings edit is committed (or refused) before its mutation is answered: a CAS
    /// conflict or I/O failure is the reply itself.
    pub(super) fn settings_finished(
        &mut self,
        conn: u64,
        id: u64,
        key: RequestKey,
        result: Result<Snapshot, SettingsError>,
    ) {
        self.jobs.remove(&key);
        self.dirty.gateway = true;
        match result {
            Ok(snap) => {
                self.accepted(conn, id, &key);
                self.refresh_settings();
                self.finish_journal(&key, Outcome::Done(Box::new(Done::Settings(snap))));
            }
            Err(e) => {
                self.journal.finish(&key, Outcome::Failed(e.to_string()));
                self.reply(conn, id, Err(GatewayError::Settings(e)));
            }
        }
    }

    // ---- execution ----------------------------------------------------------------------------

    fn execute(&mut self, conn: u64, id: u64, key: RequestKey, op: Mutation) {
        // Targets were validated before admission; the controller still exists (nothing ran
        // in between on this thread).
        let index = op.target().and_then(|t| self.sess.find(&t.key));
        let lane = self.lane_claim(&op);
        match op {
            Mutation::CheckpointRestore {
                target,
                session,
                seq,
            } => {
                self.accepted(conn, id, &key);
                let preview = self.device_conn(conn).map(|d| d.reviewed_tree.clone());
                self.begin_checkpoint_restore(key, target, session, seq, preview);
            }
            Mutation::Launch(spec) => {
                self.track(&key, "launch", Post::None);
                self.accepted(conn, id, &key);
                // A device's folder is checked again where the launch is prepared.
                let confine = self.confine_for(&key.client);
                self.sess.queue(LaunchJob {
                    spec,
                    key: Some(key),
                    exact: false,
                    owner: Owner::Snapshot,
                    restore: false,
                    tool: None,
                    confine,
                    agent_child: None,
                });
                self.pump_launches();
            }
            Mutation::Restart { view, .. } => {
                let Some(i) = index else {
                    return self.vanished(conn, id, key);
                };
                self.track(&key, "restart", Post::Refresh);
                self.accepted(conn, id, &key);
                self.begin_restart(i, key, view);
            }
            Mutation::RestartIdle(_) => {
                let Some(i) = index else {
                    return self.vanished(conn, id, key);
                };
                self.track(&key, "restart-idle", Post::Refresh);
                self.accepted(conn, id, &key);
                self.begin_restart_idle(i, key);
            }
            Mutation::Stop(_) => {
                let Some(i) = index else {
                    return self.vanished(conn, id, key);
                };
                self.track(&key, "stop", Post::Refresh);
                self.accepted(conn, id, &key);
                self.stop_session(i, key);
            }
            Mutation::Kill(_) => {
                let Some(i) = index else {
                    return self.vanished(conn, id, key);
                };
                self.track(&key, "kill", Post::Refresh);
                self.accepted(conn, id, &key);
                self.kill_session(i, Some(key));
            }
            Mutation::KillNames { names, wait } => {
                // Only the named backend sessions; a controller of one sees its terminal end,
                // exactly as after `Kill`.
                self.accepted(conn, id, &key);
                self.mark_stopped(&names);
                self.job(
                    key,
                    "kill-names",
                    None,
                    false,
                    Post::Refresh,
                    move |ctx, _, _| jobs::kill_names(&ctx.backends, &names, wait),
                );
            }
            Mutation::Close { kill_direct, .. } => {
                let Some(i) = index else {
                    return self.vanished(conn, id, key);
                };
                self.track(&key, "close", Post::None);
                self.accepted(conn, id, &key);
                self.begin_close(i, key, kill_direct);
            }
            Mutation::Submit { target, command } => {
                let Some(i) = index else {
                    return self.vanished(conn, id, key);
                };
                if self.try_model_ctl(conn, id, &key, i, &target, &command)
                    || self.try_steer_ctl(conn, id, &key, i, &target, &command)
                    || self.try_secret_check(conn, id, &key, i, &target, &command)
                {
                    return;
                }
                self.submit_now(conn, id, key, i, target, command);
            }
            Mutation::Answer {
                target,
                id: rid,
                clear,
            } => {
                let Some(i) = index else {
                    return self.vanished(conn, id, key);
                };
                let applied = self.sess.managed[i].ctl.answer(&target, rid, clear);
                self.dirty.controllers = true;
                self.accepted(conn, id, &key);
                self.finish_journal(&key, Outcome::Done(Box::new(Done::Answered(applied))));
                self.waker.now();
            }
            Mutation::SetSessionPath { path, .. } => {
                let Some(i) = index else {
                    return self.vanished(conn, id, key);
                };
                self.accepted(conn, id, &key);
                let view = self.sess.managed[i].view;
                let target = self.set_session_path(i, path);
                self.finish_journal(&key, Outcome::Done(Box::new(Done::Session(target, view))));
            }
            Mutation::ForkAt { file, entry_id } => {
                let running = self.ctl_holder(&file);
                self.accepted(conn, id, &key);
                let post = self.created_file_post(conn);
                self.job(key, "fork", None, false, post, move |ctx, _, _| {
                    jobs::fork_at(ctx, &file, &entry_id, running.as_deref())
                });
            }
            Mutation::Copy { file, dest_cwd } => {
                self.accepted(conn, id, &key);
                let post = self.created_file_post(conn);
                self.job(key, "copy", None, false, post, move |ctx, _, _| {
                    jobs::copy_session(ctx, &file, &dest_cwd)
                });
            }
            Mutation::Move {
                file,
                dest_cwd,
                stop,
            } => {
                self.accepted(conn, id, &key);
                self.mark_stopped(&stop);
                self.job(key, "move", None, false, Post::Refresh, move |ctx, _, _| {
                    jobs::move_session(ctx, &file, &dest_cwd, &stop)
                });
            }
            Mutation::Delete { targets, stop } => {
                self.accepted(conn, id, &key);
                self.mark_stopped(&stop);
                self.job(
                    key,
                    "delete",
                    None,
                    false,
                    Post::Refresh,
                    move |ctx, _, _| jobs::delete_sessions(ctx, &targets, &stop),
                );
            }
            Mutation::ExportHtml { file, dest } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "export-html",
                    None,
                    false,
                    Post::None,
                    move |ctx, _, _| jobs::export_html(ctx, &file, &dest),
                );
            }
            Mutation::Ctl { command, .. } => {
                let Some(i) = index else {
                    return self.vanished(conn, id, key);
                };
                let label = if matches!(&command, deck_core::ctl::CtlCommand::Navigate { .. })
                    && self.is_device(conn)
                {
                    DEVICE_NAVIGATE_JOB
                } else {
                    "ctl"
                };
                self.track(&key, label, Post::None);
                self.accepted(conn, id, &key);
                self.queue_ctl(i, key, command);
            }
            Mutation::Stage { root, files } => {
                self.accepted(conn, id, &key);
                let post = Post::Changes(root.clone());
                self.job(key, "git-stage", None, false, post, move |_, _, _| {
                    jobs::stage(&root, &files)
                });
            }
            Mutation::Unstage { root, files } => {
                self.accepted(conn, id, &key);
                let post = Post::Changes(root.clone());
                self.job(key, "git-unstage", None, false, post, move |_, _, _| {
                    jobs::unstage(&root, &files)
                });
            }
            Mutation::Discard { root, files } => {
                self.accepted(conn, id, &key);
                let post = Post::Changes(root.clone());
                self.job(key, "git-discard", None, false, post, move |_, _, _| {
                    jobs::discard(&root, &files)
                });
            }
            Mutation::DeleteUntracked { root, files } => {
                self.accepted(conn, id, &key);
                let post = Post::Changes(root.clone());
                self.job(
                    key,
                    "git-delete-untracked",
                    None,
                    false,
                    post,
                    move |_, _, _| jobs::delete_untracked(&root, &files),
                );
            }
            Mutation::MoveLines {
                root,
                file,
                side,
                seen,
                picked,
            } => {
                self.accepted(conn, id, &key);
                let post = Post::Changes(root.clone());
                self.job(key, "git-move-lines", None, false, post, move |_, _, _| {
                    changes::move_lines(&root, &file, side, &seen, &picked)
                        .map(|()| Done::Unit)
                        .map_err(jobs::failed)
                });
            }
            Mutation::Commit {
                root,
                message,
                index,
            } => {
                self.accepted(conn, id, &key);
                let post = Post::Changes(root.clone());
                self.job(key, "git-commit", None, false, post, move |_, _, _| {
                    changes::commit(&root, &message, &index)
                        .map(Done::Committed)
                        .map_err(jobs::failed)
                });
            }
            Mutation::WorktreeCreate {
                repo,
                branch,
                base_ref,
                dest,
            } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "worktree-create",
                    None,
                    false,
                    Post::None,
                    move |ctx, _, _| jobs::worktree_create(ctx, &repo, &branch, &base_ref, &dest),
                );
            }
            Mutation::WorktreeRemove {
                worktree,
                base,
                how,
                stop,
                moved: _,
            } => {
                // Backend sessions are killed by the job; direct programs end here.
                let mut names = Vec::new();
                for t in &stop {
                    if let Some(i) = self.sess.find(&t.key) {
                        let m = &mut self.sess.managed[i];
                        match &m.mux_name {
                            Some(n) if m.mux.is_some() => names.push(n.clone()),
                            _ => m.ctl.terminal_mut().kill(),
                        }
                    }
                }
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "worktree-remove",
                    None,
                    false,
                    Post::Refresh,
                    move |ctx, _, _| jobs::worktree_remove(ctx, &worktree, &base, how, &names),
                );
            }
            Mutation::WorktreeAddExisting { repo, branch, dest } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "worktree-add-existing",
                    None,
                    false,
                    Post::None,
                    move |ctx, _, _| jobs::worktree_add_existing(ctx, &repo, &branch, &dest),
                );
            }
            Mutation::SwitchBranch { dir, branch } => {
                self.accepted(conn, id, &key);
                let reviewed = self.device_conn(conn).map(|d| d.reviewed_branch.clone());
                self.job(
                    key,
                    "git-switch",
                    None,
                    false,
                    Post::None,
                    move |_, _, _| {
                        if let Some(expected) = reviewed {
                            let (current, branches) = deck_core::worktree::local_branches(&dir)
                                .map_err(|e| GatewayError::Failed(e.to_string()))?;
                            if expected != current
                                || !branches.contains(&branch)
                                || current.as_ref() == Some(&branch)
                            {
                                return Err(GatewayError::Refused(
                                    "Branch list changed. Choose a branch again.".into(),
                                ));
                            }
                        }
                        jobs::switch_branch(&dir, &branch)
                    },
                );
            }
            Mutation::RelocateSessions { files, dest } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "relocate-sessions",
                    None,
                    false,
                    Post::Refresh,
                    move |ctx, _, _| jobs::relocate_sessions(ctx, &files, &dest),
                );
            }
            Mutation::OmpSet {
                key: setting,
                value,
            } => {
                self.accepted(conn, id, &key);
                self.job(key, "omp-set", None, false, Post::None, move |ctx, _, _| {
                    jobs::omp_set(ctx, &setting, &value)
                });
            }
            Mutation::OmpReset { key: setting } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "omp-reset",
                    None,
                    false,
                    Post::None,
                    move |ctx, _, _| jobs::omp_reset(ctx, &setting),
                );
            }
            Mutation::ModelLimit {
                provider,
                id: model,
                change,
            } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "model-limit",
                    None,
                    false,
                    Post::Limits,
                    move |ctx, _, _| jobs::model_limit(ctx, &provider, &model, &change),
                );
            }
            Mutation::AccountPolicies { provider, policies } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "account-policies",
                    None,
                    false,
                    Post::None,
                    move |ctx, _, _| jobs::account_policies(ctx, &provider, &policies),
                );
            }
            Mutation::PreferAccount {
                provider,
                account,
                project,
            } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "prefer-account",
                    None,
                    false,
                    Post::None,
                    move |ctx, _, _| {
                        jobs::prefer_account(ctx, &provider, &account, project.as_deref())
                    },
                );
            }
            Mutation::AgentEdit {
                path,
                revision,
                edit,
            } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "agent-edit",
                    None,
                    false,
                    Post::None,
                    move |ctx, _, _| jobs::agent_edit(ctx, &path, &revision, &edit),
                );
            }
            Mutation::AgentCreate { dir, agent } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "agent-create",
                    None,
                    false,
                    Post::None,
                    move |ctx, _, _| jobs::agent_create(ctx, &dir, &agent),
                );
            }
            Mutation::AgentCustomize { dir, name } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "agent-customize",
                    None,
                    false,
                    Post::None,
                    move |ctx, _, _| jobs::agent_customize(ctx, &dir, &name),
                );
            }
            Mutation::AgentDelete { path, revision } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "agent-delete",
                    None,
                    false,
                    Post::None,
                    move |ctx, _, _| jobs::agent_delete(ctx, &path, &revision),
                );
            }
            Mutation::RunTool(tool) => {
                let (argv, label) = match &tool {
                    Tool::Update(kind) => (deck_core::omp::update_argv(*kind), "omp update"),
                    Tool::Install => (deck_core::omp::install_argv(), "Install omp"),
                };
                self.track(&key, "run-tool", Post::None);
                self.accepted(conn, id, &key);
                self.sess.queue(LaunchJob {
                    spec: LaunchSpec {
                        agent_child: false,
                        mux_name: None,
                        cwd: deck_core::platform::home_or_root(),
                        session_path: None,
                        label: label.to_owned(),
                        argv,
                        role: SessionRole::Tool,
                        copy_of: None,
                        view: SessionView::Terminal,
                    },
                    key: Some(key),
                    exact: false,
                    owner: Owner::Snapshot,
                    restore: false,
                    tool: Some(tool),
                    confine: None,
                    agent_child: None,
                });
                self.pump_launches();
            }
            Mutation::Settings(edit) => {
                // Answered once committed (see `settings_finished`).
                self.track(&key, "settings", Post::None);
                let settings = self.settings.clone();
                self.spawn_worker("settings", move || Fin::Settings {
                    result: settings.submit(edit).wait(),
                    conn,
                    id,
                    key,
                });
            }
            Mutation::SetGatewayMode(mode) => {
                self.track(&key, "gateway-mode", Post::None);
                self.accepted(conn, id, &key);
                self.mode_queue.push_back((key, mode));
                self.pump_mode();
            }
            op @ (Mutation::RelaySet { .. }
            | Mutation::RelayClear
            | Mutation::RelayReconnect
            | Mutation::PairingBegin
            | Mutation::PairingCancel
            | Mutation::PairingApprove { .. }
            | Mutation::PairingDeny { .. }
            | Mutation::DeviceRevoke { .. }
            | Mutation::DeviceRename { .. }
            | Mutation::DeviceSetPermissions { .. }) => {
                self.accepted(conn, id, &key);
                let outcome = match self.mobile_execute(op) {
                    Ok(done) => Outcome::Done(Box::new(done)),
                    Err(e) => Outcome::Failed(e.to_string()),
                };
                self.finish_journal(&key, outcome);
            }
            Mutation::DriveLoginBegin => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "drive-login",
                    None,
                    false,
                    Post::None,
                    move |ctx, _, _| jobs::drive_login_begin(ctx),
                );
            }
            Mutation::DriveLoginFinish(handle) => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "drive-login-finish",
                    lane,
                    false,
                    Post::Accounts,
                    move |ctx, _, _| jobs::drive_login_finish(ctx, handle),
                );
            }
            Mutation::DriveLoginCancel(handle) => {
                let ok = self.handles.cancel_login(handle);
                self.accepted(conn, id, &key);
                self.inline_result(key, ok, "that sign-in is gone");
            }
            Mutation::DriveSignOut => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "drive-sign-out",
                    lane,
                    false,
                    Post::Accounts,
                    move |ctx, _, _| jobs::drive_sign_out(ctx),
                );
            }
            Mutation::Backup { force } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "backup",
                    lane,
                    false,
                    Post::Accounts,
                    move |ctx, _, _| jobs::backup(ctx, force),
                );
            }
            Mutation::PrepareRestore(file) => {
                let client = key.client.clone();
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "prepare-restore",
                    lane,
                    false,
                    Post::None,
                    move |ctx, _, _| jobs::prepare_restore(ctx, &client, &file),
                );
            }
            Mutation::ApplyRestore(handle) => {
                let client = key.client.clone();
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "restore",
                    lane,
                    false,
                    Post::Refresh,
                    move |ctx, _, _| jobs::apply_restore(ctx, &client, handle),
                );
            }
            Mutation::DeleteBackup(file) => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "delete-backup",
                    lane,
                    false,
                    Post::Accounts,
                    move |ctx, _, _| jobs::delete_backup(ctx, &file),
                );
            }
            Mutation::DeleteBackups(files) => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "delete-backups",
                    lane,
                    false,
                    Post::Accounts,
                    move |ctx, _, _| jobs::delete_backups(ctx, &files),
                );
            }
            Mutation::DiscardRestore(handle) => {
                let ok = self.handles.discard_restore(handle, &key.client);
                self.accepted(conn, id, &key);
                self.inline_result(key, ok, "that restore is gone");
            }
            Mutation::ServerConnect {
                config,
                keep_secret,
            } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "server-connect",
                    lane,
                    false,
                    Post::Accounts,
                    move |ctx, _, _| jobs::server_connect(ctx, config, keep_secret),
                );
            }
            Mutation::ServerForget => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "server-forget",
                    lane,
                    false,
                    Post::Accounts,
                    move |ctx, _, _| jobs::server_forget(ctx),
                );
            }
            Mutation::ProjectBackup {
                project,
                parts,
                excluded,
                force,
            } => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "project-backup",
                    lane,
                    true,
                    Post::None,
                    move |ctx, cancel, progress| {
                        jobs::project_backup(
                            ctx, &project, parts, &excluded, force, cancel, progress,
                        )
                    },
                );
            }
            Mutation::ProjectDeleteBackup(backup) => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "project-delete-backup",
                    lane,
                    false,
                    Post::None,
                    move |ctx, _, _| jobs::project_delete_backup(ctx, &backup),
                );
            }
            Mutation::ProjectDeleteBackups(backups) => {
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "project-delete-backups",
                    lane,
                    false,
                    Post::None,
                    move |ctx, _, _| jobs::project_delete_backups(ctx, &backups),
                );
            }
            Mutation::ProjectPrepareRestore {
                backup,
                target,
                parts,
            } => {
                let client = key.client.clone();
                // A device's folder is checked again on the worker that reads it.
                let confine = self.confine_for(&client);
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "project-prepare-restore",
                    lane,
                    true,
                    Post::None,
                    move |ctx, cancel, progress| {
                        let target = match &confine {
                            Some(c) => c.admit(&target)?,
                            None => target,
                        };
                        jobs::project_prepare_restore(
                            ctx, &backup, &client, &target, parts, cancel, progress,
                        )
                    },
                );
            }
            Mutation::ProjectApplyRestore {
                handle,
                conflicts,
                excluded,
                ..
            } => {
                // The sessions running the local copies the restore overwrites: backend ones
                // are killed by the job, direct programs end here.
                let stop = self.restore_stop_list(handle, &conflicts, &excluded);
                let client = key.client.clone();
                // A device's target is checked again on the worker that writes it.
                let confine = self.confine_for(&client);
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "project-restore",
                    lane,
                    true,
                    Post::Refresh,
                    move |ctx, cancel, progress| {
                        if let Some(c) = &confine {
                            jobs::admit_restore_target(ctx, &client, handle, c)?;
                        }
                        jobs::project_apply_restore(
                            ctx,
                            &client,
                            handle,
                            &jobs::RestoreChoices {
                                conflicts: &conflicts,
                                excluded: &excluded,
                                stop: &stop,
                            },
                            cancel,
                            progress,
                        )
                    },
                );
            }
            Mutation::ProjectDiscardRestore(handle) => {
                let ok = self.handles.discard_project_restore(handle, &key.client);
                self.accepted(conn, id, &key);
                self.inline_result(key, ok, "that restore is gone");
            }
            Mutation::AppUpdateCheck => {
                let probe = self.start_app_check();
                self.accepted(conn, id, &key);
                let tx = self.tx.clone();
                self.job(
                    key,
                    "app-update-check",
                    None,
                    false,
                    Post::AppView,
                    move |_, _, _| {
                        let fin = check_app(probe);
                        let out = match &fin {
                            Sched::AppChecked {
                                app: Err(error), ..
                            } => Err(GatewayError::Failed(error.clone())),
                            _ => Ok(Done::Unit),
                        };
                        send(&tx, fin.into());
                        out
                    },
                );
            }
            op @ (Mutation::AppUpdateDownload | Mutation::AppUpdateInstall) => {
                let Some((release, asset)) = self.sched.download_plan() else {
                    // Validated before admission; nothing ran in between.
                    return self.vanished(conn, id, key);
                };
                let install = matches!(op, Mutation::AppUpdateInstall);
                self.sched.begin_download();
                self.dirty.app = true;
                self.accepted(conn, id, &key);
                let tx = self.tx.clone();
                self.job_worker(
                    key,
                    op.label(),
                    None,
                    true,
                    Post::AppView,
                    move |key, _, cancel, progress| {
                        let result = download(release, &asset, cancel, progress);
                        if install {
                            Sched::AppInstallDownloaded { key, result }.into()
                        } else {
                            let outcome = result
                                .as_ref()
                                .map(|_| Box::new(Done::Unit))
                                .map_err(|error| GatewayError::Failed(error.clone()));
                            send(&tx, Sched::AppDownloaded(result).into());
                            Fin::Mutation {
                                key,
                                result: outcome,
                            }
                        }
                    },
                );
            }
            Mutation::AppUpdateApply => {
                let Some(plan) = self.sched.apply_plan() else {
                    return self.vanished(conn, id, key);
                };
                self.accepted(conn, id, &key);
                self.dirty.app = true;
                self.track(&key, "app-update-apply", Post::AppView);
                self.spawn_app_apply(key, plan);
            }
            Mutation::AppRollback => {
                let Some((kind, installed)) = self.sched.begin_rollback() else {
                    return self.vanished(conn, id, key);
                };
                self.accepted(conn, id, &key);
                // The older release is asked what it can work with, and it takes over in the
                // state it saw: nothing new starts from here until it did or this failed.
                self.hold_new_work();
                self.dirty.app = true;
                let tx = self.tx.clone();
                let profile = self.profile.clone();
                let settings = self.settings.clone();
                self.job_worker(
                    key,
                    "app-rollback",
                    None,
                    false,
                    Post::AppView,
                    move |key, _, _, progress| {
                        let report = |done, total| {
                            progress(Progress {
                                stage: "download".to_owned(),
                                done,
                                total,
                            });
                        };
                        let result = go_back::run(&kind, &installed, &profile, &settings, &report);
                        let (result, outcome) = install_outcome(result);
                        send(&tx, Sched::AppWentBack(result).into());
                        Fin::Mutation {
                            key,
                            result: outcome,
                        }
                    },
                );
            }
            Mutation::RelayUpdate => {
                let Some(config) = self.mobile.relay().cloned() else {
                    return self.vanished(conn, id, key);
                };
                let Some(generation) = self.sched.relay.begin_request() else {
                    return self.vanished(conn, id, key);
                };
                self.dirty.app = true;
                self.accepted(conn, id, &key);
                let tx = self.tx.clone();
                self.job(
                    key,
                    "relay-update",
                    None,
                    false,
                    Post::AppView,
                    move |_, _, _| {
                        let result = relay_update::request(&config);
                        let outcome = result
                            .as_ref()
                            .map(|_| Done::Unit)
                            .map_err(|error| GatewayError::Failed(error.clone()));
                        send(&tx, Sched::RelayRequested { generation, result }.into());
                        outcome
                    },
                );
            }
            Mutation::InboxOpen(t) => {
                self.accepted(conn, id, &key);
                let effects = self.notify.center.open(&t);
                self.apply_effects(effects);
                self.finish_journal(&key, Outcome::Done(Box::new(Done::Unit)));
            }
            Mutation::InboxDismiss(t) => {
                self.accepted(conn, id, &key);
                let effects = self.notify.center.dismiss(&t);
                self.apply_effects(effects);
                self.finish_journal(&key, Outcome::Done(Box::new(Done::Unit)));
            }
            Mutation::InboxClear => {
                self.accepted(conn, id, &key);
                let effects = self.notify.center.clear_all();
                self.apply_effects(effects);
                self.finish_journal(&key, Outcome::Done(Box::new(Done::Unit)));
            }
            Mutation::InboxTest => {
                self.accepted(conn, id, &key);
                self.notify.notifier.show(desktop::Request {
                    tab: None,
                    title: "OmpDeck".to_owned(),
                    body: "Desktop notifications are working.".to_owned(),
                    sound: self.cfg.notify.sound.then_some(desktop::Sound::Test),
                });
                self.finish_journal(&key, Outcome::Done(Box::new(Done::Unit)));
            }
            Mutation::CiTell { target, on } => {
                self.accepted(conn, id, &key);
                let outcome = match self.set_ci_tell(&target, on) {
                    Ok(()) => Outcome::Done(Box::new(Done::Unit)),
                    Err(error) => Outcome::Failed(error.to_string()),
                };
                self.finish_journal(&key, outcome);
            }
            Mutation::StopWatch { id: watch } => {
                self.accepted(conn, id, &key);
                match self.stop_cross_watch(&watch) {
                    Ok(()) => self.finish_journal(&key, Outcome::Done(Box::new(Done::Unit))),
                    Err(error) => self.finish_journal(&key, Outcome::Failed(error.to_string())),
                }
            }
            Mutation::CancelJob(target) => {
                let applied = self
                    .jobs
                    .get(&target)
                    .and_then(|j| j.cancel.as_ref())
                    .map(|c| c.store(true, Ordering::Relaxed))
                    .is_some();
                if applied && self.backup_lane.mark_cancelling(&target) {
                    self.dirty.backup = true;
                }
                self.accepted(conn, id, &key);
                self.inline_result(key, applied, "that job already ended");
            }
            Mutation::CancelBackupJob => {
                let applied = self.sched.cancel_lane(&mut self.backup_lane);
                self.dirty.backup |= applied;
                self.accepted(conn, id, &key);
                self.inline_result(key, applied, "that job already ended");
            }
            Mutation::OmpLogin { provider } => {
                self.accepted(conn, id, &key);
                match self.start_omp_login(provider) {
                    Ok(job) => {
                        self.finish_journal(&key, Outcome::Done(Box::new(Done::OmpLogin { job })))
                    }
                    Err(error) => self.finish_journal(&key, Outcome::Failed(error.to_string())),
                }
            }
            Mutation::OmpLoginCancel { job } => {
                self.cancel_omp_login(job);
                self.accepted(conn, id, &key);
                self.finish_journal(&key, Outcome::Done(Box::new(Done::Unit)));
            }
            Mutation::OmpAccountsRefresh => {
                self.load_omp_accounts();
                self.accepted(conn, id, &key);
                self.finish_journal(&key, Outcome::Done(Box::new(Done::Unit)));
            }
            Mutation::OmpLogout {
                provider,
                credential_id,
            } => {
                let store = self.auth.store(&provider);
                self.accepted(conn, id, &key);
                self.job(
                    key,
                    "omp-logout",
                    None,
                    false,
                    Post::OmpAccounts(store),
                    move |ctx, _, _| {
                        let omp = ctx
                            .omp
                            .as_ref()
                            .ok_or_else(|| GatewayError::Refused("omp was not found".into()))?;
                        omp.logout(&provider, credential_id)
                            .map(Done::OmpLogout)
                            .map_err(|e| GatewayError::Failed(e.to_string()))
                    },
                );
            }
            Mutation::UsageRefresh => {
                self.accepted(conn, id, &key);
                if self.sched.usage_fetching() {
                    // The running fetch is the refresh.
                    self.finish_journal(&key, Outcome::Done(Box::new(Done::Unit)));
                    return;
                }
                self.sched.begin_usage_fetch(Instant::now());
                self.dirty.usage = true;
                let tx = self.tx.clone();
                self.job(
                    key,
                    "usage-refresh",
                    None,
                    false,
                    Post::None,
                    move |ctx, _, _| {
                        let r = fetch_usage(ctx);
                        let out = r
                            .as_ref()
                            .map(|_| Done::Unit)
                            .map_err(|e| GatewayError::Failed(e.clone()));
                        send(&tx, Sched::Usage(r).into());
                        out
                    },
                );
            }
            Mutation::OmpUpdateCheck => {
                self.sched.begin_omp_check();
                self.dirty.omp = true;
                self.accepted(conn, id, &key);
                let tx = self.tx.clone();
                self.job(
                    key,
                    "omp-update-check",
                    None,
                    false,
                    Post::None,
                    move |ctx, _, _| {
                        let r = match &ctx.omp {
                            Some(o) => o.check_update().map_err(|e| e.to_string()),
                            None => Err("omp was not found".to_owned()),
                        };
                        let out = r
                            .as_ref()
                            .map(|_| Done::Unit)
                            .map_err(|e| GatewayError::Failed(e.clone()));
                        send(&tx, Sched::OmpChecked(r).into());
                        out
                    },
                );
            }
            Mutation::AgentToolDone {
                request,
                target,
                ok,
                text,
                opened,
            } => {
                self.accepted(conn, id, &key);
                self.agent_tool_done(request, &target, ok, text, opened);
                self.job_finished(key, Ok(Done::Unit));
            }
            Mutation::AgentReviewReply {
                request,
                target,
                reply,
            } => {
                self.accepted(conn, id, &key);
                self.agent_review_reply(request, &target, reply);
                self.job_finished(key, Ok(Done::Unit));
            }
            Mutation::Review {
                target,
                root,
                comments,
                general,
                send,
            } => {
                if index.is_none() {
                    return self.vanished(conn, id, key);
                }
                self.track(&key, "review", Post::None);
                self.accepted(conn, id, &key);
                self.spawn_worker("review", move || Fin::ReviewBuilt {
                    key,
                    target,
                    send,
                    result: build_review(&root, &comments, general.as_deref()),
                    handed: None,
                });
            }
            Mutation::ReviewSend {
                target,
                root,
                ids,
                send,
            } => {
                if index.is_none() {
                    return self.vanished(conn, id, key);
                }
                self.track(&key, "review", Post::None);
                self.accepted(conn, id, &key);
                self.review_send(key, target, super::reviews::Handed { root, ids }, send);
            }
            Mutation::ReviewEdit { root, edit } => {
                self.track(&key, "review-edit", Post::None);
                self.accepted(conn, id, &key);
                self.review_edit(key, root, edit);
            }
            Mutation::MarkReviewed {
                root,
                scope,
                files,
                reviewed,
            } => {
                self.track(&key, "review-mark", Post::None);
                self.accepted(conn, id, &key);
                self.mark_reviewed(key, root, scope, files, reviewed);
            }
            Mutation::AnswerUi {
                request, answer, ..
            } => {
                let Some(i) = index else {
                    return self.vanished(conn, id, key);
                };
                let m = &self.sess.managed[i];
                let pending = self.pending_ui(m, request);
                let root = m.ctl.session_path().map(std::path::Path::to_path_buf);
                let value = match (pending, root) {
                    (Ok(Some(ui)), Some(root)) => crate::ui_answer::value_for(&ui, &answer)
                        .map(|value| (value, root))
                        .map_err(|e| GatewayError::Refused(e.to_string())),
                    (Err(e), _) => Err(e),
                    // Answered or abandoned meanwhile.
                    _ => {
                        self.accepted(conn, id, &key);
                        self.finish_journal(&key, Outcome::Done(Box::new(Done::Answered(false))));
                        return;
                    }
                };
                match value {
                    Err(e) => {
                        self.journal.finish(&key, Outcome::Failed(e.to_string()));
                        self.reply(conn, id, Err(e));
                    }
                    Ok((value, root)) => {
                        self.track(&key, "answer-ui", Post::None);
                        self.accepted(conn, id, &key);
                        self.queue_ctl(
                            i,
                            key,
                            deck_core::ctl::CtlCommand::AnswerUi {
                                id: request,
                                value,
                                root,
                                pid: None,
                            },
                        );
                    }
                }
            }
            Mutation::OpenOnDesktop { file, split } => {
                self.accepted(conn, id, &key);
                let ev = ServerEvent::OpenSession {
                    file: file.clone(),
                    split,
                };
                let window = self.window_of(|open| open == file);
                if !self.to_window(window, &ev) {
                    self.launch_gui(
                        "opening a session on the desktop",
                        vec![
                            "--open".into(),
                            file.into_os_string(),
                            "--split".into(),
                            split.as_str().into(),
                        ],
                    );
                }
                self.finish_journal(&key, Outcome::Done(Box::new(Done::Unit)));
            }
            Mutation::OpenSessionLink { session, token } => {
                self.accepted(conn, id, &key);
                let ev = ServerEvent::OpenSessionLink {
                    session: session.clone(),
                    token,
                };
                let saved = self
                    .groups()
                    .iter()
                    .flat_map(|g| &g.sessions)
                    .find_map(|e| (e.id == session).then(|| e.path.clone()));
                let window = self.window_of(|open| {
                    saved.as_deref().map_or_else(
                        || deck_core::links::names(&session, open),
                        |saved| saved == open,
                    )
                });
                if !self.to_window(window, &ev) {
                    self.launch_gui(
                        "opening a session link on the desktop",
                        vec!["--open-session".into(), session.into()],
                    );
                }
                self.finish_journal(&key, Outcome::Done(Box::new(Done::Unit)));
            }
            Mutation::CloseOnDesktop { file } => {
                self.accepted(conn, id, &key);
                // Without a window nothing is open: nothing to close.
                for c in self.conns.values().filter(|c| c.is(Role::Gui)) {
                    if let Some(out) = c.local() {
                        out.event(&ServerEvent::CloseSession { file: file.clone() });
                    }
                }
                self.finish_journal(&key, Outcome::Done(Box::new(Done::Unit)));
            }
            Mutation::BackupConnectOnDesktop => {
                self.accepted(conn, id, &key);
                let tx = self.tx.clone();
                self.job(
                    key,
                    "backup-connect-on-desktop",
                    lane,
                    false,
                    Post::Accounts,
                    move |ctx, _, _| {
                        let Done::DriveLogin { handle, url } = jobs::drive_login_begin(ctx)? else {
                            return Err(GatewayError::Failed(
                                "the sign-in did not start".to_owned(),
                            ));
                        };
                        send(&tx, Fin::OpenUrl(url));
                        jobs::drive_login_finish(ctx, handle)
                    },
                );
            }
            Mutation::RefreshSessions => {
                self.sessions_watch.refresh_now();
                self.running.poke();
                self.accepted(conn, id, &key);
                self.finish_journal(&key, Outcome::Done(Box::new(Done::Unit)));
            }
            op @ (Mutation::PluginEnable { .. }
            | Mutation::PluginFeatures { .. }
            | Mutation::PluginConfigSet { .. }
            | Mutation::UsageResetSpend { .. }
            | Mutation::SessionPin { .. }
            | Mutation::SessionRename { .. }
            | Mutation::SessionLabel { .. }
            | Mutation::ForeignImport { .. }
            | Mutation::AdvisorSave { .. }
            | Mutation::ResumeHere { .. }) => self.execute_session_ops(conn, id, key, op),
            op @ (Mutation::WorktreeNew { .. }
            | Mutation::WorktreeMoveSession { .. }
            | Mutation::WorktreeFinish { .. }
            | Mutation::WorktreeRetire { .. }
            | Mutation::WorktreeContinue { .. }) => self.execute_worktree(conn, id, key, op),
        }
    }

    /// Finishes an inline mutation that either applied or found nothing to apply.
    fn inline_result(&mut self, key: RequestKey, applied: bool, gone: &str) {
        let outcome = if applied {
            Outcome::Done(Box::new(Done::Unit))
        } else {
            Outcome::Failed(gone.to_owned())
        };
        self.finish_journal(&key, outcome);
    }

    /// Hands `command` to controller `i` as the accepted mutation `key` (answered like
    /// [`Mutation::Submit`]): its journal record ends with the command's final delivery.
    pub(super) fn submit_now(
        &mut self,
        conn: u64,
        id: u64,
        key: RequestKey,
        i: usize,
        target: SessionTarget,
        command: Command,
    ) {
        let session = target.key.clone();
        let submitted = self.sess.managed[i].ctl.submit(Submission {
            key: key.clone(),
            target,
            command,
        });
        self.dirty.controllers = true;
        match submitted {
            Ok(s) => {
                self.sess.submits.insert(key.clone(), session);
                self.reply(
                    conn,
                    id,
                    Ok(Answer::Accepted(Accepted {
                        key,
                        duplicate: false,
                        submitted: Some(s),
                    })),
                );
                // The first step runs now, not at the next tick.
                self.waker.now();
            }
            Err(r) => {
                self.journal.finish(&key, Outcome::Rejected(r.clone()));
                self.reply(conn, id, Err(GatewayError::Rejected(r)));
            }
        }
    }

    /// The admitted mutation's subject disappeared between validation and execution (cannot
    /// happen on this thread; kept total so no admitted key stays Running).
    pub(super) fn vanished(&mut self, conn: u64, id: u64, key: RequestKey) {
        let e = GatewayError::Refused("that session is closed".to_owned());
        self.journal.finish(&key, Outcome::Failed(e.to_string()));
        self.reply(conn, id, Err(e));
    }

    /// The live-control key of a running session holding `file`, for a fork through its
    /// socket.
    pub(super) fn ctl_holder(&self, file: &std::path::Path) -> Option<String> {
        if let Some(m) = self
            .sess
            .managed
            .iter()
            .find(|m| !m.exited() && m.ctl.session_path() == Some(file) && m.ctl_key.is_some())
        {
            return m.ctl_key.clone();
        }
        let snap = self.running.latest()?;
        let holder = snap.holder(file)?;
        snap.has_ctl(holder).then(|| holder.to_owned())
    }

    /// `file` runs, but nothing can ask it to act through live control: a managed session
    /// without a control socket, or a backend session whose holder has none.
    fn runs_without_ctl(&self, file: &std::path::Path) -> bool {
        if self.ctl_holder(file).is_some() {
            return false;
        }
        let managed = self
            .sess
            .managed
            .iter()
            .any(|m| !m.exited() && m.ctl.session_path() == Some(file));
        managed
            || self
                .running
                .latest()
                .is_some_and(|snap| snap.holder(file).is_some())
    }

    /// The session's pending dialog `request` (`None`: no longer pending), or why the session
    /// cannot be answered remotely.
    fn pending_ui(
        &self,
        m: &super::sessions::Managed,
        request: u64,
    ) -> Result<Option<deck_core::ctl::PendingUi>, GatewayError> {
        let refused = |s: &str| GatewayError::Refused(s.to_owned());
        if m.ctl_key.is_none() || m.ctl.session_path().is_none() {
            return Err(refused("this session runs without live control"));
        }
        let Some(link) = &m.live else {
            return Err(refused("this session's dialogs are not followed"));
        };
        if !link.client.ui_hook() {
            return Err(refused("this omp cannot be answered remotely"));
        }
        Ok(link
            .client
            .latest()
            .and_then(|s| s.pending_ui.iter().find(|u| u.id == request).cloned()))
    }

    /// The backend sessions running the local copies project restore `handle` overwrites
    /// (killed by its job); a direct program running one ends here. Sessions in `excluded` are
    /// left out of the restore, so their copies stay.
    fn restore_stop_list(
        &mut self,
        handle: u64,
        conflicts: &std::collections::BTreeMap<String, deck_core::backup::ConflictChoice>,
        excluded: &std::collections::BTreeSet<String>,
    ) -> Vec<String> {
        let snap = self.running.latest();
        let mut names: Vec<String> = Vec::new();
        for (id, path) in self.handles.overwritten_copies(handle, conflicts, excluded) {
            if let Some(n) = snap.as_ref().and_then(|s| s.holder(&path)) {
                names.push(n.to_owned());
            }
            let derived = deck_core::mux::session_name_for(&id);
            if snap.as_ref().is_some_and(|s| s.is_alive(&derived)) {
                names.push(derived);
            }
            for m in self
                .sess
                .managed
                .iter_mut()
                .filter(|m| !m.exited() && m.ctl.session_path() == Some(path.as_path()))
            {
                match &m.mux_name {
                    Some(n) if m.mux.is_some() => names.push(n.clone()),
                    _ => m.ctl.terminal_mut().kill(),
                }
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// A GUI is connected, or the app can be started.
    fn desktop_reachable(&self) -> bool {
        self.context.gui.is_some() || self.conns.values().any(|c| c.is(Role::Gui))
    }

    /// Sends `ev` to the focused (else the most recent) GUI; `false` without one.
    pub(super) fn to_desktop(&self, ev: &ServerEvent) -> bool {
        self.to_window(self.desktop_conn(), ev)
    }

    fn to_window(&self, conn: Option<u64>, ev: &ServerEvent) -> bool {
        conn.and_then(|id| self.conns.get(&id))
            .and_then(|c| c.local())
            .inspect(|out| out.event(ev))
            .is_some()
    }

    /// The window to show a session in, whose file `is` recognizes: one that has it in a tab,
    /// else [`Self::desktop_conn`].
    fn window_of(&self, is: impl Fn(&Path) -> bool) -> Option<u64> {
        let shown: Vec<&str> = self
            .views
            .values()
            .filter_map(|view| {
                let window = view.window.as_deref()?;
                let managed = &self.sess.managed[self.sess.find(&view.target.key)?];
                is(managed.ctl.session_path()?).then_some(window)
            })
            .collect();
        self.window(|c| shown.contains(&c.client_id.as_str()))
    }

    /// The same designated window for desktop activation and first review delivery.
    pub(super) fn desktop_conn(&self) -> Option<u64> {
        self.window(|_| false)
    }

    fn window(&self, preferred: impl Fn(&super::Conn) -> bool) -> Option<u64> {
        self.conns
            .iter()
            .filter(|(_, c)| c.is(Role::Gui) && c.local().is_some())
            .max_by_key(|(_, c)| (preferred(c), c.state.focused, c.seq))
            .map(|(&id, _)| id)
    }

    /// Starts the desktop app with `extra` arguments (no window is open).
    fn launch_gui(&mut self, what: &'static str, extra: Vec<std::ffi::OsString>) {
        let Some(program) = self.context.gui.clone() else {
            log::warn!("{what}: the app was not found");
            return;
        };
        self.spawn_worker("launch-gui", move || {
            let mut args: Vec<std::ffi::OsString> = program.args.iter().map(Into::into).collect();
            args.extend(extra);
            let result = crate::gateway::login_env::launch_app(&program.program, args)
                .map(super::notify::reap)
                .map_err(|e| e.to_string());
            Fin::Logged { what, result }
        });
    }

    pub(super) fn open_url(&mut self, url: String) {
        let ev = ServerEvent::OpenUrl { url: url.clone() };
        if !self.to_desktop(&ev) {
            self.launch_gui(
                "opening the Google sign-in on the desktop",
                vec!["--open-url".into(), url.into()],
            );
        }
    }

    /// Submits a built review prompt to its session, as `Submit` would.
    pub(super) fn on_review_built(
        &mut self,
        key: RequestKey,
        target: crate::controller::SessionTarget,
        send: bool,
        result: Result<String, GatewayError>,
        handed: Option<super::reviews::Handed>,
    ) {
        self.jobs.remove(&key);
        self.dirty.gateway = true;
        let text = match result {
            Ok(t) => t,
            Err(e) => return self.finish_journal(&key, Outcome::Failed(e.to_string())),
        };
        let Some(i) = self.sess.find(&target.key) else {
            return self.finish_journal(&key, Outcome::Failed("that session is closed".to_owned()));
        };
        let session = target.key.clone();
        let submitted = self.sess.managed[i].ctl.submit(Submission {
            key: key.clone(),
            target,
            command: crate::controller::Command::Review { text, send },
        });
        self.dirty.controllers = true;
        match submitted {
            Ok(_) => {
                self.review_handed(&key, handed);
                self.sess.submits.insert(key, session);
                self.waker.now();
            }
            Err(r) => self.finish_journal(&key, Outcome::Rejected(r)),
        }
    }
}

/// Worker: the review prompt of `comments` on `root`'s current diff.
pub(super) fn build_review(
    root: &std::path::Path,
    comments: &[crate::gateway::protocol::ReviewItem],
    general: Option<&str>,
) -> Result<String, GatewayError> {
    use crate::review::{Comment, Loc};
    let mut out = Vec::with_capacity(comments.len() + 1);
    for c in comments {
        let diff = deck_core::changes::diff(root, &c.file, c.side)
            .map_err(|e| GatewayError::Failed(format!("{}: {e}", c.file.path)))?;
        out.push(Comment {
            loc: Some(Loc {
                path: c.file.path.clone(),
                span: crate::review::span_on_side(&diff.text, c.start, c.end, c.line_side),
                about: Default::default(),
                place: Default::default(),
            }),
            body: c.text.clone(),
        });
    }
    if let Some(g) = general {
        out.push(Comment {
            loc: None,
            body: g.to_owned(),
        });
    }
    crate::review::build_prompt(&out).map_err(|e| GatewayError::Refused(e.to_string()))
}

/// Worker: `omp usage` (through omp's report cache).
pub(super) fn fetch_usage(ctx: &JobCtx) -> Result<deck_core::usage::UsageSnapshot, String> {
    let omp = ctx
        .omp
        .as_ref()
        .ok_or_else(|| "omp was not found".to_owned())?;
    deck_core::usage::fetch_usage(omp, deck_core::usage::DEFAULT_FETCH_TIMEOUT)
        .map_err(|e| e.to_string())
}

/// The phase an unfinished installation leaves, and the outcome of its job. A command the user
/// has to run is not a failure: the update view of the outcome carries it.
fn install_outcome<T>(
    result: Result<T, deck_core::selfupdate::UpdateError>,
) -> (Result<T, UpdatePhase>, Result<Box<Done>, GatewayError>) {
    match result {
        Ok(done) => (Ok(done), Ok(Box::new(Done::Unit))),
        Err(deck_core::selfupdate::UpdateError::NeedsManual { command }) => (
            Err(UpdatePhase::NeedsManual { command }),
            Ok(Box::new(Done::Unit)),
        ),
        Err(err) => (
            Err(UpdatePhase::Failed(err.to_string())),
            Err(GatewayError::Failed(err.to_string())),
        ),
    }
}

/// Worker: downloads and verifies the release asset into a private temporary directory.
fn download(
    release: deck_core::selfupdate::Release,
    asset: &str,
    cancel: &AtomicBool,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<Staged, String> {
    let dir = std::env::temp_dir().join(format!(
        "omp-deck-update-{}-{}",
        std::process::id(),
        crate::gateway::unix_ms()
    ));
    crate::gateway::private_dir(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let result = deck_core::selfupdate::download(
        &release,
        asset,
        &dir,
        &|done, total| {
            progress(Progress {
                stage: "download".to_owned(),
                done,
                total,
            });
        },
        cancel,
    );
    match result {
        Ok(file) => Ok(Staged {
            dir,
            file,
            version: release.version,
        }),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(e.to_string())
        }
    }
}
