//! Work that keeps running without a GUI: usage fetches, app and omp update checks, the backup
//! accounts and the automatic config and project backups to the active destination (on the
//! one-at-a-time backup lane).

use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use deck_core::backup::{self, Destination, LastBackup, MemoryBank, OmpDir, Parts, ProjectSizes};
use deck_core::omp::UpdateStatus;
use deck_core::selfupdate::{self, InstallKind, Release};
use deck_core::usage::UsageSnapshot;

use super::lane::{BackupLane, Cancelled};
use super::mutate::Reporter;
use super::relay_update::{Probe, RelayUpdates};
use super::{Engine, Sched};
use crate::gateway::protocol::{
    AppUpdateView, BackupView, GatewayError, LaneJob, LaneKind, LaneOrigin, OmpUpdateView,
    Progress, ServerView, UpdatePhase, UsageView,
};
use crate::gateway::{GATEWAY_VERSION, go_back};

/// First usage fetch after start (or after omp turned up).
const USAGE_FIRST: Duration = Duration::from_secs(3);
const USAGE_EVERY: Duration = Duration::from_secs(300);
/// First app/omp update check after start.
const CHECK_FIRST: Duration = Duration::from_secs(10);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
/// First automatic config backup after the destination was set up (or turning it on).
const BACKUP_FIRST: Duration = Duration::from_secs(45);
/// First automatic project pass after the destination was set up (or turning it on).
const PROJECT_FIRST: Duration = Duration::from_secs(2 * 60);

/// A verified download: its private directory, the file and the release it holds.
pub(crate) struct Staged {
    pub(crate) dir: PathBuf,
    pub(crate) file: PathBuf,
    pub(crate) version: String,
}

/// A verified download about to be installed.
pub(super) struct ApplyPlan {
    pub(super) kind: InstallKind,
    pub(super) version: String,
    /// What it replaces.
    pub(super) installed: String,
    pub(super) file: PathBuf,
    pub(super) dir: PathBuf,
}

/// What the destinations' local records say (read on a worker).
pub(crate) struct Accounts {
    /// Signed in to Google: the email and the last backup from this machine.
    drive: Option<(Option<String>, Option<LastBackup>)>,
    /// The saved server and the last backup from this machine.
    server: Option<(ServerView, Option<LastBackup>)>,
}

pub(super) struct Schedules {
    // usage
    usage: Option<UsageSnapshot>,
    usage_at: Option<u64>,
    usage_error: Option<String>,
    usage_fetching: bool,
    next_usage: Option<Instant>,
    // app update
    install: Option<InstallKind>,
    latest: Option<Release>,
    asset: Option<String>,
    app_checked: Option<u64>,
    next_app: Instant,
    phase: UpdatePhase,
    /// The verified download.
    downloaded: Option<Staged>,
    /// The release the last successful install put on disk.
    applied_version: Option<String>,
    /// The release kept for this installation, whatever its version.
    kept: Option<String>,
    /// The version this owner went back from.
    rolled_back_from: Option<String>,
    downloading: bool,
    applying: bool,
    pub(super) relay: RelayUpdates,
    // omp
    omp_version: Option<String>,
    omp_status: Option<Result<UpdateStatus, String>>,
    omp_checked: Option<u64>,
    omp_checking: bool,
    next_omp: Instant,
    // backup destinations
    accounts: Accounts,
    backup_error: Option<String>,
    last_auto: Option<u64>,
    account_busy: bool,
    account_again: bool,
    /// The destination the timers are armed for, and whether it was set up then.
    armed: (Destination, bool),
    next_backup: Option<Instant>,
    backup_period: Option<Duration>,
    // project sync
    next_project: Option<Instant>,
    project_period: Option<Duration>,
    pass: VecDeque<PathBuf>,
    /// Folders the running pass started with (`pass` holds those not started yet).
    pass_total: u32,
}

impl Schedules {
    pub(super) fn new(now: Instant, omp_found: bool) -> Schedules {
        Schedules {
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_fetching: false,
            next_usage: omp_found.then_some(now + USAGE_FIRST),
            install: None,
            latest: None,
            asset: None,
            app_checked: None,
            next_app: now + CHECK_FIRST,
            phase: UpdatePhase::Idle,
            downloaded: None,
            applied_version: None,
            kept: None,
            rolled_back_from: None,
            downloading: false,
            applying: false,
            relay: RelayUpdates::default(),
            omp_version: None,
            omp_status: None,
            omp_checked: None,
            omp_checking: false,
            next_omp: now + CHECK_FIRST,
            accounts: Accounts {
                drive: None,
                server: None,
            },
            backup_error: None,
            last_auto: None,
            account_busy: false,
            account_again: false,
            armed: (Destination::Drive, false),
            next_backup: None,
            backup_period: None,
            next_project: None,
            project_period: None,
            pass: VecDeque::new(),
            pass_total: 0,
        }
    }

