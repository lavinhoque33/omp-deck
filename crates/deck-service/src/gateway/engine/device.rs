//! Paired devices in the engine (`docs/notes/mobile-relay.md`, "R4 contract"): a device session
//! is a control link whose sink speaks `deck_remote::api`. Every device operation is checked
//! against the device's permissions (read from the registry per request) and translated into
//! the gateway's own queries and journaled mutations; ids (project, session, live session,
//! changed file) are resolved against current state. Feeds are projections recomputed when
//! their source topics change: bounded to one record, `~`-abbreviated, without absolute paths,
//! ctl keys, other clients' request keys or secrets.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use deck_core::agents::{TranscriptItem, TranscriptWindow};
use deck_core::changes::{ChangedFile, Changes};
use deck_core::ctl::LiveSnapshot;
use deck_core::fleet::{FleetSession, FleetTarget};
use deck_core::omp::DeleteTarget;
use deck_core::sessions::{ProjectGroup, SessionEntry};
use deck_remote::api::{
    self, ApiError, Event, Feed, FeedValue, Op, ReplyResult, Resp, TermEnd, ViewMode,
};
use deck_term::InputMeta;

use super::sessions::Managed;
use super::spelling::{self, Canon, same_spelling};
use super::{ClientState, Conn, Engine, Fin, Sink, ViewOp};
use crate::controller::{
    Cancel, Command, ControllerEvent, Delivery, Rejected, RequestId, RequestKey, RequestRecord,
    SessionTarget,
};
use crate::gateway::GATEWAY_VERSION;
use crate::gateway::journal;
use crate::gateway::protocol::{
    Answer, ControllerInfo, Done, GatewayError, LaunchSpec, Mutation, Outcome, Permissions, Query,
    Reply, ServerEvent, SessionRole, Topic, ViewRole,
};
use crate::gateway::remote::device::{DeviceOut, Inbound, NewView, Wake};
use crate::gateway::server::{ViewSide, next_id};
use crate::notifications::inbox::Kind as InboxKind;
use crate::session_actions::{Action, CompactMode};
use crate::status::TabStatus;
use crate::statusfmt::Activity;

mod audio;
mod dirs;
mod previews;
mod recovery;
mod review;
mod s4;
mod session_index;
mod team;
mod transfer;
mod tree;
mod views;
mod workspace;

pub(super) use s4::DeviceFin;

/// A newly written fork/copy should appear on the requested scan, not after a later file edit.
const CREATED_FILE_TIMEOUT: Duration = Duration::from_secs(5);

/// Deleted sessions remembered (file → id) so a deletion's outcome names sessions, not files.
const DELETED_IDS: usize = 4096;
/// How deep a subagent transcript is searched for below its session's folder.
const AGENT_DEPTH: usize = 4;
/// Directory entries looked at while searching for one.
const AGENT_ENTRIES: usize = 4096;
/// Longest subagent id accepted.
const AGENT_ID_CHARS: usize = 128;

/// Device-protocol state of the engine shared by every device session.
#[derive(Default)]
pub(super) struct Devices {
    /// Files of sessions a device asked to delete, with their ids.
    deleted: HashMap<PathBuf, String>,
    created: Vec<CreatedFile>,
    /// At most one outstanding private read per connection. Never a job or a feed.
    pub(super) drafts: Vec<DraftRead>,
    audio: Vec<audio::Lease>,
    /// Canonical forms of the folders and files the projections compare.
    canon: Canon,
    /// Slice-4 sources: caches the s4 feeds and ops read.
    s4: s4::Sources,
    session_index: session_index::Index,
    /// Attachment stores in flight and revocations of their owners: a store racing a
    /// revocation cleans up after itself.
    pub(super) revoked: Arc<crate::attachments::Revocations>,
    /// Finished uploads of every device (they outlive its sessions).
    pub(super) uploads: transfer::Finished,
}

pub(super) struct DraftRead {
    conn: u64,
    id: u64,
    pub(super) target: SessionTarget,
    connection: u64,
    pub(super) rid: u64,
    deadline: Instant,
}

struct CreatedFile {
    key: RequestKey,
    path: PathBuf,
    deadline: Instant,
}

/// One device session's engine side.
pub(super) struct DeviceConn {
    pub(super) out: Arc<DeviceOut>,
    /// What it was allowed when last looked at (lowering `control` ends its typing views).
    permissions: Permissions,
    /// `Welcome::next_seq` of this session: the lowest seq new work may use.
    next_seq: u64,
    feeds: BTreeMap<Feed, FeedState>,
    /// The link's subscriptions must be rebuilt from `feeds`.
    resubscribe: bool,
    /// Device view id → engine view id.
    views: BTreeMap<u32, u64>,
    next_view: u32,
    /// The application protocol this session speaks: `min(DeviceHello.api, api::PROTOCOL)`.
    #[expect(
        dead_code,
        reason = "protocol 1 is the only one; a later protocol branches on it"
    )]
    protocol: u32,
    /// What the device said it understands (`DeviceHello.features`): a gateway→device variant
    /// added after v1 is sent only to devices that list its feature.
    features: BTreeSet<String>,
    /// Open downloads and uploads.
    transfers: transfer::Transfers,
    /// Folder ids handed to it ([`api::Op::Browse`], [`api::Op::NewSessionIn`]).
    dirs: dirs::DirTokens,
    agents: team::Targets,
    // Device mutations are admitted and executed synchronously on the actor.
    pub(super) reviewed_tree: String,
    pub(super) reviewed_branch: Option<String>,
    /// The app is in the foreground (`presence`): no Web Push is sent to it.
    visible: bool,
    /// `unpair` was answered: the registry entry goes once the reply is out (or this passes).
    unpair_at: Option<std::time::Instant>,
}

#[derive(Default)]
struct FeedState {
    /// The value may have changed.
    dirty: bool,
    /// Hash of the last value queued, or the published generation for a session index page.
    last: Option<u64>,
    /// The file (transcript) or folder (changes) it follows.
    path: Option<PathBuf>,
    /// Transcript: what was sent.
    cursor: Option<Cursor>,
}

/// Positions are the watcher's ([`deck_core::agents::TranscriptWindow::first`]).
struct Cursor {
    /// The oldest item sent: the device's `start`.
    from: u64,
    /// Items `from..sent` were sent.
    sent: u64,
    /// Hash of item `sent - 1` (a rewritten file changes it).
    last: u64,
    epoch: u64,
}

impl DeviceConn {
    fn new(
        out: Arc<DeviceOut>,
        permissions: Permissions,
        next_seq: u64,
        protocol: u32,
        features: BTreeSet<String>,
    ) -> DeviceConn {
        DeviceConn {
            out,
            permissions,
            next_seq,
            feeds: BTreeMap::new(),
            resubscribe: false,
            views: BTreeMap::new(),
            next_view: 1,
            protocol,
            features,
            transfers: transfer::Transfers::default(),
            dirs: dirs::DirTokens::default(),
            agents: team::Targets::default(),
            reviewed_tree: String::new(),
            reviewed_branch: None,
            visible: false,
            unpair_at: None,
        }
    }

    /// The device speaks slice 4 ([`api::FEATURE_S4`]).
    fn s4(&self) -> bool {
        self.features.contains(api::FEATURE_S4)
    }

    /// Which pending forms this device can render and answer.
    fn form_support(&self) -> views::FormSupport {
        if !self.features.contains(api::FEATURE_FORM) {
            views::FormSupport::None
        } else if self.features.contains(api::FEATURE_FORM_CARDS) {
            views::FormSupport::Cards
        } else {
            views::FormSupport::Fields
        }
    }

    /// The device renders live todo/goal progress ([`api::FEATURE_PROGRESS`]).
    fn progress(&self) -> bool {
        self.features.contains(api::FEATURE_PROGRESS)
    }

    /// The device understands tree positioning and knows how to receive a moved prompt.
    fn tree_nav(&self) -> bool {
        self.features.contains(api::FEATURE_TREE_NAV)
    }

    fn tree_rich(&self) -> bool {
        self.tree_nav() && self.features.contains(api::FEATURE_TREE_RICH)
    }

    /// The device shows bookmarks ([`api::FEATURE_BOOKMARKS`]).
    pub(super) fn bookmarks(&self) -> bool {
        self.features.contains(api::FEATURE_BOOKMARKS)
    }

    /// How many of the newest items of the transcript `path` this device shows.
    pub(super) fn transcript_window(&self, path: &Path) -> usize {
        self.feeds
            .iter()
            .filter_map(|(feed, st)| match feed {
                Feed::Transcript { tail, .. } if st.path.as_deref() == Some(path) => {
                    Some(*tail as usize)
                }
                _ => None,
            })
            .max()
            .unwrap_or(usize::MAX)
    }

    /// The feed shapes this device negotiated.
    fn gates(&self) -> Gates {
        Gates {
            form: self.form_support(),
            rich_ui: self.features.contains(api::FEATURE_UI_RICH),
            progress: self.progress(),
            bookmarks: self.bookmarks(),
            prose: self.features.contains(api::FEATURE_PROSE),
            admin: self.features.contains(api::FEATURE_ADMIN) && self.s4(),
            runs: self.features.contains(api::FEATURE_RUNS),
            push_answers: self.features.contains(api::FEATURE_PUSH_ANSWERS),
            ongoing: self.features.contains(api::FEATURE_ONGOING),
        }
    }

    /// `topic` has a new revision: the feeds projected from it are recomputed.
    pub(super) fn topic_changed(&mut self, topic: &Topic) {
        let mut follow = false;
        for (feed, st) in &mut self.feeds {
            let hit = match (feed, topic) {
                (
                    Feed::Projects {} | Feed::Sessions { .. } | Feed::SessionIndex { .. },
                    Topic::Sessions,
                ) => true,
                (Feed::Live {}, Topic::Sessions | Topic::Live(_)) => true,
                // Control links include busy, model, live control and progress changes.
                (Feed::Live {}, Topic::Controllers) => {
                    follow = true;
                    true
                }
                (Feed::Inbox {}, Topic::Notifications) => true,
                (Feed::Cards { .. }, Topic::Fleet | Topic::Live(_)) => true,
                // The cards' targets (session files, liveness) follow the sessions.
                (Feed::Cards { .. }, Topic::Sessions | Topic::Running | Topic::Controllers) => {
                    follow = true;
                    false
                }
                (Feed::Agents { .. }, Topic::Sessions | Topic::Running | Topic::Controllers)
                | (Feed::Context { .. }, Topic::Sessions) => {
                    follow = true;
                    true
                }
                (Feed::Transcript { .. }, Topic::Transcript(p))
                | (Feed::Checkpoints { .. }, Topic::Checkpoints(p))
                // The listing knows the work tree the comments belong to.
                | (Feed::Changes { .. } | Feed::Review { .. }, Topic::Changes(p)) => {
                    st.path.as_ref() == Some(p)
                }
                // Its marks are read with the listing, which may arrive without any.
                (Feed::Marks { with: None, .. }, Topic::Changes(p)) => st.path.as_ref() == Some(p),
                (Feed::Marks { with, .. }, Topic::Marks { dir, with: w }) => {
                    st.path.as_ref() == Some(dir) && with.as_ref().map(review::scope) == *w
                }
                (
                    Feed::Marks {
                        with: Some(with), ..
                    },
                    Topic::Compared { dir, with: w },
                ) => st.path.as_ref() == Some(dir) && review::scope(with) == *w,
                (Feed::Review { .. }, Topic::Review(_)) => true,
                (Feed::Compared { with, .. }, Topic::Compared { dir, with: w }) => {
                    st.path.as_ref() == Some(dir) && review::scope(with) == *w
                }
                // The rows embed the running state; the scanned entries are reused.
                (Feed::Inventory { .. }, Topic::Inventory | Topic::Running)
                | (Feed::Usage {}, Topic::Usage)
                | (Feed::Accounts {}, Topic::OmpAccounts | Topic::Usage)
                | (Feed::Orchestration {}, Topic::Orchestration | Topic::Sessions)
                | (Feed::Backup {}, Topic::Backup | Topic::Settings)
                | (Feed::Workspace {}, Topic::Settings | Topic::Gateway)
                | (Feed::Admin {}, Topic::Settings | Topic::Gateway | Topic::Backup)
                | (Feed::Updates {}, Topic::AppUpdate | Topic::OmpUpdate)
                | (
                    Feed::Agents { .. } | Feed::Context { .. },
                    Topic::Fleet | Topic::Controllers | Topic::Live(_),
                )
                | (Feed::Running {}, Topic::Running | Topic::Sessions | Topic::Controllers)
                | (Feed::Sync {}, Topic::Settings | Topic::Sessions | Topic::Backup)
                | (Feed::Device {}, Topic::Settings | Topic::Mobile) => true,
                (Feed::Worktrees { .. }, Topic::Worktrees(p)) => st.path.as_ref() == Some(p),
                // The followed folders and files (repository, fleet target) follow the sessions.
                (Feed::Worktrees { .. }, Topic::Sessions) => {
                    follow = true;
                    false
                }
                _ => false,
            };
            st.dirty |= hit;
        }
        self.resubscribe |= follow;
    }
}

// ---- projections --------------------------------------------------------------------------------

fn unix_ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// A folder's project id.
fn project_id(cwd: &Path) -> String {
    api::project_id(cwd.to_string_lossy().as_bytes())
}

fn hash_of(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// `s` cut to `max` bytes (at a character boundary) with [`api::CUT_MARK`].
fn cut(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max.saturating_sub(api::CUT_MARK.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{}", &s[..end], api::CUT_MARK)
}

/// `s` cut to `max` characters.
fn cut_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => s[..i].to_owned(),
        None => s.to_owned(),
    }
}

fn live_ref(t: &SessionTarget) -> api::LiveRef {
    api::LiveRef {
        key: t.key.to_string(),
        generation: t.generation,
    }
}

