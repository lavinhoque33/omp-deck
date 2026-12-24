//! Managed sessions: launches (one at a time, the GUI's spawn pump), controllers and their
//! ticks, frontend views and their rights, closes, stops, kills and restarts, session-file
//! following, tab copies, live-control links and the manifest that lets a new owner re-attach
//! the backend sessions still alive (never launching a new omp for one that ended).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, SystemTime};

use deck_core::agents::LeafAnchor;
use deck_core::config::SessionView;
use deck_core::ctl::{
    CtlClient, CtlCommand, CtlReply, LiveSnapshot, NavigateOutcome, PendingUi, ctl_dir, ctl_env,
    prepare_ctl_dir, with_ctl,
};
use deck_core::mux::{Launch, Mux, MuxKind};
use deck_core::status::{self as core_status, StatusTarget};
use deck_term::{ClipboardPolicy, TermOptions, Terminal, Wake};
use serde::{Deserialize, Serialize};

use super::waits::Waits;
use super::{Engine, Fin, View, ViewOp};
use crate::controller::{
    Delivery, ModelFacts, Rejected, RequestKey, SessionController, SessionKey, SessionTarget,
};
use crate::gateway::protocol::{
    Attach, BackendRef, ControllerInfo, Done, GatewayError, Hello, InputRefused, LaunchSpec,
    ModelFactsView, Outcome, Refusal, Role, ScreenView, ServerEvent, SessionRole, SwitchInfo, Tool,
    Topic, TopicValue, ViewEnd, ViewRole, Welcome,
};
use crate::gateway::running::{ParkingStatus, RunningSnapshot};
use crate::gateway::server::{SideItem, ViewSide};
use crate::host_remote::HostRemote;
use crate::statusfmt::Activity;

/// The managed-session manifest in the identity's state directory.
pub(super) const MANIFEST: &str = "sessions.json";
/// A tab copy looks for its new session file this often…
const COPY_POLL: Duration = Duration::from_secs(1);
/// …for at most this long.
const COPY_TIMEOUT: Duration = Duration::from_secs(120);
/// The copy's file is at least this much younger than the launch request.
const COPY_SLACK: Duration = Duration::from_secs(2);
/// How long a restart waits for the killed backend session to disappear.
const RESTART_WAIT: Duration = Duration::from_secs(5);
/// How long a live-control command waits for the session's socket.
const CTL_CONNECT: Duration = Duration::from_secs(3);
/// The failure of a live-control job whose session ended before omp answered it.
const SESSION_ENDED: &str = "the session ended before omp answered";
/// Close polls while the controller still flushes.
const CLOSE_POLL: Duration = Duration::from_millis(50);
/// How often the sessions' live folders (terminal breadcrumbs) are re-read.
const LIVE_CWD_EVERY: Duration = Duration::from_secs(3);
/// A breadcrumb written this long before the pane started still belongs to its process.
const CRUMB_SLACK: Duration = Duration::from_secs(2);
/// How often a fresh session's reported (not yet written) file is looked for.
const FILE_RECHECK: Duration = Duration::from_secs(1);
const PARK_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// After omp refused a park, ask again this often while the session stays idle and detached
/// (an idle subagent stays live for omp's `task.agentIdleTtlMs`, 7 minutes by default).
const PARK_RETRY_AFTER_REFUSAL: Duration = Duration::from_secs(60);

/// When a ready, detached session's idle countdown began. The idle limit (the memory profile,
/// tightened under pressure) is applied to this start every time, so a profile or pressure
/// change moves the deadline without restarting the elapsed idle time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ParkDeadline {
    since: Instant,
    since_unix_ms: u64,
}

impl ParkDeadline {
    fn at(self, after: Duration) -> Instant {
        self.since + after
    }

    fn unix_ms(self, after: Duration) -> u64 {
        self.since_unix_ms + after.as_millis() as u64
    }
}

#[derive(Clone, Copy)]
enum Parking {
    /// `retry`: omp refused the last request (reason in `Managed::park_refusal`); ask again
    /// then, without a new countdown, unless the session stops being ready meanwhile.
    Detached {
        deadline: Option<ParkDeadline>,
        retry: Option<Instant>,
    },
    Requested {
        id: u64,
        until: Instant,
    },
    Stopping {
        until: Instant,
    },
}

impl Parking {
    /// Detached, waiting for the session to be ready to count down.
    const WAITING: Parking = Parking::Detached {
        deadline: None,
        retry: None,
    };
    fn in_flight(self) -> bool {
        matches!(self, Self::Requested { .. } | Self::Stopping { .. })
    }
}

/// A restart in progress.
enum Restarting {
    /// omp is asked to end the session by itself, which it does only when nothing would be lost
    /// ([`Mutation::RestartIdle`]).
    Asked {
        key: RequestKey,
        ask: Ask,
        until: Instant,
    },
    /// The old process ends, then the new one is launched.
    Replacing,
}

#[derive(PartialEq, Eq)]
enum Ask {
    /// For the control socket, or omp's first state.
    Waiting,
    /// The `park_idle` request with this id.
    Sent(u64),
    Accepted,
    Refused(String),
}

/// Where a launch learns the backend that already holds its session name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Owner {
    /// The running snapshot: a live session keeps its backend.
    Snapshot,
    /// A startup re-attach keeps the backend recorded in the manifest, even while queued.
    Restored(MuxKind),
    /// A restart ended the old session (the snapshot may still list it until it refreshes):
    /// the relaunch takes the ordinary choice for its view, as a resume after a kill does.
    Restarted,
}

/// One request to open a session.
pub(super) struct LaunchJob {
    pub(super) spec: LaunchSpec,
    /// The journaled mutation (`None`: a startup re-attach).
    pub(super) key: Option<RequestKey>,
    /// Use `spec.mux_name` as is (restart, re-attach) instead of resolving it.
    pub(super) exact: bool,
    /// Which backend the launch's name lives on.
    pub(super) owner: Owner,
    /// Startup re-attach: only if the backend session still exists.
    pub(super) restore: bool,
    pub(super) tool: Option<Tool>,
    /// A paired device's launch: its folder must still lead inside these when prepared.
    pub(super) confine: Option<crate::gateway::jobs::Confine>,
    /// Tool-only attachment: not a persistent frontend-owned session.
    pub(super) agent_child: Option<SessionKey>,
}

/// A launch prepared on a worker.
pub(crate) struct Prepared {
    job: LaunchJob,
    name: Option<String>,
    ctl_key: Option<String>,
    created: bool,
    mux: Option<Mux>,
    launch: Result<Launch, String>,
    /// The view the session runs in: what was asked for only where the backend can carry it.
    view: SessionView,
    /// A re-attach whose backend session ended meanwhile: dropped quietly.
    gone: bool,
}

pub(super) struct CopyWatch {
    src_id: String,
    since: SystemTime,
    deadline: Instant,
    next: Instant,
    busy: bool,
}

/// The extension keeps pending requests in creation order; never expose an absent UI hook.
fn controller_pending_ui(snapshot: Option<&LiveSnapshot>, ui_hook: bool) -> &[PendingUi] {
    if !ui_hook {
        return &[];
    }
    let pending = snapshot.map_or(&[][..], |snapshot| snapshot.pending_ui.as_slice());
    &pending[..pending.len().min(8)]
}

struct PendingCtl {
    key: Option<RequestKey>,
    leaf: Option<PendingLeaf>,
}

struct PendingLeaf {
    root: PathBuf,
    connection: u64,
    /// Only device navigations project the reply as a phone result.
    device_entry: Option<String>,
}

struct LiveLeaf {
    file: PathBuf,
    connection: u64,
    anchor: Option<LeafAnchor>,
    unpinned_reply: Option<UnpinnedLeafReply>,
    /// `Some(None)` means the reply arrived before the session's first snapshot.
    reply_tree_after: Option<Option<u64>>,
}

struct UnpinnedLeafReply {
    leaf: Option<String>,
    file_len: Option<u64>,
}

impl LiveLeaf {
    fn for_file<'a>(slot: &'a mut Option<Self>, file: &Path, connection: u64) -> &'a mut Self {
        if slot
            .as_ref()
            .is_some_and(|state| !state.matches(file, connection))
        {
            *slot = None;
        }
        slot.get_or_insert_with(|| Self {
            file: file.to_path_buf(),
            connection,
            anchor: None,
            unpinned_reply: None,
            reply_tree_after: None,
        })
    }

    fn matches(&self, file: &Path, connection: u64) -> bool {
        self.connection == connection && super::spelling::same_spelling(&self.file, file)
    }

    fn initial_anchor(&self, file: &Path, connection: u64) -> Option<LeafAnchor> {
        if !self.matches(file, connection) {
            return None;
        }
        if let Some(anchor) = &self.anchor {
            return Some(anchor.clone());
        }
        let reply = self.unpinned_reply.as_ref()?;
        let file_len = std::fs::metadata(&self.file).ok()?.len();
        (reply.file_len == Some(file_len)).then(|| LeafAnchor {
            leaf: reply.leaf.clone(),
            tail: None,
        })
    }

    fn reply_leaf(
        &self,
        file: &Path,
        connection: u64,
        snapshot_arrival: Option<u64>,
    ) -> Option<Option<String>> {
        if self.reply_tree_after != Some(snapshot_arrival) || !self.matches(file, connection) {
            return None;
        }
        self.anchor
            .as_ref()
            .map(|anchor| anchor.leaf.clone())
            .or_else(|| self.unpinned_reply.as_ref().map(|reply| reply.leaf.clone()))
    }
}

/// The persistent live-control link of a managed session, independent of UI subscriptions.
pub(super) struct LiveLink {
    pub(super) client: CtlClient,
    queued: Vec<(Option<RequestKey>, CtlCommand, Instant)>,
    pending: HashMap<u64, PendingCtl>,
    seen: (bool, Option<Arc<LiveSnapshot>>),
    seen_ui_hook: bool,
    subscribed: Option<(bool, bool)>,
    tools: bool,
    probe_deadline: Instant,
    /// [`CtlCommand::EditorState`] questions under way (request id, when sent), see
    /// [`Engine::ask_editors`].
    editor: Vec<(u64, Instant)>,
    leaf: Option<LiveLeaf>,
    snapshot_arrival: Option<u64>,
    connection: u64,
}

impl LiveLink {
    /// The jobs waiting on this link: queued for the socket, or sent and not yet answered.
    fn into_jobs(self) -> impl Iterator<Item = RequestKey> {
        let queued = self.queued.into_iter().filter_map(|(key, _, _)| key);
        queued.chain(self.pending.into_values().filter_map(|pending| pending.key))
    }

    fn observe_leaf_snapshot(
        &mut self,
        interest: &super::interest::Interest,
        snapshot: &LiveSnapshot,
        controller_path: Option<&Path>,
    ) {
        if self
            .seen
            .1
            .as_ref()
            .is_some_and(|previous| previous.session_file != snapshot.session_file)
        {
            self.leaf = None;
        }
        let Some(file) = snapshot.session_file.as_deref().or(controller_path) else {
            self.leaf = None;
            return;
        };
        let state = LiveLeaf::for_file(&mut self.leaf, file, self.connection);
        state.reply_tree_after = None;
        let Some(tail) = &snapshot.tail else {
            if state
                .unpinned_reply
                .as_ref()
                .is_some_and(|reply| reply.leaf != snapshot.leaf)
            {
                state.unpinned_reply = None;
            }
            return;
        };
        state.unpinned_reply = None;
        if state
            .anchor
            .as_ref()
            .is_none_or(|a| a.leaf != snapshot.leaf || a.tail.as_ref() != Some(tail))
        {
            let anchor = LeafAnchor {
                leaf: snapshot.leaf.clone(),
                tail: Some(tail.clone()),
            };
            interest.anchor_transcript(file, &anchor);
            state.anchor = Some(anchor);
        }
    }

    fn observe_leaf_reply(
        &mut self,
        interest: &super::interest::Interest,
        file: &Path,
        reply: &CtlReply,
        tree_after: Option<Option<u64>>,
    ) {
        let state = LiveLeaf::for_file(&mut self.leaf, file, self.connection);
        let anchor = LeafAnchor {
            leaf: reply.leaf.clone(),
            tail: reply.tail.clone(),
        };
        let file_len = anchor
            .tail
            .is_none()
            .then(|| std::fs::metadata(file).ok().map(|m| m.len()))
            .flatten();
        interest.anchor_transcript(file, &anchor);
        state.reply_tree_after = tree_after;
        if anchor.tail.is_some() {
            state.anchor = Some(anchor);
            state.unpinned_reply = None;
        } else {
            state.anchor = None;
            state.unpinned_reply = Some(UnpinnedLeafReply {
                leaf: anchor.leaf,
                file_len,
            });
        }
    }
}

pub(super) struct Managed {
    pub(super) ctl: SessionController,
    pub(super) role: SessionRole,
    pub(super) label: String,
    pub(super) cwd: PathBuf,
    pub(super) mux: Option<Mux>,
    pub(super) mux_name: Option<String>,
    /// The view it runs in (see [`ControllerInfo::view`]); what a restart keeps.
    pub(super) view: SessionView,
    /// argv as requested (`omp` not yet resolved): what a restart runs again.
    argv: Vec<String>,
    pub(super) tool: Option<Tool>,
    agent_child: Option<SessionKey>,
    pub(super) ctl_key: Option<String>,
    ctl_expect: bool,
    ctl_probed: bool,
    spawned_ms: u64,
    /// A journaled close waiting for the controller to settle.
    closing: Option<RequestKey>,
    /// The user stopped or killed the process: its exit is not a crash, whatever the signal.
    stopped: bool,
    /// Set only for a deliberately detached backend session.
    parking: Option<Parking>,
    restarting: Option<Restarting>,
    /// omp's reason for refusing the last park request (meaningful while `Detached { retry: Some }`).
    park_refusal: Option<String>,
    /// The view owning focus, geometry, palette and the clipboard.
    controlling: Option<u64>,
    copy: Option<CopyWatch>,
    pub(super) live: Option<LiveLink>,
    model: Option<ModelFactsView>,
    model_at: Option<Instant>,
    /// The folder omp last reported in the session's breadcrumb (see [`read_live_cwd`]).
    live_cwd: Option<PathBuf>,
    /// The activity the Controllers topic last carried: under TSP omp's state comes from OSC
    /// 7501 reports and the document, not the title, so a change of it is its own reason to
    /// republish.
    published_activity: Activity,
    /// When the gateway joined a session that already ran.
    joined: Option<Instant>,
    waits: Waits,
}

impl Managed {
    pub(super) fn initial_leaf_anchor(&self, path: &Path) -> Option<LeafAnchor> {
        let link = self.live.as_ref().filter(|link| link.client.connected())?;
        let connection = link.client.connection_serial();
        let anchor = link.leaf.as_ref()?.initial_anchor(path, connection)?;
        (link.client.connected() && link.client.connection_serial() == connection).then_some(anchor)
    }

    pub(super) fn tree_leaf(&self, path: &Path) -> Option<Option<String>> {
        let link = self.live.as_ref().filter(|link| link.client.connected())?;
        let connection = link.client.connection_serial();
        let state = link.leaf.as_ref();
        let arrival = link.client.snapshot_arrival();
        if let Some(leaf) = state.and_then(|state| state.reply_leaf(path, connection, arrival)) {
            return (link.client.connected() && link.client.connection_serial() == connection)
                .then_some(leaf);
        }
        // A new snapshot can arrive between engine steps. Do not use the previously
        // observed one if its association was cleared when the controller changed files.
        if link.snapshot_arrival == arrival
            && state.is_none_or(|state| !state.matches(path, connection))
        {
            return None;
        }
        let snapshot = link.client.latest()?;
        let file = snapshot
            .session_file
            .as_deref()
            .or(self.ctl.session_path())?;
        (super::spelling::same_spelling(file, path)
            && link.client.connected()
            && link.client.connection_serial() == connection)
            .then(|| snapshot.leaf.clone())
    }

    fn set_session_path(&mut self, path: Option<PathBuf>) -> bool {
        if self.ctl.session_path() != path.as_deref()
            && let Some(link) = &mut self.live
            && link.leaf.as_ref().is_some_and(|leaf| {
                path.as_deref()
                    .is_none_or(|path| !super::spelling::same_spelling(&leaf.file, path))
            })
        {
            link.leaf = None;
        }
        self.ctl.set_session_path(path)
    }

    /// Includes commands queued for the live socket, not just the terminal injector.
    pub(super) fn checkpoint_pending_command(&self) -> bool {
        self.ctl.is_busy()
            || self
                .ctl
                .requests()
                .any(|record| !record.delivery.is_final())
            || self.live.as_ref().is_some_and(|link| {
                !link.queued.is_empty()
                    || !link.pending.is_empty()
                    || link
                        .client
                        .latest()
                        .is_some_and(|snapshot| snapshot.main_idle == Some(false))
            })
    }

    pub(super) fn parking_in_flight(&self) -> bool {
        self.parking.is_some_and(Parking::in_flight)
            || matches!(self.restarting, Some(Restarting::Asked { .. }))
    }