    /// Starts an automatic project pass over `folders`.
    fn start_pass(&mut self, folders: VecDeque<PathBuf>) {
        self.pass_total = u32::try_from(folders.len()).unwrap_or(u32::MAX);
        self.pass = folders;
    }

    /// The next folder of the running pass with its 1-based index and the pass's size.
    fn next_in_pass(&mut self) -> Option<(PathBuf, u32, u32)> {
        let path = self.pass.pop_front()?;
        let left = u32::try_from(self.pass.len()).unwrap_or(u32::MAX);
        Some((path, self.pass_total.saturating_sub(left), self.pass_total))
    }

    /// Drops the folders of the running automatic project pass not started yet.
    fn drop_pass(&mut self) {
        self.pass.clear();
    }

    /// [`crate::gateway::protocol::Mutation::CancelBackupJob`]: asks `lane`'s job to stop; an
    /// automatic folder also drops the rest of its pass (the next pass comes on the next
    /// interval). `false`: nothing cancellable holds the lane.
    pub(super) fn cancel_lane(&mut self, lane: &mut BackupLane) -> bool {
        match lane.cancel() {
            None => false,
            Some(Cancelled::Request) => true,
            Some(Cancelled::Automatic) => {
                self.drop_pass();
                true
            }
        }
    }

    pub(super) fn usage_view(&self) -> UsageView {
        UsageView {
            snapshot: self.usage.clone(),
            fetched_unix_ms: self.usage_at,
            error: self.usage_error.clone(),
            fetching: self.usage_fetching,
        }
    }

    pub(super) fn app_view(&self) -> AppUpdateView {
        AppUpdateView {
            install: self
                .install
                .clone()
                .unwrap_or_else(|| InstallKind::Unsupported {
                    reason: "still detecting how OmpDeck was installed".to_owned(),
                }),
            current: GATEWAY_VERSION.to_owned(),
            latest: self.latest.clone(),
            asset: self.asset.clone(),
            checked_unix_ms: self.app_checked,
            phase: self.phase.clone(),
            applied_version: self.applied_version.clone(),
            installing: self.applying,
            previous: self.previous().map(str::to_owned),
            rolled_back_from: self.rolled_back_from.clone(),
            relay: self.relay.view(self.release_version()),
        }
    }

    /// The version on disk: the running gateway may not have handed over to it yet.
    fn installed_version(&self) -> &str {
        self.applied_version.as_deref().unwrap_or(GATEWAY_VERSION)
    }

    /// The kept release, when it is older than what is installed.
    fn previous(&self) -> Option<&str> {
        self.kept
            .as_deref()
            .filter(|kept| selfupdate::is_newer(self.installed_version(), kept))
    }

    pub(super) fn release_version(&self) -> Option<&str> {
        self.latest.as_ref().map(|release| release.version.as_str())
    }

    pub(super) fn install_kind(&self) -> Option<&InstallKind> {
        self.install.as_ref()
    }

    pub(super) fn app_checking(&self) -> bool {
        matches!(self.phase, UpdatePhase::Checking)
    }

    pub(super) fn omp_view(&self) -> OmpUpdateView {
        OmpUpdateView {
            version: self.omp_version.clone(),
            status: self.omp_status.clone(),
            checked_unix_ms: self.omp_checked,
            checking: self.omp_checking,
        }
    }

    pub(super) fn usage_fetching(&self) -> bool {
        self.usage_fetching
    }

    pub(super) fn begin_usage_fetch(&mut self, now: Instant) {
        self.usage_fetching = true;
        self.next_usage = Some(now + USAGE_EVERY);
    }

    pub(super) fn begin_app_check(&mut self) {
        if !self.downloading && !self.applying {
            self.phase = UpdatePhase::Checking;
        }
    }

    fn finish_app_check(&mut self, result: Result<Release, String>) {
        self.app_checked = Some(crate::gateway::unix_ms());
        match result {
            Ok(release) => {
                // A desktop may be older than its gateway; let each client compare its version.
                self.asset = self
                    .install
                    .as_ref()
                    .and_then(|kind| selfupdate::asset_for(kind, &release.version));
                self.latest = Some(release);
                if matches!(self.phase, UpdatePhase::Checking | UpdatePhase::Failed(_)) {
                    self.phase = UpdatePhase::Idle;
                }
            }
            Err(error) => {
                if matches!(self.phase, UpdatePhase::Checking) {
                    self.phase = UpdatePhase::Failed(error);
                }
            }
        }
    }