/// The encoded [`Event::Feed`] holding as many of `items` as fit one record (`truncated`
/// when some were left out).
fn fit_feed<T: Clone>(
    feed: &Feed,
    items: &[T],
    make: impl Fn(Vec<T>, bool) -> FeedValue,
) -> Option<Vec<u8>> {
    let encode = |n: usize| {
        serde_json::to_vec(&Event::Feed {
            feed: feed.clone(),
            value: make(items[..n].to_vec(), n < items.len()),
        })
        .ok()
    };
    let fits = |b: &Vec<u8>| b.len() <= api::MAX_REPLY;
    let full = encode(items.len())?;
    if fits(&full) {
        return Some(full);
    }
    // `lo` fits, `hi` does not.
    let (mut lo, mut hi) = (0, items.len());
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if encode(mid).is_some_and(|b| fits(&b)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    encode(lo).filter(fits)
}

fn projects(groups: &[ProjectGroup], canon: &Canon) -> Vec<api::Project> {
    let mut list: Vec<api::Project> = groups
        .iter()
        .map(|g| api::Project {
            id: project_id(&g.cwd),
            display: canon.display(&g.cwd),
            worktree: g.worktree.is_some(),
            session_count: count(g.sessions.len()),
            modified_unix_ms: g
                .sessions
                .iter()
                .map(|s| unix_ms(s.modified))
                .max()
                .unwrap_or(0),
        })
        .collect();
    list.sort_by_key(|p| std::cmp::Reverse(p.modified_unix_ms));
    list
}

/// What a device's feed values may carry, by the features it announced.
#[derive(Clone, Copy)]
pub(super) struct Gates {
    form: views::FormSupport,
    rich_ui: bool,
    progress: bool,
    bookmarks: bool,
    prose: bool,
    admin: bool,
    runs: bool,
    push_answers: bool,
    ongoing: bool,
}

impl Gates {
    /// A v1 device's shapes (no feature-gated additions).
    pub(super) const NONE: Gates = Gates {
        form: views::FormSupport::None,
        rich_ui: false,
        progress: false,
        bookmarks: false,
        prose: false,
        admin: false,
        runs: false,
        push_answers: false,
        ongoing: false,
    };
}

/// A project's newest `limit` sessions, and how many it has. With `pins` (a device that shows
/// bookmarks) the bookmarked sessions lead the page, newest first among themselves.
fn summaries(
    g: &ProjectGroup,
    limit: u32,
    pins: Option<&HashSet<String>>,
) -> (u32, Vec<api::SessionSummary>) {
    let pinned = |s: &SessionEntry| pins.is_some_and(|p| p.contains(&s.id));
    let mut newest: Vec<&SessionEntry> = g.sessions.iter().collect();
    newest.sort_by_key(|s| (std::cmp::Reverse(pinned(s)), std::cmp::Reverse(s.modified)));
    let list = newest
        .into_iter()
        .take(limit as usize)
        .map(|s| session_summary(s, pinned(s)))
        .collect();
    (count(g.sessions.len()), list)
}

fn session_summary(s: &SessionEntry, bookmarked: bool) -> api::SessionSummary {
    api::SessionSummary {
        id: s.id.clone(),
        title: s.title.clone(),
        first_prompt: s
            .first_prompt
            .as_deref()
            .map(|p| cut_chars(p, api::FIRST_PROMPT_CHARS)),
        modified_unix_ms: unix_ms(s.modified),
        stub: s.title.is_none() && s.first_prompt.is_none(),
        bookmarked,
    }
}

/// The folder of project `id`.
fn resolve_project<'a>(groups: &'a [ProjectGroup], id: &str) -> Result<&'a Path, ApiError> {
    groups
        .iter()
        .find(|g| project_id(&g.cwd) == id)
        .map(|g| g.cwd.as_path())
        .ok_or_else(|| ApiError::NotFound {
            what: "project".to_owned(),
        })
}

/// The one session with omp id `id` (ambiguous or unknown → `not_found`).
fn resolve_session<'a>(groups: &'a [ProjectGroup], id: &str) -> Result<&'a SessionEntry, ApiError> {
    let mut found = groups
        .iter()
        .flat_map(|g| &g.sessions)
        .filter(|s| s.id == id);
    match (found.next(), found.next()) {
        (Some(s), None) => Ok(s),
        _ => Err(ApiError::NotFound {
            what: "session".to_owned(),
        }),
    }
}

/// The id of the session stored at `path`.
fn session_at<'a>(groups: &'a [ProjectGroup], path: &Path) -> Option<&'a str> {
    groups
        .iter()
        .flat_map(|g| &g.sessions)
        .find(|s| s.path == path)
        .map(|s| s.id.as_str())
}

/// A file can be opened by the id we send only if that id is unique in the session index.
fn resumable_session<'a>(groups: &'a [ProjectGroup], path: &Path) -> Option<&'a str> {
    let id = session_at(groups, path)?;
    let entry = resolve_session(groups, id).ok()?;
    (entry.path == path).then_some(id)
}

/// The inventory group and session of the session file `file` as omp reported it: the same
/// spelling, else a file of that name that resolves to the same file.
fn session_in<'a>(
    groups: &'a [ProjectGroup],
    canon: &Canon,
    file: &Path,
) -> Option<(&'a ProjectGroup, &'a SessionEntry)> {
    let all = || {
        groups
            .iter()
            .flat_map(|g| g.sessions.iter().map(move |s| (g, s)))
    };
    all()
        .find(|(_, s)| same_spelling(&s.path, file))
        .or_else(|| {
            let name = Path::new(file.file_name()?);
            all().find(|(_, s)| {
                s.path
                    .file_name()
                    .is_some_and(|n| same_spelling(Path::new(n), name))
                    && canon.same(&s.path, file)
            })
        })
}

/// The inventory project of a controlled session: the group holding its session file, else
/// the group of its launch folder, else of omp's current folder (each in any spelling).
fn live_project<'a>(
    groups: &'a [ProjectGroup],
    canon: &Canon,
    info: &ControllerInfo,
    held: Option<&'a ProjectGroup>,
) -> Option<&'a ProjectGroup> {
    let cwds = [Some(info.cwd.as_path()), info.live_cwd.as_deref()];
    held.or_else(|| {
        cwds.iter()
            .flatten()
            .find_map(|c| groups.iter().find(|g| same_spelling(&g.cwd, c)))
    })
    .or_else(|| {
        cwds.iter()
            .flatten()
            .find_map(|c| groups.iter().find(|g| canon.same(&g.cwd, c)))
    })
}

/// A subagent id is one file stem: no separators, no parent references.
fn valid_agent(agent: &str) -> bool {
    !agent.is_empty()
        && agent.chars().count() <= AGENT_ID_CHARS
        && agent != "."
        && agent != ".."
        && !agent.contains(['/', '\\', '\0'])
}

/// Subagent `agent`'s transcript below `session`'s folder (`<session without .jsonl>/`).
fn agent_transcript(session: &Path, agent: &str) -> Option<PathBuf> {
    let dir = session.with_extension("");
    let want = format!("{agent}.jsonl");
    let mut seen = 0;
    let mut level = vec![dir];
    for _ in 0..AGENT_DEPTH {
        let mut next = Vec::new();
        for d in level {
            let Ok(entries) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in entries.flatten() {
                seen += 1;
                if seen > AGENT_ENTRIES {
                    return None;
                }
                let path = e.path();
                let Ok(kind) = e.file_type() else { continue };
                if kind.is_dir() {
                    next.push(path);
                } else if kind.is_file() && e.file_name().to_string_lossy() == want {
                    return Some(path);
                }
            }
        }
        level = next;
    }
    None
}

fn activity(a: Activity) -> api::Activity {
    match a {
        Activity::Unknown => api::Activity::Unknown,
        Activity::Idle => api::Activity::Idle,
        Activity::Busy => api::Activity::Busy,
        Activity::Attention => api::Activity::Attention,
    }
}

fn status(s: TabStatus) -> api::Status {
    match s {
        TabStatus::Exited { clean } => api::Status::Exited { clean },
        TabStatus::Attention => api::Status::Attention {},
        TabStatus::Busy => api::Status::Busy {},
        TabStatus::Bell | TabStatus::Idle => api::Status::Idle {},
    }
}

fn delivery(d: &Delivery) -> api::DeliveryView {
    use api::DeliveryView as D;
    match d {
        Delivery::Queued => D::Queued {},
        Delivery::AwaitingConfirm { draft } => D::AwaitingConfirm {
            draft: draft.clone(),
        },
        Delivery::Writing => D::Writing {},
        Delivery::Delivered => D::Delivered {},
        Delivery::Refused(r) => D::Refused {
            reason: match r {
                crate::controller::Refusal::Precondition(_) => api::Refusal::Precondition,
                crate::controller::Refusal::DialogOpen => api::Refusal::DialogOpen,
                crate::controller::Refusal::NoBracketedPaste => api::Refusal::NoBracketedPaste,
            },
        },
        Delivery::Declined => D::Declined {},
        Delivery::Aborted => D::Aborted {},
        Delivery::Stalled => D::Stalled {},
        Delivery::Cancelled(c) => D::Cancelled {
            reason: match c {
                Cancel::Exited => api::CancelReason::Exited,
                Cancel::Detached => api::CancelReason::Detached,
                Cancel::Closing => api::CancelReason::Closing,
                Cancel::SessionChanged => api::CancelReason::SessionChanged,
                Cancel::NotAllowed => api::CancelReason::NotAllowed,
            },
        },
        Delivery::Unobserved => D::Unobserved {},
    }
}

fn rejected(r: &Rejected) -> api::RejectedView {
    use api::RejectedView as R;
    match r {
        Rejected::Stale { current } => R::Stale {
            current: Some(live_ref(current)),
        },
        Rejected::Exited => R::Exited {},
        Rejected::ReadOnly => R::ReadOnly {},
        Rejected::Detached => R::Detached {},
        Rejected::Busy => R::Busy {},
        Rejected::NoBracketedPaste => R::NoBracketedPaste {},
        Rejected::NotInjected => R::NotInjected {},
        Rejected::Empty => R::Empty {},
        Rejected::NoChange => R::NoChange {},
        Rejected::ModelUnknown => R::ModelUnknown {},
        Rejected::KeyReused { .. } => R::KeyReused {},
        Rejected::Expired => R::Expired {},
        Rejected::InputHeld => R::InputHeld {},
        Rejected::BadPath => R::BadPath {},
        // Only a plugin reload, which no device asks for.
        Rejected::OmpUnknown => R::NotInjected {},
    }
}

/// A gateway error as a device sees it (messages without the home folder).
fn api_error(canon: &Canon, e: &GatewayError) -> ApiError {
    match e {
        GatewayError::Maintenance(_) => ApiError::Maintenance {},
        GatewayError::StaleEpoch { .. } => ApiError::Stale { current: None },
        GatewayError::Rejected(Rejected::Stale { current }) => ApiError::Stale {
            current: Some(live_ref(current)),
        },
        GatewayError::Rejected(r) => ApiError::Rejected {
            reason: rejected(r),
        },
        GatewayError::KeyReused => ApiError::KeyReused {},
        GatewayError::Expired => ApiError::Expired {},
        GatewayError::TooLarge => ApiError::TooLarge {},
        GatewayError::NoSuchJob => ApiError::NotFound {
            what: "job".to_owned(),
        },
        GatewayError::Refused(m) | GatewayError::Failed(m) => ApiError::Failed {
            message: canon.scrub(m),
        },
        other => ApiError::Failed {
            message: canon.scrub(&other.to_string()),
        },
    }
}

fn submitted(r: &RequestRecord) -> api::DoneView {
    api::DoneView::Submitted {
        request: r.id.0,
        label: r.label.clone(),
        delivery: delivery(&r.delivery),
    }
}

fn own_requests(info: &ControllerInfo, device: &str) -> Vec<api::OwnRequest> {
    info.requests
        .iter()
        .filter(|r| r.key.client == device)
        .map(|r| api::OwnRequest {
            request: r.id.0,
            seq: r.key.seq,
            label: r.label.clone(),
            delivery: delivery(&r.delivery),
        })
        .collect()
}

/// Map the control types explicitly and enforce the phone's bounds at the boundary.
fn progress_view(progress: &deck_core::ctl::Progress) -> api::ProgressView {
    use deck_core::ctl::{GoalStatus, TodoStatus};
    let mut remaining = api::ProgressView::MAX_TASKS;
    let mut truncated = progress.truncated || progress.phases.len() > api::ProgressView::MAX_PHASES;
    api::ProgressView::new(
        progress
            .phases
            .iter()
            .take(api::ProgressView::MAX_PHASES)
            .map(|phase| {
                let count = phase.tasks.len().min(remaining);
                truncated |= count < phase.tasks.len();
                remaining -= count;
                api::ProgressPhaseView {
                    name: progress_text(&phase.name, api::ProgressView::MAX_PHASE_NAME),
                    tasks: phase
                        .tasks
                        .iter()
                        .take(count)
                        .map(|task| api::ProgressTaskView {
                            content: progress_text(
                                &task.content,
                                api::ProgressView::MAX_TASK_CONTENT,
                            ),
                            status: match task.status {
                                TodoStatus::Pending => api::ProgressTaskStatus::Pending,
                                TodoStatus::InProgress => api::ProgressTaskStatus::InProgress,
                                TodoStatus::Completed => api::ProgressTaskStatus::Completed,
                                TodoStatus::Abandoned => api::ProgressTaskStatus::Abandoned,
                                TodoStatus::Blocked => api::ProgressTaskStatus::Blocked,
                                TodoStatus::Unknown => api::ProgressTaskStatus::Unknown,
                            },
                        })
                        .collect(),
                }
            })
            .collect(),
        progress.goal.as_ref().map(|goal| api::ProgressGoalView {
            objective: progress_text(&goal.objective, api::ProgressView::MAX_GOAL_OBJECTIVE),
            status: match goal.status {
                GoalStatus::Active => api::ProgressGoalStatus::Active,
                GoalStatus::Paused => api::ProgressGoalStatus::Paused,
                GoalStatus::BudgetLimited => api::ProgressGoalStatus::BudgetLimited,
                GoalStatus::Complete => api::ProgressGoalStatus::Complete,
                GoalStatus::Dropped => api::ProgressGoalStatus::Dropped,
                GoalStatus::Unknown => api::ProgressGoalStatus::Unknown,
            },
            tokens_used: goal.tokens_used,
            token_budget: goal.token_budget,
            time_used_seconds: goal.time_used_seconds,
        }),
        truncated,
    )
}

/// Retain at most one extra scalar so the bounded constructor can add its cut mark.
fn progress_text(text: &str, cap: usize) -> String {
    let end = text
        .char_indices()
        .nth(cap + 1)
        .map_or(text.len(), |(end, _)| end);
    text[..end].to_owned()
}

/// A controlled session as `device` sees it. Its `project` is always an inventory project's
/// id when one holds it (see [`live_project`]), whichever way omp spells its folder.
fn live_session(
    info: &ControllerInfo,
    device: &str,
    groups: &[ProjectGroup],
    canon: &Canon,
    desktop_controlled: bool,
    progress: bool,
) -> api::LiveSession {
    let held = info
        .session_path
        .as_deref()
        .and_then(|p| session_in(groups, canon, p));
    let project = live_project(groups, canon, info, held.map(|(g, _)| g))
        .map_or_else(|| project_id(&info.cwd), |g| project_id(&g.cwd));
    let cwd = info.live_cwd.as_deref().unwrap_or(&info.cwd);
    api::LiveSession {
        progress: info
            .progress
            .as_ref()
            .filter(|_| progress)
            .map(progress_view),
        live: live_ref(&info.target),
        kind: match info.role {
            SessionRole::Session => api::LiveKind::Session,
            SessionRole::Tool => api::LiveKind::Tool,
        },
        label: info.label.clone(),
        title: info.title.clone(),
        session: held.map(|(_, s)| s.id.clone()),
        project: Some(project),
        display: canon.display(cwd),
        activity: activity(info.activity),
        status: status(info.status),
        exit_code: info.exit_code,
        busy: info.busy,
        model: info.current_model.clone(),
        pending_switch: info.pending_switch.as_ref().map(|s| api::SwitchView {
            selector: s.selector.clone(),
            level: s.level.clone(),
        }),
        live_control: info.live_control,
        desktop_controlled,
        views: count(info.views),
        requests: own_requests(info, device),
        // Filled from the session's control link ([`Engine::live_sessions`]).
        pending_ui: Vec::new(),
        // Filled from the pins ([`Engine::live_sessions`]).
        bookmarked: false,
    }
}

fn card(id: &str, s: &FleetSession, live: Option<&LiveSnapshot>) -> api::Card {
    let mut agents = api::AgentCounts {
        running: 0,
        done: 0,
        failed: 0,
        total: count(s.agents.len()),
    };
    let live = views::live_agents(live);
    for a in s.agents.iter() {
        match views::agent_status(a, live.get(a.id.as_str()).copied()) {
            api::AgentStatus::Running => agents.running += 1,
            api::AgentStatus::Done | api::AgentStatus::Parked => agents.done += 1,
            api::AgentStatus::Failed
            | api::AgentStatus::Aborted
            | api::AgentStatus::Interrupted => agents.failed += 1,
        }
    }
    api::Card {
        session: id.to_owned(),
        model: s.model.clone(),
        thinking: s.thinking.clone(),
        context_tokens: s.context_tokens,
        input_tokens: s.input_tokens,
        output_tokens: s.output_tokens,
        cost: Some(s.cost).filter(|c| c.is_finite()),
        last_reply: s.last_reply.clone(),
        last_turn_failed: s.last_turn_failed,
        git: s.git.as_ref().map(|g| api::GitCounts {
            branch: g.branch.clone(),
            ahead: g.ahead,
            behind: g.behind,
            staged: g.staged,
            unstaged: g.unstaged,
            untracked: g.untracked,
        }),
        agents,
    }
}