    /// Its process ends to be replaced: no session end to tell anybody about.
    pub(super) fn restarting(&self) -> bool {
        self.restarting.is_some()
    }

    fn supports_parking(&self) -> bool {
        self.role == SessionRole::Session
            && self.mux.is_some()
            && self.copy.is_none()
            && !self.exited()
            && self
                .live
                .as_ref()
                .is_some_and(|link| link.client.connection_with_feature("park_idle").is_some())
    }

    fn matches_launch(&self, spec: &LaunchSpec, name: Option<&str>) -> bool {
        (spec.session_path.is_some() && self.ctl.session_path() == spec.session_path.as_deref())
            || (name.is_some() && self.mux_name.as_deref() == name)
    }

    /// The session's control socket is connected, or known to exist from `running`.
    fn live_control(&self, running: Option<&RunningSnapshot>) -> bool {
        self.live.as_ref().is_some_and(|l| l.client.connected())
            || self
                .ctl_key
                .as_deref()
                .zip(running)
                .is_some_and(|(key, running)| running.has_ctl(key))
    }

    /// [`Self::live_control`], or the socket may still be on its way: omp shows its composer
    /// before the gateway has connected.
    pub(super) fn may_have_live_control(&self, running: Option<&RunningSnapshot>) -> bool {
        (self.ctl_key.is_some() && !self.ctl_probed) || self.live_control(running)
    }

    /// The launch created the session with the control extension.
    pub(super) fn ctl_expect(&self) -> bool {
        self.ctl_expect
    }

    /// omp answers a message typed while it works in a side conversation
    /// ([`LiveSnapshot::steer_aside`]).
    pub(super) fn steers_aside(&self) -> bool {
        self.live
            .as_ref()
            .and_then(|link| link.seen.1.as_ref())
            .is_some_and(|snapshot| snapshot.steer_aside)
    }

    pub(super) fn is_direct(&self) -> bool {
        self.mux.is_none()
    }

    pub(super) fn exited(&self) -> bool {
        self.ctl.terminal().is_exited()
    }

    /// The session's indicator as every client shows it; an exit the user asked for is clean.
    pub(super) fn status(&self) -> crate::status::TabStatus {
        use crate::status::TabStatus;
        match self.ctl.status(false) {
            TabStatus::Exited { .. } if self.stopped => TabStatus::Exited { clean: true },
            status => status,
        }
    }

    /// The folder omp runs in now (its breadcrumb), else the one it was launched in.
    pub(super) fn current_cwd(&self) -> &Path {
        self.live_cwd.as_deref().unwrap_or(&self.cwd)
    }

    /// The folder omp last reported, if any.
    pub(super) fn live_cwd(&self) -> Option<&Path> {
        self.live_cwd.as_deref()
    }

    /// The view owning focus and geometry.
    pub(super) fn controlling(&self) -> Option<u64> {
        self.controlling
    }

    pub(super) fn display_label(&self) -> String {
        if !self.label.is_empty() {
            return self.label.clone();
        }
        self.ctl
            .terminal()
            .title()
            .filter(|t| !t.is_empty())
            .map_or_else(
                || {
                    self.cwd
                        .file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
                },
                str::to_owned,
            )
    }
}

/// A re-attachable backend session (safe metadata only: no argv, no environment).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ManifestEntry {
    kind: MuxKind,
    name: String,
    cwd: PathBuf,
    session_path: Option<PathBuf>,
    label: String,
    #[serde(default)]
    view: SessionView,
}

/// Whether this version understands a [`MANIFEST`] file.
pub(super) fn readable_manifest(bytes: &[u8]) -> Result<(), String> {
    serde_json::from_slice::<Vec<ManifestEntry>>(bytes)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

impl LaunchJob {
    fn abandoned_agent_attach(&self, needed: impl FnOnce(&SessionKey) -> bool) -> bool {
        self.agent_child.as_ref().is_some_and(|key| !needed(key))
    }

    fn restore_manifest_entry(&self) -> Option<ManifestEntry> {
        if self.agent_child.is_some() {
            return None;
        }
        let Owner::Restored(kind) = self.owner else {
            return None;
        };
        if !self.restore {
            return None;
        }
        Some(ManifestEntry {
            kind,
            name: self.spec.mux_name.clone()?,
            cwd: self.spec.cwd.clone(),
            session_path: self.spec.session_path.clone(),
            label: self.spec.label.clone(),
            view: self.spec.view,
        })
    }
}

pub(super) struct Sessions {
    pub(super) managed: Vec<Managed>,
    launches: VecDeque<LaunchJob>,
    /// The ctl key of the launch being prepared (`Some(None)`: one without a key).
    launching: Option<Option<String>>,
    manifest: PathBuf,
    manifest_dirty: bool,
    restored: bool,
    direct_seq: u64,
    /// Accepted `Submit` mutations whose record has not reached a final delivery.
    pub(super) submits: HashMap<RequestKey, SessionKey>,
    last_running: Option<Arc<crate::gateway::running::RunningSnapshot>>,
    /// A live-folder read is running.
    cwd_busy: bool,
    cwd_next: Option<Instant>,
}

impl Sessions {
    pub(super) fn new(manifest: PathBuf) -> Sessions {
        Sessions {
            managed: Vec::new(),
            launches: VecDeque::new(),
            launching: None,
            manifest,
            manifest_dirty: false,
            restored: false,
            direct_seq: 0,
            submits: HashMap::new(),
            last_running: None,
            cwd_busy: false,
            cwd_next: None,
        }
    }

    pub(super) fn find(&self, key: &SessionKey) -> Option<usize> {
        self.managed.iter().position(|m| m.ctl.target().key == *key)
    }

    pub(super) fn launch_pending(&self) -> bool {
        self.launching.is_some() || !self.launches.is_empty()
    }

    /// Fresh conversations can be announced by a surviving host before omp writes a header.
    pub(super) fn manifest_attached(&self) -> bool {
        self.restored && !self.launch_pending()
    }

    /// The manifest is written again (a session's re-launch folder changed).
    pub(super) fn touch_manifest(&mut self) {
        self.manifest_dirty = true;
    }

    pub(super) fn busy_controllers(&self) -> usize {
        self.managed.iter().filter(|m| m.ctl.is_busy()).count()
    }

    /// Direct-PTY programs still running: each holds the owner until it exits.
    pub(super) fn direct_programs(&self) -> usize {
        self.managed
            .iter()
            .filter(|m| m.is_direct() && !m.exited())
            .count()
    }

    pub(super) fn closing(&self) -> bool {
        self.managed.iter().any(|m| m.closing.is_some())
    }

    pub(super) fn set_theme(&mut self, theme: deck_term::TermTheme) {
        for m in &mut self.managed {
            m.ctl.terminal_mut().set_theme(theme);
        }
    }

    /// Drops every controller: backend clients detach, the sessions keep running.
    pub(super) fn drop_all(&mut self) {
        self.managed.clear();
    }

    pub(super) fn queue(&mut self, job: LaunchJob) {
        self.launches.push_back(job);
    }

    fn cancel_agent_child_attach(&mut self, key: &SessionKey) {
        self.launches
            .retain(|job| job.agent_child.as_ref() != Some(key));
    }

    /// Removes the queued launches `client` asked for (not one already being prepared) and
    /// returns their keys; the others keep their order.
    pub(super) fn take_launches_of(&mut self, client: &str) -> Vec<RequestKey> {
        let mut taken = Vec::new();
        self.launches.retain_mut(|j| match &j.key {
            Some(k) if k.client == client => {
                taken.extend(j.key.take());
                false
            }
            _ => true,
        });
        taken
    }
}

/// `omp` or `omp --resume <abs path>`.
pub(super) fn omp_argv(session_path: Option<&Path>) -> Vec<String> {
    let mut argv = vec!["omp".to_owned()];
    if let Some(p) = session_path {
        argv.push("--resume".to_owned());
        argv.push(p.to_string_lossy().into_owned());
    }
    argv
}

/// The session file a session follows given the files its process has open: the first one
/// while it knows none, or the only one when omp moved on (`/new`, `/fork`, `/resume`).
pub(super) fn followed_path<'a>(
    current: Option<&Path>,
    files: &'a [PathBuf],
) -> Option<&'a PathBuf> {
    match (current, files) {
        (None, [first, ..]) => Some(first),
        (Some(cur), [only]) if only != cur => Some(only),
        _ => None,
    }
}

#[cfg(unix)]
fn direct(cwd: &Path, argv: &[String], env: Vec<(String, String)>) -> Result<Launch, String> {
    // `direct_launch` carries the terminal environment, `PI_NOTIFICATIONS=off` included.
    let mut spec = deck_core::mux::direct_launch(cwd, argv);
    spec.env.extend(env);
    Ok(Launch::Pty(spec))
}

#[cfg(not(unix))]
fn direct(_cwd: &Path, _argv: &[String], _env: Vec<(String, String)>) -> Result<Launch, String> {
    Err("the OmpDeck session host (omp-deck-host.exe) was not found".to_owned())
}

fn open_terminal(
    launch: Launch,
    mux: Option<&Mux>,
    opts: TermOptions,
    wake: Wake,
) -> Result<Terminal, String> {
    match launch {
        Launch::Host(spec) => {
            let Some(Mux::Host(host)) = mux else {
                return Err("the OmpDeck session host is not available".to_owned());
            };
            let remote = HostRemote::new(host.namespace().clone(), spec);
            Ok(Terminal::connect_headless(Box::new(remote), opts, wake))
        }
        #[cfg(unix)]
        Launch::Pty(spec) => {
            let spec = deck_term::SpawnSpec {
                program: spec.program,
                args: spec.args,
                cwd: spec.cwd,
                env: spec.env,
                tmux_client: matches!(mux, Some(Mux::Tmux(_))),
            };
            Terminal::spawn_headless(spec, opts, wake).map_err(|e| e.to_string())
        }
        #[cfg(not(unix))]
        Launch::Pty(_) => Err("local terminals are not available on this platform".to_owned()),
    }
}

fn turn_boundary(previous: Activity, current: Activity) -> bool {
    let active = |activity| matches!(activity, Activity::Busy | Activity::Attention);
    active(previous) != active(current)
}

/// A controller event to deliver, with the record it refers to.
struct Delivered {
    target: SessionTarget,
    event: crate::controller::ControllerEvent,
    record: Option<crate::controller::RequestRecord>,
}

impl Engine {
    // ---- lookup -------------------------------------------------------------------------------

    /// The index of the controller `t` addresses, if `t` is current.
    pub(super) fn check_target(&self, t: &SessionTarget) -> Result<usize, GatewayError> {
        if t.epoch != self.epoch {
            return Err(GatewayError::StaleEpoch {
                current: self.epoch,
            });
        }
        let Some(i) = self.sess.find(&t.key) else {
            return Err(GatewayError::Refused("that session is closed".to_owned()));
        };
        let cur = self.sess.managed[i].ctl.target();
        if cur.generation != t.generation {
            return Err(GatewayError::Rejected(Rejected::Stale {
                current: cur.clone(),
            }));
        }
        Ok(i)
    }

    pub(super) fn screen(&self, t: &SessionTarget) -> Result<ScreenView, GatewayError> {
        let i = self.check_target(t)?;
        let s = self.sess.managed[i].ctl.terminal().screen_text();
        Ok(ScreenView {
            lines: s.lines,
            cursor_row: s.cursor_row,
            cursor_col: s.cursor_col,
        })
    }

    pub(super) fn worktree_sessions(&self, path: &Path) -> Vec<(SessionTarget, String)> {
        self.sess
            .managed
            .iter()
            .filter(|m| !m.exited() && m.current_cwd().starts_with(path))
            .map(|m| (m.ctl.target().clone(), m.display_label()))
            .collect()
    }

    pub(super) fn controller_infos(&self) -> Vec<ControllerInfo> {
        let snap = self.running.latest();
        self.sess
            .managed
            .iter()
            .map(|m| {
                let target = m.ctl.target().clone();
                let views = self
                    .views
                    .values()
                    .filter(|v| v.target.key == target.key)
                    .count();
                let live_control = m.live_control(snap.as_deref());
                let snapshot = m.live.as_ref().and_then(|link| link.client.latest());
                ControllerInfo {
                    progress: snapshot
                        .as_ref()
                        .and_then(|snapshot| snapshot.progress.clone()),
                    pending_ui: controller_pending_ui(
                        snapshot.as_deref(),
                        m.live.as_ref().is_some_and(|link| link.client.ui_hook()),
                    )
                    .to_vec(),
                    waits: m.waits.list().to_vec(),
                    current_thinking: snapshot
                        .as_ref()
                        .and_then(|snapshot| snapshot.model.as_ref())
                        .map(|model| model.thinking.clone()),
                    browser_pages: self.browser_pages(snapshot.as_deref()).to_vec(),
                    role: m.role.clone(),
                    label: m.display_label(),
                    cwd: m.cwd.clone(),
                    session_path: m.ctl.session_path().map(Path::to_path_buf),
                    backend: match (&m.mux, &m.mux_name) {
                        (Some(mux), Some(name)) => BackendRef::Mux {
                            kind: mux.kind(),
                            name: name.clone(),
                        },
                        _ => BackendRef::Direct,
                    },
                    title: m.ctl.terminal().title().map(str::to_owned),
                    activity: m.ctl.activity(),
                    exit_code: m.ctl.terminal().exit_code(),
                    status: m.status(),
                    stopped: m.stopped,
                    busy: m.ctl.is_busy() || self.checkpoint_restore_busy(m.ctl.target()),
                    current_model: m.ctl.current_model(),
                    pending_switch: m.ctl.pending_switch().map(SwitchInfo::from),
                    assumed_switch: m.ctl.assumed_switch().map(SwitchInfo::from),
                    ctl_expect: m.ctl_expect,
                    live_control,
                    spawned_unix_ms: m.spawned_ms,
                    ctl_key: m.ctl_key.clone(),
                    live_cwd: m.live_cwd.clone(),
                    requests: m.ctl.requests().cloned().collect(),
                    views,
                    controlled: m.controlling.is_some(),
                    view: m.view,
                    target,
                }
            })
            .collect()
    }

    pub(super) fn live_value(&self, key: &SessionKey) -> TopicValue {
        match self.sess.find(key).map(|i| &self.sess.managed[i]) {
            Some(m) => {
                let link = m.live.as_ref();
                TopicValue::Live {
                    target: Some(m.ctl.target().clone()),
                    connected: link.is_some_and(|l| l.client.connected()),
                    snapshot: link
                        .and_then(|l| l.client.latest())
                        .map(|s| Box::new((*s).clone())),
                }
            }
            None => TopicValue::Live {
                target: None,
                connected: false,
                snapshot: None,
            },
        }
    }

    // ---- views --------------------------------------------------------------------------------

    pub(super) fn on_attach(
        &mut self,
        view: u64,
        hello: Hello,
        side: Arc<ViewSide>,
    ) -> Result<Welcome, Refusal> {
        if self.stopping {
            return Err(Refusal::ShuttingDown);
        }
        if !hello.profile.same_as(&self.profile) {
            return Err(Refusal::ProfileMismatch {
                served: self.profile.clone(),
            });
        }
        if let Some(m) = &self.barrier {
            return Err(Refusal::Maintenance(m.clone()));
        }
        if hello.role == Role::Supervisor {
            return Err(Refusal::NotAllowed(
                "the supervisor cannot attach to sessions".to_owned(),
            ));
        }
        let Some(Attach { target, view: role }) = hello.attach else {
            return Err(Refusal::NotAllowed("not a view".to_owned()));
        };
        self.attach_view(view, target, role, side, None, Some(hello.client_id))
            .map_err(|current| Refusal::Stale { current })?;
        Ok(self.welcome())
    }

    /// Registers view `view` of `target` for a device's link (`owner`) or a window's client id
    /// (`window`). `Err` holds the session's current target when `target` is not current.
    pub(super) fn attach_view(
        &mut self,
        view: u64,
        target: SessionTarget,
        role: ViewRole,
        side: Arc<ViewSide>,
        owner: Option<u64>,
        window: Option<String>,
    ) -> Result<(), Option<SessionTarget>> {
        let found = self.sess.find(&target.key);
        let current = found.map(|i| self.sess.managed[i].ctl.target().clone());
        let Some(i) = found.filter(|_| target.epoch == self.epoch) else {
            return Err(current);
        };
        if current.as_ref() != Some(&target) {
            return Err(current);
        }
        if self.sess.managed[i].parking_in_flight() {
            return Err(current);
        }
        let notify: deck_term::OutputNotify = {
            let weak: Weak<ViewSide> = Arc::downgrade(&side);
            Arc::new(move || {
                if let Some(s) = weak.upgrade() {
                    s.signal();
                }
            })
        };
        let parking_on = self.park_after().is_some();
        let m = &mut self.sess.managed[i];
        m.parking = None;
        self.dirty.parking |= parking_on;
        if m.agent_child.take().is_some() {
            self.sess.manifest_dirty = true;
        }
        let sub = Arc::new(m.ctl.terminal().subscribe_output(notify));
        if role == ViewRole::Controlling {
            // The previous controlling view keeps typing; focus, geometry and the clipboard
            // move to the new one (a device has no clipboard: it gets focus and geometry).
            if let Some(prev) = m.controlling.replace(view)
                && let Some(pv) = self.views.get_mut(&prev)
            {
                pv.role = ViewRole::Input;
                pv.sub.set_clipboard_owner(false);
            }
            if owner.is_none() {
                sub.set_clipboard_owner(true);
            }
        }
        m.ctl.terminal().set_visible(true);
        side.set_subscription(sub.clone());
        self.views.insert(
            view,
            View {
                side,
                target,
                role,
                sub,
                owner,
                window,
            },
        );
        self.dirty.controllers = true;
        Ok(())
    }