    pub(super) fn begin_omp_check(&mut self) {
        self.omp_checking = true;
    }

    fn updatable(&self) -> Result<&InstallKind, String> {
        match &self.install {
            None => Err("still detecting how OmpDeck was installed".to_owned()),
            Some(InstallKind::Dev) => Err("a development build is never updated".to_owned()),
            Some(InstallKind::Unsupported { reason }) => Err(reason.clone()),
            Some(k) => Ok(k),
        }
    }

    pub(super) fn download_refusal(&self) -> Option<GatewayError> {
        let refused = |s: String| Some(GatewayError::Refused(s));
        if let Err(e) = self.updatable() {
            return refused(e);
        }
        if self.downloading || self.applying {
            return refused("an update is already being installed".to_owned());
        }
        match &self.latest {
            None => return refused("no release was found".to_owned()),
            Some(release) if selfupdate::is_newer(GATEWAY_VERSION, &release.version) => {
                return refused(
                    "the running gateway is newer than this release; refusing to downgrade it"
                        .to_owned(),
                );
            }
            Some(release)
                if self
                    .applied_version
                    .as_ref()
                    .is_some_and(|v| !selfupdate::is_newer(&release.version, v)) =>
            {
                return refused(
                    "this release is already installed; the gateway restarts on it once no session \
                     is busy"
                        .to_owned(),
                );
            }
            Some(_) => {}
        }
        if self.asset.is_none() {
            return refused("the release has nothing for this installation".to_owned());
        }
        None
    }

    pub(super) fn apply_refusal(&self) -> Option<GatewayError> {
        let refused = |s: &str| Some(GatewayError::Refused(s.to_owned()));
        if let Err(e) = self.updatable() {
            return Some(GatewayError::Refused(e));
        }
        if self.downloading || self.applying {
            return refused("an update is already being installed");
        }
        if self.downloaded.is_none() {
            return refused("download the update first");
        }
        None
    }

    pub(super) fn rollback_refusal(&self) -> Option<GatewayError> {
        let refused = |s: &str| Some(GatewayError::Refused(s.to_owned()));
        if let Err(e) = self.updatable() {
            return Some(GatewayError::Refused(e));
        }
        if self.downloading || self.applying {
            return refused("an update is already being installed");
        }
        if self.previous().is_none() {
            return refused("no earlier release is kept on this computer");
        }
        None
    }

    /// The install kind and the version to go back from; marks the installation busy.
    pub(super) fn begin_rollback(&mut self) -> Option<(InstallKind, String)> {
        if self.rollback_refusal().is_some() {
            return None;
        }
        let kind = self.install.clone()?;
        self.applying = true;
        // A failure or a leftover command of an earlier installation is not this one's.
        self.phase = UpdatePhase::Idle;
        Some((kind, self.installed_version().to_owned()))
    }

    pub(super) fn download_plan(&self) -> Option<(Release, String)> {
        self.download_refusal()
            .is_none()
            .then(|| self.latest.clone().zip(self.asset.clone()))
            .flatten()
    }

    pub(super) fn begin_download(&mut self) {
        self.downloading = true;
        self.phase = UpdatePhase::Downloading {
            done: 0,
            total: None,
        };
    }

    pub(super) fn download_progress(&mut self, p: &Progress) {
        if self.downloading {
            self.phase = UpdatePhase::Downloading {
                done: p.done,
                total: p.total,
            };
        }
    }

    fn stage_download(&mut self, staged: Staged) {
        if let Some(old) = self.downloaded.replace(staged) {
            let _ = std::fs::remove_dir_all(old.dir);
        }
    }

    pub(super) fn install_plan(&mut self, staged: Staged) -> Option<ApplyPlan> {
        self.downloading = false;
        self.stage_download(staged);
        self.apply_plan()
    }

    /// The downloaded release to install; marks the update applying.
    pub(super) fn apply_plan(&mut self) -> Option<ApplyPlan> {
        if self.apply_refusal().is_some() {
            return None;
        }
        let kind = self.install.clone()?;
        let staged = self.downloaded.as_ref()?;
        self.applying = true;
        Some(ApplyPlan {
            kind,
            version: staged.version.clone(),
            installed: self.installed_version().to_owned(),
            file: staged.file.clone(),
            dir: staged.dir.clone(),
        })
    }
}

/// Sessions of `sizes` that are not opted out.
fn included_sessions(sizes: &ProjectSizes, excluded: &BTreeSet<String>) -> u64 {
    let gone = sizes
        .session_list
        .iter()
        .filter(|s| excluded.contains(&s.id))
        .count();
    sizes
        .sessions
        .saturating_sub(u64::try_from(gone).unwrap_or(u64::MAX))
}