fn change_kind(c: deck_core::changes::Change) -> api::ChangeKind {
    use deck_core::changes::Change;
    match c {
        Change::Modified => api::ChangeKind::Modified,
        Change::Added => api::ChangeKind::Added,
        Change::Deleted => api::ChangeKind::Deleted,
        Change::Renamed => api::ChangeKind::Renamed,
        Change::Copied => api::ChangeKind::Copied,
        Change::TypeChanged => api::ChangeKind::TypeChanged,
    }
}

fn changed_file(f: &ChangedFile) -> api::ChangedFile {
    api::ChangedFile {
        path: f.path.clone(),
        orig_path: f.orig_path.clone(),
        staged: f.staged.map(change_kind),
        unstaged: f.unstaged.map(change_kind),
        untracked: f.untracked,
        conflicted: f.conflicted,
        is_dir: f.is_dir,
    }
}

fn changes_feed(
    canon: &Canon,
    feed: &Feed,
    value: &Result<Option<Changes>, String>,
) -> Option<Vec<u8>> {
    match value {
        Err(e) => fit_feed::<api::ChangedFile>(feed, &[], |_, truncated| FeedValue::Changes {
            changes: None,
            error: Some(canon.scrub(e)),
            truncated,
        }),
        Ok(None) => fit_feed::<api::ChangedFile>(feed, &[], |_, truncated| FeedValue::Changes {
            changes: None,
            error: None,
            truncated,
        }),
        Ok(Some(c)) => {
            let files: Vec<api::ChangedFile> = c.files.iter().map(changed_file).collect();
            fit_feed(feed, &files, |files, truncated| FeedValue::Changes {
                changes: Some(api::Changes {
                    branch: c.branch.clone(),
                    files,
                }),
                error: None,
                truncated,
            })
        }
    }
}

/// `path` (work-tree relative, `/`-separated) lies below the folder `prefix` (same form; empty:
/// the root). On Windows the folder matches in any ASCII case.
fn below_prefix(path: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }
    // The byte after the prefix is `/`, so the prefix ends on a character boundary.
    if path.as_bytes().get(prefix.len()) != Some(&b'/') {
        return false;
    }
    let head = &path[..prefix.len()];
    if cfg!(windows) {
        head.eq_ignore_ascii_case(prefix)
    } else {
        head == prefix
    }
}

/// `changes` of the work tree around project folder `cwd`, cut to the files below that folder:
/// a device never sees (or acts on) the rest of an enclosing work tree, such as a home folder
/// kept in git. `None` until the folder's place in the tree is known.
fn project_changes(canon: &Canon, cwd: &Path, changes: &Changes) -> Option<Changes> {
    let prefix = project_prefix(canon, cwd, &changes.root)?;
    Some(Changes {
        root: changes.root.clone(),
        branch: changes.branch.clone(),
        files: changes
            .files
            .iter()
            .filter(|f| below_prefix(&f.path, &prefix))
            .cloned()
            .collect(),
        index: changes.index.clone(),
    })
}

/// Where `cwd` is in the work tree at `root`, as [`below_prefix`] takes it.
fn project_prefix(canon: &Canon, cwd: &Path, root: &Path) -> Option<String> {
    let rest = canon.below(cwd, root)?;
    let parts = rest.components().map(|c| c.as_os_str().to_string_lossy());
    Some(parts.collect::<Vec<_>>().join("/"))
}

fn item(t: &TranscriptItem, root: Option<&Path>) -> api::Item {
    let c = |s: &str| cut(s, api::MAX_ITEM_TEXT);
    let at = |t: &Option<SystemTime>| t.map(unix_ms);
    match t {
        TranscriptItem::User {
            text,
            from_agent,
            at: when,
            images,
        } => api::Item::User {
            text: c(text),
            from_agent: *from_agent,
            at_unix_ms: at(when),
            images: images.iter().map(views::image).collect(),
        },
        TranscriptItem::Assistant {
            text,
            model,
            at: when,
        } => api::Item::Assistant {
            text: c(text),
            previews: root.map_or_else(Vec::new, |root| previews::project(t, root)),
            model: model.clone(),
            at_unix_ms: at(when),
        },
        TranscriptItem::Thinking { text } => api::Item::Thinking { text: c(text) },
        TranscriptItem::ToolCall {
            call_id,
            name,
            intent,
            summary,
            args,
            args_value,
        } => api::Item::ToolCall {
            call_id: call_id.clone(),
            previews: root.map_or_else(Vec::new, |root| previews::project(t, root)),
            name: name.clone(),
            intent: intent.as_deref().map(c),
            summary: c(summary),
            args: c(args),
            args_value: views::bounded(args_value.as_ref(), api::MAX_ARGS_VALUE),
        },
        TranscriptItem::ToolResult {
            call_id,
            name,
            text,
            is_error,
            truncated,
            details,
            images,
        } => api::Item::ToolResult {
            call_id: call_id.clone(),
            name: name.clone(),
            text: c(text),
            is_error: *is_error,
            truncated: *truncated || text.len() > api::MAX_ITEM_TEXT,
            details: views::bounded(details.as_ref(), api::MAX_DETAILS),
            images: images.iter().map(views::image).collect(),
        },
        TranscriptItem::Notice { kind, text } => api::Item::Notice {
            kind: kind.clone(),
            text: c(text),
        },
        TranscriptItem::Irc {
            from,
            agent,
            text,
            note,
        } => api::Item::Irc {
            from: from.clone(),
            agent: agent.clone(),
            text: c(text),
            note: note.as_deref().map(c),
        },
        TranscriptItem::Compaction {
            tokens_before,
            tokens_after,
            summary,
        } => api::Item::Compaction {
            tokens_before: *tokens_before,
            tokens_after: *tokens_after,
            summary: c(summary),
        },
        TranscriptItem::ModelChange { model } => api::Item::ModelChange {
            model: model.clone(),
        },
        TranscriptItem::Error { message } => api::Item::Error {
            message: c(message),
        },
        TranscriptItem::Exit { reason } => api::Item::Exit {
            reason: reason.clone(),
        },
    }
}

fn item_hash(t: &TranscriptItem) -> u64 {
    hash_of(&serde_json::to_vec(t).unwrap_or_default())
}

/// What the next transcript value of a subscription showing the newest `tail` items holds.
#[derive(Debug, PartialEq, Eq)]
enum TranscriptStep {
    /// Nothing new.
    Idle,
    /// Items from `start` on; `from` is the oldest item the device then has.
    Send { from: u64, start: u64, reset: bool },
}

fn transcript_step(cursor: Option<&Cursor>, w: &TranscriptWindow, tail: u32) -> TranscriptStep {
    let end = w.first + w.items.len() as u64;
    // The oldest item this subscription shows.
    let oldest = end.saturating_sub(u64::from(tail)).max(w.first);
    let cursor = cursor.filter(|c| c.epoch == w.epoch);
    let continues = cursor.is_some_and(|c| {
        c.sent > c.from
            && c.sent > w.first
            && c.sent <= end
            // In bounds: `first < sent <= end`.
            && item_hash(&w.items[(c.sent - 1 - w.first) as usize]) == c.last
    });
    match cursor {
        Some(c) if continues && c.from <= oldest => {
            if c.sent == end {
                TranscriptStep::Idle
            } else {
                TranscriptStep::Send {
                    from: c.from,
                    start: c.sent,
                    reset: false,
                }
            }
        }
        // Older items came in (the end of a large file is shown before the rest is read): the
        // list goes out again from its new start, and the device keeps what it has past that.
        Some(_) if continues => TranscriptStep::Send {
            from: oldest,
            start: oldest,
            reset: false,
        },
        // Nothing was sent yet and there is still nothing: no new empty value.
        Some(c) if c.sent == c.from && w.items.is_empty() => TranscriptStep::Idle,
        _ => TranscriptStep::Send {
            from: oldest,
            start: oldest,
            reset: true,
        },
    }
}

fn models<'a>(list: impl IntoIterator<Item = &'a deck_core::omp::ModelInfo>) -> Vec<api::Model> {
    list.into_iter()
        .map(|m| api::Model {
            selector: m.selector.clone(),
            provider: m.provider.clone(),
            id: m.id.clone(),
            name: m.name.clone(),
            context_window: m.context_window,
            max_tokens: m.max_tokens,
            reasoning: m.reasoning,
            thinking: m.thinking.clone(),
            input: m.input.clone(),
            cost_input: m.cost_input.filter(|c| c.is_finite()),
            cost_output: m.cost_output.filter(|c| c.is_finite()),
        })
        .collect()
}

/// Whole provider catalogs, providers alphabetical (case-insensitive) and each catalog newest
/// first, exactly as the desktop picker lists them. Ordering happens before any truncation.
fn ordered_models(list: &[deck_core::omp::ModelInfo]) -> Vec<&deck_core::omp::ModelInfo> {
    let mut groups: Vec<(&str, Vec<&deck_core::omp::ModelInfo>)> = Vec::new();
    for m in list {
        match groups.iter_mut().find(|(p, _)| *p == m.provider) {
            Some((_, v)) => v.push(m),
            None => groups.push((m.provider.as_str(), vec![m])),
        }
    }
    groups.sort_by_key(|(p, _)| p.to_lowercase());
    let mut out = Vec::with_capacity(list.len());
    for (_, members) in groups {
        let pairs: Vec<(&str, &str)> = members
            .iter()
            .map(|m| (m.id.as_str(), m.name.as_str()))
            .collect();
        out.extend(
            deck_core::model_order::order(&pairs)
                .into_iter()
                .map(|k| members[k]),
        );
    }
    out
}

/// The models reply holding as many models as fit one record, with the shared preferences.
fn models_reply(
    list: &[deck_core::omp::ModelInfo],
    cfg: &deck_core::config::AppConfig,
) -> ReplyResult {
    views::fit_reply(&models(ordered_models(list)), |models, truncated| {
        Resp::Models {
            models,
            truncated,
            favorites: cfg.favorite_models.clone(),
            provider: cfg.model_provider_filter.clone(),
        }
    })
}

fn diff(d: &deck_core::changes::FileDiff, marks: bool) -> api::Diff {
    let cut_text = d.text.len() > api::MAX_DIFF_TEXT;
    api::Diff {
        text: if cut_text {
            cut(&d.text, api::MAX_DIFF_TEXT)
        } else {
            d.text.clone()
        },
        binary: d.binary,
        truncated: d.truncated || cut_text,
        added: d.added,
        removed: d.removed,
        change: d.change.clone().filter(|_| marks),
    }
}

fn not_found(what: &str) -> ApiError {
    ApiError::NotFound {
        what: what.to_owned(),
    }
}

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest {
        message: message.to_owned(),
    }
}

fn api_permissions(p: Permissions) -> api::Permissions {
    api::Permissions {
        control: p.control,
        manage: p.manage,
    }
}

/// The application protocol spoken with a device whose hello says it speaks up to `api`: the
/// highest both sides do.
fn negotiated_protocol(api: u64) -> u32 {
    u32::try_from(api.min(u64::from(api::PROTOCOL))).unwrap_or(api::PROTOCOL)
}

// ---- engine -------------------------------------------------------------------------------------

impl Engine {
    /// Opens the application session of device `id`: its link and queue, `WELCOME` first.
    /// `api` and `features` are what its `DeviceHello` said it speaks.
    pub(super) fn open_device(
        &mut self,
        id: &str,
        name: String,
        permissions: Permissions,
        api: u64,
        features: Vec<String>,
        wake: Wake,
    ) -> (u64, Arc<DeviceOut>) {
        let out = DeviceOut::new(wake, self.waker.callback());
        let next_seq = self.journal.next_seq(id);
        let protocol = negotiated_protocol(api);
        let mut offered = vec![
            api::FEATURE_S4.to_owned(),
            api::FEATURE_FORM.to_owned(),
            api::FEATURE_PROGRESS.to_owned(),
            api::FEATURE_TREE_NAV.to_owned(),
            api::FEATURE_UI_RICH.to_owned(),
            api::FEATURE_TREE_RICH.to_owned(),
            api::FEATURE_FORM_CARDS.to_owned(),
            api::FEATURE_UPDATES_V2.to_owned(),
            api::FEATURE_BOOKMARKS.to_owned(),
            api::FEATURE_SESSION_INDEX.to_owned(),
            api::FEATURE_EDITOR_DRAFT.to_owned(),
            api::FEATURE_LIVE_AUDIO.to_owned(),
            api::FEATURE_PROSE.to_owned(),
            api::FEATURE_WORKSPACE.to_owned(),
            api::FEATURE_TEAM.to_owned(),
            api::FEATURE_RECOVERY.to_owned(),
            api::FEATURE_ADMIN.to_owned(),
            api::FEATURE_RUNS.to_owned(),
            api::FEATURE_PUSH_ANSWERS.to_owned(),
            api::FEATURE_ONGOING.to_owned(),
            api::FEATURE_REVIEW.to_owned(),
            api::FEATURE_REVIEW_MARKS.to_owned(),
        ];
        // Kept for the pushes it gets while it is not connected.
        let answers = features.iter().any(|f| f == api::FEATURE_PUSH_ANSWERS);
        if let Some(registry) = self.mobile.registry_mut()
            && registry.get(id).is_some_and(|d| d.push_answers != answers)
            && let Err(e) = registry.update(id, |d| d.push_answers = answers)
        {
            log::warn!("cannot record what the app of {id} supports: {e}");
        }
        if self.notify.push.android_configured() {
            // Only with a valid FCM service account: a phone must not offer a registration the
            // gateway cannot deliver.
            offered.push(api::FEATURE_ANDROID_PUSH.to_owned());
        }
        out.welcome(&api::Welcome {
            protocol,
            gateway_version: GATEWAY_VERSION.to_owned(),
            epoch: self.epoch.to_hex(),
            device: id.to_owned(),
            name,
            permissions: api_permissions(permissions),
            next_seq,
            limits: api::Limits::default(),
            features: offered,
            push_key: self.notify.push.public_key(),
        });
        let conn = next_id();
        self.next_seq += 1;
        self.conns.insert(
            conn,
            Conn {
                sink: Sink::Device(Box::new(DeviceConn::new(
                    out.clone(),
                    permissions,
                    next_seq,
                    protocol,
                    features.into_iter().collect(),
                ))),
                role: None,
                client_id: id.to_owned(),
                seq: self.next_seq,
                state: ClientState::default(),
                subs: BTreeSet::new(),
                fleet: Vec::new(),
                agents: None,
                agents_seq: 0,
                login_env: Vec::new(),
            },
        );
        (conn, out)
    }

    /// Ends the device sessions the relay link no longer carries (closed, replaced, revoked,
    /// link lost).
    pub(super) fn sync_devices(&mut self) {
        let gone: Vec<u64> = self
            .conns
            .iter()
            .filter(|(id, c)| matches!(c.sink, Sink::Device(_)) && !self.mobile.serves(**id))
            .map(|(id, _)| *id)
            .collect();
        for conn in gone {
            self.close_device(conn);
        }
    }

    fn close_device(&mut self, conn: u64) {
        let Some(Conn {
            sink: Sink::Device(d),
            client_id,
            ..
        }) = self.conns.remove(&conn)
        else {
            return;
        };
        d.out.close();
        for engine in d.views.values() {
            if self.owns(conn, *engine) {
                self.on_view_gone(*engine);
            }
        }
        // A vanished phone never holds a session's injector.
        if !self.conns.values().any(|o| o.client_id == client_id) {
            self.decline_confirmations(&client_id);
        }
    }