    pub(super) fn on_view_op(&mut self, view: u64, op: ViewOp) {
        let Some(v) = self.views.get(&view) else {
            return;
        };
        let (target, role, side) = (v.target.clone(), v.role, v.side.clone());
        let Some(i) = self.sess.find(&target.key) else {
            return;
        };
        if matches!(&op, ViewOp::Input(..) | ViewOp::Clipboard(..))
            && self.checkpoint_restore_busy(&target)
        {
            side.push(SideItem::Refused(InputRefused::Rejected(Rejected::Busy)));
            return;
        }
        let controlling = self.sess.managed[i].controlling == Some(view);
        let m = &mut self.sess.managed[i];
        match op {
            ViewOp::Input(bytes, meta) => {
                if role == ViewRole::Observer {
                    side.push(SideItem::Refused(InputRefused::NotAllowed));
                    return;
                }
                // Validated against the view's target: a restarted or re-pathed session refuses
                // it (InputHeld is soft: the view goes on).
                if let Err(r) = m.ctl.write_input(&target, &bytes, meta) {
                    side.push(SideItem::Refused(InputRefused::Rejected(r)));
                }
            }
            ViewOp::Clipboard(bytes) => {
                if !controlling || m.ctl.terminal().write_frontend_reply(&bytes).is_err() {
                    side.push(SideItem::Refused(InputRefused::NoClipboardRead));
                }
            }
            ViewOp::Focus(focused) => {
                if controlling {
                    m.ctl.terminal_mut().set_focused(focused);
                }
            }
            ViewOp::Resize(cols, rows, cw, ch) => {
                if controlling {
                    m.ctl.terminal_mut().resize(cols, rows, cw, ch);
                }
            }
            ViewOp::Palette(p) => {
                if controlling {
                    m.ctl.terminal_mut().set_palette(p);
                }
            }
            ViewOp::Kill => {
                if role == ViewRole::Observer {
                    side.push(SideItem::Refused(InputRefused::NotAllowed));
                    return;
                }
                self.kill_session(i, None);
            }
        }
    }

    /// A view ended: it never closes the controller or cancels its commands.
    pub(super) fn on_view_gone(&mut self, view: u64) {
        let Some(v) = self.views.remove(&view) else {
            return;
        };
        if let Some(i) = self.sess.find(&v.target.key) {
            let others = self.views.values().any(|o| o.target.key == v.target.key);
            let parking_on = self.park_after().is_some();
            let m = &mut self.sess.managed[i];
            if m.controlling == Some(view) {
                m.controlling = None;
                m.ctl.terminal_mut().set_focused(false);
            }
            if !others {
                m.ctl.terminal().set_visible(false);
                if parking_on {
                    self.dirty.parking = true;
                    if m.supports_parking() {
                        m.parking = Some(Parking::WAITING);
                    }
                }
            }
        }
        self.dirty.controllers = true;
    }

    /// Ends every view of `session` with `end`.
    pub(super) fn end_views(&mut self, session: &SessionKey, end: ViewEnd) {
        self.views.retain(|_, v| {
            if v.target.key == *session {
                v.side.push(SideItem::Ended(end));
                false
            } else {
                true
            }
        });
        if let Some(i) = self.sess.find(session) {
            self.sess.managed[i].controlling = None;
        }
    }

    /// A client that left will never answer: its draft confirmations are declined.
    pub(super) fn decline_confirmations(&mut self, client: &str) {
        // Commands a worktree flow typed for this client are its to confirm too.
        let mut flows = self.worktree_owned(client);
        flows.extend(self.defer.owned(client));
        for m in &mut self.sess.managed {
            let target = m.ctl.target().clone();
            let ids: Vec<_> = m
                .ctl
                .requests()
                .filter(|r| {
                    (r.key.client == client || flows.contains(&r.key))
                        && matches!(r.delivery, Delivery::AwaitingConfirm { .. })
                })
                .map(|r| r.id)
                .collect();
            for id in ids {
                m.ctl.answer(&target, id, false);
            }
        }
        self.dirty.controllers = true;
    }

    /// Client `client` lost the right to run commands (a paired device revoked, or its
    /// `control` lowered): its controller requests that have not written a byte yet (draft
    /// confirmations included) and its queued launches are cancelled and journaled so. Work
    /// already writing, or a launch already starting, finishes.
    pub(super) fn cancel_client_work(&mut self, client: &str) {
        let mut cancelled = false;
        for m in &mut self.sess.managed {
            cancelled |= m.ctl.cancel_client(client);
        }
        let gone = self.sess.take_launches_of(client);
        if !gone.is_empty() {
            self.sync_ctl_keep();
        }
        for key in gone {
            self.job_finished(key, Err::<Box<Done>, _>(GatewayError::Cancelled));
        }
        self.cancel_worktree_work(client);
        if cancelled {
            // Their ends reach the journal and the clients on the next tick.
            self.dirty.controllers = true;
            self.waker.now();
        }
    }

    // ---- model observations -------------------------------------------------------------------

    pub(super) fn observe_model(
        &mut self,
        target: &SessionTarget,
        facts: ModelFactsView,
    ) -> Result<(), GatewayError> {
        let i = self.check_target(target)?;
        self.sess.managed[i].model = Some(facts);
        self.run_observe(i, Instant::now());
        Ok(())
    }

    fn run_observe(&mut self, i: usize, now: Instant) {
        let m = &mut self.sess.managed[i];
        // omp's in-memory state is authoritative, including before the first saved message.
        // GUI observations remain the fallback for sessions without live model reporting.
        let live = m.live.as_ref().and_then(|l| l.client.latest());
        let facts = if let Some(model) = live.as_ref().and_then(|s| s.model.as_ref()) {
            ModelFacts {
                model: Some(&model.selector),
                thinking: Some(&model.thinking),
                configured: model.thinking_configured.as_deref(),
                shown: Some(&model.selector),
                shown_is_default: false,
            }
        } else if let Some(f) = m.model.as_ref() {
            ModelFacts {
                model: f.model.as_deref(),
                thinking: f.thinking.as_deref(),
                configured: f.configured.as_deref(),
                shown: f.shown.as_deref(),
                shown_is_default: f.shown_is_default,
            }
        } else {
            ModelFacts::default()
        };
        let progress = m.ctl.observe_model(now, facts);
        m.model_at = progress.wake_in.map(|d| now + d);
        let target = m.ctl.target().clone();
        if let Some(d) = progress.wake_in {
            self.wake_within(d);
        }
        if let Some(sw) = progress.unconfirmed {
            self.to_guis(&ServerEvent::ModelUnconfirmed {
                target,
                switch: SwitchInfo::from(&sw),
            });
        }
        self.dirty.controllers = true;
    }

    // ---- per step -----------------------------------------------------------------------------

    pub(super) fn step_sessions(&mut self, now: Instant) {
        self.restore_once();
        self.pump_launches();
        self.tick_controllers(now);
        self.poll_closes(now);
        self.follow_session_files();
        self.poll_copies(now);
        self.drive_live(now);
        self.step_waits(now);
        self.ask_editors(now);
        self.poll_parking(now);
        self.update_status_target();
        self.step_agent_tools(now);
        self.poll_agent_child_attaches(now);
        self.poll_live_cwds(now);
        if self.sess.manifest_dirty {
            self.save_manifest();
        }
    }

    /// Since when each session waits for the user. Follows [`Self::drive_live`], whose snapshots
    /// it reads.
    fn step_waits(&mut self, now: Instant) {
        for m in &mut self.sess.managed {
            let exited = m.exited();
            let link = m.live.as_ref().filter(|_| !exited);
            let listed = link.is_some_and(|l| l.seen_ui_hook);
            let pending = controller_pending_ui(link.and_then(|l| l.seen.1.as_deref()), listed);
            let asks = !exited && m.ctl.activity() == Activity::Attention;
            let joining = m
                .joined
                .is_some_and(|at| now.duration_since(at) < super::waits::JOINING);
            let file = m.ctl.session_path().filter(|_| joining);
            self.dirty.controllers |= m.waits.observe(asks, listed, pending, || {
                // omp writes the call a dialog belongs to and then nothing until it is answered.
                let now = crate::gateway::unix_ms();
                file.and_then(|f| std::fs::metadata(f).ok()?.modified().ok())
                    .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                    .map_or(now, |t| (t.as_millis() as u64).min(now))
            });
        }
    }

    fn tick_controllers(&mut self, now: Instant) {
        let mut delivered: Vec<Delivered> = Vec::new();
        let mut exited: Vec<SessionKey> = Vec::new();
        let mut checkpoint_turns = Vec::new();
        let mut observe: Vec<usize> = Vec::new();
        let mut wake: Option<Duration> = None;
        let mut changed = false;
        let mut running_changed = false;
        for (i, m) in self.sess.managed.iter_mut().enumerate() {
            let tick = m.ctl.tick(now);
            let activity = m.ctl.activity();
            if tick.terminal.title_changed.is_some() || activity != m.published_activity {
                running_changed |=
                    m.mux_name.is_some() && turn_boundary(m.published_activity, activity);
                if m.published_activity == Activity::Busy
                    && activity == Activity::Idle
                    && let Some(path) = m.ctl.session_path()
                    && self.conns.values().any(|conn| {
                        conn.subs.iter().any(
                            |topic| matches!(topic, Topic::Checkpoints(session) if session == path),
                        )
                    })
                {
                    checkpoint_turns.push(path.to_owned());
                }
                m.published_activity = activity;
                changed = true;
            }
            if tick.terminal.exited.is_some() {
                changed = true;
                exited.push(m.ctl.target().key.clone());
            }
            let target = m.ctl.target().clone();
            for event in tick.driven.events {
                changed = true;
                let id = match &event {
                    crate::controller::ControllerEvent::Confirm { id, .. }
                    | crate::controller::ControllerEvent::Ended { id, .. } => *id,
                };
                delivered.push(Delivered {
                    target: target.clone(),
                    record: m.ctl.request(id).cloned(),
                    event,
                });
            }
            if let Some(d) = tick.driven.wake_in {
                wake = Some(wake.map_or(d, |w| w.min(d)));
            }
            if m.model_at.is_some_and(|t| t <= now) {
                observe.push(i);
            } else if let Some(t) = m.model_at {
                let d = t.saturating_duration_since(now);
                wake = Some(wake.map_or(d, |w| w.min(d)));
            }
        }
        if running_changed {
            // Stamp the boundary without waiting for the next periodic backend poll.
            self.running.poke();
        }
        for path in checkpoint_turns {
            self.refresh_checkpoints(&path);
        }
        if let Some(d) = wake {
            self.wake_within(d);
        }
        if changed {
            self.dirty.controllers = true;
        }
        for i in observe {
            self.run_observe(i, now);
        }
        self.deliver(delivered);
        for key in exited {
            self.on_exited(&key);
        }
    }

    /// Confirmations go only to the client that submitted the request; a final delivery also
    /// finishes its journaled `Submit`.
    fn deliver(&mut self, delivered: Vec<Delivered>) {
        for d in delivered {
            let Some(record) = d.record else {
                continue;
            };
            // A worktree flow's typed command reports to the client that started the flow, and a
            // command typed on a client's behalf ([`super::deferred`]) to that client.
            let client = self
                .worktree
                .owner(&record.key)
                .or_else(|| self.defer.owner(&record.key))
                .unwrap_or(&record.key.client)
                .to_owned();
            self.to_client(
                &client,
                &ServerEvent::Controller {
                    target: d.target.clone(),
                    event: d.event.clone(),
                },
            );
            if !matches!(d.event, crate::controller::ControllerEvent::Ended { .. }) {
                continue;
            }
            self.worktree_request_ended(&record);
            self.deferred_request_ended(&record);
            self.review_ended(&record.key, Some(&record.delivery));
            if self.sess.submits.remove(&record.key).is_some() {
                let mut record = record;
                let key = self.journaled_key(record.key.clone());
                record.key = key.clone();
                self.finish_journal(&key, Outcome::Done(Box::new(Done::Submitted(record))));
            }
        }
    }

    fn on_exited(&mut self, key: &SessionKey) {
        self.drop_background_opener(key);
        let Some(i) = self.sess.find(key) else {
            return;
        };
        let m = &mut self.sess.managed[i];
        let target = m.ctl.target().clone();
        let tool = m.tool.clone();
        let copy_failed = m.copy.take().is_some();
        self.sess.manifest_dirty = true;
        if copy_failed {
            self.to_guis(&ServerEvent::CopyResult {
                target,
                result: Err("the copy ended before its session file appeared".to_owned()),
            });
        }
        if tool.is_some() {
            // An update or install run ended: pick up the (new) omp and its version.
            self.redetect_omp();
        }
    }

    fn poll_closes(&mut self, now: Instant) {
        let mut done: Vec<usize> = Vec::new();
        for (i, m) in self.sess.managed.iter_mut().enumerate() {
            if m.closing.is_some() {
                if m.ctl.can_close(now) {
                    done.push(i);
                } else {
                    self.soon = Some(
                        self.soon
                            .map_or(now + CLOSE_POLL, |s| s.min(now + CLOSE_POLL)),
                    );
                }
            }
        }
        for i in done.into_iter().rev() {
            let key = self.sess.managed[i].closing.take();
            let session = self.remove_session(i, ViewEnd::Closed, now);
            log::debug!("closed {session}");
            if let Some(key) = key {
                self.job_finished(key, Ok(Done::Unit));
            }
        }
    }

    /// Combine backend inventory with scheduler state only when publishing Running.
    pub(super) fn running_view(&self) -> RunningSnapshot {
        let mut snap = self
            .running
            .latest()
            .as_deref()
            .cloned()
            .unwrap_or_default();
        let Some(park_after) = self.park_after() else {
            return snap;
        };
        snap.parking
            .extend(snap.park_capabilities.drain().map(|(name, supported)| {
                let status = if supported {
                    ParkingStatus::NotScheduled
                } else {
                    ParkingStatus::Unsupported
                };
                (name, status)
            }));
        for m in &self.sess.managed {
            let Some(name) = m.mux_name.as_deref().filter(|n| snap.is_alive(n)) else {
                continue;
            };
            if snap.owner_of(name) != m.mux.as_ref().map(Mux::kind) {
                continue;
            }
            if self
                .views
                .values()
                .any(|v| v.target.key == m.ctl.target().key)
            {
                snap.parking.remove(name);
                continue;
            }
            if let Some(state) = m.parking {
                let status = match state {
                    Parking::Detached {
                        deadline: Some(due),
                        ..
                    } => ParkingStatus::Countdown {
                        deadline_unix_ms: due.unix_ms(park_after),
                    },
                    Parking::Detached {
                        deadline: None,
                        retry,
                    } => {
                        if let (Some(_), Some(reason)) = (retry, &m.park_refusal) {
                            snap.park_refusals.insert(name.to_owned(), reason.clone());
                        }
                        ParkingStatus::WaitingForIdle
                    }
                    Parking::Requested { .. } => ParkingStatus::Checking,
                    Parking::Stopping { .. } => ParkingStatus::Stopping,
                };
                snap.parking.insert(name.to_owned(), status);
            }
        }
        snap
    }