/// What a backup can include right now, given the row's switches and exclusions.
fn usable_parts(want: Parts, sizes: &ProjectSizes, excluded: &BTreeSet<String>) -> Parts {
    Parts {
        omp: want.omp && matches!(sizes.omp, OmpDir::Present { .. }),
        sessions: want.sessions && included_sessions(sizes, excluded) > 0,
        memory: want.memory && matches!(sizes.memory, MemoryBank::Present { .. }),
    }
}

fn parts_of(row: &deck_core::config::SyncRow) -> Parts {
    Parts {
        omp: row.omp,
        sessions: row.sessions,
        memory: row.memory,
    }
}

impl Engine {
    pub(super) fn start_app_check(&mut self) -> Option<Probe> {
        self.sched.begin_app_check();
        self.dirty.app = true;
        self.mobile
            .relay()
            .map(|config| self.sched.relay.probe(config.url.clone()))
    }

    pub(super) fn spawn_app_check(&mut self) {
        let probe = self.start_app_check();
        self.spawn_worker("app-check", move || check_app(probe).into());
    }

    pub(super) fn reset_relay_update(&mut self) {
        let url = self.mobile.relay().map(|relay| &relay.url);
        if url.is_some() {
            self.sched.next_app = self.sched.next_app.min(Instant::now() + CHECK_FIRST);
        }
        self.sched.relay.reset(url);
        self.dirty.app = true;
    }

    pub(super) fn backup_view(&self) -> BackupView {
        let s = &self.sched;
        let destination = self.cfg.backup_destination;
        let drive = s.accounts.drive.as_ref();
        let server = s.accounts.server.as_ref();
        BackupView {
            destination,
            drive_available: self.service.creds.is_some(),
            drive_signed_in: drive.is_some(),
            drive_email: drive.and_then(|(e, _)| e.clone()),
            server: server.map(|(v, _)| v.clone()),
            last_backup: match destination {
                Destination::Drive => drive.and_then(|(_, l)| l.clone()),
                Destination::Server => server.and_then(|(_, l)| l.clone()),
            },
            busy: self.backup_lane.job().cloned(),
            last_error: s.backup_error.clone(),
            last_auto_unix_ms: s.last_auto,
        }
    }

    /// The active destination is set up (signed in to Google / a server saved).
    fn backup_linked(&self) -> bool {
        match self.cfg.backup_destination {
            Destination::Drive => {
                self.service.creds.is_some() && self.sched.accounts.drive.is_some()
            }
            Destination::Server => self.sched.accounts.server.is_some(),
        }
    }

    pub(super) fn start_schedules(&mut self) {
        self.reset_relay_update();
        self.spawn_worker("app-detect", || {
            selfupdate::sweep_leftovers();
            let kind = selfupdate::detect();
            let kept = go_back::kept_version(&kind, GATEWAY_VERSION);
            Sched::AppDetected(kind, kept).into()
        });
        self.refresh_omp_version();
        self.load_accounts();
    }

    fn refresh_omp_version(&mut self) {
        let Some(omp) = self.omp.clone() else {
            self.sched.omp_version = None;
            self.dirty.omp = true;
            return;
        };
        self.spawn_worker("omp-version", move || {
            Sched::OmpVersion(omp.version().map_err(|e| e.to_string())).into()
        });
    }

    /// Re-reads both destinations' local records (sign-in, saved server, last backups). A request
    /// while a read runs is served by one more read after it.
    pub(super) fn load_accounts(&mut self) {
        if self.sched.account_busy {
            self.sched.account_again = true;
            return;
        }
        self.sched.account_busy = true;
        let service = self.service.clone();
        self.spawn_worker("backup-accounts", move || {
            let read = || -> backup::Result<Accounts> {
                let drive = match service.creds {
                    Some(_) => service.store.load()?.map(|a| (a.email, a.last_backup)),
                    None => None,
                };
                let server = service
                    .server_account()?
                    .map(|a| (ServerView::of(&a), a.last_backup));
                Ok(Accounts { drive, server })
            };
            Sched::Accounts(read().map_err(|e| e.to_string())).into()
        });
    }

    /// omp may have been installed, updated or moved (a tool run ended).
    pub(super) fn redetect_omp(&mut self) {
        let recorded = self.context.omp.clone();
        self.spawn_worker("omp-detect", move || {
            Sched::OmpFound(crate::gateway::resolve_omp(recorded.as_deref())).into()
        });
    }