    /// Per step: closed sessions go, permissions are re-read, feeds are recomputed.
    pub(super) fn step_devices(&mut self) {
        self.step_created_files();
        self.sync_devices();
        let now = Instant::now();
        self.step_s4_sources(now);
        self.expire_audio(now);
        self.expire_push_answers(now);
        let mut i = 0;
        while i < self.devices.drafts.len() {
            let read = &self.devices.drafts[i];
            if let Err(e) = self.check_draft_read(read, now) {
                let read = self.devices.drafts.swap_remove(i);
                self.device_answer(read.conn, read.id, Err(e));
            } else {
                self.soon = Some(self.soon.map_or(read.deadline, |s| s.min(read.deadline)));
                i += 1;
            }
        }
        let conns: Vec<u64> = self
            .conns
            .iter()
            .filter(|(_, c)| matches!(c.sink, Sink::Device(_)))
            .map(|(id, _)| *id)
            .collect();
        for conn in conns {
            self.pump_device(conn);
        }
        // Paths the projections could only compare by spelling are resolved off this thread.
        if let Some(paths) = self.devices.canon.take_wanted() {
            self.spawn_worker("paths", move || {
                Fin::Canonical(
                    paths
                        .into_iter()
                        .map(|p| {
                            let c = spelling::resolve(&p);
                            (p, c)
                        })
                        .collect(),
                )
            });
        }
    }

    /// Canonical forms arrived: the projections that compare paths are recomputed.
    pub(super) fn on_canonical(&mut self, found: Vec<(PathBuf, Option<PathBuf>)>) {
        self.devices.canon.resolved(found);
        for c in self.conns.values_mut() {
            if let Sink::Device(d) = &mut c.sink {
                d.topic_changed(&Topic::Sessions);
                // These wait for their folder's place in the work tree.
                for (feed, st) in &mut d.feeds {
                    st.dirty |= matches!(
                        feed,
                        Feed::Changes { .. }
                            | Feed::Compared { .. }
                            | Feed::Review { .. }
                            | Feed::Marks { .. }
                    );
                }
            }
        }
    }

    fn device_mut(&mut self, conn: u64) -> Option<&mut DeviceConn> {
        match &mut self.conns.get_mut(&conn)?.sink {
            Sink::Device(d) => Some(d),
            Sink::Local(_) => None,
        }
    }

    /// A connected device shows bookmarks: omp's pins are worth reading.
    pub(super) fn any_device_bookmarks(&self) -> bool {
        self.conns.values().any(|c| {
            matches!(&c.sink, Sink::Device(d) if d.bookmarks()
                || d.feeds.keys().any(|f| matches!(f, Feed::SessionIndex { .. })))
        })
    }

    fn owns(&self, conn: u64, view: u64) -> bool {
        self.views.get(&view).is_some_and(|v| v.owner == Some(conn))
    }

    /// The device may type into (or resize) its view `view` now: it owns it, the view is not
    /// an observer, and the registry still grants `control`. Re-read per record: a lowered
    /// permission ends the typing views only at the next step, and input already on its way
    /// must not be written meanwhile.
    fn may_type(&self, conn: u64, view: u64) -> bool {
        self.views
            .get(&view)
            .is_some_and(|v| v.owner == Some(conn) && v.role != ViewRole::Observer)
            && self
                .conns
                .get(&conn)
                .and_then(|c| self.mobile.permissions(&c.client_id))
                .is_some_and(|p| p.control)
    }

    fn pump_device(&mut self, conn: u64) {
        let Some(perms) = self
            .conns
            .get(&conn)
            .and_then(|c| self.mobile.permissions(&c.client_id))
        else {
            // Revoked: the link closes it.
            return;
        };
        let Some(c) = self.conns.get_mut(&conn) else {
            return;
        };
        let device = c.client_id.clone();
        let Sink::Device(d) = &mut c.sink else {
            return;
        };
        let lowered = d.permissions.control && !perms.control;
        let gates = d.gates();
        d.permissions = perms;
        let now = std::time::Instant::now();
        d.transfers.expire(now);
        // `unpair` was answered: the device goes once its reply is out.
        let unpair = d.unpair_at.map(|at| {
            !d.out.control_pending() || now.saturating_duration_since(at) >= s4::UNPAIR_GRACE
        });
        let mut feeds = std::mem::take(&mut d.feeds);
        let resubscribe = std::mem::take(&mut d.resubscribe);
        let out = d.out.clone();
        match unpair {
            Some(true) => {
                if let Some(d) = self.device_mut(conn) {
                    d.feeds = feeds;
                }
                if let Err(e) = self.mobile_execute(Mutation::DeviceRevoke { id: device }) {
                    log::warn!("device protocol: unpairing failed: {e}");
                }
                return;
            }
            Some(false) => self.wake_within(std::time::Duration::from_millis(100)),
            None => {}
        }
        if lowered {
            self.end_typing_views(conn);
        }
        let interest = resubscribe.then(|| self.device_interest(&feeds));
        for (feed, st) in &mut feeds {
            if st.dirty {
                self.refresh_feed(&device, gates, feed, st, &out);
            }
        }
        let mut resubscribed = false;
        if let Some(c) = self.conns.get_mut(&conn) {
            if let Some((subs, fleet)) = interest
                && (subs != c.subs || fleet != c.fleet)
            {
                c.subs = subs;
                c.fleet = fleet;
                resubscribed = true;
            }
            if let Sink::Device(d) = &mut c.sink {
                d.feeds = feeds;
            }
        }
        if resubscribed {
            // The watchers and control links start (or stop) on the next step.
            self.waker.now();
        }
    }

    /// The device lost `control`: its input and control views end.
    fn end_typing_views(&mut self, conn: u64) {
        let Some(d) = self.device_mut(conn) else {
            return;
        };
        let views: Vec<(u32, u64)> = d.views.iter().map(|(k, v)| (*k, *v)).collect();
        let out = d.out.clone();
        for (id, engine) in views {
            let typing = self
                .views
                .get(&engine)
                .is_some_and(|v| v.role != ViewRole::Observer);
            if typing {
                self.on_view_gone(engine);
                if let Some(d) = self.device_mut(conn) {
                    d.views.remove(&id);
                }
                out.end_view(id, TermEnd::NotAllowed {});
            }
        }
    }

    pub(super) fn groups(&self) -> Arc<Vec<ProjectGroup>> {
        self.sessions_watch.latest().unwrap_or_default()
    }