    fn poll_parking(&mut self, now: Instant) {
        let park_after = self.park_after();
        for i in (0..self.sess.managed.len()).rev() {
            if self.sess.managed[i].restarting() {
                self.poll_restart(i, now);
                continue;
            }
            let m = &self.sess.managed[i];
            // Never viewed since it started or was adopted (a gateway restart or update, a
            // restart without a tab): it waits like a session whose last view closed. An agent's
            // child that never had a tab stays up: its opener re-attaches it by backend name.
            if m.parking.is_none()
                && park_after.is_some()
                && m.agent_child.is_none()
                && m.supports_parking()
                && !self
                    .views
                    .values()
                    .any(|v| v.target.key == m.ctl.target().key)
            {
                self.sess.managed[i].parking = Some(Parking::WAITING);
                self.dirty.parking = true;
            }
            let m = &self.sess.managed[i];
            let Some(parking) = m.parking else {
                continue;
            };
            let target = m.ctl.target();
            let viewed = self.views.values().any(|v| v.target.key == target.key);
            if m.exited() {
                // Backend teardown follows PTY exit. Don't let a concurrent reopen attach to
                // that dying backend (or start a second writer for the same journal).
                let gone = m.mux_name.as_ref().is_some_and(|name| {
                    self.running
                        .latest()
                        .is_some_and(|snap| !snap.is_alive(name))
                });
                if gone {
                    self.remove_session(i, ViewEnd::Closed, now);
                    self.waker.now();
                } else {
                    self.running.poke();
                    self.wake_within(CLOSE_POLL);
                }
                continue;
            }
            match parking {
                Parking::Requested { until, .. } | Parking::Stopping { until } => {
                    if now < until {
                        self.wake_within(until - now);
                    }
                    continue;
                }
                Parking::Detached { .. } => {}
            }
            let Some(park_after) = park_after else {
                // Disabling parking must not cancel work this controller already accepted.
                self.sess.managed[i].parking = None;
                self.dirty.parking = true;
                continue;
            };
            let ready = !self.stopping
                && self.barrier.is_none()
                && !viewed
                && self.sess.launching.is_none()
                && self.end_blocker(i).is_none();
            let Parking::Detached { deadline, retry } = parking else {
                continue;
            };
            let m = &mut self.sess.managed[i];
            if !ready {
                // Activity or a view in between: the next attempt starts a fresh countdown.
                if deadline.is_some() || retry.is_some() {
                    m.parking = Some(Parking::WAITING);
                    self.dirty.parking = true;
                }
                continue;
            }
            if let Some(at) = retry {
                // Ready ever since the refused request: ask again once the retry is due.
                if now < at {
                    self.wake_within(at - now);
                    continue;
                }
            } else {
                let due = deadline.unwrap_or(ParkDeadline {
                    since: now,
                    since_unix_ms: crate::gateway::unix_ms(),
                });
                if now < due.at(park_after) {
                    if deadline.is_none() {
                        m.parking = Some(Parking::Detached {
                            deadline: Some(due),
                            retry: None,
                        });
                        self.dirty.parking = true;
                    }
                    self.wake_within(due.at(park_after) - now);
                    continue;
                }
            }
            let (Some(link), Some(root)) = (m.live.as_ref(), m.ctl.session_path()) else {
                continue;
            };
            let Some(connection) = link.client.connection_with_feature("park_idle") else {
                m.parking = Some(Parking::WAITING);
                self.dirty.parking = true;
                continue;
            };
            let expires_at = crate::gateway::unix_ms() + PARK_REQUEST_TIMEOUT.as_millis() as u64;
            let id = link.client.send_on(
                connection,
                CtlCommand::ParkIdle {
                    root: root.to_path_buf(),
                    expires_at,
                },
            );
            // Reopens wait briefly for the normal exit. A lost reply does not prove refusal,
            // so reaching this deadline fails the reopen rather than attaching to a dying omp.
            let until = now + PARK_REQUEST_TIMEOUT + CTL_CONNECT;
            m.parking = Some(Parking::Requested { id, until });
            self.dirty.parking = true;
            self.wake_within(until - now);
        }
    }