    pub(super) fn step_schedules(&mut self, now: Instant) {
        self.track_intervals(now);
        if self.barrier.is_none()
            && !self.stopping
            && let Some(next) = self.step_relay_update(now)
        {
            self.wake_within(next.saturating_duration_since(now));
        }
        // An on-demand owner about to exit and a draining one start nothing new.
        if !self.background_wanted() || self.barrier.is_some() || self.stopping {
            return;
        }
        let mut next: Vec<Instant> = Vec::new();
        // Usage.
        if self.omp.is_some()
            && !self.sched.usage_fetching
            && let Some(at) = self.sched.next_usage
        {
            if now >= at {
                self.sched.begin_usage_fetch(now);
                self.dirty.usage = true;
                let ctx = self.job_ctx();
                self.spawn_worker("usage", move || {
                    Sched::Usage(super::mutate::fetch_usage(&ctx)).into()
                });
            } else {
                next.push(at);
            }
        }
        // App update check.
        if self.cfg.check_app_updates
            && (self.sched.updatable().is_ok() || self.mobile.relay().is_some())
            && !self.sched.app_checking()
            && !self.sched.downloading
            && !self.sched.applying
        {
            if now >= self.sched.next_app {
                self.sched.next_app = now + CHECK_EVERY;
                self.spawn_app_check();
            } else {
                next.push(self.sched.next_app);
            }
        }
        // omp update check.
        if self.cfg.check_updates
            && !self.sched.omp_checking
            && let Some(omp) = self.omp.clone()
        {
            if now >= self.sched.next_omp {
                self.sched.next_omp = now + CHECK_EVERY;
                self.sched.begin_omp_check();
                self.dirty.omp = true;
                self.spawn_worker("omp-check", move || {
                    Sched::OmpChecked(omp.check_update().map_err(|e| e.to_string())).into()
                });
            } else {
                next.push(self.sched.next_omp);
            }
        }
        // Automatic config backup, then project passes, to the active destination (one lane
        // job at a time).
        let linked = self.sched.armed.1;
        if let Some(period) = self.sched.backup_period
            && linked
            && let Some(at) = self.sched.next_backup
        {
            if now < at {
                next.push(at);
            } else if self.backup_lane.is_free() {
                self.sched.next_backup = Some(now + period);
                self.claim_auto(
                    "Automatic settings backup".to_owned(),
                    LaneKind::ConfigBackup,
                    None,
                    false,
                    Arc::new(AtomicBool::new(false)),
                );
                let destination = self.cfg.backup_destination;
                let service = self.service.with_destination(destination);
                self.spawn_worker("backup-auto", move || {
                    let result = service.backup(false).map(drop).map_err(|e| e.to_string());
                    Sched::BackupAuto {
                        destination,
                        result,
                    }
                    .into()
                });
            }
        }
        if let Some(period) = self.sched.project_period
            && linked
            && let Some(at) = self.sched.next_project
        {
            if now >= at {
                self.sched.next_project = Some(now + period);
                if self.sched.pass.is_empty() {
                    let folders = self
                        .cfg
                        .project_sync
                        .iter()
                        .filter(|r| parts_of(r).any())
                        .map(|r| r.path.clone())
                        .collect();
                    self.sched.start_pass(folders);
                }
            } else {
                next.push(at);
            }
        }
        if self.backup_lane.is_free() {
            self.next_project_backup();
        }
        if let Some(at) = next.into_iter().min() {
            self.wake_within(at.saturating_duration_since(now));
        }
    }

    /// Applies interval, destination and sign-in changes to the backup and project timers: a
    /// destination that just became active and set up gets its first passes soon (its own sync
    /// state decides what is uploaded).
    fn track_intervals(&mut self, now: Instant) {
        let armed = (self.cfg.backup_destination, self.backup_linked());
        if armed != self.sched.armed {
            let s = &mut self.sched;
            if armed.0 != s.armed.0 {
                s.backup_error = None;
            }
            s.armed = armed;
            let (backup, project) = if armed.1 {
                (
                    s.backup_period.map(|_| now + BACKUP_FIRST),
                    s.project_period.map(|_| now + PROJECT_FIRST),
                )
            } else {
                (None, None)
            };
            s.next_backup = backup;
            s.next_project = project;
            s.pass.clear();
            self.dirty.backup = true;
        }
        let backup = self.cfg.drive_backup_interval.period();
        if backup != self.sched.backup_period {
            let was = std::mem::replace(&mut self.sched.backup_period, backup);
            self.sched.next_backup = match (was, backup) {
                (_, None) => None,
                (None, Some(_)) => Some(now + BACKUP_FIRST),
                (Some(_), Some(p)) => Some(now + p),
            };
        }
        let project = self.cfg.project_sync_interval.period();
        if project != self.sched.project_period {
            let was = std::mem::replace(&mut self.sched.project_period, project);
            self.sched.next_project = match (was, project) {
                (_, None) => None,
                (None, Some(_)) => Some(now + PROJECT_FIRST),
                (Some(_), Some(p)) => Some(now + p),
            };
            if project.is_none() {
                self.sched.pass.clear();
            }
        }
    }