    /// The sessions running on the session file `path`.
    fn running_on<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = &'a Managed> {
        self.sess.managed.iter().filter(move |m| {
            !m.exited() && m.ctl.session_path().is_some_and(|p| same_spelling(p, path))
        })
    }

    /// omp's latest live-control snapshot of the session file `path`.
    fn live_of_file(&self, path: &Path) -> Option<Arc<LiveSnapshot>> {
        self.running_on(path)
            .find_map(|m| m.live.as_ref()?.client.latest())
    }

    /// Whether the omp that owns the session file `path` runs. omp closes the file between
    /// writes, so an unopened one says nothing about a session this gateway runs.
    fn omp_runs(&self, path: &Path) -> bool {
        self.running_on(path).next().is_some()
            || (self.running.latest()).is_some_and(|r| r.holder(path).is_some())
    }

    /// The topics and fleet targets a device's feeds follow.
    fn device_interest(
        &self,
        feeds: &BTreeMap<Feed, FeedState>,
    ) -> (BTreeSet<Topic>, Vec<FleetTarget>) {
        let groups = self.groups();
        let mut subs = BTreeSet::new();
        let mut fleet: Vec<FleetTarget> = Vec::new();
        for (feed, st) in feeds {
            match feed {
                Feed::Cards { sessions } => {
                    subs.insert(Topic::Fleet);
                    for id in sessions {
                        let Ok(s) = resolve_session(&groups, id) else {
                            continue;
                        };
                        if fleet.iter().any(|t| t.session == s.path) {
                            continue;
                        }
                        fleet.push(FleetTarget {
                            session: s.path.clone(),
                            cwd: s.cwd.clone(),
                            owner_alive: self.omp_runs(&s.path),
                        });
                    }
                }
                Feed::Transcript { .. } => {
                    if let Some(p) = &st.path {
                        subs.insert(Topic::Transcript(p.clone()));
                    }
                }
                // A review needs the listing's work tree, and its comments move with the files.
                Feed::Changes { .. } | Feed::Review { .. } => {
                    if let Some(p) = &st.path {
                        subs.insert(Topic::Changes(p.clone()));
                    }
                }
                Feed::Compared { with, .. } => {
                    if let Some(p) = &st.path {
                        subs.insert(Topic::Compared {
                            dir: p.clone(),
                            with: review::scope(with),
                        });
                    }
                }
                // Marks are told with the listing they belong to.
                Feed::Marks { with, .. } => {
                    if let Some(p) = &st.path {
                        let with = with.as_ref().map(review::scope);
                        subs.insert(match with.clone() {
                            None => Topic::Changes(p.clone()),
                            Some(with) => Topic::Compared {
                                dir: p.clone(),
                                with,
                            },
                        });
                        subs.insert(Topic::Marks {
                            dir: p.clone(),
                            with,
                        });
                    }
                }
                Feed::Live {} => {
                    // Like a desktop tab, the feed keeps each session's control link open.
                    subs.extend(
                        self.sess
                            .managed
                            .iter()
                            .map(|m| Topic::Live(m.ctl.target().key.clone())),
                    );
                }
                Feed::Projects {}
                | Feed::Sessions { .. }
                | Feed::Inbox {}
                | Feed::SessionIndex { .. } => {}
                other => self.s4_interest(other, st, &mut subs, &mut fleet),
            }
        }
        (subs, fleet)
    }

    /// The live sessions as `device` sees them, gated by its negotiated features.
    pub(super) fn live_sessions(&self, device: &str, gates: Gates) -> Vec<api::LiveSession> {
        let groups = self.groups();
        self.controller_infos()
            .iter()
            .zip(&self.sess.managed)
            .map(|(info, m)| {
                let desktop = m
                    .controlling()
                    .is_some_and(|v| self.views.get(&v).is_some_and(|v| v.owner.is_none()));
                let mut s = live_session(
                    info,
                    device,
                    &groups,
                    &self.devices.canon,
                    desktop,
                    gates.progress,
                );
                // Only an extension that hooks omp's dialogs lists them (else the terminal
                // answers them).
                if let Some(link) = m.live.as_ref().filter(|l| l.client.ui_hook())
                    && let Some(snap) = link.client.latest()
                {
                    s.pending_ui = views::pending_ui(&snap.pending_ui, gates.form, gates.rich_ui);
                }
                s.bookmarked = gates.bookmarks
                    && s.session
                        .as_ref()
                        .is_some_and(|id| self.bookmarks.pins.contains(id));
                s
            })
            .collect()
    }

    /// Recomputes one feed and queues it when changed, with the negotiated features.
    fn refresh_feed(
        &mut self,
        device: &str,
        gates: Gates,
        feed: &Feed,
        st: &mut FeedState,
        out: &DeviceOut,
    ) {
        let body = match feed {
            Feed::Projects {} => {
                let list = projects(&self.groups(), &self.devices.canon);
                fit_feed(feed, &list, |projects, truncated| FeedValue::Projects {
                    projects,
                    truncated,
                })
            }
            Feed::Sessions { project, limit } => {
                let groups = self.groups();
                let (total, list) = groups
                    .iter()
                    .find(|g| project_id(&g.cwd) == *project)
                    .map_or((0, Vec::new()), |g| {
                        summaries(g, *limit, gates.bookmarks.then_some(&self.bookmarks.pins))
                    });
                fit_feed(feed, &list, |sessions, truncated| FeedValue::Sessions {
                    project: project.clone(),
                    total,
                    sessions,
                    truncated,
                })
            }
            Feed::SessionIndex { offset } => {
                self.refresh_session_index(feed, *offset, st, out);
                return;
            }
            Feed::Live {} => {
                let list = self.live_sessions(device, gates);
                fit_feed(feed, &list, |sessions, truncated| FeedValue::Live {
                    sessions,
                    truncated,
                })
            }
            Feed::Inbox {} => {
                let view = self.inbox_view();
                let entries: Vec<api::InboxItem> = view
                    .entries
                    .iter()
                    .map(|e| api::InboxItem {
                        live: live_ref(&e.target),
                        kind: match &e.kind {
                            InboxKind::Finished => api::InboxKind::Finished {},
                            InboxKind::Error(message) => api::InboxKind::Error {
                                message: message.as_deref().map(|m| self.devices.canon.scrub(m)),
                            },
                            InboxKind::Attention => api::InboxKind::Attention {},
                            // Agent messages reuse the frozen phone attention representation.
                            InboxKind::AgentMessage { .. } => api::InboxKind::Attention {},
                            // So do GitHub runs; the body names them.
                            InboxKind::Runs { ok: true, .. } => api::InboxKind::Finished {},
                            InboxKind::Runs { ok: false, .. } => {
                                api::InboxKind::Error { message: None }
                            }
                            InboxKind::Exited { code } => api::InboxKind::Exited { code: *code },
                        },
                        title: e.title.clone(),
                        project: e.project.clone(),
                        // omp's own words: an error's body quotes paths too.
                        body: self.devices.canon.scrub(&e.body),
                        agent_message: gates.prose
                            && matches!(&e.kind, InboxKind::AgentMessage { .. }),
                        at_unix_ms: e.at_unix_ms,
                        armed: e.armed,
                    })
                    .collect();
                fit_feed(feed, &entries, |entries, truncated| FeedValue::Inbox {
                    inbox: api::Inbox {
                        entries,
                        warns: view.warns,
                        badge: view.badge.clone(),
                    },
                    truncated,
                })
            }
            Feed::Cards { sessions } => {
                let Some(snap) = self.fleet_latest() else {
                    // Its watcher starts on the next step and reports then.
                    st.dirty = false;
                    return;
                };
                let groups = self.groups();
                let cards: Vec<api::Card> = sessions
                    .iter()
                    .filter_map(|id| {
                        let s = resolve_session(&groups, id).ok()?;
                        let f = snap.sessions.iter().find(|f| f.session == s.path)?;
                        Some(card(id, f, self.live_of_file(&s.path).as_deref()))
                    })
                    .collect();
                fit_feed(feed, &cards, |cards, truncated| FeedValue::Cards {
                    cards,
                    truncated,
                })
            }
            Feed::Transcript { session, tail, .. } => {
                self.refresh_transcript(feed, session, *tail, st, out);
                return;
            }
            Feed::Changes { .. } => {
                let Some((cwd, value)) = st
                    .path
                    .as_deref()
                    .and_then(|p| Some((p, self.changes_of(p)?)))
                else {
                    // Listed on a worker; its result marks the feed again.
                    st.dirty = false;
                    return;
                };
                let value = match value {
                    Ok(Some(c)) => match project_changes(&self.devices.canon, cwd, c) {
                        Some(c) => Ok(Some(c)),
                        // Its place in the tree is resolved off this thread; the result marks
                        // the feed again.
                        None => {
                            st.dirty = false;
                            return;
                        }
                    },
                    Ok(None) => Ok(None),
                    Err(e) => Err(e.clone()),
                };
                changes_feed(&self.devices.canon, feed, &value)
            }
            Feed::Compared { .. } | Feed::Review { .. } | Feed::Marks { .. } => {
                match self.review_feed(feed, st) {
                    Some(body) => body,
                    // Computed on a worker; its result marks the feed again.
                    None => {
                        st.dirty = false;
                        return;
                    }
                }
            }
            other => match self.s4_feed_value(device, gates, other, st) {
                Some(body) => body,
                None => {
                    st.dirty = false;
                    return;
                }
            },
        };
        st.dirty = false;
        let Some(body) = body else {
            return;
        };
        let h = hash_of(&body);
        if st.last != Some(h) {
            st.last = Some(h);
            out.feed(feed, body);
        }
    }

    /// The next transcript value: the last `tail` items after a (re)start, then appends, one
    /// bounded chunk per value (the next one once the link took the previous one). Older items
    /// that come in later (a large file's end is shown before the rest is read) restart the
    /// list from its new start without `reset`.
    fn refresh_transcript(
        &self,
        feed: &Feed,
        session: &str,
        tail: u32,
        st: &mut FeedState,
        out: &DeviceOut,
    ) {
        if out.feed_pending(feed) {
            return;
        }
        let Some(w) = st.path.as_deref().and_then(|p| self.transcript_of(p)) else {
            return;
        };
        let TranscriptStep::Send { from, start, reset } =
            transcript_step(st.cursor.as_ref(), &w, tail)
        else {
            st.dirty = false;
            return;
        };
        let (first, items) = (w.first, w.items.as_slice());
        let end = first + items.len() as u64;
        // In bounds for `first <= i < end`.
        let at = |i: u64| &items[(i - first) as usize];
        let mut chunk = Vec::new();
        let mut bytes = 0;
        let groups = self.groups();
        let root = resolve_session(&groups, session)
            .ok()
            .map(|s| s.cwd.as_path());
        for t in &items[(start - first) as usize..] {
            let it = item(t, root);
            let n = serde_json::to_vec(&it).map_or(0, |b| b.len());
            if !chunk.is_empty() && bytes + n > api::MAX_TRANSCRIPT_BYTES {
                break;
            }
            bytes += n;
            chunk.push(it);
        }
        let sent = start + chunk.len() as u64;
        let body = serde_json::to_vec(&Event::Feed {
            feed: feed.clone(),
            value: FeedValue::Transcript {
                start,
                items: chunk,
                reset,
            },
        });
        st.cursor = Some(Cursor {
            from,
            sent,
            last: if sent > first {
                item_hash(at(sent - 1))
            } else {
                0
            },
            epoch: w.epoch,
        });
        st.dirty = sent < end;
        match body {
            Ok(body) => out.feed(feed, body),
            Err(e) => log::error!("device protocol: a transcript value did not encode: {e}"),
        }
    }

    // ---- requests -----------------------------------------------------------------------------

    /// What a device session sent.
    pub(super) fn on_device_inbound(&mut self, conn: u64, inbound: Inbound) {
        match inbound {
            Inbound::Request(req) => self.on_device_request(conn, *req),
            Inbound::Input {
                view,
                bytes,
                ctrl_c,
                credit: _credit,
            } => {
                if self.may_type(conn, view) {
                    let meta = InputMeta {
                        ctrl_c,
                        win32_modifiers: None,
                    };
                    self.on_view_op(view, ViewOp::Input(bytes, meta));
                }
            }
            Inbound::Resize {
                view,
                cols,
                rows,
                cell_width,
                cell_height,
                credit: _credit,
            } => {
                if self.may_type(conn, view) {
                    // Bounded on the link already; a device never sizes a terminal past it.
                    let (cols, rows) = crate::gateway::remote::device::device_size(cols, rows);
                    self.on_view_op(view, ViewOp::Resize(cols, rows, cell_width, cell_height));
                }
            }
            Inbound::ViewGone(view) => {
                if self.owns(conn, view) {
                    self.on_view_gone(view);
                }
                if let Some(d) = self.device_mut(conn) {
                    d.views.retain(|_, v| *v != view);
                }
            }
        }
    }

    pub(super) fn device_answer(&self, conn: u64, id: u64, result: Result<Resp, ApiError>) {
        if let Some(Sink::Device(d)) = self.conns.get(&conn).map(|c| &c.sink) {
            d.out.reply(
                id,
                match result {
                    Ok(r) => ReplyResult::Ok(r),
                    Err(e) => ReplyResult::Err(e),
                },
            );
        }
    }

    fn on_device_request(&mut self, conn: u64, req: api::Request) {
        let Some(device) = self.conns.get(&conn).map(|c| c.client_id.clone()) else {
            return;
        };
        let Some(perms) = self.mobile.permissions(&device) else {
            return;
        };
        let id = req.id;
        let Some(link) = self.device_conn(conn) else {
            return;
        };
        let s4 = link.s4();
        let gated = match &req.op {
            Op::Subscribe { feed } | Op::Unsubscribe { feed } => s4::s4_feed(feed),
            op => s4::s4_op(op),
        };
        let admin = match &req.op {
            Op::PushTest {}
            | Op::AttachmentQuota { .. }
            | Op::BackupDestination { .. }
            | Op::BackupCancel { .. }
            | Op::Subscribe {
                feed: Feed::Admin {},
            }
            | Op::Unsubscribe {
                feed: Feed::Admin {},
            } => true,
            Op::PushPrefs { prefs } => {
                prefs.agent_messages.is_some() || prefs.agent_titles.is_some()
            }
            _ => false,
        };
        if gated && !s4
            || matches!(
                req.op,
                Op::Subscribe {
                    feed: Feed::SessionIndex { .. }
                } | Op::Unsubscribe {
                    feed: Feed::SessionIndex { .. }
                }
            ) && !link.features.contains(api::FEATURE_SESSION_INDEX)
            || recovery::requires_feature(&req.op) && !link.features.contains(api::FEATURE_RECOVERY)
            || review::requires_feature(&req.op) && !link.features.contains(api::FEATURE_REVIEW)
            || review::marks_files(&req.op) && !link.features.contains(api::FEATURE_REVIEW_MARKS)
            || matches!(
                req.op,
                Op::AgentChange { .. }
                    | Op::AgentCatalog { .. }
                    | Op::Subscribe {
                        feed: Feed::Orchestration {}
                    }
                    | Op::Unsubscribe {
                        feed: Feed::Orchestration {}
                    }
            ) && !link.features.contains(api::FEATURE_TEAM)
            || matches!(
                req.op,
                Op::WorkspaceSet { .. }
                    | Op::Subscribe {
                        feed: Feed::Workspace {}
                    }
                    | Op::Unsubscribe {
                        feed: Feed::Workspace {}
                    }
            ) && !link.features.contains(api::FEATURE_WORKSPACE)
            || admin && !link.features.contains(api::FEATURE_ADMIN)
            || matches!(&req.op, Op::PushPrefs { prefs } if prefs.github_runs.is_some())
                && !link.features.contains(api::FEATURE_RUNS)
            || matches!(&req.op, Op::PushPrefs { prefs } if prefs.ongoing.is_some())
                && !link.features.contains(api::FEATURE_ONGOING)
            || (matches!(req.op, Op::AnswerPush { .. })
                || matches!(&req.op, Op::PushPrefs { prefs }
                    if prefs.answers.is_some() || prefs.quiet.is_some()))
                && !link.features.contains(api::FEATURE_PUSH_ANSWERS)
            || link.features.contains(api::FEATURE_ANSWER_ONLY)
                && !matches!(req.op, Op::AnswerPush { .. } | Op::Ping {})
            || matches!(
                req.op,
                Op::Navigate {
                    summary: Some(_),
                    ..
                }
            ) && !link.tree_rich()
            || matches!(req.op, Op::Prose { .. }) && !link.features.contains(api::FEATURE_PROSE)
            || matches!(req.op, Op::LiveAudio { .. })
                && !link.features.contains(api::FEATURE_LIVE_AUDIO)
            || matches!(req.op, Op::EditorDraft { .. })
                && !link.features.contains(api::FEATURE_EDITOR_DRAFT)
        {
            return self.device_answer(conn, id, Err(ApiError::Unsupported {}));
        }
        if let Err(need) = req.op.allowed(api_permissions(perms)) {
            return self.device_answer(conn, id, Err(ApiError::NotAllowed { need }));
        }
        if let Op::AnswerUi { value, .. } = &req.op {
            let rich = matches!(
                value,
                api::UiAnswer::RichForm { .. }
                    | api::UiAnswer::Search { .. }
                    | api::UiAnswer::SearchChoice { .. }
                    | api::UiAnswer::Plan { .. }
            );
            let cards = matches!(value, api::UiAnswer::Decline {})
                || matches!(value, api::UiAnswer::Form { cards, .. } | api::UiAnswer::RichForm { cards, .. } if !cards.is_empty());
            if rich && !link.features.contains(api::FEATURE_UI_RICH)
                || cards && link.form_support() != views::FormSupport::Cards
                || matches!(value, api::UiAnswer::RichForm { .. })
                    && link.form_support() == views::FormSupport::None
            {
                return self.device_answer(conn, id, Err(ApiError::Unsupported {}));
            }
        }
        if req.op.journaled() {
            let Some(seq) = req.seq else {
                return self.device_answer(conn, id, Err(bad("seq is required")));
            };
            let key = RequestKey {
                client: device,
                seq,
            };
            // The work is the device's operation: a retry is the same work even when the
            // mutation it becomes would differ now (names, running holders).
            let work = journal::hash_of(&req.op);
            if let Some(known) = self.journal.recall(&key, &work) {
                return self.answer_known(conn, id, key, known, None);
            }
            // New work needs a seq at or above the session's `next_seq`: a lower unknown seq
            // was forgotten (or never used) before this session and must not run now.
            let floor = match self.conns.get(&conn).map(|c| &c.sink) {
                Some(Sink::Device(d)) => d.next_seq,
                _ => return,
            };
            if seq < floor {
                return self.device_answer(conn, id, Err(ApiError::Expired {}));
            }
            match self.device_mutation(conn, &key, req.op) {
                Ok(op) => self.on_mutate(conn, id, key, self.epoch, op, Some(work)),
                Err(e) => self.device_answer(conn, id, Err(e)),
            }
            return;
        }
        match req.op {
            Op::Subscribe { feed } => {
                let r = self.device_subscribe(conn, feed);
                self.device_answer(conn, id, r);
            }
            Op::Unsubscribe { feed } => {
                if let Some(d) = self.device_mut(conn)
                    && d.feeds.remove(&feed).is_some()
                {
                    d.out.drop_feed(&feed);
                    d.resubscribe = true;
                }
                self.device_answer(conn, id, Ok(Resp::Unit {}));
            }
            Op::Outcome { seq } => {
                let key = RequestKey {
                    client: device,
                    seq,
                };
                let outcome = match self.journal.lookup(&key) {
                    Ok(Some(o)) => self.outcome_view(&o, Some(&key), link),
                    Ok(None) => api::OutcomeView::Unknown {},
                    Err(_) => api::OutcomeView::Expired {},
                };
                self.device_answer(conn, id, Ok(Resp::Outcome { outcome }));
            }
            Op::Models {} => self.on_query(conn, id, Query::Models),
            op @ Op::LiveAudio { .. } => {
                let result = self.audio_request(conn, op);
                self.device_answer(conn, id, result);
            }
            Op::EditorDraft { live } => {
                if let Err(e) = self.read_device_draft(conn, id, &live) {
                    self.device_answer(conn, id, Err(e));
                }
            }
            Op::AnswerPush { token } => self.answer_push(conn, id, &device, &token),
            Op::Diff {
                project,
                file,
                side,
            } => match self.changed_files(&project, std::slice::from_ref(&file)) {
                Ok((root, mut files)) => {
                    let Some(file) = files.pop() else {
                        return self.device_answer(conn, id, Err(not_found("changed file")));
                    };
                    // An untracked folder's diff reads every file below it: a device asks for
                    // listed files only.
                    if file.is_dir {
                        return self.device_answer(
                            conn,
                            id,
                            Err(bad("an untracked folder has no diff on a device")),
                        );
                    }
                    let side = review::diff_side(side);
                    self.on_query(conn, id, Query::Diff { root, file, side });
                }
                Err(e) => self.device_answer(conn, id, Err(e)),
            },
            Op::ReviewHistory { project } => match resolve_project(&self.groups(), &project) {
                Ok(dir) => {
                    let dir = dir.to_path_buf();
                    self.on_query(conn, id, Query::History { dir, below: true });
                }
                Err(e) => self.device_answer(conn, id, Err(e)),
            },
            Op::ComparedDiff {
                project,
                file,
                with,
            } => match self.compared_file(&project, &file, &with) {
                Ok((c, file)) => self.on_query(
                    conn,
                    id,
                    Query::ScopedDiff {
                        root: c.root,
                        file,
                        scope: c.scope,
                    },
                ),
                Err(e) => self.device_answer(conn, id, Err(e)),
            },
            Op::Attach { live, mode } => self.device_attach(conn, id, &live, mode),
            Op::Detach { view } => {
                let r = self.device_detach(conn, view);
                self.device_answer(conn, id, r);
            }
            Op::Ping {} => self.device_answer(conn, id, Ok(Resp::Pong {})),
            // The rest of slice 4 (journaled ops were handled above).
            op => self.on_s4_request(conn, id, &device, op),
        }
    }

    fn draft_client(&self, target: &SessionTarget) -> Result<&deck_core::ctl::CtlClient, ApiError> {
        let i = self
            .sess
            .find(&target.key)
            .ok_or(ApiError::Stale { current: None })?;
        let m = &self.sess.managed[i];
        if m.ctl.target() != target || m.exited() {
            return Err(ApiError::Stale {
                current: Some(live_ref(m.ctl.target())),
            });
        }
        if m.ctl.activity() != Activity::Idle {
            return Err(ApiError::Rejected {
                reason: api::RejectedView::Busy {},
            });
        }
        m.live
            .as_ref()
            .map(|link| &link.client)
            .filter(|c| c.connected())
            .ok_or(ApiError::Unsupported {})
    }

    fn read_device_draft(
        &mut self,
        conn: u64,
        id: u64,
        live: &api::LiveRef,
    ) -> Result<(), ApiError> {
        if self.devices.drafts.iter().any(|d| d.conn == conn) {
            return Err(ApiError::TooManyRequests {});
        }
        let target = self.live_target(live)?;
        let client = self.draft_client(&target)?;
        let connection = client.connection_serial();
        let snapshot = client.latest().ok_or(ApiError::Unsupported {})?;
        // A fresh editor can have a path before its first journal write. Never cross
        // a /resume while the controller is still following the previous file.
        let root = snapshot.session_file.clone();
        let i = self
            .sess
            .find(&target.key)
            .ok_or(ApiError::Stale { current: None })?;
        if let Some(path) = self.sess.managed[i].ctl.session_path()
            && root.as_deref().is_none_or(|r| !same_spelling(path, r))
        {
            return Err(ApiError::Stale { current: None });
        }
        let rid = client.send_on(connection, deck_core::ctl::CtlCommand::EditorDraft { root });
        let wait = Duration::from_secs(5);
        self.devices.drafts.push(DraftRead {
            conn,
            id,
            target,
            connection,
            rid,
            deadline: Instant::now() + wait,
        });
        self.wake_within(wait);
        Ok(())
    }

    fn check_draft_read(&self, read: &DraftRead, now: Instant) -> Result<(), ApiError> {
        if !self
            .conns
            .get(&read.conn)
            .and_then(|c| self.mobile.permissions(&c.client_id))
            .is_some_and(|p| p.control)
        {
            return Err(ApiError::NotAllowed {
                need: api::Class::Control,
            });
        }
        if now >= read.deadline {
            return Err(ApiError::Expired {});
        }
        if self.draft_client(&read.target)?.connection_serial() != read.connection {
            return Err(ApiError::Stale { current: None });
        }
        Ok(())
    }

    pub(super) fn device_draft_reply(&self, read: DraftRead, reply: deck_core::ctl::CtlReply) {
        #[derive(serde::Deserialize)]
        struct Draft {
            text: String,
            images: u32,
        }
        let result = self.check_draft_read(&read, Instant::now()).and_then(|()| {
            if !reply.ok {
                return Err(match reply.code.as_deref() {
                    Some("root_mismatch") => ApiError::Stale { current: None },
                    Some("too_large") => ApiError::TooLarge {},
                    Some("busy") => ApiError::Rejected {
                        reason: api::RejectedView::Busy {},
                    },
                    _ => ApiError::Unsupported {},
                });
            }
            let Draft { text, images } = reply
                .value
                .and_then(|v| serde_json::from_value(v).ok())
                .ok_or(ApiError::Unsupported {})?;
            if text.len() > api::MAX_MOVED_TEXT {
                return Err(ApiError::TooLarge {});
            }
            Ok(Resp::EditorDraft { text, images })
        });
        self.device_answer(read.conn, read.id, result);
    }

    fn device_subscribe(&mut self, conn: u64, feed: Feed) -> Result<Resp, ApiError> {
        if matches!(feed, Feed::Accounts {}) {
            self.ensure_omp_accounts();
        }
        let groups = self.groups();
        let path = match &feed {
            Feed::Projects {} | Feed::Live {} | Feed::Inbox {} | Feed::SessionIndex { .. } => None,
            Feed::Sessions { project, .. } => {
                resolve_project(&groups, project)?;
                None
            }
            Feed::Cards { sessions } => {
                for s in sessions {
                    resolve_session(&groups, s)?;
                }
                None
            }
            Feed::Transcript { session, agent, .. } => {
                let s = resolve_session(&groups, session)?;
                match agent {
                    None => Some(s.path.clone()),
                    Some(a) if !valid_agent(a) => return Err(bad("not a subagent id")),
                    Some(a) => {
                        Some(agent_transcript(&s.path, a).ok_or_else(|| not_found("subagent"))?)
                    }
                }
            }
            Feed::Changes { project }
            | Feed::Compared { project, .. }
            | Feed::Marks { project, .. }
            | Feed::Review { project } => Some(resolve_project(&groups, project)?.to_path_buf()),
            other => self.s4_feed_path(&groups, other)?,
        };
        let Some(d) = self.device_mut(conn) else {
            return Err(bad("the session ended"));
        };
        if !d.feeds.contains_key(&feed) && d.feeds.len() >= api::MAX_FEEDS as usize {
            return Err(bad("too many feeds: unsubscribe one first"));
        }
        // A repeated subscription starts the feed afresh.
        d.out.drop_feed(&feed);
        d.feeds.insert(
            feed,
            FeedState {
                dirty: true,
                last: None,
                path,
                cursor: None,
            },
        );
        d.resubscribe = true;
        Ok(Resp::Unit {})
    }

    fn device_attach(&mut self, conn: u64, id: u64, live: &api::LiveRef, mode: ViewMode) {
        let r = self.attach_for_device(conn, id, live, mode);
        if let Err(e) = r {
            self.device_answer(conn, id, Err(e));
        }
    }

    fn attach_for_device(
        &mut self,
        conn: u64,
        id: u64,
        live: &api::LiveRef,
        mode: ViewMode,
    ) -> Result<(), ApiError> {
        if self.barrier.is_some() {
            return Err(ApiError::Maintenance {});
        }
        let Some(d) = self.device_mut(conn) else {
            return Err(bad("the session ended"));
        };
        if d.views.len() >= api::MAX_VIEWS as usize {
            return Err(bad("too many terminal views: detach one first"));
        }
        if !d.out.view_room() {
            // Detached views still wait for their `T_END` on the link.
            return Err(ApiError::TooManyRequests {});
        }
        let out = d.out.clone();
        let target = self.live_target(live)?;
        let role = match mode {
            ViewMode::Observe => ViewRole::Observer,
            ViewMode::Input => ViewRole::Input,
            ViewMode::Control => ViewRole::Controlling,
        };
        let managed = self.sess.find(&target.key).map(|i| &self.sess.managed[i]);
        if role == ViewRole::Controlling && managed.is_some_and(|m| m.controlling().is_some()) {
            return Err(ApiError::GeometryOwned {});
        }
        let chat = managed.is_some_and(|m| m.view == deck_core::config::SessionView::Chat);
        let engine = next_id();
        let side = Arc::new(ViewSide::polled(out.link_waker()));
        self.attach_view(engine, target, role, side.clone(), Some(conn), None)
            .map_err(|current| ApiError::Stale {
                current: current.as_ref().map(live_ref),
            })?;
        let Some(d) = self.device_mut(conn) else {
            self.on_view_gone(engine);
            return Err(bad("the session ended"));
        };
        let view = d.next_view;
        d.next_view = d.next_view.wrapping_add(1).max(1);
        d.views.insert(view, engine);
        // The reply goes before the view's first record.
        out.reply(id, ReplyResult::Ok(Resp::Attached { view, mode, chat }));
        out.attach(NewView {
            id: view,
            engine,
            side,
            mode,
        });
        Ok(())
    }

    fn device_detach(&mut self, conn: u64, view: u32) -> Result<Resp, ApiError> {
        let Some(d) = self.device_mut(conn) else {
            return Err(bad("the session ended"));
        };
        let Some(engine) = d.views.remove(&view) else {
            return Err(not_found("view"));
        };
        let out = d.out.clone();
        if self.owns(conn, engine) {
            self.on_view_gone(engine);
        }
        out.end_view(view, TermEnd::Detached {});
        Ok(Resp::Unit {})
    }

    /// The live session `live` names, at the generation the device saw.
    fn live_target(&self, live: &api::LiveRef) -> Result<SessionTarget, ApiError> {
        let key = self
            .sess
            .managed
            .iter()
            .map(|m| &m.ctl.target().key)
            .find(|k| k.as_str() == live.key)
            .cloned()
            .ok_or_else(|| not_found("live session"))?;
        Ok(SessionTarget {
            epoch: self.epoch,
            key,
            generation: live.generation,
        })
    }

    /// `files` of project `project` as the current changes listing has them, and its root.
    fn changed_files(
        &self,
        project: &str,
        files: &[String],
    ) -> Result<(PathBuf, Vec<ChangedFile>), ApiError> {
        let cwd = resolve_project(&self.groups(), project)?.to_path_buf();
        let changes = match self.changes_of(&cwd) {
            None => return Err(bad("subscribe to the project's changes first")),
            Some(Err(e)) => {
                return Err(ApiError::Failed {
                    message: self.devices.canon.scrub(e),
                });
            }
            Some(Ok(None)) => return Err(bad("the project is not a git work tree")),
            Some(Ok(Some(c))) => c,
        };
        // Only what the project folder's own feed lists.
        let Some(changes) = project_changes(&self.devices.canon, &cwd, changes) else {
            return Err(bad("the project's changes are still being listed"));
        };
        if files.is_empty() {
            return Err(bad("no files"));
        }
        let list = files
            .iter()
            .map(|f| {
                changes
                    .files
                    .iter()
                    .find(|c| c.path == *f)
                    .cloned()
                    .ok_or_else(|| not_found("changed file"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok((changes.root, list))
    }

    /// Backend sessions holding `path` open.
    fn holders(&self, paths: &[&Path]) -> Vec<String> {
        let Some(snap) = self.running.latest() else {
            return Vec::new();
        };
        let mut names: Vec<String> = Vec::new();
        for p in paths {
            if let Some(n) = snap.holder(p)
                && !names.iter().any(|x| x == n)
            {
                names.push(n.to_owned());
            }
        }
        names
    }

    /// The gateway mutation a journaled device operation becomes.
    fn device_mutation(
        &mut self,
        conn: u64,
        key: &RequestKey,
        op: Op,
    ) -> Result<Mutation, ApiError> {
        let submit = |this: &Self, live: &api::LiveRef, command: Command| {
            Ok(Mutation::Submit {
                target: this.live_target(live)?,
                command,
            })
        };
        let groups = self.groups();
        let backend = !self.backends.is_empty();
        Ok(match op {
            Op::NewSession { project } => {
                let cwd = resolve_project(&groups, &project)?.to_path_buf();
                Mutation::Launch(LaunchSpec {
                    agent_child: false,
                    mux_name: backend.then(|| deck_core::mux::new_session_name(SystemTime::now())),
                    cwd,
                    session_path: None,
                    label: String::new(),
                    argv: super::sessions::omp_argv(None),
                    role: SessionRole::Session,
                    copy_of: None,
                    view: self.cfg.session_view,
                })
            }
            Op::Resume { session } => {
                let s = resolve_session(&groups, &session)?;
                Mutation::Launch(LaunchSpec {
                    agent_child: false,
                    mux_name: backend.then(|| deck_core::mux::session_name_for(&s.id)),
                    cwd: s.cwd.clone(),
                    session_path: Some(s.path.clone()),
                    label: s.title.clone().unwrap_or_default(),
                    argv: super::sessions::omp_argv(Some(&s.path)),
                    role: SessionRole::Session,
                    copy_of: None,
                    view: self.cfg.session_view,
                })
            }
            Op::Restart { live } => Mutation::Restart {
                target: self.live_target(&live)?,
                view: None,
            },
            Op::Stop { live } => Mutation::Stop(self.live_target(&live)?),
            Op::Kill { live } => Mutation::Kill(self.live_target(&live)?),
            Op::Prompt { live, text } => submit(self, &live, Command::Prompt { text })?,
            Op::Interrupt { live } => submit(self, &live, Command::Action(Action::Stop))?,
            Op::SwitchModel {
                live,
                selector,
                level,
            } => submit(self, &live, Command::SwitchModel { selector, level })?,
            Op::SetEffort { live, level } => submit(self, &live, Command::SetEffort { level })?,
            Op::Action { live, action } => {
                let action = match action {
                    api::SessionAction::Handoff { focus } => Action::Handoff(focus),
                    api::SessionAction::Compact { mode, focus } => Action::Compact(match mode {
                        api::CompactMode::Default => CompactMode::Default,
                        api::CompactMode::Soft => CompactMode::Soft,
                        api::CompactMode::Snapcompact => CompactMode::Snapcompact,
                        api::CompactMode::Focus => CompactMode::Focus(
                            focus
                                .filter(|f| !f.trim().is_empty())
                                .ok_or_else(|| bad("a focused compaction needs its focus"))?,
                        ),
                    }),
                    api::SessionAction::Rename { name } => Action::Rename(name),
                    api::SessionAction::AutoName {} => Action::AutoName,
                    api::SessionAction::Plan {} => Action::PlanMode,
                    api::SessionAction::Retry {} => Action::Retry,
                };
                submit(self, &live, Command::Action(action))?
            }
            Op::Answer {
                live,
                request,
                proceed,
            } => Mutation::Answer {
                target: self.live_target(&live)?,
                id: RequestId(request),
                clear: proceed,
            },
            Op::Cancel { seq } => Mutation::CancelJob(RequestKey {
                client: key.client.clone(),
                seq,
            }),
            Op::InboxOpen { live } => Mutation::InboxOpen(self.live_target(&live)?),
            Op::InboxDismiss { live } => Mutation::InboxDismiss(self.live_target(&live)?),
            Op::InboxClear {} => Mutation::InboxClear,
            Op::Stage { project, files } => {
                let (root, files) = self.changed_files(&project, &files)?;
                Mutation::Stage { root, files }
            }
            Op::Unstage { project, files } => {
                let (root, files) = self.changed_files(&project, &files)?;
                Mutation::Unstage { root, files }
            }
            Op::Discard { project, files } => {
                let (root, files) = self.changed_files(&project, &files)?;
                Mutation::Discard { root, files }
            }
            Op::DeleteUntracked { project, files } => {
                let (root, files) = self.changed_files(&project, &files)?;
                Mutation::DeleteUntracked { root, files }
            }
            Op::DeleteSessions { sessions } => {
                if sessions.is_empty() {
                    return Err(bad("no sessions"));
                }
                let targets = sessions
                    .iter()
                    .map(|id| {
                        resolve_session(&groups, id).map(|s| DeleteTarget {
                            path: s.path.clone(),
                            id: s.id.clone(),
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let paths: Vec<&Path> = targets.iter().map(|t| t.path.as_path()).collect();
                let stop = self.holders(&paths);
                if self.devices.deleted.len() + targets.len() > DELETED_IDS {
                    self.devices.deleted.clear();
                }
                for t in &targets {
                    self.devices.deleted.insert(t.path.clone(), t.id.clone());
                }
                Mutation::Delete { targets, stop }
            }
            Op::CopySession { session, project } => {
                let s = resolve_session(&groups, &session)?;
                Mutation::Copy {
                    file: s.path.clone(),
                    dest_cwd: resolve_project(&groups, &project)?.to_path_buf(),
                }
            }
            Op::MoveSession { session, project } => {
                let s = resolve_session(&groups, &session)?;
                Mutation::Move {
                    file: s.path.clone(),
                    dest_cwd: resolve_project(&groups, &project)?.to_path_buf(),
                    stop: self.holders(&[s.path.as_path()]),
                }
            }
            Op::ModelFavorite { selector, favorite } => {
                if !(1..=api::MAX_MODEL_PREF).contains(&selector.len()) {
                    return Err(bad("not a model selector"));
                }
                let snap = self.settings.snapshot();
                let mut c = (*snap.config).clone();
                // The desired state, not a toggle: a repeat changes nothing, and the other
                // favorites (available or not) keep their starring order.
                let at = c.favorite_models.iter().position(|s| *s == selector);
                match (favorite, at) {
                    (true, None) => c.favorite_models.push(selector),
                    (false, Some(i)) => {
                        c.favorite_models.remove(i);
                    }
                    _ => {}
                }
                Mutation::Settings(crate::settings::Edit::between(snap.config.clone(), &c))
            }
            Op::ModelProvider { provider } => {
                let snap = self.settings.snapshot();
                let mut c = (*snap.config).clone();
                if provider
                    .as_ref()
                    .is_some_and(|p| !(1..=api::MAX_MODEL_PREF).contains(&p.len()))
                {
                    return Err(bad("not a model provider"));
                }
                c.model_provider_filter = provider;
                Mutation::Settings(crate::settings::Edit::between(snap.config.clone(), &c))
            }
            Op::SetBookmark {
                session,
                bookmarked,
            } => Mutation::SessionPin {
                id: resolve_session(&groups, &session)?.id.clone(),
                pinned: bookmarked,
            },
            Op::Subscribe { .. }
            | Op::Unsubscribe { .. }
            | Op::Outcome { .. }
            | Op::Models {}
            | Op::LiveAudio { .. }
            | Op::EditorDraft { .. }
            | Op::AnswerPush { .. }
            | Op::Diff { .. }
            | Op::ReviewHistory { .. }
            | Op::ComparedDiff { .. }
            | Op::Attach { .. }
            | Op::Detach { .. }
            | Op::Ping {} => return Err(bad("not a journaled operation")),
            op @ (Op::ReviewAdd { .. }
            | Op::ReviewText { .. }
            | Op::ReviewRemove { .. }
            | Op::ReviewMark { .. }
            | Op::ReviewSend { .. }) => return self.review_mutation(key, op),
            other => return self.s4_mutation(conn, key, other),
        })
    }

    // ---- translation of replies and events ----------------------------------------------------

    pub(super) fn await_created_file(&mut self, key: RequestKey, path: PathBuf) {
        self.devices.created.push(CreatedFile {
            key,
            path,
            deadline: Instant::now() + CREATED_FILE_TIMEOUT,
        });
    }

    /// Give the session watcher time to index the exact file and unique id that `resume`
    /// uses. If it cannot list the file in time, the successful copy/fork still stands.
    /// The session watcher wakes us after publishing its scan.
    fn step_created_files(&mut self) {
        if self.devices.created.is_empty() {
            return;
        }
        let now = Instant::now();
        let groups = self.groups();
        let mut i = 0;
        while let Some(file) = self.devices.created.get(i) {
            let listed = resumable_session(&groups, &file.path).is_some();
            if !listed && now < file.deadline {
                self.soon = Some(self.soon.map_or(file.deadline, |at| at.min(file.deadline)));
                i += 1;
                continue;
            }
            let CreatedFile { key, path, .. } = self.devices.created.swap_remove(i);
            self.job_finished(key, Ok(Done::Path(path)));
        }
    }

    fn session_of(&self, path: &Path) -> Option<String> {
        session_at(&self.groups(), path)
            .map(str::to_owned)
            .or_else(|| self.devices.deleted.get(path).cloned())
    }

    /// `key`: the request it answers, when known. Additive results depend on device features.
    fn outcome_view(
        &self,
        o: &Outcome,
        key: Option<&RequestKey>,
        link: &DeviceConn,
    ) -> api::OutcomeView {
        use api::OutcomeView as O;
        match o {
            Outcome::Running => O::Running {},
            Outcome::Done(d) if matches!(d.as_ref(), Done::OmpLogout(outcome) if !outcome.removed) => {
                O::Failed {
                    message: "That account was not removed. Refresh accounts and try again.".into(),
                }
            }
            Outcome::Done(d) => O::Done {
                result: self.done_view(d, key, link),
            },
            Outcome::Failed(m) => O::Failed {
                message: match key {
                    Some(k) if self.is_server_request(k) => views::server_failure(m),
                    _ => self.devices.canon.scrub(m),
                },
            },
            Outcome::Rejected(r) => O::Rejected {
                reason: rejected(r),
            },
            Outcome::Cancelled => O::Cancelled {},
            Outcome::Uncertain => O::Uncertain {},
            Outcome::Recorded { succeeded } => O::Recorded {
                succeeded: *succeeded,
            },
        }
    }

    fn done_view(&self, d: &Done, key: Option<&RequestKey>, link: &DeviceConn) -> api::DoneView {
        use api::DoneView as D;
        if let Some(v) = link.s4().then(|| s4::s4_done(self, d, key)).flatten() {
            return v;
        }
        match d {
            Done::CheckpointRestored { safety, changed }
                if link.s4() && link.features.contains(api::FEATURE_RECOVERY) =>
            {
                D::CheckpointRestored {
                    safety: *safety,
                    changed: *changed,
                }
            }
            Done::Session(t, _) => D::Session { live: live_ref(t) },
            Done::Submitted(r) => submitted(r),
            Done::Answered(applied) => D::Answered { applied: *applied },
            Done::Deleted(list) => D::Deleted {
                results: list
                    .iter()
                    .map(|(path, error)| api::SessionResult {
                        session: self.session_of(path).unwrap_or_default(),
                        error: error.as_deref().map(|e| self.devices.canon.scrub(e)),
                    })
                    .collect(),
            },
            // A worktree folder (`worktree_create`/`worktree_continue` without a session to
            // open) is no session file.
            Done::Path(p) if p.extension().is_none_or(|e| e != "jsonl") => D::Unit {},
            Done::Path(p) => D::File {
                session: resumable_session(&self.groups(), p).map(str::to_owned),
            },
            Done::Moved(m) => D::File {
                session: self.session_of(&m.new_path),
            },
            Done::Navigated {
                leaf,
                before_prompt,
                editor_text,
                dropped_images,
                editor_blobs,
                message,
            } if link.tree_nav() => D::Moved {
                leaf: leaf.clone(),
                before_prompt: *before_prompt,
                editor_text: editor_text.clone(),
                dropped_images: dropped_images.saturating_sub(if link.tree_rich() {
                    editor_blobs.len() as u32
                } else {
                    0
                }),
                editor_blobs: if link.tree_rich() {
                    editor_blobs.clone()
                } else {
                    Vec::new()
                },
                message: message.as_deref().map(|m| self.devices.canon.scrub(m)),
            },
            _ => D::Unit {},
        }
    }

    /// A reply to a request of device session `d` in device terms.
    pub(super) fn device_reply(&self, d: &DeviceConn, reply: Reply) -> ReplyResult {
        match reply {
            Ok(Answer::Accepted(a)) => ReplyResult::Ok(Resp::Accepted {
                seq: a.key.seq,
                duplicate: a.duplicate,
            }),
            Ok(Answer::Outcome(o)) => ReplyResult::Ok(Resp::Outcome {
                outcome: self.outcome_view(&o, None, d),
            }),
            Ok(Answer::Models(list)) => models_reply(&list, &self.settings.snapshot().config),
            Ok(Answer::Diff(answer)) => ReplyResult::Ok(Resp::Diff {
                diff: diff(&answer, d.features.contains(api::FEATURE_REVIEW_MARKS)),
            }),
            Ok(Answer::History(h)) => ReplyResult::Ok(review::history(h)),
            Ok(_) => ReplyResult::Ok(Resp::Unit {}),
            Err(e) => ReplyResult::Err(api_error(&self.devices.canon, &e)),
        }
    }

    /// What device session `d` is told of an event for its client (`None`: nothing).
    pub(super) fn device_event(&self, d: &DeviceConn, ev: &ServerEvent) -> Option<Event> {
        match ev {
            ServerEvent::Outcome { key, outcome } => Some(Event::Outcome {
                seq: key.seq,
                outcome: self.outcome_view(outcome, Some(key), d),
            }),
            ServerEvent::Progress { key, progress } => Some(Event::Progress {
                seq: key.seq,
                stage: progress.stage.clone(),
                done: progress.done,
                total: progress.total,
            }),
            ServerEvent::Controller {
                target,
                event: ControllerEvent::Confirm { id, label, draft },
            } => Some(Event::Confirm {
                live: live_ref(target),
                request: id.0,
                label: label.clone(),
                draft: draft.clone(),
            }),
            ServerEvent::ModelUnconfirmed { target, switch } => Some(Event::ModelUnconfirmed {
                live: live_ref(target),
                selector: switch.selector.clone(),
                level: switch.level.clone(),
            }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `count` items from position `first`, each naming its position.
    fn window(epoch: u64, first: u64, count: u64) -> TranscriptWindow {
        TranscriptWindow {
            epoch,
            first,
            items: Arc::new(
                (first..first + count)
                    .map(|n| TranscriptItem::Notice {
                        kind: "note".into(),
                        text: n.to_string(),
                    })
                    .collect(),
            ),
        }
    }

    /// The cursor after the value `step` describes went out with `count` items.
    fn sent(step: TranscriptStep, w: &TranscriptWindow, count: u64) -> Cursor {
        let TranscriptStep::Send { from, start, .. } = step else {
            panic!("nothing to send");
        };
        let sent = start + count;
        Cursor {
            from,
            sent,
            last: item_hash(&w.items[(sent - 1 - w.first) as usize]),
            epoch: w.epoch,
        }
    }

    #[test]
    fn a_transcript_subscription_follows_a_window_that_grows_at_both_ends() {
        const P: u64 = 1 << 40;
        // The end of a large file first: 3 items, numbered provisionally.
        let w = window(0, P, 3);
        let step = transcript_step(None, &w, 5);
        assert_eq!(
            step,
            TranscriptStep::Send {
                from: P,
                start: P,
                reset: true
            }
        );
        let cursor = sent(step, &w, 3);
        assert_eq!(transcript_step(Some(&cursor), &w, 5), TranscriptStep::Idle);

        // An append continues.
        let w = window(0, P, 4);
        let step = transcript_step(Some(&cursor), &w, 5);
        assert_eq!(
            step,
            TranscriptStep::Send {
                from: P,
                start: P + 3,
                reset: false
            }
        );
        let cursor = sent(step, &w, 1);

        // The file was indexed: older items in front. Only one more fits the tail of 5; the
        // list restarts there without a reset.
        let w = window(0, P - 4, 8);
        let step = transcript_step(Some(&cursor), &w, 5);
        assert_eq!(
            step,
            TranscriptStep::Send {
                from: P - 1,
                start: P - 1,
                reset: false
            }
        );
        // Sent in two values: the second continues the first.
        let cursor = sent(step, &w, 2);
        let step = transcript_step(Some(&cursor), &w, 5);
        assert_eq!(
            step,
            TranscriptStep::Send {
                from: P - 1,
                start: P + 1,
                reset: false
            }
        );
        let cursor = sent(step, &w, 3);
        assert_eq!(transcript_step(Some(&cursor), &w, 5), TranscriptStep::Idle);

        // More appends move the tail forward; nothing is sent again.
        let w = window(0, P - 4, 10);
        assert_eq!(
            transcript_step(Some(&cursor), &w, 5),
            TranscriptStep::Send {
                from: P - 1,
                start: P + 4,
                reset: false
            }
        );

        // Renumbered (the whole transcript is known now) or replaced: a reset.
        let w = window(1, 0, 10);
        assert_eq!(
            transcript_step(Some(&cursor), &w, 5),
            TranscriptStep::Send {
                from: 5,
                start: 5,
                reset: true
            }
        );
    }

    #[test]
    fn an_empty_transcript_is_sent_once() {
        let w = window(0, 0, 0);
        let step = transcript_step(None, &w, 5);
        assert_eq!(
            step,
            TranscriptStep::Send {
                from: 0,
                start: 0,
                reset: true
            }
        );
        let cursor = Cursor {
            from: 0,
            sent: 0,
            last: 0,
            epoch: 0,
        };
        assert_eq!(transcript_step(Some(&cursor), &w, 5), TranscriptStep::Idle);
    }

    fn model(provider: &str, id: &str, cost: Option<f64>) -> deck_core::omp::ModelInfo {
        deck_core::omp::ModelInfo {
            selector: format!("{provider}/{id}"),
            provider: provider.to_owned(),
            id: id.to_owned(),
            name: id.to_owned(),
            cost_input: cost,
            ..Default::default()
        }
    }

    #[test]
    fn model_catalogs_are_grouped_by_provider_and_ordered_like_the_desktop() {
        let list = vec![
            model("beta", "m-1", Some(f64::NAN)),
            model("Alpha", "a-1", None),
            model("beta", "m-2", Some(2.0)),
            model("alpha", "z-9", None),
            model("Alpha", "a-2", None),
        ];
        let sorted = models(ordered_models(&list));
        let selectors: Vec<&str> = sorted.iter().map(|m| m.selector.as_str()).collect();
        assert_eq!(
            selectors,
            [
                "Alpha/a-2",
                "Alpha/a-1",
                "alpha/z-9",
                "beta/m-2",
                "beta/m-1"
            ]
        );
    }

    fn entry(id: &str, cwd: &str, ms: u64) -> SessionEntry {
        SessionEntry {
            id: id.to_owned(),
            path: PathBuf::from(format!("{cwd}/.sessions/{id}.jsonl")),
            cwd: PathBuf::from(cwd),
            title: Some(format!("title {id}")),
            first_prompt: Some("p".repeat(1000)),
            modified: UNIX_EPOCH + std::time::Duration::from_millis(ms),
        }
    }

    fn groups() -> Vec<ProjectGroup> {
        vec![
            ProjectGroup {
                cwd: PathBuf::from("/srv/alpha"),
                display: "/srv/alpha".to_owned(),
                sessions: vec![entry("a1", "/srv/alpha", 10), entry("a2", "/srv/alpha", 30)],
                worktree: None,
            },
            ProjectGroup {
                cwd: PathBuf::from("/srv/beta"),
                display: "/srv/beta".to_owned(),
                sessions: vec![entry("b1", "/srv/beta", 20), entry("dup", "/srv/beta", 5)],
                worktree: None,
            },
            ProjectGroup {
                cwd: PathBuf::from("/srv/gamma"),
                display: "/srv/gamma".to_owned(),
                sessions: vec![entry("dup", "/srv/gamma", 6)],
                worktree: None,
            },
        ]
    }

    #[test]
    fn ids_resolve_against_the_inventory_and_ambiguity_is_not_found() {
        let g = groups();
        let alpha = project_id(Path::new("/srv/alpha"));
        assert!(alpha.starts_with("p-") && alpha.len() == 18);
        assert_eq!(
            resolve_project(&g, &alpha).ok(),
            Some(Path::new("/srv/alpha"))
        );
        assert!(matches!(
            resolve_project(&g, "p-0000000000000000"),
            Err(ApiError::NotFound { .. })
        ));
        assert_eq!(
            resolve_session(&g, "b1").map(|s| s.id.as_str()).ok(),
            Some("b1")
        );
        assert!(matches!(
            resolve_session(&g, "dup"),
            Err(ApiError::NotFound { .. })
        ));
        assert!(matches!(
            resolve_session(&g, "nope"),
            Err(ApiError::NotFound { .. })
        ));
        assert_eq!(
            session_at(&g, Path::new("/srv/beta/.sessions/b1.jsonl")),
            Some("b1")
        );
        assert_eq!(
            resumable_session(&g, Path::new("/srv/beta/.sessions/b1.jsonl")),
            Some("b1")
        );
        assert_eq!(
            resumable_session(&g, Path::new("/srv/beta/.sessions/dup.jsonl")),
            None
        );
        assert_eq!(
            resumable_session(&g, Path::new("/srv/beta/.sessions/not-listed-yet.jsonl")),
            None
        );
    }

    #[test]
    fn subagent_ids_are_single_file_stems() {
        assert!(valid_agent("Scout"));
        assert!(valid_agent("M2cCore.M2cSaveService"));
        for bad in ["", ".", "..", "a/b", "a\\b", "../x"] {
            assert!(!valid_agent(bad), "{bad:?}");
        }
        assert!(!valid_agent(&"x".repeat(AGENT_ID_CHARS + 1)));
    }

    #[test]
    fn class_table_refuses_without_the_permission() {
        let view = api_permissions(Permissions {
            control: false,
            manage: false,
        });
        let live = api::LiveRef {
            key: "k".to_owned(),
            generation: 1,
        };
        let prompt = Op::Prompt {
            live: live.clone(),
            text: "hi".to_owned(),
        };
        assert_eq!(prompt.allowed(view), Err(api::Class::Control));
        let delete = Op::DeleteSessions {
            sessions: vec!["a".to_owned()],
        };
        let control = api_permissions(Permissions::default());
        assert_eq!(delete.allowed(control), Err(api::Class::Manage));
        assert_eq!(Op::Ping {}.allowed(view), Ok(()));
        let observe = Op::Attach {
            live,
            mode: ViewMode::Observe,
        };
        assert_eq!(observe.allowed(view), Ok(()));
    }

    #[test]
    fn the_inventory_feed_follows_the_running_sessions_too() {
        let wake: Wake = Arc::new(|| {});
        let mut d = DeviceConn::new(
            DeviceOut::new(wake.clone(), wake),
            Permissions::default(),
            1,
            1,
            BTreeSet::new(),
        );
        d.feeds.insert(
            Feed::Inventory {
                project: None,
                limit: 10,
            },
            FeedState::default(),
        );
        let dirty = |d: &DeviceConn| d.feeds.values().any(|s| s.dirty);
        d.topic_changed(&Topic::Usage);
        assert!(!dirty(&d));
        d.topic_changed(&Topic::Running);
        assert!(dirty(&d));
    }

    #[test]
    fn project_and_session_feeds_are_bounded_and_hold_no_paths() {
        let g = groups();
        let list = projects(&g, &Canon::default());
        assert_eq!(list.len(), 3);
        assert_eq!(
            list[0].id,
            project_id(Path::new("/srv/alpha")),
            "newest first"
        );
        let (total, sessions) = summaries(&g[0], 1, None);
        assert_eq!(total, 2);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "a2");
        assert_eq!(
            sessions[0].first_prompt.as_ref().map(|p| p.chars().count()),
            Some(api::FIRST_PROMPT_CHARS)
        );
        let json = serde_json::to_string(&sessions).expect("json");
        assert!(!json.contains("/srv/"), "{json}");
        assert!(!json.contains(".jsonl"), "{json}");
        assert!(!json.contains("bookmarked"), "{json}");
        // A device that shows bookmarks gets the bookmarked session first, even when older.
        let pins: HashSet<String> = ["a1".to_owned()].into();
        let (_, sessions) = summaries(&g[0], 1, Some(&pins));
        assert_eq!(sessions[0].id, "a1");
        assert!(sessions[0].bookmarked);
        let (_, sessions) = summaries(&g[0], 2, Some(&pins));
        assert_eq!(
            sessions
                .iter()
                .map(|s| (&*s.id, s.bookmarked))
                .collect::<Vec<_>>(),
            [("a1", true), ("a2", false)]
        );
    }

    #[test]
    fn oversized_feeds_are_cut_to_one_record() {
        let big: Vec<api::Project> = (0..20_000)
            .map(|i| api::Project {
                id: format!("p-{i:016x}"),
                display: "~/".to_owned() + &"d".repeat(60),
                worktree: false,
                session_count: 1,
                modified_unix_ms: i,
            })
            .collect();
        let feed = Feed::Projects {};
        let body = fit_feed(&feed, &big, |projects, truncated| FeedValue::Projects {
            projects,
            truncated,
        })
        .expect("fits");
        assert!(body.len() <= api::MAX_REPLY);
        let ev: Event = serde_json::from_slice(&body).expect("event");
        let Event::Feed {
            value:
                FeedValue::Projects {
                    projects,
                    truncated,
                },
            ..
        } = ev
        else {
            panic!("not a projects value");
        };
        assert!(truncated);
        assert!(!projects.is_empty() && projects.len() < big.len());
    }

    fn controller_info(
        cwd: &Path,
        session_path: Option<PathBuf>,
        live_cwd: Option<PathBuf>,
        requests: Vec<RequestRecord>,
    ) -> ControllerInfo {
        use crate::controller::{ServiceEpoch, SessionKey};
        ControllerInfo {
            progress: None,
            pending_ui: Vec::new(),
            waits: Vec::new(),
            current_thinking: None,
            browser_pages: Vec::new(),
            target: SessionTarget {
                epoch: ServiceEpoch([7; 16]),
                key: SessionKey::tmux("omp-deck-test-1", "omp-x"),
                generation: 3,
            },
            role: SessionRole::Session,
            label: "x".to_owned(),
            cwd: cwd.to_path_buf(),
            session_path,
            backend: crate::gateway::protocol::BackendRef::Direct,
            title: None,
            activity: Activity::Idle,
            exit_code: None,
            status: TabStatus::Bell,
            stopped: false,
            busy: false,
            current_model: None,
            pending_switch: None,
            assumed_switch: None,
            ctl_expect: true,
            live_control: true,
            spawned_unix_ms: 1,
            ctl_key: Some("secret-ctl-key".to_owned()),
            live_cwd,
            requests,
            views: 1,
            controlled: false,
            view: deck_core::config::SessionView::Terminal,
        }
    }

    #[test]
    fn live_progress_is_negotiated_and_preserves_every_status() {
        let mut info = controller_info(Path::new("/srv/alpha"), None, None, Vec::new());
        let statuses = [
            "pending",
            "in_progress",
            "completed",
            "abandoned",
            "blocked",
            "unknown",
        ];
        let tasks: Vec<_> = statuses
            .iter()
            .map(|s| serde_json::json!({"content": "task", "status": s}))
            .collect();
        let wake: Wake = Arc::new(|| {});
        let mut device = DeviceConn::new(
            DeviceOut::new(wake.clone(), wake),
            Permissions::default(),
            1,
            1,
            BTreeSet::new(),
        );
        for goal in [
            "active",
            "paused",
            "budget_limited",
            "complete",
            "dropped",
            "unknown",
        ] {
            info.progress = Some(
                serde_json::from_value(serde_json::json!({
                    "phases": [{"name": "Build", "tasks": tasks}],
                    "goal": {"objective": "Ship", "status": goal, "tokens_used": 123,
                        "token_budget": 456, "time_used_seconds": 78},
                    "truncated": false
                }))
                .unwrap(),
            );
            for enabled in [false, true] {
                device.features.clear();
                if enabled {
                    device.features.insert(api::FEATURE_PROGRESS.to_owned());
                }
                let session = live_session(
                    &info,
                    "d-1",
                    &groups(),
                    &Canon::default(),
                    false,
                    device.progress(),
                );
                let json = serde_json::to_value(session).unwrap();
                if !enabled {
                    assert!(json.get("progress").is_none());
                    continue;
                }
                let progress = &json["progress"];
                assert!(progress.is_object());
                for (task, expected) in progress["phases"][0]["tasks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .zip(statuses)
                {
                    assert_eq!(task["status"], expected);
                }
                assert_eq!(progress["goal"]["status"], goal);
                assert_eq!(progress["goal"]["tokens_used"], 123);
                assert_eq!(progress["goal"]["token_budget"], 456);
                assert_eq!(progress["goal"]["time_used_seconds"], 78);
            }
        }
        info.progress = None;
        assert!(
            live_session(&info, "d-1", &groups(), &Canon::default(), false, true,)
                .progress
                .is_none()
        );
    }

    #[test]
    fn live_progress_obeys_phone_caps_and_retains_source_truncation() {
        let task = serde_json::json!({"content": "🦀".repeat(201), "status": "blocked"});
        let phase = serde_json::json!({"name": "é".repeat(81), "tasks": vec![task; 81]});
        let source: deck_core::ctl::Progress = serde_json::from_value(serde_json::json!({
            "phases": vec![phase; 17],
            "goal": {"objective": "🦀".repeat(401), "status": "budget_limited",
                "tokens_used": u64::MAX, "token_budget": null, "time_used_seconds": 55},
            "truncated": false
        }))
        .unwrap();
        let view = progress_view(&source);
        assert!(view.truncated);
        assert_eq!(view.phases.len(), 16);
        assert_eq!(view.phases.iter().map(|p| p.tasks.len()).sum::<usize>(), 80);
        assert_eq!(view.phases[0].name.chars().count(), 80);
        assert!(view.phases[0].name.ends_with(api::CUT_MARK));
        for task in view.phases.iter().flat_map(|p| &p.tasks) {
            assert_eq!(task.content.chars().count(), 200);
            assert!(task.content.ends_with(api::CUT_MARK));
            assert_eq!(task.status, api::ProgressTaskStatus::Blocked);
        }
        let goal = view.goal.unwrap();
        assert_eq!(goal.objective.chars().count(), 400);
        assert!(goal.objective.ends_with(api::CUT_MARK));
        assert_eq!(goal.status, api::ProgressGoalStatus::BudgetLimited);
        assert_eq!(goal.tokens_used, u64::MAX);
        assert_eq!(goal.token_budget, None);
        assert_eq!(goal.time_used_seconds, 55);
        assert!(
            progress_view(&deck_core::ctl::Progress {
                truncated: true,
                ..Default::default()
            })
            .truncated
        );
    }

    #[test]
    fn live_feed_refreshes_on_progress_updates_and_clears() {
        let wake: Wake = Arc::new(|| {});
        let mut device = DeviceConn::new(
            DeviceOut::new(wake.clone(), wake),
            Permissions::default(),
            1,
            1,
            BTreeSet::from([api::FEATURE_PROGRESS.to_owned()]),
        );
        let feed = Feed::Live {};
        device.feeds.insert(feed.clone(), FeedState::default());
        for topic in [
            Topic::Controllers,
            Topic::Live(
                controller_info(Path::new("/"), None, None, Vec::new())
                    .target
                    .key,
            ),
            Topic::Controllers,
        ] {
            device.feeds.get_mut(&feed).unwrap().dirty = false;
            device.topic_changed(&topic);
            assert!(device.feeds[&feed].dirty);
        }
    }

    #[test]
    fn live_projection_shows_only_the_devices_own_requests_and_no_ctl_key() {
        use crate::controller::CommandKind;
        let record = |client: &str, seq| {
            let target = controller_info(Path::new("/"), None, None, Vec::new()).target;
            let mut r: RequestRecord = serde_json::from_value(serde_json::json!({
                "id": seq,
                "key": { "client": client, "seq": seq },
                "target": target,
                "kind": "Prompt",
                "label": "Send prompt",
                "delivery": "Queued",
                "runtime": "Untracked",
            }))
            .expect("record");
            r.kind = CommandKind::Prompt;
            r
        };
        let info = controller_info(
            Path::new("/srv/alpha"),
            Some(PathBuf::from("/srv/alpha/.sessions/a1.jsonl")),
            None,
            vec![record("d-1", 1), record("gui-other", 2)],
        );
        let s = live_session(&info, "d-1", &groups(), &Canon::default(), false, false);
        assert_eq!(s.session.as_deref(), Some("a1"));
        assert_eq!(s.project, Some(project_id(Path::new("/srv/alpha"))));
        assert_eq!(s.requests.len(), 1);
        assert_eq!(s.requests[0].seq, 1);
        assert_eq!(s.status, api::Status::Idle {});
        let json = serde_json::to_string(&s).expect("json");
        assert!(!json.contains("secret-ctl-key"), "{json}");
        assert!(!json.contains("gui-other"), "{json}");
        assert!(!json.contains("/srv/alpha/"), "{json}");
    }

    #[test]
    fn a_live_session_is_in_its_launch_project_whatever_omp_reports_as_its_folder() {
        let info = controller_info(
            Path::new("/srv/beta"),
            None,
            Some(PathBuf::from("/elsewhere/beta")),
            Vec::new(),
        );
        let canon = Canon::default();
        let s = live_session(&info, "d-1", &groups(), &canon, false, false);
        assert_eq!(s.project, Some(project_id(Path::new("/srv/beta"))));
    }

    #[test]
    fn a_folder_prefix_matches_whole_components_only() {
        assert!(below_prefix("app/src/main.rs", "app"));
        assert!(below_prefix("app/src/main.rs", "app/src"));
        assert!(
            below_prefix("app/", "app"),
            "an untracked folder that is the project"
        );
        assert!(below_prefix("anything", ""));
        assert!(!below_prefix("apple/x", "app"));
        assert!(!below_prefix("app", "app"));
        assert!(!below_prefix("ap", "app"));
        assert!(!below_prefix("other/app/x", "app"));
        assert!(!below_prefix("é/x", "e"));
        assert_eq!(below_prefix("App/x", "app"), cfg!(windows));
    }

    #[test]
    fn a_device_sees_only_the_changes_below_its_project_folder() {
        let file = |path: &str| ChangedFile {
            path: path.to_owned(),
            os_path: path.into(),
            orig_path: None,
            staged: None,
            unstaged: Some(deck_core::changes::Change::Modified),
            untracked: false,
            conflicted: false,
            is_dir: false,
        };
        let tree = Changes {
            root: PathBuf::from("/home/u"),
            branch: Some("main".into()),
            files: vec![
                file(".ssh/config"),
                file("work/app/src/lib.rs"),
                file("work/apple/x"),
                file("work/app/README.md"),
            ],
            index: String::new(),
        };
        let canon = Canon::default();
        let cut = project_changes(&canon, Path::new("/home/u/work/app"), &tree).expect("below");
        let paths: Vec<&str> = cut.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["work/app/src/lib.rs", "work/app/README.md"]);
        assert_eq!(
            (cut.root, cut.branch),
            (tree.root.clone(), tree.branch.clone())
        );
        // The project at the work-tree root sees all of it.
        let all = project_changes(&canon, Path::new("/home/u"), &tree).expect("root");
        assert_eq!(all.files, tree.files);
        // A folder whose place in the tree is not known yet sees nothing.
        assert!(project_changes(&canon, Path::new("/srv/elsewhere"), &tree).is_none());
    }

    /// Resolves what the projections asked for, as the engine's worker does.
    #[cfg(unix)]
    fn resolve_wanted(canon: &mut Canon) {
        let wanted = canon.take_wanted().unwrap_or_default();
        canon.resolved(
            wanted
                .into_iter()
                .map(|p| {
                    let c = spelling::resolve(&p);
                    (p, c)
                })
                .collect(),
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_live_session_spelled_through_a_symlink_is_in_its_inventory_project() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir_all(real.join(".sessions")).expect("dirs");
        std::fs::write(real.join(".sessions/s1.jsonl"), "{}\n").expect("file");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        let group = |cwd: &Path| ProjectGroup {
            cwd: cwd.to_path_buf(),
            display: String::new(),
            sessions: vec![SessionEntry {
                id: "s1".to_owned(),
                path: cwd.join(".sessions/s1.jsonl"),
                cwd: cwd.to_path_buf(),
                title: None,
                first_prompt: None,
                modified: UNIX_EPOCH,
            }],
            worktree: None,
        };
        // The inventory spells the project through the link; omp reports the target.
        let groups = vec![group(&link)];
        let info = controller_info(
            &real,
            Some(real.join(".sessions/s1.jsonl")),
            Some(real.clone()),
            Vec::new(),
        );
        let mut canon = Canon::default();
        let first = live_session(&info, "d-1", &groups, &canon, false, false);
        assert_eq!(first.session, None, "not resolved yet");
        resolve_wanted(&mut canon);
        let s = live_session(&info, "d-1", &groups, &canon, false, false);
        assert_eq!(s.project, Some(project_id(&link)));
        assert_eq!(s.session.as_deref(), Some("s1"));
        // And the other way round: the inventory has the target, omp the link (no file).
        let groups = vec![group(&real)];
        let info = controller_info(&link, None, Some(link.clone()), Vec::new());
        let mut canon = Canon::default();
        live_session(&info, "d-1", &groups, &canon, false, false);
        resolve_wanted(&mut canon);
        let s = live_session(&info, "d-1", &groups, &canon, false, false);
        assert_eq!(s.project, Some(project_id(&real)));
    }

    #[test]
    fn transcript_items_and_diffs_are_cut() {
        let long = "é".repeat(api::MAX_ITEM_TEXT);
        let it = item(&TranscriptItem::Thinking { text: long }, None);
        let api::Item::Thinking { text } = it else {
            panic!("kind");
        };
        assert!(text.len() <= api::MAX_ITEM_TEXT);
        assert!(text.ends_with(api::CUT_MARK));
        let long = deck_core::changes::FileDiff {
            text: "x".repeat(api::MAX_DIFF_TEXT + 10),
            binary: false,
            truncated: false,
            added: 1,
            ..Default::default()
        };
        let d = diff(&long, false);
        assert!(d.truncated && d.text.len() <= api::MAX_DIFF_TEXT);
    }

    #[test]
    fn non_finite_costs_project_to_null() {
        let fleet = |cost| FleetSession {
            cost,
            ..Default::default()
        };
        assert_eq!(card("s", &fleet(0.25), None).cost, Some(0.25));
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(card("s", &fleet(bad), None).cost, None);
        }
        let model = |cost: f64| deck_core::omp::ModelInfo {
            cost_input: Some(cost),
            cost_output: Some(cost),
            ..Default::default()
        };
        let m = models(&[model(3.0), model(f64::NAN), model(f64::INFINITY)]);
        let costs: Vec<_> = m.iter().map(|m| (m.cost_input, m.cost_output)).collect();
        assert_eq!(costs, [(Some(3.0), Some(3.0)), (None, None), (None, None)]);
    }
}