    /// What keeps session `i` from being ended by omp itself, as far as it shows here (omp checks
    /// the rest: drafts, queued messages, jobs, live subagents, the saved file).
    fn end_blocker(&self, i: usize) -> Option<&'static str> {
        let m = &self.sess.managed[i];
        let target = m.ctl.target();
        let Some(snapshot) = m.live.as_ref().and_then(|link| link.client.latest()) else {
            return Some("it runs without live control");
        };
        if !snapshot.pending_ui.is_empty() || m.ctl.activity() == Activity::Attention {
            Some("it waits for your answer")
        } else if m.ctl.activity() != Activity::Idle
            || snapshot.main_idle != Some(true)
            || !m.ctl.terminal().accepts_input()
            || m.checkpoint_pending_command()
        {
            Some("it is working")
        } else if self.checkpoint_restore_busy(target) || self.checkpoint_deferred_pending(target) {
            Some("a checkpoint rollback is running")
        } else if self.has_live_parking_child(&target.key) {
            Some("a session it opened is still running")
        } else if m.ctl.session_path().is_none()
            || snapshot.session_file.as_deref() != m.ctl.session_path()
        {
            Some("its conversation is not saved yet")
        } else {
            None
        }
    }

    /// Restarts session `i` if omp agrees to end it: see [`Ask`].
    pub(super) fn begin_restart_idle(&mut self, i: usize, key: RequestKey) {
        let m = &self.sess.managed[i];
        let refusal = if m.exited() {
            Some("it is not running")
        } else if m.restarting() || m.closing.is_some() {
            Some("it is already ending")
        } else if m.mux.is_none() || m.ctl_key.is_none() {
            Some("it runs without live control")
        } else if m.agent_child.is_some() {
            Some("another session's agent opened it")
        } else if self.waits_for_ci(&m.ctl.target().key) {
            Some("it waits for GitHub runs")
        } else {
            None
        };
        if let Some(why) = refusal {
            self.job_failed(key, GatewayError::Refused(why.to_owned()));
            return;
        }
        self.ensure_live(i);
        self.sess.managed[i].restarting = Some(Restarting::Asked {
            key,
            ask: Ask::Waiting,
            until: Instant::now() + CTL_CONNECT,
        });
        self.waker.now();
    }

    fn poll_restart(&mut self, i: usize, now: Instant) {
        let blocker = self.end_blocker(i);
        let m = &mut self.sess.managed[i];
        let exited = m.exited();
        let Some(Restarting::Asked { ask, until, .. }) = &mut m.restarting else {
            return;
        };
        let expired = now >= *until;
        let refused = match ask {
            Ask::Refused(why) => std::mem::take(why),
            // The rest is what every restart does: wait for the backend to let go, launch again.
            Ask::Accepted | Ask::Sent(_) if exited => {
                if let Some(Restarting::Asked { key, .. }) = m.restarting.take() {
                    self.begin_restart(i, key, None);
                }
                return;
            }
            _ if exited => "it is not running".to_owned(),
            // A message typed at that very moment makes omp stay.
            Ask::Accepted if expired => "omp did not end it".to_owned(),
            Ask::Sent(_) if expired => "omp did not answer".to_owned(),
            Ask::Accepted | Ask::Sent(_) => {
                let left = *until - now;
                self.wake_within(left);
                return;
            }
            Ask::Waiting => {
                let link = m.live.as_ref();
                let known = link.is_some_and(|l| l.client.latest().is_some())
                    && m.ctl.activity() != Activity::Unknown;
                let connection = link.and_then(|l| l.client.connection_with_feature("park_idle"));
                match (blocker, connection, link.zip(m.ctl.session_path())) {
                    _ if !known && !expired => {
                        let left = *until - now;
                        self.wake_within(left);
                        return;
                    }
                    (Some(why), ..) => why.to_owned(),
                    (None, Some(connection), Some((link, root))) => {
                        let id = link.client.send_on(
                            connection,
                            CtlCommand::ParkIdle {
                                root: root.to_path_buf(),
                                expires_at: crate::gateway::unix_ms()
                                    + PARK_REQUEST_TIMEOUT.as_millis() as u64,
                            },
                        );
                        *ask = Ask::Sent(id);
                        *until = now + PARK_REQUEST_TIMEOUT + CTL_CONNECT;
                        self.wake_within(PARK_REQUEST_TIMEOUT + CTL_CONNECT);
                        return;
                    }
                    _ => "its version cannot check whether it is safe to end".to_owned(),
                }
            }
        };
        if let Some(Restarting::Asked { key, .. }) = m.restarting.take() {
            self.job_failed(key, GatewayError::Refused(refused));
        }
    }

    /// Removes controller `i`: its last events are delivered, its unfinished submits end with
    /// their record (or Cancelled), its views end with `end`.
    fn remove_session(&mut self, i: usize, end: ViewEnd, now: Instant) -> SessionKey {
        let mut m = self.sess.managed.remove(i);
        self.dirty.parking |= self.park_after().is_some();
        let target = m.ctl.target().clone();
        let driven = m.ctl.drive(now);
        let delivered = driven
            .events
            .into_iter()
            .map(|event| {
                let id = match &event {
                    crate::controller::ControllerEvent::Confirm { id, .. }
                    | crate::controller::ControllerEvent::Ended { id, .. } => *id,
                };
                Delivered {
                    target: target.clone(),
                    record: m.ctl.request(id).cloned(),
                    event,
                }
            })
            .collect();
        self.deliver(delivered);
        let pending: Vec<RequestKey> = self
            .sess
            .submits
            .iter()
            .filter(|(_, s)| **s == target.key)
            .map(|(k, _)| k.clone())
            .collect();
        for key in pending {
            self.sess.submits.remove(&key);
            let last = m.ctl.request_by_key(&key);
            self.review_ended(&key, last.map(|r| &r.delivery));
            let mut outcome = match last {
                Some(r) if r.delivery.is_final() => {
                    Outcome::Done(Box::new(Done::Submitted(r.clone())))
                }
                _ => Outcome::Cancelled,
            };
            let journaled = self.journaled_key(key);
            if let Outcome::Done(done) = &mut outcome
                && let Done::Submitted(r) = &mut **done
            {
                r.key = journaled.clone();
            }
            self.finish_journal(&journaled, outcome);
        }
        // Views of the removed controller.
        self.views.retain(|_, v| {
            if v.target.key == target.key {
                v.side.push(SideItem::Ended(end));
                false
            } else {
                true
            }
        });
        if let Some(Restarting::Asked { key, .. }) = m.restarting.take() {
            self.job_failed(key, GatewayError::Refused("it was closed".to_owned()));
        }
        // In-flight live-control commands of the session will never be answered.
        if let Some(link) = m.live.take() {
            for key in link.into_jobs() {
                self.job_failed(
                    key,
                    GatewayError::Failed("the session was closed".to_owned()),
                );
            }
        }
        drop(m);
        self.sess.manifest_dirty = true;
        self.dirty.controllers = true;
        self.running.poke();
        self.sync_ctl_keep();
        target.key
    }

    // ---- session controls ---------------------------------------------------------------------

    /// Begins a journaled close: polled until the controller settled. A direct program is
    /// killed first when asked to.
    pub(super) fn begin_close(&mut self, i: usize, key: RequestKey, kill_direct: bool) {
        let parking_on = self.park_after().is_some();
        let m = &mut self.sess.managed[i];
        if parking_on && m.supports_parking() {
            // The frontend drops its own view. Retain accepted work and any other views.
            m.parking = Some(Parking::WAITING);
            self.dirty.parking = true;
            self.job_finished(key, Ok(Done::Unit));
            return;
        }
        if kill_direct && m.is_direct() && !m.exited() {
            m.ctl.terminal_mut().kill();
        }
        m.closing = Some(key);
    }

    /// Ends this session's process only (`key`: the journaled Kill; `None`: a view's kill).
    pub(super) fn kill_session(&mut self, i: usize, key: Option<RequestKey>) {
        let m = &mut self.sess.managed[i];
        m.stopped = true;
        match (&m.mux, &m.mux_name) {
            (Some(mux), Some(name)) => {
                let (mux, name) = (mux.clone(), name.clone());
                self.spawn_worker("kill", move || {
                    let result = mux.kill(&name).map_err(|e| e.to_string());
                    match key {
                        Some(key) => Fin::Mutation {
                            key,
                            result: result
                                .map(|()| Box::new(Done::Unit))
                                .map_err(GatewayError::Failed),
                        },
                        None => Fin::Logged {
                            what: "kill",
                            result,
                        },
                    }
                });
            }
            _ => {
                m.ctl.terminal_mut().kill();
                if let Some(key) = key {
                    self.job_finished(key, Ok(Done::Unit));
                }
            }
        }
    }

    /// The controllers of backend sessions `names` are about to be stopped by the user.
    pub(super) fn mark_stopped(&mut self, names: &[String]) {
        for m in &mut self.sess.managed {
            if m.mux_name.as_ref().is_some_and(|n| names.contains(n)) {
                m.stopped = true;
            }
        }
    }

    /// Graceful stop of this session's backend process only.
    pub(super) fn stop_session(&mut self, i: usize, key: RequestKey) {
        let m = &mut self.sess.managed[i];
        m.stopped = true;
        match &m.mux_name {
            Some(name) if m.mux.is_some() => {
                let (backends, name) = (self.backends.clone(), name.clone());
                self.spawn_worker("stop", move || {
                    let result = backends.stop(&name);
                    Fin::Mutation {
                        key,
                        result: result
                            .map(|()| Box::new(Done::Unit))
                            .map_err(GatewayError::Failed),
                    }
                });
            }
            // A direct child has no backend to stop gracefully: its PTY is hung up.
            _ => {
                m.ctl.terminal_mut().kill();
                self.job_finished(key, Ok(Done::Unit));
            }
        }
    }

    /// `view`: the view to relaunch in (`None`: the one the session runs in now).
    pub(super) fn begin_restart(&mut self, i: usize, key: RequestKey, view: Option<SessionView>) {
        let m = &mut self.sess.managed[i];
        m.restarting = Some(Restarting::Replacing);
        let session = m.ctl.target().key.clone();
        match (&m.mux, &m.mux_name) {
            (Some(mux), Some(name)) => {
                let (mux, name) = (mux.clone(), name.clone());
                self.spawn_worker("restart", move || {
                    let result = mux.kill(&name).map_err(|e| e.to_string()).and_then(|()| {
                        let start = Instant::now();
                        while mux.has_session(&name) {
                            if start.elapsed() > RESTART_WAIT {
                                return Err(format!("{name} did not end"));
                            }
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        Ok(())
                    });
                    Fin::Restarted {
                        key,
                        session,
                        view,
                        result,
                    }
                });
            }
            _ => {
                m.ctl.terminal_mut().kill();
                self.on_restarted(key, session, view, Ok(()));
            }
        }
    }

    /// The old process is gone: the controller is replaced by a launch of the same identity.
    pub(super) fn on_restarted(
        &mut self,
        key: RequestKey,
        session: SessionKey,
        view: Option<SessionView>,
        result: Result<(), String>,
    ) {
        if let Err(e) = result {
            if let Some(i) = self.sess.find(&session) {
                self.sess.managed[i].restarting = None;
            }
            self.job_failed(key, GatewayError::Failed(format!("restart: {e}")));
            return;
        }
        let Some(i) = self.sess.find(&session) else {
            self.job_failed(
                key,
                GatewayError::Failed("the session was closed".to_owned()),
            );
            return;
        };
        let m = &self.sess.managed[i];
        let argv = match m.role {
            SessionRole::Session => omp_argv(m.ctl.session_path()),
            SessionRole::Tool => m.argv.clone(),
        };
        let launch_view = match m.role {
            SessionRole::Session => view.unwrap_or(m.view),
            SessionRole::Tool => SessionView::Terminal,
        };
        // The same launch a resume after a kill makes: the folder omp runs in now (a `/move` or
        // worktree finish changed it since the launch) and the ordinary backend choice.
        let job = LaunchJob {
            spec: LaunchSpec {
                agent_child: false,
                mux_name: m.mux_name.clone(),
                cwd: m.current_cwd().to_path_buf(),
                session_path: m.ctl.session_path().map(Path::to_path_buf),
                label: m.label.clone(),
                argv,
                role: m.role.clone(),
                copy_of: None,
                view: launch_view,
            },
            key: Some(key),
            exact: true,
            owner: Owner::Restarted,
            restore: false,
            tool: m.tool.clone(),
            confine: None,
            agent_child: None,
        };
        self.remove_session(i, ViewEnd::Stale, Instant::now());
        self.sess.queue(job);
        self.pump_launches();
    }

    pub(super) fn set_session_path(&mut self, i: usize, path: Option<PathBuf>) -> SessionTarget {
        let m = &mut self.sess.managed[i];
        let key = m.ctl.target().key.clone();
        if m.set_session_path(path) {
            self.end_views(&key, ViewEnd::Stale);
        }
        self.sess.manifest_dirty = true;
        self.dirty.controllers = true;
        self.sess.managed[i].ctl.target().clone()
    }

    /// Queues a live-control command (it waits up to [`CTL_CONNECT`] for the socket).
    pub(super) fn queue_ctl(&mut self, i: usize, key: RequestKey, cmd: CtlCommand) {
        if self.checkpoint_restore_busy(self.sess.managed[i].ctl.target()) {
            self.job_failed(
                key,
                GatewayError::Refused("A checkpoint rollback is in progress".to_owned()),
            );
            return;
        }
        self.ensure_live(i);
        if let Some(link) = &mut self.sess.managed[i].live {
            link.queued
                .push((Some(key), cmd, Instant::now() + CTL_CONNECT));
        }
        self.waker.now();
    }

    /// Best-effort `cmd` to every running session, through the same connection/queue as journaled
    /// ctl work.
    pub(super) fn broadcast_ctl(&mut self, cmd: CtlCommand) {
        for i in 0..self.sess.managed.len() {
            if self.sess.managed[i].exited() || self.sess.managed[i].ctl_key.is_none() {
                continue;
            }
            self.ensure_live(i);
            if let Some(link) = &mut self.sess.managed[i].live {
                link.queued
                    .push((None, cmd.clone(), Instant::now() + CTL_CONNECT));
            }
        }
        // The Running monitor probes the control endpoint for every live backend name,
        // including sessions whose tabs/controllers have been detached.
        let managed_keys: HashSet<&String> = self
            .sess
            .managed
            .iter()
            .filter(|session| !session.exited())
            .filter_map(|session| session.ctl_key.as_ref())
            .collect();
        let detached: Vec<PathBuf> = self.running.latest().map_or_else(Vec::new, |snapshot| {
            snapshot
                .ctl
                .iter()
                .filter(|key| snapshot.alive.contains(*key) && !managed_keys.contains(key))
                .map(|key| ctl_dir(&self.ctl_ns, key))
                .collect()
        });
        if !detached.is_empty() {
            self.spawn_worker("ctl-broadcast", move || {
                // Keep clients alive through connection and reply; immediately dropping
                // a fire-and-forget client could discard its queued command. All endpoint
                // handshakes run concurrently and only this worker waits.
                let mut clients: Vec<_> = detached
                    .into_iter()
                    .map(|dir| (CtlClient::spawn(dir, || {}), None))
                    .collect();
                let deadline = Instant::now() + CTL_CONNECT;
                while !clients.is_empty() && Instant::now() < deadline {
                    clients.retain_mut(|(client, pending)| {
                        if pending.is_none() && client.connected() {
                            *pending = Some(client.send(cmd.clone()));
                        }
                        !client
                            .take_replies()
                            .iter()
                            .any(|(id, _)| Some(*id) == *pending)
                    });
                    if !clients.is_empty() {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                }
                Fin::Logged {
                    what: "session broadcast",
                    result: Ok(()),
                }
            });
        }
        self.waker.now();
    }

    fn ensure_live(&mut self, i: usize) {
        let m = &mut self.sess.managed[i];
        if m.live.is_some() {
            return;
        }
        let Some(ctl_key) = m.ctl_key.as_deref() else {
            return;
        };
        let w = self.waker.clone();
        let client = CtlClient::spawn(ctl_dir(&self.ctl_ns, ctl_key), move || w.now());
        m.live = Some(LiveLink {
            client,
            queued: Vec::new(),
            pending: HashMap::new(),
            seen: (false, None),
            seen_ui_hook: false,
            subscribed: None,
            tools: false,
            probe_deadline: Instant::now() + Duration::from_secs(10),
            editor: Vec::new(),
            leaf: None,
            snapshot_arrival: None,
            connection: 0,
        });
    }

    /// Relays each controller's question about omp's editor buffer
    /// ([`SessionController::editor_question`]) over live control; without live control nobody
    /// can say, and the controller hears that at once. The answer returns through
    /// [`drive_live`](Self::drive_live).
    fn ask_editors(&mut self, now: Instant) {
        let running = self.running.latest();
        for m in &mut self.sess.managed {
            let Some(since) = m.ctl.editor_question() else {
                continue;
            };
            let expected = m.may_have_live_control(running.as_deref());
            match m.live.as_mut() {
                Some(link) if link.client.connected() => {
                    if !link.editor.iter().any(|(_, sent)| *sent >= since) {
                        link.editor
                            .push((link.client.send(CtlCommand::EditorState), now));
                    }
                }
                // Its socket is there or about to be. The question stays open: the controller
                // stops waiting for an answer by itself.
                Some(link) if expected => link.client.connect_now(),
                _ => m.ctl.editor_answered(now, None),
            }
        }
    }

    fn drive_live(&mut self, now: Instant) {
        let mut finished: Vec<(RequestKey, Result<Done, GatewayError>)> = Vec::new();
        let mut changed: Vec<(SessionKey, bool)> = Vec::new();
        let mut replies = Vec::new();
        let mut drafts = Vec::new();
        let mut push_answers = Vec::new();
        let mut resolved = false;
        for i in 0..self.sess.managed.len() {
            let key = self.sess.managed[i].ctl.target().key.clone();
            // A session whose file is still unknown is followed over live control until omp
            // reports a written one: omp holds its jsonl open only between appends and drops the
            // handle on every atomic rewrite (the title, in the first turn), so the open-file poll
            // in `follow_session_files` can miss a fresh session for good — and its pushes and
            // live entries would carry no session.
            if let Some(link) = &self.sess.managed[i].live
                && now >= link.probe_deadline
            {
                self.sess.managed[i].ctl_probed = true;
            }
            let unresolved = {
                let m = &self.sess.managed[i];
                m.role == SessionRole::Session
                    && m.copy.is_none()
                    && !m.exited()
                    && m.ctl.session_path().is_none()
                    && (!m.ctl_probed || m.live.as_ref().is_some_and(|l| l.client.connected()))
            };
            if self.sess.managed[i].ctl_key.is_some() && !self.sess.managed[i].exited() {
                self.ensure_live(i);
            }
            let m = &mut self.sess.managed[i];
            let monitored = m.ctl_key.is_some();
            let busy = m
                .live
                .as_ref()
                .is_some_and(|l| !l.queued.is_empty() || !l.pending.is_empty());
            let tools = m.live.as_mut().is_some_and(|l| {
                if l.client.connected() && (!l.seen.0 || l.subscribed.is_none()) {
                    l.tools = l.client.features().iter().any(|f| f == "tools");
                }
                l.tools
            });
            let probing = !m.ctl_probed && m.ctl_key.is_some() && !m.exited();
            if m.exited() || (!monitored && !busy && !unresolved && !tools && !probing) {
                if let Some(link) = m.live.take() {
                    // An ended session answers none of its live-control commands: their jobs end
                    // here (a model change would otherwise stay open and block every drain).
                    finished.extend(
                        link.into_jobs()
                            .map(|key| (key, Err(GatewayError::Failed(SESSION_ENDED.to_owned())))),
                    );
                    changed.push((key, true));
                }
                continue;
            }
            let Some(link) = &mut m.live else {
                continue;
            };
            let connected = link.client.connected();
            let updates = link.client.take_updates();
            if connected {
                m.ctl_probed = true;
            }
            let subscription = (monitored || unresolved, tools);
            if connected && link.subscribed != Some(subscription) {
                link.client.send(CtlCommand::Subscribe {
                    snapshots: subscription.0,
                    tools: subscription.1,
                });
                link.subscribed = Some(subscription);
            }
            if connected {
                for (rk, cmd, _) in std::mem::take(&mut link.queued) {
                    let leaf = match &cmd {
                        CtlCommand::Navigate { root, entry_id, .. } => Some(PendingLeaf {
                            root: root.clone(),
                            connection: updates.connection,
                            device_entry: rk.as_ref().and_then(|key| {
                                (self.jobs.get(key)?.label == super::mutate::DEVICE_NAVIGATE_JOB)
                                    .then(|| entry_id.clone())
                            }),
                        }),
                        CtlCommand::ReanswerAsk { root, .. } => Some(PendingLeaf {
                            root: root.clone(),
                            connection: updates.connection,
                            device_entry: None,
                        }),
                        _ => None,
                    };
                    let rid = if let Some(leaf) = &leaf {
                        link.client.send_on(leaf.connection, cmd)
                    } else {
                        link.client.send(cmd)
                    };
                    link.pending.insert(rid, PendingCtl { key: rk, leaf });
                }
            } else {
                let (expired, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut link.queued)
                    .into_iter()
                    .partition(|(_, _, d)| *d <= now);
                link.queued = waiting;
                for rk in expired.into_iter().filter_map(|(rk, _, _)| rk) {
                    finished.push((
                        rk,
                        Err(GatewayError::Failed(
                            super::model_route::NO_SOCKET.to_owned(),
                        )),
                    ));
                }
                if let Some(d) = link.queued.iter().map(|(_, _, d)| *d).min() {
                    self.soon = Some(self.soon.map_or(d, |s| s.min(d)));
                }
            }
            let latest = updates.snapshot;
            let same_snapshot = match (&link.seen.1, &latest) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            };
            let reconnected = link.connection != 0 && link.connection != updates.connection;
            link.connection = updates.connection;
            if !connected || reconnected || latest.is_none() && link.seen.1.is_some() {
                link.leaf = None;
            }
            let mut snapshot = latest
                .as_deref()
                .filter(|_| connected && link.snapshot_arrival != updates.snapshot_arrival);
            link.snapshot_arrival = if connected {
                updates.snapshot_arrival
            } else {
                None
            };
            for (position, (rid, reply)) in updates.replies.into_iter().enumerate() {
                let newer_than_snapshot = position >= updates.replies_before_snapshot;
                if newer_than_snapshot && let Some(snapshot) = snapshot.take() {
                    link.observe_leaf_snapshot(&self.interest, snapshot, m.ctl.session_path());
                }
                if let Some(at) = self
                    .devices
                    .drafts
                    .iter()
                    .position(|d| d.rid == rid && &d.target == m.ctl.target())
                {
                    drafts.push((self.devices.drafts.swap_remove(at), reply));
                    continue;
                }
                if self.notify.phone.awaits(m.ctl.target(), rid) {
                    push_answers.push((m.ctl.target().clone(), rid, reply));
                    continue;
                }
                if let Some(at) = link.editor.iter().position(|(id, _)| *id == rid) {
                    let (_, sent) = link.editor.swap_remove(at);
                    m.ctl.editor_answered(sent, reply.editor_empty());
                    self.waker.now();
                    continue;
                }
                if let Some(Restarting::Asked { ask, .. }) = &mut m.restarting
                    && *ask == Ask::Sent(rid)
                {
                    *ask = if reply.ok {
                        Ask::Accepted
                    } else {
                        Ask::Refused(reply.error.unwrap_or_else(|| "omp refused".to_owned()))
                    };
                    self.waker.now();
                    continue;
                }
                if let Some(Parking::Requested { id, until }) = m.parking
                    && id == rid
                {
                    self.dirty.parking = true;
                    if reply.ok {
                        m.parking = Some(Parking::Stopping { until });
                    } else if reply.code.as_deref() == Some("park_refused") {
                        // Not ready by omp's own checks (e.g. an idle subagent still live):
                        // keep the reason visible and ask again later, without restarting the
                        // countdown.
                        let reason = reply.error.clone().unwrap_or_else(|| "refused".to_owned());
                        if m.park_refusal.as_deref() != Some(reason.as_str()) {
                            log::info!("parking {key} refused: {reason}");
                        }
                        m.park_refusal = Some(reason);
                        m.parking = Some(Parking::Detached {
                            deadline: None,
                            retry: Some(Instant::now() + PARK_RETRY_AFTER_REFUSAL),
                        });
                        self.waker.now();
                    } else if matches!(
                        reply.error.as_deref(),
                        Some("not connected" | "connection changed" | "control client stopped")
                    ) {
                        log::debug!(
                            "parking {key}: {}",
                            reply.error.as_deref().unwrap_or("refused")
                        );
                        m.parking = Some(Parking::WAITING);
                        self.waker.now();
                    }
                    continue;
                }
                replies.push((
                    key.clone(),
                    rid,
                    reply.ok,
                    reply.code.as_deref() == Some("root_mismatch"),
                    reply.error.clone(),
                ));
                if let Some(pending) = link.pending.remove(&rid) {
                    let result = match pending.leaf {
                        Some(leaf) => {
                            let root_matches = link.leaf.as_ref().is_none_or(|state| {
                                super::spelling::same_spelling(&state.file, &leaf.root)
                            }) && m.ctl.session_path().is_some_and(|file| {
                                super::spelling::same_spelling(file, &leaf.root)
                            });
                            if connected
                                && reply.ok
                                && root_matches
                                && leaf.connection == updates.connection
                            {
                                link.observe_leaf_reply(
                                    &self.interest,
                                    &leaf.root,
                                    &reply,
                                    newer_than_snapshot.then_some(updates.snapshot_arrival),
                                );
                            }
                            match leaf.device_entry {
                                Some(entry) => navigate_result(reply, &entry),
                                None => Ok(Done::Ctl(reply)),
                            }
                        }
                        None => Ok(Done::Ctl(reply)),
                    };
                    if let Some(key) = pending.key {
                        finished.push((key, result));
                    }
                }
            }
            if let Some(snapshot) = snapshot {
                link.observe_leaf_snapshot(&self.interest, snapshot, m.ctl.session_path());
            }
            if !subscription.0 {
                continue;
            }
            // The same snapshot is also used for the controller's status and file discovery.
            // omp writes a fresh session's file only when its first reply lands; until then
            // the reported path is checked again shortly (the snapshot may not change).
            let reported = unresolved
                .then(|| latest.as_ref().and_then(|s| s.session_file.as_ref()))
                .flatten();
            if let Some(path) = reported {
                if path.is_file() {
                    // The first file of a fresh session: never a generation change.
                    m.ctl.set_session_path(Some(path.clone()));
                    resolved = true;
                } else {
                    let d = now + FILE_RECHECK;
                    self.soon = Some(self.soon.map_or(d, |s| s.min(d)));
                }
            }
            let ui_hook = link.client.ui_hook();
            let same = link.seen.0 == connected && link.seen_ui_hook == ui_hook && same_snapshot;
            if !same {
                let previous = link.seen.1.as_deref();
                let current = latest.as_deref();
                let connection_changed = link.seen.0 != connected;
                let model_changed = previous.and_then(|s| s.model.as_ref())
                    != current.and_then(|s| s.model.as_ref());
                let progress_changed = previous.and_then(|s| s.progress.as_ref())
                    != current.and_then(|s| s.progress.as_ref());
                let pending_ui_changed = controller_pending_ui(previous, link.seen_ui_hook)
                    != controller_pending_ui(current, ui_hook);
                let pages_changed =
                    previous.map(|s| &s.browser_pages) != current.map(|s| &s.browser_pages);
                self.dirty.controllers |= connection_changed
                    || progress_changed
                    || model_changed
                    || pending_ui_changed
                    || pages_changed;
                link.seen_ui_hook = ui_hook;
                link.seen = (connected, latest);
                changed.push((key, connection_changed || model_changed));
            }
        }
        for (read, reply) in drafts {
            self.device_draft_reply(read, reply);
        }
        for (target, rid, reply) in push_answers {
            self.push_answer_reply(&target, rid, &reply);
        }
        for (key, rid, ok, root_mismatch, error) in replies {
            self.agent_tool_reply_done(&key, rid, ok, root_mismatch, error);
        }
        for (key, result) in finished {
            if let Some(change) = self.defer.model_changes.remove(&key) {
                self.model_change_finished(key, change, result);
                continue;
            }
            if let Some(steering) = self.defer.steers.remove(&key) {
                self.steer_finished(key, steering, result);
                continue;
            }
            if let Some(checked) = self.defer.checked.remove(&key) {
                self.secret_check_finished(key, checked, result);
                continue;
            }
            let label = self.jobs.get(&key).map(|j| j.label);
            let result = match label {
                Some("answer-ui") => answer_ui_result(result),
                // The extension's reply is the verdict: its refusal is the error.
                Some("session-label") => result.and_then(|d| match d {
                    Done::Ctl(reply) => {
                        crate::gateway::jobs::ctl_ok(reply, "omp did not set the label")
                    }
                    other => Ok(other),
                }),
                Some("advisor-save") => result.and_then(|d| match d {
                    Done::Ctl(reply) => {
                        crate::gateway::jobs::ctl_ok(reply, "omp did not save the advisors").map(
                            |d| match d {
                                Done::Ctl(r) => {
                                    Done::Message(r.message.unwrap_or_else(|| "Saved".to_owned()))
                                }
                                other => other,
                            },
                        )
                    }
                    other => Ok(other),
                }),
                _ => result,
            };
            self.job_finished(key, result);
        }
        if resolved {
            self.sess.manifest_dirty = true;
            self.dirty.controllers = true;
        }
        for (key, observe) in changed {
            if observe && let Some(i) = self.sess.find(&key) {
                self.run_observe(i, now);
            }
            self.changed(crate::gateway::protocol::Topic::Live(key));
        }
    }

    // ---- session files and copies -------------------------------------------------------------

    fn follow_session_files(&mut self) {
        let Some(snap) = self.running.latest() else {
            return;
        };
        if self
            .sess
            .last_running
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, &snap))
        {
            return;
        }
        self.sess.last_running = Some(snap.clone());
        let mut stale: Vec<SessionKey> = Vec::new();
        let mut followed: Vec<(PathBuf, PathBuf)> = Vec::new();
        for m in &mut self.sess.managed {
            if m.role != SessionRole::Session || m.copy.is_some() || m.exited() {
                continue;
            }
            let Some(name) = m.mux_name.as_deref() else {
                continue;
            };
            let Some(p) = followed_path(m.ctl.session_path(), snap.files_of(name)).cloned() else {
                continue;
            };
            let from = m
                .ctl
                .session_path()
                .filter(|f| *f != p.as_path())
                .map(Path::to_path_buf);
            if m.set_session_path(Some(p)) {
                stale.push(m.ctl.target().key.clone());
                if let (Some(from), Some(to)) = (from, m.ctl.session_path()) {
                    followed.push((from, to.to_path_buf()));
                }
            }
            self.sess.manifest_dirty = true;
            self.dirty.controllers = true;
        }
        for key in stale {
            self.end_views(&key, ViewEnd::Stale);
        }
        for (from, to) in followed {
            self.tab_followed(from, to);
        }
    }

    fn poll_copies(&mut self, now: Instant) {
        let mut timed_out: Vec<SessionTarget> = Vec::new();
        let mut polls: Vec<(SessionKey, u64, String, SystemTime)> = Vec::new();
        for m in &mut self.sess.managed {
            let Some(c) = &mut m.copy else {
                continue;
            };
            if c.busy {
                continue;
            }
            if now >= c.deadline {
                m.copy = None;
                timed_out.push(m.ctl.target().clone());
                continue;
            }
            if now >= c.next {
                c.busy = true;
                let t = m.ctl.target();
                polls.push((t.key.clone(), t.generation, c.src_id.clone(), c.since));
            } else {
                let next = c.next;
                self.soon = Some(self.soon.map_or(next, |s| s.min(next)));
            }
        }
        for target in timed_out {
            self.to_guis(&ServerEvent::CopyResult {
                target,
                result: Err("the copied session file did not appear in time".to_owned()),
            });
        }
        for (session, generation, src, since) in polls {
            let root = self.root.clone();
            self.spawn_worker("copy", move || Fin::CopyFound {
                path: deck_core::sessions::find_fork(&root, &src, since),
                session,
                generation,
            });
        }
    }

    pub(super) fn on_copy_found(
        &mut self,
        session: &SessionKey,
        generation: u64,
        path: Option<PathBuf>,
    ) {
        let Some(i) = self.sess.find(session) else {
            return;
        };
        let m = &mut self.sess.managed[i];
        if m.ctl.target().generation != generation {
            return;
        }
        let Some(c) = &mut m.copy else {
            return;
        };
        c.busy = false;
        c.next = Instant::now() + COPY_POLL;
        let Some(path) = path else {
            return;
        };
        m.copy = None;
        let target = self.set_session_path(i, Some(path.clone()));
        self.to_guis(&ServerEvent::CopyResult {
            target,
            result: Ok(path),
        });
    }

    fn update_status_target(&mut self) {
        let gui = self
            .conns
            .values()
            .filter(|c| c.is(Role::Gui) && c.state.active.is_some())
            .max_by_key(|c| (c.state.focused, c.seq));
        let found = gui
            .and_then(|c| c.state.active.as_ref())
            .and_then(|t| self.sess.find(&t.key));
        let target = found.map(|i| self.sess.managed[i].ctl.target().clone());
        if target == self.status_target {
            return;
        }
        let status = found.map(|i| {
            let m = &self.sess.managed[i];
            StatusTarget {
                mux: m.mux.clone().zip(m.mux_name.clone()),
                session: m.ctl.session_path().map(Path::to_path_buf),
                cwd: m.cwd.clone(),
            }
        });
        self.status.set_target(status);
        self.status_target = target;
    }

    // ---- live folders -------------------------------------------------------------------------

    /// Re-reads each backend session's breadcrumb on a worker every [`LIVE_CWD_EVERY`].
    fn poll_live_cwds(&mut self, now: Instant) {
        if self.sess.cwd_busy {
            return;
        }
        if let Some(next) = self.sess.cwd_next
            && now < next
        {
            self.soon = Some(self.soon.map_or(next, |s| s.min(next)));
            return;
        }
        self.sess.cwd_next = Some(now + LIVE_CWD_EVERY);
        let mut probes: Vec<CwdProbe> = Vec::new();
        let mut cleared = false;
        for m in &mut self.sess.managed {
            match (&m.mux, &m.mux_name) {
                (Some(mux), Some(name)) if !m.exited() => {
                    let t = m.ctl.target();
                    probes.push(CwdProbe {
                        session: t.key.clone(),
                        generation: t.generation,
                        mux: mux.clone(),
                        name: name.clone(),
                        session_path: m.ctl.session_path().map(Path::to_path_buf),
                    });
                }
                _ => cleared |= m.live_cwd.take().is_some(),
            }
        }
        if cleared {
            self.dirty.controllers = true;
        }
        if probes.is_empty() {
            return;
        }
        self.sess.cwd_busy = true;
        let agent_dir = self.root.agent_dir();
        self.spawn_worker("live-cwd", move || {
            Fin::LiveCwds(
                probes
                    .into_iter()
                    .map(|p| {
                        let cwd = read_live_cwd(&p, &agent_dir);
                        (p.session, p.generation, cwd)
                    })
                    .collect(),
            )
        });
    }

    pub(super) fn on_live_cwds(&mut self, found: Vec<(SessionKey, u64, Option<PathBuf>)>) {
        self.sess.cwd_busy = false;
        for (session, generation, cwd) in found {
            let Some(i) = self.sess.find(&session) else {
                continue;
            };
            let m = &mut self.sess.managed[i];
            if m.ctl.target().generation == generation && m.live_cwd != cwd {
                m.live_cwd = cwd;
                self.dirty.controllers = true;
            }
        }
    }

    // ---- launches -----------------------------------------------------------------------------

    /// The backend a launch of `name` in `view` runs on (see [`Backends::for_launch`]).
    fn mux_for(
        &self,
        snap: &crate::gateway::running::RunningSnapshot,
        job: &LaunchJob,
        name: &str,
    ) -> Option<Mux> {
        let owner = match job.owner {
            Owner::Snapshot => snap.owner_of(name),
            Owner::Restored(kind) => Some(kind),
            Owner::Restarted => None,
        };
        self.backends.for_launch(owner, job.spec.view).cloned()
    }

    /// Removes the exited controllers of session file `path` (or backend session `name`), so a
    /// launch for it starts a process instead of resolving to the dead one in `existing_for`.
    pub(super) fn drop_exited_for(&mut self, path: &Path, name: Option<&str>) {
        let now = Instant::now();
        let dead: Vec<usize> = self
            .sess
            .managed
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                m.exited()
                    && m.parking.is_none()
                    && (m.ctl.session_path() == Some(path)
                        || (name.is_some() && m.mux_name.as_deref() == name))
            })
            .map(|(i, _)| i)
            .collect();
        for i in dead.into_iter().rev() {
            let session = self.remove_session(i, ViewEnd::Closed, now);
            log::debug!("replacing the exited {session}");
        }
    }

    /// Reuse a live controller, or queue a reopen behind an in-flight graceful shutdown.
    /// Returns only jobs that still need a new controller.
    fn reuse_launch(&mut self, mut job: LaunchJob, name: Option<&str>) -> Option<LaunchJob> {
        if job.spec.copy_of.is_some() {
            return Some(job);
        }
        let name = name.or(job.spec.mux_name.as_deref());
        let Some(i) = self
            .sess
            .managed
            .iter()
            .position(|m| m.matches_launch(&job.spec, name))
        else {
            return Some(job);
        };
        let m = &mut self.sess.managed[i];
        if m.parking_in_flight() || (m.parking.is_some() && m.exited()) {
            if matches!(m.parking, Some(Parking::Requested { until, .. } | Parking::Stopping { until }) if Instant::now() >= until)
            {
                if let Some(key) = job.key {
                    self.job_failed(key, GatewayError::Refused(
                        "omp has not confirmed parking; wait for it to exit or stop it explicitly".to_owned(),
                    ));
                }
                return None;
            }
            if job.spec.session_path.is_none()
                && let Some(path) = m.ctl.session_path()
            {
                job.spec.session_path = Some(path.to_path_buf());
                job.spec.argv = omp_argv(Some(path));
            }
            self.sess.launches.push_back(job);
            return None;
        }
        if m.exited() {
            // A dead controller is no session to hand back: the launch starts omp again, and a
            // view of the same backend name follows the new generation.
            let session = self.remove_session(i, ViewEnd::Stale, Instant::now());
            log::debug!("replacing the exited {session}");
            return Some(job);
        }
        let m = &mut self.sess.managed[i];
        // The reopen has arrived even if its view has not connected yet.
        self.dirty.parking |= m.parking.take().is_some();
        let view = m.view;
        let target = m.ctl.target().clone();
        if job.agent_child.is_none() {
            self.adopt_agent_child_attach(&target.key);
        }
        if let Some(key) = job.key {
            self.job_finished(key, Ok(Done::Session(target, view)));
        }
        None
    }

    /// Attach an existing child only for the lifetime of its outstanding tool operations.
    pub(super) fn queue_agent_child_attach(
        &mut self,
        spec: LaunchSpec,
        key: SessionKey,
        kind: MuxKind,
    ) {
        self.sess.queue(LaunchJob {
            spec,
            key: None,
            exact: true,
            owner: Owner::Restored(kind),
            restore: true,
            tool: None,
            confine: None,
            agent_child: Some(key),
        });
    }

    /// Resume a persisted child whose backend no longer exists, still as a tool-owned attachment.
    pub(super) fn queue_agent_child_resume(&mut self, spec: LaunchSpec, key: SessionKey) {
        self.sess.queue(LaunchJob {
            spec,
            key: None,
            exact: true,
            owner: Owner::Snapshot,
            restore: false,
            tool: None,
            confine: None,
            agent_child: Some(key),
        });
    }

    /// Release only our attachment after started input drains, never the underlying backend.
    pub(super) fn release_agent_child_attach(&mut self, key: &SessionKey) {
        if self.agent_child_attach_needed(key) {
            return;
        }
        self.sess.cancel_agent_child_attach(key);
        self.poll_agent_child_attaches(Instant::now());
        self.sync_ctl_keep();
    }

    fn poll_agent_child_attaches(&mut self, now: Instant) {
        for i in (0..self.sess.managed.len()).rev() {
            let m = &self.sess.managed[i];
            if m.agent_child.is_none() {
                continue;
            }
            let key = &m.ctl.target().key;
            let needed = self.agent_child_attach_needed(key);
            let frontend = self.views.values().any(|v| v.target.key == *key);
            let ctl = &mut self.sess.managed[i].ctl;
            if agent_child_attach_can_release(needed, frontend, || ctl.can_close(now)) {
                // No kill: the existing backend outlives this tool-only controller.
                self.remove_session(i, ViewEnd::Closed, now);
            } else if !needed && !frontend {
                // can_close preserves started injections; normal ticks send their remaining
                // steps, and this poll also covers the final input-flush grace period.
                self.wake_within(CLOSE_POLL);
            }
        }
    }

    fn adopt_agent_child_attach(&mut self, key: &SessionKey) {
        if let Some(i) = self.sess.find(key)
            && self.sess.managed[i].agent_child.take().is_some()
        {
            self.sess.manifest_dirty = true;
        }
    }

    /// Starts the next queued launch once a running snapshot exists (names resolve against it).
    pub(super) fn pump_launches(&mut self) {
        if self.sess.launching.is_some() {
            return;
        }
        let Some(snap) = self.running.latest() else {
            return;
        };
        for _ in 0..self.sess.launches.len() {
            let Some(job) = self.sess.launches.pop_front() else {
                break;
            };
            if job.abandoned_agent_attach(|key| self.agent_child_attach_needed(key)) {
                continue;
            }
            let Some(job) = self.reuse_launch(job, None) else {
                continue;
            };
            let mut name = job.spec.mux_name.clone();
            if !job.exact
                && let Some(pref) = name.as_deref()
            {
                name = Some(
                    snap.resolve_for(
                        self.running.is_blind(),
                        pref,
                        job.spec.session_path.as_deref(),
                        u128::from(crate::gateway::unix_ms()),
                    )
                    .into_name(),
                );
            }
            if name.is_none() && !cfg!(unix) {
                // No direct children here: a tool runs in a host session of its own.
                name = Some(format!("omp-tool-{}", crate::gateway::unix_ms()));
            }
            let mux = name.as_deref().and_then(|n| self.mux_for(&snap, &job, n));
            if mux.is_none() {
                name = None;
            }
            if job.restore && name.is_none() {
                continue;
            }
            let Some(job) = self.reuse_launch(job, name.as_deref()) else {
                continue;
            };
            let wants_ctl = self.ctl_ext.is_some() && job.spec.role == SessionRole::Session;
            let ctl_key = wants_ctl.then(|| {
                name.clone().unwrap_or_else(|| {
                    self.sess.direct_seq += 1;
                    format!("direct-{}-{}", std::process::id(), self.sess.direct_seq)
                })
            });
            self.sess.launching = Some(ctl_key.clone());
            self.sync_ctl_keep();
            let ext = self.ctl_ext.clone();
            let ns = self.ctl_ns.clone();
            let omp = self.omp.as_ref().map(|o| o.program().to_path_buf());
            let overlay = self.omp_overlay.clone();
            let mut tools = self.cfg.agent_tools.clone();
            tools.report &= job.spec.agent_child;
            let tools = tools.env_value();
            let checkpoints = self.cfg.checkpoints;
            let gui_login = self.gui_login_env();
            self.spawn_worker("launch", move || {
                let login = crate::gateway::login_env::overrides(gui_login.as_deref());
                Fin::Prepared(Box::new(prepare(
                    job,
                    name,
                    ctl_key,
                    mux,
                    ns,
                    ext,
                    omp,
                    tools,
                    checkpoints,
                    Some(overlay),
                    login,
                )))
            });
            return;
        }
    }

    pub(super) fn on_prepared(&mut self, p: Prepared) {
        self.sess.launching = None;
        let Prepared {
            mut job,
            name,
            ctl_key,
            created,
            mux,
            launch,
            view,
            gone,
        } = p;
        // An ordinary queued launch adopts this result even before its frontend attaches.
        if job.agent_child.is_some()
            && self.sess.launches.iter().any(|queued| {
                queued.agent_child.is_none()
                    && queued.spec.copy_of.is_none()
                    && ((name.is_some() && queued.spec.mux_name == name)
                        || (job.spec.session_path.is_some()
                            && queued.spec.session_path == job.spec.session_path))
            })
        {
            job.agent_child = None;
        }
        if job.abandoned_agent_attach(|key| self.agent_child_attach_needed(key)) {
            // Dropping a prepared attachment does not kill the existing backend session.
            self.sync_ctl_keep();
            self.pump_launches();
            return;
        }
        if gone {
            log::info!("not re-attaching {name:?}: the session ended");
            self.sess.manifest_dirty = true;
            self.sync_ctl_keep();
            self.pump_launches();
            return;
        }
        let opts = TermOptions {
            scrollback: 10_000,
            theme: crate::gateway::terminal_theme(self.cfg.theme, self.cfg.style),
            clipboard: self.clipboard.clone(),
            // ConPTY has no kitty keyboard protocol; the host answers `CSI ? u` there.
            kitty_keyboard: !cfg!(windows),
        };
        let wake: Wake = {
            let w = self.waker.clone();
            Arc::new(move |d: Duration| w.after(d))
        };
        match launch.and_then(|l| open_terminal(l, mux.as_ref(), opts, wake)) {
            Err(e) => {
                let err = GatewayError::Failed(format!("could not start the terminal: {e}"));
                match job.key.take() {
                    Some(key) => self.job_failed(key, err),
                    None => log::warn!("re-attaching {name:?} failed: {e}"),
                }
            }
            Ok(mut term) => {
                // Clipboard reads and writes go to the controlling view, decided before the
                // first poll.
                term.set_clipboard_policy(ClipboardPolicy::Frontend);
                term.set_visible(false);
                let key = match (&mux, &name) {
                    (Some(m), Some(n)) => SessionKey::backend(m, n),
                    _ => SessionKey::direct(),
                };
                let ctl = SessionController::new(key, term, job.spec.session_path.clone());
                let published_activity = ctl.activity();
                let target = ctl.target().clone();
                let now = Instant::now();
                let copy = job.spec.copy_of.clone().map(|src_id| CopyWatch {
                    src_id,
                    since: SystemTime::now()
                        .checked_sub(COPY_SLACK)
                        .unwrap_or(SystemTime::UNIX_EPOCH),
                    deadline: now + COPY_TIMEOUT,
                    next: now + COPY_POLL,
                    busy: false,
                });
                let LaunchSpec {
                    cwd,
                    label,
                    argv,
                    role,
                    ..
                } = job.spec;
                self.sess.managed.push(Managed {
                    ctl,
                    role,
                    label,
                    cwd,
                    mux,
                    mux_name: name,
                    argv,
                    view,
                    tool: job.tool,
                    agent_child: job.agent_child,
                    // Attaching ignores the argv: only a created session opens the socket.
                    ctl_expect: ctl_key.is_some() && created,
                    ctl_probed: false,
                    ctl_key,
                    spawned_ms: crate::gateway::unix_ms(),
                    closing: None,
                    stopped: false,
                    parking: None,
                    restarting: None,
                    park_refusal: None,
                    controlling: None,
                    copy,
                    live: None,
                    model: None,
                    model_at: None,
                    live_cwd: None,
                    published_activity,
                    joined: (!created).then_some(now),
                    waits: Waits::default(),
                });
                if let Some(key) = job.key {
                    self.job_finished(key, Ok(Done::Session(target, view)));
                }
                self.sess.manifest_dirty = true;
                self.dirty.controllers = true;
                self.running.poke();
            }
        }
        self.sync_ctl_keep();
        self.pump_launches();
    }

    /// Control dirs the running monitor's prune keeps: open sessions and pending launches.
    fn sync_ctl_keep(&self) {
        let keep: HashSet<String> = self
            .sess
            .managed
            .iter()
            .filter_map(|m| m.ctl_key.clone())
            .chain(self.sess.launching.clone().flatten())
            .chain(
                self.sess
                    .launches
                    .iter()
                    .filter_map(|j| j.spec.mux_name.clone()),
            )
            .chain(self.child_question_ctl_keys())
            .collect();
        self.running.set_ctl_keep(keep);
    }

    // ---- manifest -----------------------------------------------------------------------------

    /// Once the first running snapshot exists: re-attach the manifest's sessions that are
    /// still alive. Attach-only: a session that ended is dropped, never relaunched.
    fn restore_once(&mut self) {
        if self.sess.restored {
            return;
        }
        let Some(snap) = self.running.latest() else {
            return;
        };
        self.sess.restored = true;
        let entries: Vec<ManifestEntry> = match std::fs::read(&self.sess.manifest) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                log::warn!("ignoring an unreadable session manifest: {e}");
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        let blind = self.running.is_blind();
        for e in entries {
            let alive = blind
                || (snap.is_alive(&e.name) && snap.owner_of(&e.name).is_none_or(|k| k == e.kind));
            if !alive || self.backends.of_kind(e.kind).is_none() {
                continue;
            }
            self.sess.queue(LaunchJob {
                spec: LaunchSpec {
                    agent_child: false,
                    mux_name: Some(e.name),
                    argv: omp_argv(e.session_path.as_deref()),
                    cwd: e.cwd,
                    session_path: e.session_path,
                    label: e.label,
                    role: SessionRole::Session,
                    copy_of: None,
                    view: e.view,
                },
                key: None,
                exact: true,
                owner: Owner::Restored(e.kind),
                restore: true,
                tool: None,
                confine: None,
                agent_child: None,
            });
        }
        self.sess.manifest_dirty = true;
    }

    pub(super) fn save_manifest(&mut self) {
        if !self.sess.restored {
            // Never overwrite what the next restore needs before it ran.
            return;
        }
        self.sess.manifest_dirty = false;
        let mut entries: Vec<ManifestEntry> = self
            .sess
            .managed
            .iter()
            .filter(|m| m.agent_child.is_none() && m.role == SessionRole::Session && !m.exited())
            .filter_map(|m| {
                Some(ManifestEntry {
                    kind: m.mux.as_ref()?.kind(),
                    name: m.mux_name.clone()?,
                    cwd: m.cwd.clone(),
                    session_path: m.ctl.session_path().map(Path::to_path_buf),
                    label: m.label.clone(),
                    view: m.view,
                })
            })
            .collect();
        // Queued re-attaches that have not run yet stay remembered.
        entries.extend(
            self.sess
                .launches
                .iter()
                .filter_map(LaunchJob::restore_manifest_entry),
        );
        match serde_json::to_vec_pretty(&entries) {
            Ok(bytes) => {
                if let Err(e) = crate::gateway::write_private(&self.sess.manifest, &bytes) {
                    log::warn!("saving the session manifest failed: {e}");
                }
            }
            Err(e) => log::warn!("encoding the session manifest failed: {e}"),
        }
    }
}