    /// Starts the next folder of the running automatic pass.
    fn next_project_backup(&mut self) {
        if !self.sched.armed.1 {
            self.sched.pass.clear();
            return;
        }
        if self.sched.pass.is_empty() {
            return;
        }
        let service = self.service.with_destination(self.cfg.backup_destination);
        while let Some((path, index, total)) = self.sched.next_in_pass() {
            // The row may have been removed or turned off since the pass started.
            let Some(row) = self
                .cfg
                .project_sync
                .iter()
                .find(|r| r.path == path && parts_of(r).any())
            else {
                continue;
            };
            let want = parts_of(row);
            let excluded = row.excluded_sessions.clone();
            let root = self.root.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            self.claim_auto(
                format!(
                    "Automatic backup of {}",
                    deck_core::sessions::abbreviate_home(&path)
                ),
                LaneKind::ProjectBackup {
                    project: path.clone(),
                },
                Some((index, total)),
                true,
                cancel.clone(),
            );
            let reporter = Reporter::new(self.tx.clone(), None);
            self.spawn_worker("project-auto", move || {
                let result = backup::measure(&root, &path)
                    .map_err(|e| e.to_string())
                    .and_then(|sizes| {
                        let parts = usable_parts(want, &sizes, &excluded);
                        if !parts.any() {
                            // Nothing selected is usable (every session opted out): not a
                            // failure.
                            log::info!(
                                "automatic project backup of {}: nothing to back up",
                                path.display()
                            );
                            return Ok(());
                        }
                        service
                            .backup_project(&root, &path, parts, &excluded, false, &cancel, &|p| {
                                reporter.report(crate::gateway::jobs::progress_of(p));
                            })
                            .map(drop)
                            .map_err(|e| e.to_string())
                    });
                let cancelled = cancel.load(Ordering::Relaxed);
                Sched::ProjectAuto {
                    path,
                    result,
                    cancelled,
                }
                .into()
            });
            return;
        }
    }

    /// The schedules' own worker results.
    pub(super) fn on_schedule_fin(&mut self, fin: Sched) {
        let now = Instant::now();
        match fin {
            Sched::Usage(r) => {
                self.sched.usage_fetching = false;
                self.sched.next_usage = Some(now + USAGE_EVERY);
                match r {
                    Ok(s) => {
                        self.sched.usage = Some(s);
                        self.sched.usage_at = Some(crate::gateway::unix_ms());
                        self.sched.usage_error = None;
                    }
                    Err(e) => self.sched.usage_error = Some(e),
                }
                self.dirty.usage = true;
            }
            Sched::AppDetected(kind, kept) => {
                self.sched.kept = kept;
                self.sched.asset = self
                    .sched
                    .release_version()
                    .and_then(|version| selfupdate::asset_for(&kind, version));
                self.sched.install = Some(kind);
                self.dirty.app = true;
            }
            Sched::AppChecked { app, relay } => {
                self.sched.finish_app_check(app);
                if let Some(relay) = relay {
                    self.sched.relay.checked(relay, now);
                }
                self.dirty.app = true;
            }
            Sched::RelayChecked(result) => {
                self.dirty.app |= self.sched.relay.checked(result, now);
            }
            Sched::RelayRequested { generation, result } => {
                self.dirty.app |= self.sched.relay.finish_request(generation, result, now);
            }
            Sched::AppDownloaded(r) => {
                let s = &mut self.sched;
                s.downloading = false;
                match r {
                    Ok(staged) => {
                        s.stage_download(staged);
                        s.phase = UpdatePhase::Idle;
                    }
                    Err(e) if e == selfupdate::UpdateError::Cancelled.to_string() => {
                        s.phase = UpdatePhase::Idle;
                    }
                    Err(e) => s.phase = UpdatePhase::Failed(e),
                }
                self.dirty.app = true;
            }
            Sched::AppInstallDownloaded { key, result } => self.continue_app_install(key, result),
            Sched::AppApplied { result, kept } => {
                let s = &mut self.sched;
                s.applying = false;
                s.kept = kept;
                match result {
                    Ok(applied) => {
                        // The worker removed the installed download.
                        s.applied_version = s.downloaded.take().map(|staged| staged.version);
                        s.rolled_back_from = None;
                        s.phase = UpdatePhase::Applied(applied);
                        // The installed version takes over once nothing runs any more; the grace
                        // lets every client see the outcome first (a desktop restarts into it).
                        self.update_retire = Some(now + super::RETIRE_GRACE);
                    }
                    Err(phase) => s.phase = phase,
                }
                self.dirty.app = true;
            }
            Sched::AppWentBack(result) => {
                let s = &mut self.sched;
                s.applying = false;
                match result {
                    Ok((applied, version)) => {
                        s.rolled_back_from = Some(s.installed_version().to_owned());
                        s.applied_version = Some(version);
                        s.kept = None;
                        // A download of the release just left is of no use any more.
                        if let Some(old) = s.downloaded.take() {
                            let _ = std::fs::remove_dir_all(old.dir);
                        }
                        s.phase = UpdatePhase::Applied(applied);
                        // As after an update: the installed version takes over. New work stays
                        // out until it did.
                        self.update_retire = Some(now + super::RETIRE_GRACE);
                    }
                    Err(phase) => {
                        s.phase = phase;
                        self.admit_new_work();
                    }
                }
                self.dirty.app = true;
            }
            Sched::OmpFound(omp) => {
                let found = omp.is_some();
                let changed = self.omp.as_ref().map(|o| o.program().to_path_buf())
                    != omp.as_ref().map(|o| o.program().to_path_buf());
                self.omp = omp;
                if found && (changed || self.sched.next_usage.is_none()) {
                    self.sched.next_usage = Some(now + USAGE_FIRST);
                }
                if !found {
                    self.sched.next_usage = None;
                    self.sched.omp_status = None;
                }
                // A tool run may have updated it: re-read the version and the update state.
                self.sched.next_omp = now;
                self.refresh_omp_version();
                self.dirty.omp = true;
                self.dirty.gateway = true;
            }
            Sched::OmpVersion(r) => {
                match r {
                    Ok(v) => self.sched.omp_version = Some(v),
                    Err(e) => {
                        log::warn!("reading the omp version failed: {e}");
                        self.sched.omp_version = None;
                    }
                }
                self.dirty.omp = true;
            }
            Sched::OmpChecked(r) => {
                self.sched.omp_checking = false;
                self.sched.omp_checked = Some(crate::gateway::unix_ms());
                self.sched.omp_status = Some(r);
                self.dirty.omp = true;
            }
            Sched::Accounts(r) => {
                let s = &mut self.sched;
                s.account_busy = false;
                match r {
                    Ok(accounts) => s.accounts = accounts,
                    Err(e) => s.backup_error = Some(e),
                }
                self.dirty.backup = true;
                if std::mem::take(&mut self.sched.account_again) {
                    self.load_accounts();
                }
                // Re-arm the timers for what is set up now.
                self.waker.now();
            }
            Sched::BackupAuto {
                destination,
                result,
            } => {
                self.release_auto_lane();
                self.sched.last_auto = Some(crate::gateway::unix_ms());
                match result {
                    Err(e) => {
                        log::warn!("automatic backup to {destination:?} failed: {e}");
                        // A destination switched away from meanwhile is not the one shown.
                        if destination == self.cfg.backup_destination {
                            self.sched.backup_error = Some(e);
                        }
                    }
                    Ok(()) => {
                        if destination == self.cfg.backup_destination {
                            self.sched.backup_error = None;
                        }
                    }
                }
                self.load_accounts();
            }
            Sched::ProjectAuto {
                path,
                result,
                cancelled,
            } => {
                self.release_auto_lane();
                // Only logged: the destination's `last_error` is the automatic config backup's,
                // and a cancelled folder is no failure.
                match result {
                    Err(_) if cancelled => {
                        log::info!("automatic project backup of {} cancelled", path.display());
                    }
                    Err(e) => {
                        log::warn!("automatic project backup of {} failed: {e}", path.display());
                    }
                    Ok(()) => {}
                }
                self.waker.now();
            }
            Sched::AutoProgress(progress) => {
                if self.backup_lane.progress(None, progress) {
                    self.dirty.backup = true;
                }
            }
        }
    }

    /// Puts automatic work on the backup lane.
    fn claim_auto(
        &mut self,
        label: String,
        kind: LaneKind,
        pass: Option<(u32, u32)>,
        cancellable: bool,
        cancel: Arc<AtomicBool>,
    ) {
        let job = LaneJob {
            label,
            kind,
            origin: LaneOrigin::Automatic,
            started_unix_ms: crate::gateway::unix_ms(),
            progress: None,
            pass,
            cancellable,
            cancelling: false,
        };
        self.claim_lane(job, cancel, None);
    }