/// What a live-folder read needs of one session.
struct CwdProbe {
    session: SessionKey,
    generation: u64,
    mux: Mux,
    name: String,
    session_path: Option<PathBuf>,
}

/// The result of an `AnswerUi` from the extension's reply: answered, already gone (the dialog
/// closed meanwhile), or refused with its reason.
fn answer_ui_result(result: Result<Done, GatewayError>) -> Result<Done, GatewayError> {
    match result {
        Ok(Done::Ctl(reply)) if reply.ok => Ok(Done::Answered(true)),
        Ok(Done::Ctl(reply)) if reply.error.as_deref() == Some("no such request") => {
            Ok(Done::Answered(false))
        }
        Ok(Done::Ctl(reply)) => {
            Err(GatewayError::Failed(reply.error.unwrap_or_else(|| {
                "the session refused the answer".to_owned()
            })))
        }
        other => other,
    }
}

/// The folder omp wrote to the session's terminal breadcrumb, when the breadcrumb belongs to
/// the pane's current process (written since it started) or names the session's own file (not
/// a previous owner of the pty). Blocking.
fn read_live_cwd(p: &CwdProbe, agent_dir: &Path) -> Option<PathBuf> {
    let pane = p.mux.pane(&p.name)?;
    let crumb = core_status::read_breadcrumb(agent_dir, &pane.breadcrumb_key)?;
    let written = std::fs::metadata(core_status::breadcrumb_path(
        agent_dir,
        &pane.breadcrumb_key,
    ))
    .and_then(|m| m.modified())
    .ok()?;
    let fresh = written + CRUMB_SLACK >= pane.started;
    (fresh || p.session_path.as_deref() == Some(crumb.session.as_path())).then_some(crumb.cwd)
}