    fn release_auto_lane(&mut self) {
        self.backup_lane.release(None);
        self.dirty.backup = true;
    }
}

pub(super) fn check_app(probe: Option<Probe>) -> Sched {
    Sched::AppChecked {
        app: selfupdate::latest().map_err(|e| e.to_string()),
        relay: probe.map(Probe::check),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn update_release(version: &str) -> Release {
        Release {
            version: version.to_owned(),
            tag: format!("v{version}"),
            page_url: format!("https://example.invalid/releases/tag/v{version}"),
        }
    }

    #[test]
    fn a_gateway_can_offer_its_own_release_to_an_older_desktop() {
        let mut s = Schedules::new(Instant::now(), false);
        s.install = Some(InstallKind::WindowsDir {
            dir: PathBuf::from("install"),
        });
        s.begin_app_check();
        s.finish_app_check(Ok(update_release(GATEWAY_VERSION)));

        let offered = s
            .app_view()
            .latest
            .expect("older desktops need the release");
        assert!(selfupdate::is_newer(&offered.version, "0.0.0"));
        let (download, _) = s
            .download_plan()
            .expect("same-version bundle repairs the desktop");
        assert_eq!(download.version, GATEWAY_VERSION);
    }

    #[test]
    fn advertising_a_release_does_not_allow_downgrading_the_gateway() {
        let mut s = Schedules::new(Instant::now(), false);
        s.install = Some(InstallKind::WindowsDir {
            dir: PathBuf::from("install"),
        });
        s.finish_app_check(Ok(update_release("0.0.0")));

        assert_eq!(
            s.app_view().latest.map(|r| r.version).as_deref(),
            Some("0.0.0")
        );
        assert!(matches!(
            s.download_refusal(),
            Some(GatewayError::Refused(_))
        ));
        assert!(s.download_plan().is_none());
    }

    fn auto_folder(project: &Path, pass: (u32, u32)) -> LaneJob {
        LaneJob {
            label: "Automatic backup of ~/b".to_owned(),
            kind: LaneKind::ProjectBackup {
                project: project.to_path_buf(),
            },
            origin: LaneOrigin::Automatic,
            started_unix_ms: 1,
            progress: None,
            pass: Some(pass),
            cancellable: true,
            cancelling: false,
        }
    }

    #[test]
    fn pass_folders_are_numbered_against_the_pass_they_started_in() {
        let mut s = Schedules::new(Instant::now(), false);
        s.start_pass(["/p/a", "/p/b", "/p/c"].map(PathBuf::from).into());
        let taken: Vec<(u32, u32)> = std::iter::from_fn(|| s.next_in_pass())
            .map(|(_, i, n)| (i, n))
            .collect();
        assert_eq!(taken, [(1, 3), (2, 3), (3, 3)]);
    }

    #[test]
    fn cancelling_an_automatic_folder_stops_it_and_drops_the_rest_of_its_pass() {
        let mut s = Schedules::new(Instant::now(), false);
        s.start_pass(["/p/a", "/p/b", "/p/c"].map(PathBuf::from).into());
        s.next_in_pass();
        let (path, index, total) = s.next_in_pass().expect("second folder");
        // The flag handed to the folder's backup.
        let seen_by_backup = Arc::new(AtomicBool::new(false));
        let mut lane = BackupLane::default();
        lane.claim(
            auto_folder(&path, (index, total)),
            seen_by_backup.clone(),
            None,
        );

        assert!(s.cancel_lane(&mut lane));
        assert!(seen_by_backup.load(Ordering::Relaxed));
        let shown = lane.job().expect("held until the folder ends");
        assert!(shown.cancelling);
        assert_eq!(shown.pass, Some((2, 3)));
        // `/p/c` is not started: the next pass comes on the next interval.
        assert_eq!(s.next_in_pass(), None);
        assert!(lane.release(None));
    }

    #[test]
    fn the_automatic_settings_backup_cannot_be_cancelled() {
        let mut s = Schedules::new(Instant::now(), false);
        s.start_pass(["/p/a"].map(PathBuf::from).into());
        let flag = Arc::new(AtomicBool::new(false));
        let mut lane = BackupLane::default();
        lane.claim(
            LaneJob {
                kind: LaneKind::ConfigBackup,
                cancellable: false,
                pass: None,
                ..auto_folder(Path::new("/p/a"), (1, 1))
            },
            flag.clone(),
            None,
        );
        assert!(!s.cancel_lane(&mut lane));
        assert!(!flag.load(Ordering::Relaxed));
        // A refused cancel leaves the pass alone.
        assert!(s.next_in_pass().is_some());
    }
}