/// The view a launch really gets. Chat needs TSP, which only the OmpDeck session host carries:
/// on any other backend (or none) the session is a terminal. A host session that is created now
/// starts as asked; one that is already alive keeps the mode it was created with (`live_tsp`,
/// from its daemon; unknown counts as a terminal).
fn effective_view(
    wanted: SessionView,
    backend: Option<MuxKind>,
    created: bool,
    live_tsp: Option<bool>,
) -> SessionView {
    if backend != Some(MuxKind::Host) {
        return SessionView::Terminal;
    }
    match (created, live_tsp) {
        (true, _) => wanted,
        (false, Some(true)) => SessionView::Chat,
        (false, _) => SessionView::Terminal,
    }
}

/// Worker: control dir and environment, the resolved argv and the backend launch. `overlay` =
/// the omp session settings overlay ([`deck_core::omp::overlay`]); `login` = the current login's
/// display/bus variables ([`crate::gateway::login_env::overrides`]).
#[allow(clippy::too_many_arguments)]
fn prepare(
    mut job: LaunchJob,
    name: Option<String>,
    ctl_key: Option<String>,
    mux: Option<Mux>,
    ns: String,
    ext: Option<PathBuf>,
    omp: Option<PathBuf>,
    tools: Option<String>,
    checkpoints: bool,
    overlay: Option<PathBuf>,
    login: Vec<(String, String)>,
) -> Prepared {
    let created = match (&mux, &name) {
        (Some(m), Some(n)) => !m.has_session(n),
        _ => true,
    };
    // Only an omp session has a chat view; a tool run is always a terminal.
    let wanted = match job.spec.role {
        SessionRole::Session => job.spec.view,
        SessionRole::Tool => SessionView::Terminal,
    };
    let live_tsp = match (&mux, &name) {
        (Some(Mux::Host(h)), Some(n)) if !created => h.namespace().info(n).ok().map(|i| i.tsp),
        _ => None,
    };
    let view = effective_view(wanted, mux.as_ref().map(Mux::kind), created, live_tsp);
    if job.restore && created {
        return Prepared {
            job,
            name,
            ctl_key: None,
            created,
            mux,
            launch: Err("the session ended".to_owned()),
            view,
            gone: true,
        };
    }
    // A device's folder must still lead inside its roots here, where it is used.
    if let Some(c) = &job.confine {
        match c.admit(&job.spec.cwd) {
            Ok(cwd) => job.spec.cwd = cwd,
            Err(e) => {
                return Prepared {
                    job,
                    name,
                    ctl_key: None,
                    created,
                    mux,
                    launch: Err(e.to_string()),
                    view,
                    gone: false,
                };
            }
        }
    }
    let ctl_key = ctl_key.and_then(|key| match prepare_ctl_dir(&ctl_dir(&ns, &key)) {
        Ok(()) => Some(key),
        Err(e) => {
            log::warn!("live control unavailable for {key}: {e}");
            None
        }
    });
    let (ctl_key, mut env) = match ctl_key {
        Some(key) => match ctl_env(&ctl_dir(&ns, &key)) {
            Ok(vars) => (
                Some(key),
                vars.into_iter()
                    .map(|(k, v)| (k.to_owned(), v.to_string_lossy().into_owned()))
                    .collect(),
            ),
            Err(e) => {
                log::warn!("live control unavailable for {key}: {e}");
                (None, Vec::new())
            }
        },
        None => (None, Vec::new()),
    };
    // Empty explicitly overrides a gateway environment inherited from another omp session.
    env.push((
        deck_core::ctl::OMPDECK_TOOLS_ENV.to_owned(),
        if ctl_key.is_some() {
            tools.unwrap_or_default()
        } else {
            String::new()
        },
    ));
    env.push((
        "OMPDECK_CHECKPOINTS".to_owned(),
        if checkpoints && ctl_key.is_some() {
            "1"
        } else {
            "0"
        }
        .to_owned(),
    ));
    // omp's own settings OmpDeck decides (same-folder agent messaging): every session reads the
    // overlay last, so a running one follows a later rewrite. A tool run is no omp session.
    if job.spec.role == SessionRole::Session
        && let Some(files) = overlay
            .as_deref()
            .and_then(deck_core::omp::overlay::config_files)
    {
        env.push((
            deck_core::omp::overlay::CONFIG_FILES_ENV.to_owned(),
            files.to_string_lossy().into_owned(),
        ));
    }
    env.extend(login);
    let mut argv = job.spec.argv.clone();
    // The detected omp may live outside PATH (`~/.local/bin`).
    if let (Some(first), Some(omp)) = (argv.first_mut(), &omp)
        && *first == "omp"
    {
        *first = omp.to_string_lossy().into_owned();
    }
    let argv = match (&ctl_key, &ext) {
        (Some(_), Some(ext)) => with_ctl(&argv, ext),
        _ => argv,
    };
    let launch = match (&mux, &name) {
        (Some(m), Some(n)) => {
            let mut launch = m.launch_with_env(n, &job.spec.cwd, &argv, &env);
            if let Launch::Host(spec) = &mut launch {
                spec.tsp = view == SessionView::Chat;
            }
            Ok(launch)
        }
        _ => direct(&job.spec.cwd, &argv, env),
    };
    Prepared {
        job,
        name,
        ctl_key,
        created,
        mux,
        launch,
        view,
        gone: false,
    }
}

fn navigate_result(reply: CtlReply, entry: &str) -> Result<Done, GatewayError> {
    if !reply.ok {
        return Err(GatewayError::Failed(
            reply
                .error
                .unwrap_or_else(|| "omp did not navigate".to_owned()),
        ));
    }
    let NavigateOutcome {
        mut editor_text,
        editor_images,
        editor_blobs,
    } = NavigateOutcome::of(&reply);
    if let Some(text) = &mut editor_text
        && text.len() > deck_remote::api::MAX_MOVED_TEXT
    {
        text.truncate(text.floor_char_boundary(deck_remote::api::MAX_MOVED_TEXT));
        text.shrink_to_fit();
    }
    Ok(Done::Navigated {
        before_prompt: reply
            .value
            .as_ref()
            .and_then(|v| v.get("beforePrompt"))
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| reply.message.is_none() && reply.leaf.as_deref() != Some(entry)),
        leaf: reply.leaf,
        editor_text,
        dropped_images: editor_images,
        editor_blobs,
        message: reply.message,
    })
}

/// Never enter closing (which cancels unwritten input) while an operation or frontend owns it.
fn agent_child_attach_can_release(
    needed: bool,
    frontend: bool,
    can_close: impl FnOnce() -> bool,
) -> bool {
    !needed && !frontend && can_close()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_park_deadline_keeps_the_idle_start_when_the_limit_changes() {
        use std::time::{Duration, Instant};
        let since = Instant::now();
        let start = super::ParkDeadline {
            since,
            since_unix_ms: 1_000_000,
        };
        let long = Duration::from_secs(300);
        let short = Duration::from_secs(60);
        assert_eq!(start.at(long), since + long);
        assert_eq!(start.unix_ms(long), 1_300_000);
        // Pressure tightens the limit: the countdown moves up from the same start (not from now),
        // and 2 minutes of idle time already exceed it.
        assert_eq!(start.at(short), since + short);
        assert_eq!(start.unix_ms(short), 1_060_000);
        assert!(since + Duration::from_secs(120) >= start.at(short));
        // Recovery moves it back out to the same long deadline.
        assert_eq!(start.at(long), since + long);
        assert_eq!(start.unix_ms(long), 1_300_000);
    }

    #[test]
    fn leaf_cache_never_returns_facts_from_another_ctl_connection() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path();
        let mut slot = None;
        let state = super::LiveLeaf::for_file(&mut slot, path, 1);
        state.reply_tree_after = Some(None);
        state.anchor = Some(super::LeafAnchor {
            leaf: Some("leaf".to_owned()),
            tail: Some("tail".to_owned()),
        });
        assert_eq!(state.initial_anchor(path, 1), state.anchor);
        assert_eq!(
            state.reply_leaf(path, 1, None),
            Some(Some("leaf".to_owned()))
        );
        assert!(state.initial_anchor(path, 2).is_none());
        assert!(state.reply_leaf(path, 2, None).is_none());

        state.anchor = None;
        state.unpinned_reply = Some(super::UnpinnedLeafReply {
            leaf: None,
            file_len: Some(0),
        });
        assert_eq!(
            state.initial_anchor(path, 1),
            Some(super::LeafAnchor {
                leaf: None,
                tail: None
            })
        );
        assert_eq!(state.reply_leaf(path, 1, None), Some(None));
        assert!(state.initial_anchor(path, 2).is_none());
        assert!(state.reply_leaf(path, 2, None).is_none());

        let state = super::LiveLeaf::for_file(&mut slot, path, 2);
        assert!(state.initial_anchor(path, 2).is_none());
        assert!(state.reply_leaf(path, 2, None).is_none());
    }

    #[test]
    fn device_navigate_bounds_the_moved_text_on_a_character_boundary() {
        let limit = deck_remote::api::MAX_MOVED_TEXT;
        let prefix = "x".repeat(limit - 1);
        let reply = deck_core::ctl::CtlReply {
            ok: true,
            leaf: Some("parent".to_owned()),
            value: Some(serde_json::json!({"editorText": format!("{prefix}é"), "editorImages": 2})),
            ..Default::default()
        };
        match super::navigate_result(reply, "prompt").unwrap() {
            super::Done::Navigated {
                before_prompt,
                editor_text,
                dropped_images,
                ..
            } => {
                assert!(before_prompt);
                assert_eq!(editor_text.as_deref(), Some(prefix.as_str()));
                assert_eq!(dropped_images, 2);
            }
            outcome => panic!("not a navigation result: {outcome:?}"),
        }
    }

    #[test]
    fn device_navigate_before_the_first_prompt_has_no_leaf() {
        let reply = deck_core::ctl::CtlReply {
            ok: true,
            value: Some(serde_json::json!({"editorText": "first prompt"})),
            ..Default::default()
        };
        assert!(matches!(
            super::navigate_result(reply, "first"),
            Ok(super::Done::Navigated {
                leaf: None,
                before_prompt: true,
                editor_text: Some(text),
                ..
            }) if text == "first prompt"
        ));
    }

    #[test]
    fn pending_ui_projection_requires_a_hook_and_caps_the_oldest_eight() {
        let snapshot = super::LiveSnapshot {
            pending_ui: (0..12)
                .map(|id| {
                    serde_json::from_value(serde_json::json!({"id": id, "kind": "input"})).unwrap()
                })
                .collect(),
            ..Default::default()
        };
        let projected = super::controller_pending_ui(Some(&snapshot), true);
        assert_eq!(
            projected
                .iter()
                .map(|request| request.id)
                .collect::<Vec<_>>(),
            (0..8).collect::<Vec<_>>()
        );
        assert!(super::controller_pending_ui(Some(&snapshot), false).is_empty());
        assert!(super::controller_pending_ui(None, true).is_empty());
    }

    #[test]
    fn child_release_rechecks_operation_and_frontend_ownership_before_closing() {
        for (needed, frontend) in [(true, false), (false, true), (true, true)] {
            assert!(!agent_child_attach_can_release(needed, frontend, || {
                panic!("an active or frontend-owned controller must not start closing")
            }));
        }
        assert!(!agent_child_attach_can_release(false, false, || false));
        assert!(agent_child_attach_can_release(false, false, || true));
        // Ownership may change while a previously started injection drains.
        assert!(!agent_child_attach_can_release(true, false, || true));
        assert!(!agent_child_attach_can_release(false, true, || true));
    }

    #[test]
    fn child_release_drains_started_steer_and_follow_up_before_detaching() {
        use std::io;
        use std::sync::mpsc::{self, Receiver, Sender};

        use crate::controller::{Command, Submission};
        use deck_term::{Remote, RemoteEvent, RemoteRx, RemoteTx};

        // Like the controller tests' remote fixture, feed a rail composer and capture each
        // transport write independently: paste must precede a later submit-key write.
        struct Rx(Receiver<RemoteEvent>);
        impl RemoteRx for Rx {
            fn recv(&mut self) -> io::Result<RemoteEvent> {
                Ok(self.0.recv().unwrap_or(RemoteEvent::Closed))
            }
        }
        struct Tx(Sender<Vec<u8>>);
        impl RemoteTx for Tx {
            fn input(&self, bytes: &[u8]) -> io::Result<()> {
                self.0.send(bytes.to_vec()).map_err(io::Error::other)
            }
            fn resize(&self, _: u16, _: u16, _: u16, _: u16) -> io::Result<()> {
                Ok(())
            }
            fn palette(&self, _: [[u8; 3]; 19]) -> io::Result<()> {
                Ok(())
            }
            fn kill(&self) -> io::Result<()> {
                panic!("releasing an attachment must not kill the backend")
            }
            fn detach(&self) -> io::Result<()> {
                Ok(())
            }
        }
        struct Wire(Rx, Tx);
        impl Remote for Wire {
            fn split(self: Box<Self>) -> (Box<dyn RemoteRx>, Box<dyn RemoteTx>) {
                (Box::new(self.0), Box::new(self.1))
            }
        }

        for follow_up in [false, true] {
            let (out, events) = mpsc::channel();
            let (input, writes) = mpsc::channel();
            let terminal = Terminal::connect_headless(
                Box::new(Wire(Rx(events), Tx(input))),
                TermOptions::default(),
                Arc::new(|_| {}),
            );
            let mut ctl = SessionController::new(SessionKey::direct(), terminal, None);
            out.send(RemoteEvent::Output(
                "\x1b[2J\x1b[H\r\n  v18.12.5\r\n▎ \x1b[?2004h\x1b]0;π ⠋ work\x07"
                    .as_bytes()
                    .to_vec(),
            ))
            .expect("composer output");
            let deadline = Instant::now() + Duration::from_secs(5);
            while !ctl.activity().is_busy()
                || !ctl
                    .terminal()
                    .screen_text()
                    .lines
                    .iter()
                    .any(|l| l.starts_with('▎'))
            {
                assert!(Instant::now() < deadline, "composer never became ready");
                ctl.tick(Instant::now());
                std::thread::sleep(Duration::from_millis(5));
            }
            ctl.submit(Submission {
                key: RequestKey {
                    client: "child".into(),
                    seq: 1,
                },
                target: ctl.target().clone(),
                command: Command::Steer {
                    text: "finish this".into(),
                    follow_up,
                },
            })
            .expect("steer accepted");
            ctl.tick(Instant::now());
            // Do not tick again before cancellation: the submit step must still be pending.
            let paste = writes
                .recv_timeout(Duration::from_secs(1))
                .expect("paste started");
            assert_eq!(paste, b"\x1b[200~finish this\x1b[201~");
            // omp redraws its editor after accepting a paste; the injector must observe that
            // change before it sends the submit key, even when cancellation requested a drain.
            out.send(RemoteEvent::Output("\r▎ finish this".as_bytes().to_vec()))
                .expect("pasted text redraw");
            ctl.cancel_client("child");
            assert!(!agent_child_attach_can_release(false, false, || {
                ctl.can_close(Instant::now())
            }));

            loop {
                let now = Instant::now();
                ctl.tick(now);
                if agent_child_attach_can_release(false, false, || ctl.can_close(now)) {
                    break;
                }
                assert!(now < deadline, "started injection never drained");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                writes
                    .recv_timeout(Duration::from_secs(1))
                    .expect("submit key"),
                if follow_up { b"\x11" } else { b"\r" }
            );
            assert!(writes.try_recv().is_err(), "unexpected extra input");
            drop(ctl);
            drop(out);
        }
    }

    use super::*;

    #[test]
    fn running_repolls_only_at_turn_boundaries() {
        use Activity::{Attention, Busy, Idle, Unknown};

        let mut previous = Unknown;
        for (current, repoll) in [
            (Idle, false),
            (Busy, true),
            (Busy, false),
            (Attention, false),
            (Busy, false),
            (Idle, true),
            (Attention, true),
            (Unknown, true),
        ] {
            assert_eq!(
                turn_boundary(previous, current),
                repoll,
                "{previous:?} -> {current:?}"
            );
            previous = current;
        }
    }

    #[test]
    fn a_ui_answer_reply_becomes_answered_gone_or_refused() {
        let reply = |ok: bool, error: Option<&str>| {
            Ok(Done::Ctl(deck_core::ctl::CtlReply {
                ok,
                error: error.map(str::to_owned),
                ..deck_core::ctl::CtlReply::default()
            }))
        };
        assert!(matches!(
            answer_ui_result(reply(true, None)),
            Ok(Done::Answered(true))
        ));
        assert!(matches!(
            answer_ui_result(reply(false, Some("no such request"))),
            Ok(Done::Answered(false))
        ));
        assert!(matches!(
            answer_ui_result(reply(false, Some("bad value"))),
            Err(GatewayError::Failed(m)) if m == "bad value"
        ));
        assert!(matches!(
            answer_ui_result(reply(false, None)),
            Err(GatewayError::Failed(m)) if m == "the session refused the answer"
        ));
        assert!(matches!(
            answer_ui_result(Err(GatewayError::Cancelled)),
            Err(GatewayError::Cancelled)
        ));
    }

    #[test]
    fn a_client_losing_its_rights_loses_only_its_own_queued_launches() {
        let job = |label: &str, key: Option<(&str, u64)>| LaunchJob {
            spec: LaunchSpec {
                agent_child: false,
                mux_name: None,
                cwd: PathBuf::from("/p"),
                session_path: None,
                label: label.into(),
                argv: omp_argv(None),
                role: SessionRole::Session,
                copy_of: None,
                view: SessionView::Terminal,
            },
            key: key.map(|(client, seq)| RequestKey {
                client: client.into(),
                seq,
            }),
            exact: false,
            owner: Owner::Snapshot,
            restore: false,
            tool: None,
            confine: None,
            agent_child: None,
        };
        let mut sess = Sessions::new(PathBuf::from("/nowhere/sessions.json"));
        sess.queue(job("phone 1", Some(("d-phone", 1))));
        sess.queue(job("desk", Some(("gui", 1))));
        sess.queue(job("re-attach", None));
        sess.queue(job("phone 2", Some(("d-phone", 2))));
        let taken = sess.take_launches_of("d-phone");
        assert_eq!(
            taken
                .iter()
                .map(|k| (k.client.as_str(), k.seq))
                .collect::<Vec<_>>(),
            [("d-phone", 1), ("d-phone", 2)]
        );
        let left: Vec<&str> = sess
            .launches
            .iter()
            .map(|j| j.spec.label.as_str())
            .collect();
        assert_eq!(left, ["desk", "re-attach"]);
        assert!(sess.take_launches_of("d-phone").is_empty());
    }

    #[test]
    fn a_session_follows_its_only_open_file_and_adopts_the_first_when_unknown() {
        let a = PathBuf::from("/s/a.jsonl");
        let b = PathBuf::from("/s/b.jsonl");
        assert_eq!(followed_path(None, &[a.clone(), b.clone()]), Some(&a));
        assert_eq!(followed_path(Some(&a), std::slice::from_ref(&b)), Some(&b));
        assert_eq!(followed_path(Some(&a), std::slice::from_ref(&a)), None);
        assert_eq!(followed_path(Some(&a), &[a.clone(), b.clone()]), None);
        assert_eq!(followed_path(Some(&a), &[]), None);
    }

    #[test]
    fn a_resume_argv_names_the_session_file() {
        assert_eq!(omp_argv(None), ["omp"]);
        assert_eq!(
            omp_argv(Some(Path::new("/s/a.jsonl"))),
            ["omp", "--resume", "/s/a.jsonl"]
        );
    }

    #[test]
    fn the_manifest_holds_no_argv_or_environment() {
        let e = ManifestEntry {
            kind: MuxKind::Tmux,
            name: "omp-1".into(),
            cwd: PathBuf::from("/p"),
            session_path: Some(PathBuf::from("/s/a.jsonl")),
            label: "a".into(),
            view: SessionView::Chat,
        };
        let text = serde_json::to_string(&e).expect("json");
        assert!(!text.contains("argv") && !text.contains("env"));
        let back: ManifestEntry = serde_json::from_str(&text).expect("parse");
        assert_eq!(back, e);
    }

    #[test]
    fn a_manifest_written_before_views_restores_as_terminals() {
        let old = r#"[{"kind":"Tmux","name":"omp-1","cwd":"/p","session_path":null,"label":"a"}]"#;
        let entries: Vec<ManifestEntry> = serde_json::from_str(old).expect("parse");
        assert_eq!(entries[0].view, SessionView::Terminal);
    }

    #[test]
    fn chat_is_only_ever_effective_on_a_host_that_carries_it() {
        use SessionView::{Chat, Terminal};
        let host = Some(MuxKind::Host);
        // A session created now starts as asked, but only on the host.
        assert_eq!(effective_view(Chat, host, true, None), Chat);
        assert_eq!(effective_view(Terminal, host, true, None), Terminal);
        assert_eq!(
            effective_view(Chat, Some(MuxKind::Tmux), true, None),
            Terminal
        );
        assert_eq!(effective_view(Chat, None, true, None), Terminal);
        // One that is alive keeps the mode its daemon was created with.
        assert_eq!(effective_view(Terminal, host, false, Some(true)), Chat);
        assert_eq!(effective_view(Chat, host, false, Some(false)), Terminal);
        assert_eq!(effective_view(Chat, host, false, None), Terminal);
    }

    #[test]
    fn queued_restore_manifest_keeps_the_real_backend_across_restarts() {
        for kind in [MuxKind::Host, MuxKind::Tmux] {
            let mut job = prepare_job(SessionView::Terminal, SessionRole::Session);
            job.restore = true;
            job.owner = Owner::Restored(kind);
            let entry = job.restore_manifest_entry().expect("queued restore");
            let bytes = serde_json::to_vec(&entry).expect("serialize");
            let reloaded: ManifestEntry = serde_json::from_slice(&bytes).expect("reload");
            assert_eq!(reloaded.kind, kind);
            assert_eq!(reloaded.view, SessionView::Terminal);
            assert_eq!(reloaded.name, "omp-prep-chat");
            job.restore = false;
            assert_eq!(job.restore_manifest_entry(), None);
        }
    }

    #[test]
    fn cancelling_a_child_attachment_keeps_frontend_and_other_child_launches() {
        let child = SessionKey::direct();
        let other = SessionKey::direct();
        let mut sess = Sessions::new(PathBuf::from("/nowhere/sessions.json"));
        let frontend = prepare_job(SessionView::Chat, SessionRole::Session);
        let mut abandoned = prepare_job(SessionView::Chat, SessionRole::Session);
        abandoned.agent_child = Some(child.clone());
        let mut active = prepare_job(SessionView::Chat, SessionRole::Session);
        active.agent_child = Some(other.clone());
        sess.queue(abandoned);
        sess.queue(frontend);
        sess.queue(active);

        sess.cancel_agent_child_attach(&child);

        assert_eq!(sess.launches.len(), 2);
        assert!(sess.launches[0].agent_child.is_none());
        assert_eq!(sess.launches[1].agent_child.as_ref(), Some(&other));
    }

    #[test]
    fn late_child_results_require_an_operation_unless_frontend_adopted() {
        let child = SessionKey::direct();
        let mut job = prepare_job(SessionView::Chat, SessionRole::Session);
        job.agent_child = Some(child.clone());
        assert!(job.abandoned_agent_attach(|key| {
            assert_eq!(key, &child);
            false
        }));
        assert!(!job.abandoned_agent_attach(|key| key == &child));

        // Frontend adoption is permanent, including after that view disconnects.
        job.agent_child = None;
        assert!(!job.abandoned_agent_attach(|_| false));
    }

    #[test]
    fn active_tool_child_attachments_are_retained_but_not_persisted() {
        let mut job = prepare_job(SessionView::Chat, SessionRole::Session);
        job.restore = true;
        job.owner = Owner::Restored(MuxKind::Host);
        job.agent_child = Some(SessionKey::direct());
        assert!(!job.abandoned_agent_attach(|_| true));
        assert_eq!(job.restore_manifest_entry(), None);

        job.agent_child = None;
        assert!(job.restore_manifest_entry().is_some());
    }

    fn prepare_job(view: SessionView, role: SessionRole) -> LaunchJob {
        LaunchJob {
            spec: LaunchSpec {
                agent_child: false,
                mux_name: Some("omp-prep-chat".into()),
                cwd: PathBuf::from("/tmp"),
                session_path: Some(PathBuf::from("/s/a.jsonl")),
                label: "a".into(),
                argv: omp_argv(Some(Path::new("/s/a.jsonl"))),
                role,
                copy_of: None,
                view,
            },
            key: None,
            exact: true,
            owner: Owner::Snapshot,
            restore: false,
            tool: None,
            confine: None,
            agent_child: None,
        }
    }

    fn host_mux() -> Mux {
        Mux::Host(deck_core::mux::HostMux::new("omp-deck-test-prepare").expect("namespace"))
    }

    #[test]
    fn a_chat_launch_asks_the_host_for_a_tsp_session_and_a_terminal_launch_does_not() {
        let chat = prepare(
            prepare_job(SessionView::Chat, SessionRole::Session),
            Some("omp-prep-chat".into()),
            None,
            Some(host_mux()),
            "omp-deck-test-prepare".into(),
            None,
            None,
            None,
            false,
            Some(PathBuf::from("/state/omp-overlay.yml")),
            Vec::new(),
        );
        assert_eq!(chat.view, SessionView::Chat);
        match chat.launch.expect("launch") {
            Launch::Host(spec) => {
                assert!(spec.tsp, "the daemon must act as the TSP terminal");
                assert_eq!(spec.args, ["--resume", "/s/a.jsonl"]);
                assert!(
                    spec.env_set.iter().any(|(key, value)| {
                        key == deck_core::ctl::OMPDECK_TOOLS_ENV && value.is_empty()
                    }),
                    "disabled tools must override an inherited tools setting"
                );
                let files = spec
                    .env_set
                    .iter()
                    .find(|(key, _)| key == "PI_CONFIG_FILES")
                    .map(|(_, value)| value.as_str());
                assert!(
                    files.is_some_and(|v| v.ends_with("/state/omp-overlay.yml")),
                    "a session reads the settings overlay last: {files:?}"
                );
            }
            other => panic!("not a host launch: {other:?}"),
        }
        let term = prepare(
            prepare_job(SessionView::Terminal, SessionRole::Session),
            Some("omp-prep-term".into()),
            None,
            Some(host_mux()),
            "omp-deck-test-prepare".into(),
            None,
            None,
            None,
            false,
            Some(PathBuf::from("/state/omp-overlay.yml")),
            Vec::new(),
        );
        assert_eq!(term.view, SessionView::Terminal);
        assert!(matches!(term.launch, Ok(Launch::Host(s)) if !s.tsp));
        // A tool run is a terminal whatever its spec says.
        let tool = prepare(
            prepare_job(SessionView::Chat, SessionRole::Tool),
            Some("omp-prep-tool".into()),
            None,
            Some(host_mux()),
            "omp-deck-test-prepare".into(),
            None,
            None,
            None,
            false,
            Some(PathBuf::from("/state/omp-overlay.yml")),
            Vec::new(),
        );
        assert_eq!(tool.view, SessionView::Terminal);
        match tool.launch {
            Ok(Launch::Host(s)) => {
                assert!(!s.tsp);
                assert!(
                    !s.env_set.iter().any(|(key, _)| key == "PI_CONFIG_FILES"),
                    "a tool run is no omp session: no overlay"
                );
            }
            other => panic!("not a host launch: {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_chat_launch_without_a_host_runs_as_a_terminal_and_says_so() {
        // tmux would be the backend here: it cannot carry TSP.
        let tmux = Mux::Tmux(deck_core::tmux::Tmux::with_socket(
            "tmux",
            "omp-deck-test-prepare",
            "/nonexistent/tmux.conf",
        ));
        let p = prepare(
            prepare_job(SessionView::Chat, SessionRole::Session),
            Some("omp-prep-tmux".into()),
            None,
            Some(tmux),
            "omp-deck-test-prepare".into(),
            None,
            None,
            None,
            false,
            None,
            Vec::new(),
        );
        assert_eq!(p.view, SessionView::Terminal);
        assert!(matches!(p.launch, Ok(Launch::Pty(_))));
        // And no backend at all: a direct child.
        let p = prepare(
            prepare_job(SessionView::Chat, SessionRole::Session),
            None,
            None,
            None,
            "direct".into(),
            None,
            None,
            None,
            false,
            None,
            Vec::new(),
        );
        assert_eq!(p.view, SessionView::Terminal);
        assert!(matches!(p.launch, Ok(Launch::Pty(_))));
    }
}
