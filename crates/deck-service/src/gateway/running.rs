//! Background poller: which sessions are alive in the available backends (tmux and/or the
//! OmpDeck host) and which omp session files they hold. The gateway runs the one poller and
//! publishes its snapshot to clients.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use deck_core::mux::session_name_for;
use deck_core::mux::{Mux, MuxKind, PaneStatus};

use serde::{Deserialize, Serialize};

use crate::statusfmt::Activity;

/// How often to recheck a live ctl endpoint, including one reloaded or replaced under its name.
const PARK_CAPABILITY_TTL: Duration = Duration::from_secs(30);
/// Bound the added scan time even when many sockets aren't answering.
const PARK_PROBE_BUDGET: Duration = Duration::from_millis(50);

/// Why a detached Running row is, or is not, counting down to an automatic park.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParkingStatus {
    Countdown { deadline_unix_ms: u64 },
    Checking,
    Stopping,
    Unsupported,
    WaitingForIdle,
    NotScheduled,
}

/// Outcome of [`RunningSnapshot::resolve`]; both variants are the name `attach_or_create` gets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Resolved {
    Attach(String),
    Create(String),
}

impl Resolved {
    pub fn into_name(self) -> String {
        match self {
            Resolved::Attach(n) | Resolved::Create(n) => n,
        }
    }
}

/// One poll result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningSnapshot {
    /// Backends exist but their poller could not start: this snapshot carries no information
    /// (resolve with [`RunningSnapshot::resolve_for`] and `blind`).
    pub blind: bool,
    pub alive: HashSet<String>,
    pub files: HashMap<String, Vec<PathBuf>>,
    /// Backend of each live session (the first one listing it); empty when unknown.
    owners: HashMap<String, MuxKind>,
    held: HashMap<PathBuf, String>,
    /// What omp reports of each live session, by its OSC 7501 run state and else its terminal
    /// title (`Activity::Unknown` is not stored). Only state changes alter the snapshot, not
    /// spinner frames.
    activities: HashMap<String, Activity>,
    /// When each live session was last recent, for ordering (see [`Self::recent_of`]).
    #[serde(default)]
    recent: HashMap<String, SystemTime>,
    /// Live sessions whose live-control endpoint exists (a background fork may use it).
    pub ctl: HashSet<String>,
    #[serde(skip)]
    /// Recent hello results, used only by the gateway to build the published view.
    pub(super) park_capabilities: HashMap<String, bool>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub(super) parking: HashMap<String, ParkingStatus>,
    /// omp's reason for refusing the last automatic park of a session that is still waiting
    /// (its status stays [`ParkingStatus::WaitingForIdle`]; older frontends ignore this).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub(super) park_refusals: HashMap<String, String>,
}

impl RunningSnapshot {
    pub fn new(alive: HashSet<String>, files: HashMap<String, Vec<PathBuf>>) -> Self {
        let mut held = HashMap::new();
        // Deterministic owner when several sessions claim one file: smallest name.
        let mut names: Vec<&String> = files.keys().collect();
        names.sort();
        for name in names {
            for path in &files[name] {
                held.entry(path.clone()).or_insert_with(|| name.clone());
            }
        }
        RunningSnapshot {
            blind: false,
            alive,
            files,
            owners: HashMap::new(),
            held,
            activities: HashMap::new(),
            recent: HashMap::new(),
            ctl: HashSet::new(),
            park_capabilities: HashMap::new(),
            parking: HashMap::new(),
            park_refusals: HashMap::new(),
        }
    }

    /// Records the activity each live session's terminal title shows.
    pub fn with_activities(mut self, activities: HashMap<String, Activity>) -> Self {
        self.activities = activities;
        self
    }

    /// What live session `name` is doing, from its run state or title; `Unknown` without one.
    pub fn activity_of(&self, name: &str) -> Activity {
        self.activities
            .get(name)
            .copied()
            .unwrap_or(Activity::Unknown)
    }

    /// Records each live session's recency instant.
    pub fn with_recent(mut self, recent: HashMap<String, SystemTime>) -> Self {
        self.recent = recent;
        self
    }

    /// When live session `name` was last recent, the key every Running list sorts by (newest
    /// first, below the active/idle split): while a turn runs (Busy or Attention) the instant
    /// the turn was first seen, held until it ends; otherwise the last write to the session
    /// files it holds. `None` when the poller could not tell.
    pub fn recent_of(&self, name: &str) -> Option<SystemTime> {
        self.recent.get(name).copied()
    }

    /// Changes that can invalidate the phone's cached backend detail, independently of recency.
    pub(in crate::gateway) fn same_detail_inputs(&self, other: &Self) -> bool {
        self.alive == other.alive
            && self.owners == other.owners
            && self.files == other.files
            && self.activities == other.activities
    }

    /// Status from the gateway's scheduler, independent of the backend run status.
    pub fn parking_of(&self, name: &str) -> Option<&ParkingStatus> {
        self.parking.get(name)
    }

    /// Why omp refused the last automatic park of `name`; it is asked again while it stays idle.
    pub fn park_refusal_of(&self, name: &str) -> Option<&str> {
        self.park_refusals.get(name).map(String::as_str)
    }

    /// Records which backend each live session belongs to.
    pub fn with_owners(mut self, owners: HashMap<String, MuxKind>) -> Self {
        self.owners = owners;
        self
    }

    /// The backend holding live session `name`.
    pub fn owner_of(&self, name: &str) -> Option<MuxKind> {
        self.owners.get(name).copied()
    }

    /// Live session `name` has a live-control endpoint.
    pub fn has_ctl(&self, name: &str) -> bool {
        self.ctl.contains(name)
    }

    /// Running = a live session holds the file, or the canonical tmux name for this id is
    /// alive without a known file (a fresh omp that has not opened its jsonl yet). A canonical
    /// session that holds a *different* file (after `/new`, `/fork`, `/resume`) does not make this
    /// one running.
    pub fn is_running(&self, id: &str, path: &Path) -> bool {
        if self.held.contains_key(path) {
            return true;
        }
        let name = session_name_for(id);
        self.alive.contains(&name) && self.files_of(&name).is_empty()
    }

    /// Which session a tab for `path` must use: the one that holds the file; else `preferred`
    /// when it is not alive (create it) or alive without a known file (attach: a fresh omp);
    /// else — `preferred` runs another file now — a new name derived from it (`<preferred>-<ms>`).
    pub fn resolve(&self, preferred: &str, path: Option<&Path>, unix_ms: u128) -> Resolved {
        if let Some(holder) = path.and_then(|p| self.holder(p)) {
            return Resolved::Attach(holder.to_owned());
        }
        if !self.is_alive(preferred) {
            return Resolved::Create(preferred.to_owned());
        }
        match path {
            Some(_) if !self.files_of(preferred).is_empty() => {
                Resolved::Create(format!("{preferred}-{unix_ms}"))
            }
            _ => Resolved::Attach(preferred.to_owned()),
        }
    }

    /// Name for a tab when no trustworthy snapshot exists (the poller could not start): never
    /// attach to a possibly foreign session, always create `<preferred>-<ms>`.
    pub fn resolve_blind(preferred: &str, unix_ms: u128) -> Resolved {
        Resolved::Create(format!("{preferred}-{unix_ms}"))
    }

    /// [`resolve`](Self::resolve), or [`resolve_blind`](Self::resolve_blind) when `blind`.
    pub fn resolve_for(
        &self,
        blind: bool,
        preferred: &str,
        path: Option<&Path>,
        unix_ms: u128,
    ) -> Resolved {
        if blind {
            Self::resolve_blind(preferred, unix_ms)
        } else {
            self.resolve(preferred, path, unix_ms)
        }
    }

    /// Name of a live session holding `path` open.
    pub fn holder(&self, path: &Path) -> Option<&str> {
        self.held.get(path).map(String::as_str)
    }

    pub fn files_of(&self, mux_name: &str) -> &[PathBuf] {
        self.files.get(mux_name).map_or(&[], Vec::as_slice)
    }

    pub fn is_alive(&self, mux_name: &str) -> bool {
        self.alive.contains(mux_name)
    }
}

#[derive(Default)]
struct Recency {
    seen: HashMap<String, Seen>,
}

struct Seen {
    active: bool,
    at: SystemTime,
}

impl Recency {
    fn step(
        &mut self,
        snap: &RunningSnapshot,
        now: SystemTime,
        mtime: &dyn Fn(&Path) -> Option<SystemTime>,
    ) -> HashMap<String, SystemTime> {
        // Like ctl pruning, don't treat an empty answer (possibly a failed query) as evidence
        // that the sessions ended. Publish no recency for it; reconcile on the next nonempty poll.
        if snap.alive.is_empty() {
            return HashMap::new();
        }
        self.seen.retain(|name, _| snap.alive.contains(name));
        let mut recent = HashMap::with_capacity(snap.alive.len());
        for name in &snap.alive {
            let active = matches!(snap.activity_of(name), Activity::Busy | Activity::Attention);
            let previous = self.seen.get_mut(name);
            let at = match (active, previous.as_deref()) {
                (true, Some(seen)) => {
                    if seen.active {
                        seen.at
                    } else {
                        now
                    }
                }
                (_, seen) => snap
                    .files_of(name)
                    .iter()
                    .filter_map(|path| mtime(path))
                    .max()
                    .unwrap_or(match seen {
                        Some(Seen { active: false, at }) => *at,
                        _ => now,
                    }),
            };
            let next = Seen { active, at };
            if let Some(previous) = previous {
                *previous = next;
            } else {
                self.seen.insert(name.clone(), next);
            }
            recent.insert(name.clone(), at);
        }
        recent
    }
}

#[derive(Default)]
struct Inner {
    latest: Option<Arc<RunningSnapshot>>,
    stop: bool,
    poke: bool,
    probe_parking: bool,
    /// Control keys that must survive pruning (open tabs, launches in flight).
    ctl_keep: HashSet<String>,
}

struct Shared {
    inner: Mutex<Inner>,
    cv: Condvar,
}

fn lock(shared: &Shared) -> MutexGuard<'_, Inner> {
    shared.inner.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct RunningMonitor {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    blind: bool,
}

impl RunningMonitor {
    /// Polls every backend in `muxes` (live sessions are the union; control dirs under
    /// `ctl_ns` are pruned against it). Without a backend there is nothing to poll: the
    /// snapshot is permanently empty.
    pub fn spawn(
        muxes: Vec<Mux>,
        ctl_ns: String,
        sessions_root: PathBuf,
        interval: Duration,
        on_update: impl Fn() + Send + 'static,
    ) -> RunningMonitor {
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner::default()),
            cv: Condvar::new(),
        });
        if muxes.is_empty() {
            lock(&shared).latest = Some(Arc::new(RunningSnapshot::default()));
            return RunningMonitor {
                shared,
                thread: None,
                blind: false,
            };
        }
        let worker = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("running-monitor".into())
            .spawn(move || {
                let mut park_cache = HashMap::new();
                let mut recency = Recency::default();
                loop {
                    // Clear before scanning: pokes arriving mid-scan stay set and make the
                    // wait below return immediately.
                    let probe_parking = {
                        let mut guard = lock(&worker);
                        if guard.stop {
                            return;
                        }
                        guard.poke = false;
                        guard.probe_parking
                    };
                    let snap = poll(&muxes, &sessions_root);
                    let recent = recency.step(&snap, SystemTime::now(), &|path| {
                        std::fs::metadata(path).and_then(|m| m.modified()).ok()
                    });
                    let mut snap = snap.with_recent(recent);
                    snap.ctl = snap
                        .alive
                        .iter()
                        .filter(|n| ctl_endpoint_exists(&deck_core::ctl::ctl_dir(&ctl_ns, n)))
                        .cloned()
                        .collect();
                    if probe_parking {
                        park_cache.retain(|name, _| snap.ctl.contains(name));
                        let now = Instant::now();
                        for name in &snap.ctl {
                            if park_cache.get(name).is_none_or(|(until, _)| now >= *until)
                                && now.elapsed() < PARK_PROBE_BUDGET
                            {
                                let feature = deck_core::ctl::probe_feature(
                                    &deck_core::ctl::ctl_dir(&ctl_ns, name),
                                    "park_idle",
                                );
                                park_cache
                                    .insert(name.clone(), (now + PARK_CAPABILITY_TTL, feature));
                            }
                            if let Some((until, Some(supported))) = park_cache.get(name)
                                && now < *until
                            {
                                snap.park_capabilities.insert(name.clone(), *supported);
                            }
                        }
                    } else {
                        park_cache.clear();
                    }
                    // An empty answer may be a failed query: never prune on it, a running
                    // omp's socket would be lost.
                    if !snap.alive.is_empty() {
                        let mut names = snap.alive.clone();
                        names.extend(lock(&worker).ctl_keep.iter().cloned());
                        deck_core::ctl::prune_ctl_dirs(&ctl_ns, &names);
                    }
                    let mut guard = lock(&worker);
                    if guard.stop {
                        return;
                    }
                    let changed = guard.latest.as_deref() != Some(&snap);
                    if changed {
                        guard.latest = Some(Arc::new(snap));
                        drop(guard);
                        on_update();
                        guard = lock(&worker);
                    }
                    let (guard, _) = worker
                        .cv
                        .wait_timeout_while(guard, interval, |s| !s.stop && !s.poke)
                        .unwrap_or_else(PoisonError::into_inner);
                    if guard.stop {
                        return;
                    }
                }
            })
            .map_err(|e| log::error!("cannot start running monitor: {e}"))
            .ok();
        let failed = thread.is_none();
        if failed {
            // Resolve waiting requests against an empty snapshot; `is_blind` makes them pick
            // unique names instead of trusting it.
            lock(&shared).latest = Some(Arc::new(RunningSnapshot {
                blind: true,
                ..RunningSnapshot::default()
            }));
        }
        RunningMonitor {
            shared,
            thread,
            blind: failed,
        }
    }

    pub fn latest(&self) -> Option<Arc<RunningSnapshot>> {
        lock(&self.shared).latest.clone()
    }

    pub(super) fn probe_parking(&self, enabled: bool) {
        let mut guard = lock(&self.shared);
        if guard.probe_parking != enabled {
            guard.probe_parking = enabled;
            guard.poke = true;
            self.shared.cv.notify_all();
        }
    }

    /// Control keys of tabs and launches that the next prune must keep.
    pub fn set_ctl_keep(&self, keep: HashSet<String>) {
        lock(&self.shared).ctl_keep = keep;
    }

    /// Re-poll immediately (after opening/killing a session).
    pub fn poke(&self) {
        lock(&self.shared).poke = true;
        self.shared.cv.notify_all();
    }

    /// True when backends exist but their poller could not start: snapshots carry no information.
    pub fn is_blind(&self) -> bool {
        self.blind
    }
}

impl Drop for RunningMonitor {
    fn drop(&mut self) {
        lock(&self.shared).stop = true;
        self.shared.cv.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// One backend's answer to a poll.
struct Polled {
    kind: MuxKind,
    alive: HashSet<String>,
    files: HashMap<String, Vec<PathBuf>>,
    /// Session name → current terminal title and run state.
    status: HashMap<String, PaneStatus>,
}

/// Whether a session's control endpoint is up: its `ctl.sock` (Unix) or its named pipe
/// (Windows, where the pipe name is the endpoint itself).
pub fn ctl_endpoint_exists(dir: &Path) -> bool {
    if cfg!(windows) {
        dir.exists()
    } else {
        dir.join("ctl.sock").exists()
    }
}

/// Asks every backend (blocking) and merges the answers.
fn poll(muxes: &[Mux], sessions_root: &Path) -> RunningSnapshot {
    merge(muxes.iter().map(|mux| {
        let alive = mux.alive_sessions();
        let (files, status) = if alive.is_empty() {
            (HashMap::new(), HashMap::new())
        } else {
            (mux.session_files(sessions_root), mux.pane_status())
        };
        Polled {
            kind: mux.kind(),
            alive,
            files,
            status,
        }
    }))
}

/// Union of the backends' sessions. A name listed by several backends belongs to the first.
fn merge(polled: impl IntoIterator<Item = Polled>) -> RunningSnapshot {
    let mut alive = HashSet::new();
    let mut files: HashMap<String, Vec<PathBuf>> = HashMap::new();
    let mut activities = HashMap::new();
    let mut owners = HashMap::new();
    for p in polled {
        for name in p.alive {
            if alive.insert(name.clone()) {
                owners.insert(name, p.kind);
            }
        }
        for (name, list) in p.files {
            if owners.get(&name) == Some(&p.kind) {
                files.insert(name, list);
            }
        }
        for (name, status) in p.status {
            let activity = Activity::derive(
                status.run_state.as_ref(),
                status.title.as_deref(),
                status.tsp_facts.as_ref(),
            );
            if activity != Activity::Unknown && owners.get(&name) == Some(&p.kind) {
                activities.insert(name, activity);
            }
        }
    }
    RunningSnapshot::new(alive, files)
        .with_owners(owners)
        .with_activities(activities)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_by_file_or_name() {
        let mut files = HashMap::new();
        files.insert("omp-new-1".to_string(), vec![PathBuf::from("/s/a.jsonl")]);
        let alive: HashSet<String> = ["omp-new-1".to_string(), "omp-b".to_string()].into();
        let s = RunningSnapshot::new(alive, files);
        assert!(s.is_running("zzz", Path::new("/s/a.jsonl")));
        // `omp-b` is alive and its file is unknown: assume it is this session.
        assert!(s.is_running("b", Path::new("/s/other.jsonl")));
        assert!(!s.is_running("c", Path::new("/s/other.jsonl")));
        assert_eq!(s.holder(Path::new("/s/a.jsonl")), Some("omp-new-1"));
        assert_eq!(s.files_of("omp-new-1").len(), 1);
        assert!(s.files_of("nope").is_empty());
    }

    fn snap(files: &[(&str, &[&str])], alive: &[&str]) -> RunningSnapshot {
        RunningSnapshot::new(
            alive.iter().map(|a| (*a).to_owned()).collect(),
            files
                .iter()
                .map(|(n, f)| ((*n).to_owned(), f.iter().map(PathBuf::from).collect()))
                .collect(),
        )
    }

    fn recency_snap(activities: &[(&str, Activity)], files: &[(&str, &[&str])]) -> RunningSnapshot {
        let names: Vec<_> = activities.iter().map(|(name, _)| *name).collect();
        snap(files, &names).with_activities(
            activities
                .iter()
                .map(|(name, activity)| ((*name).to_owned(), *activity))
                .collect(),
        )
    }

    fn time(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn busy_recency_ignores_continuing_file_writes() {
        let mut recency = Recency::default();
        let busy = recency_snap(
            &[("a", Activity::Busy), ("b", Activity::Busy)],
            &[("a", &["a.jsonl"]), ("b", &["b.jsonl"])],
        );
        let first = recency.step(&busy, time(10), &|path| {
            Some(if path == Path::new("a.jsonl") {
                time(1)
            } else {
                time(2)
            })
        });
        assert!(first["a"] < first["b"]);
        for now in 11..30 {
            let reads = std::cell::Cell::new(0);
            let current = recency.step(&busy, time(now), &|path| {
                reads.set(reads.get() + 1);
                Some(if path == Path::new("a.jsonl") {
                    time(now)
                } else {
                    time(now - 1)
                })
            });
            assert_eq!(current, first);
            assert_eq!(reads.get(), 0);
        }
    }

    #[test]
    fn a_witnessed_turn_start_takes_now_and_its_end_takes_newest_mtime() {
        let mut recency = Recency::default();
        let files: &[(&str, &[&str])] = &[
            ("a", &["a.jsonl"]),
            ("b", &["b.jsonl", "missing.jsonl", "b-fork.jsonl"]),
        ];
        let one_busy = recency_snap(&[("a", Activity::Busy), ("b", Activity::Idle)], files);
        let both_busy = recency_snap(&[("a", Activity::Busy), ("b", Activity::Busy)], files);
        let before = recency.step(&one_busy, time(10), &|path| match path.to_str() {
            Some("a.jsonl") => Some(time(2)),
            Some("b.jsonl") => Some(time(1)),
            _ => None,
        });
        assert!(before["b"] < before["a"]);

        let during = recency.step(&both_busy, time(20), &|_| panic!("no mtime lookup"));
        assert_eq!(during["b"], time(20));
        assert!(during["b"] > during["a"]);

        let after = recency.step(&one_busy, time(30), &|path| match path.to_str() {
            Some("b.jsonl") => Some(time(23)),
            Some("b-fork.jsonl") => Some(time(28)),
            Some("missing.jsonl") => None,
            _ => panic!("only look up files for the idle session"),
        });
        assert_eq!(after["a"], before["a"]);
        assert_eq!(after["b"], time(28));
        let later = recency.step(&one_busy, time(40), &|path| {
            (path == Path::new("b-fork.jsonl")).then(|| time(36))
        });
        assert_eq!(later["b"], time(36), "idle writes move the row");
    }

    #[test]
    fn attention_is_part_of_the_same_turn() {
        let mut recency = Recency::default();
        let mut busy = recency_snap(&[("a", Activity::Busy)], &[("a", &["a.jsonl"])]);
        let first = recency.step(&busy, time(10), &|_| Some(time(4)));
        assert_eq!(first["a"], time(4), "turn already active on first sight");
        busy.activities.insert("a".into(), Activity::Attention);
        assert_eq!(recency.step(&busy, time(20), &|_| Some(time(17))), first);
        busy.activities.insert("a".into(), Activity::Busy);
        assert_eq!(recency.step(&busy, time(30), &|_| Some(time(25))), first);
    }

    #[test]
    fn fileless_idle_recency_holds_until_a_turn_ends() {
        let mut recency = Recency::default();
        let idle = recency_snap(&[("a", Activity::Idle)], &[]);
        let busy = recency_snap(&[("a", Activity::Busy)], &[]);
        let no_file = |_: &Path| None;
        let first = recency.step(&idle, time(10), &no_file);
        assert_eq!(first["a"], time(10));
        assert_eq!(recency.step(&idle, time(20), &no_file), first);
        assert_eq!(recency.step(&busy, time(30), &no_file)["a"], time(30));
        let ended = recency.step(&idle, time(40), &no_file);
        assert_eq!(ended["a"], time(40));
        assert_eq!(recency.step(&idle, time(50), &no_file), ended);
    }

    #[test]
    fn absent_names_are_forgotten_on_a_nonempty_poll() {
        let mut recency = Recency::default();
        let both = recency_snap(&[("a", Activity::Busy), ("b", Activity::Idle)], &[]);
        let only_b = recency_snap(&[("b", Activity::Idle)], &[]);
        let no_file = |_: &Path| None;
        let first = recency.step(&both, time(10), &no_file);
        assert_eq!(first["a"], time(10), "no file on first sight");
        assert_eq!(
            recency.step(&only_b, time(20), &no_file),
            HashMap::from([("b".to_owned(), time(10))]),
        );
        let restarted = recency.step(&both, time(30), &no_file);
        assert_eq!(restarted["a"], time(30));
        assert_eq!(restarted["b"], first["b"]);
    }

    #[test]
    fn an_empty_poll_does_not_restart_turns() {
        let mut recency = Recency::default();
        let busy = recency_snap(&[("a", Activity::Busy)], &[("a", &["a.jsonl"])]);
        let first = recency.step(&busy, time(10), &|_| Some(time(5)));
        assert!(
            recency
                .step(&RunningSnapshot::default(), time(20), &|_| None)
                .is_empty(),
        );
        assert_eq!(recency.step(&busy, time(30), &|_| Some(time(25))), first);
    }

    #[test]
    fn canonical_session_running_another_file_is_not_this_session() {
        // `/new` in the tab opened for id `a`: omp-a now holds b.jsonl.
        let s = snap(&[("omp-a", &["/s/b.jsonl"])], &["omp-a"]);
        assert!(!s.is_running("a", Path::new("/s/a.jsonl")), "old file");
        assert!(
            s.is_running("b", Path::new("/s/b.jsonl")),
            "new file, by holder"
        );
        assert_eq!(
            s.resolve("omp-a", Some(Path::new("/s/a.jsonl")), 42),
            Resolved::Create("omp-a-42".into())
        );
        assert_eq!(
            s.resolve("omp-b", Some(Path::new("/s/b.jsonl")), 42),
            Resolved::Attach("omp-a".into()),
            "attach to whichever tmux session holds the file"
        );
    }

    #[test]
    fn resolve_creates_or_attaches_the_canonical_name() {
        let s = snap(&[], &["omp-fresh"]);
        // Not alive: create under the canonical name.
        assert_eq!(
            s.resolve("omp-a", Some(Path::new("/s/a.jsonl")), 1),
            Resolved::Create("omp-a".into())
        );
        // Alive, file unknown (fresh omp): attach.
        assert_eq!(
            s.resolve("omp-fresh", Some(Path::new("/s/x.jsonl")), 1),
            Resolved::Attach("omp-fresh".into())
        );
        // No file to compare (new tab): the preferred name as is.
        assert_eq!(
            snap(&[("omp-n", &["/s/z.jsonl"])], &["omp-n"]).resolve("omp-n", None, 1),
            Resolved::Attach("omp-n".into())
        );
    }

    #[test]
    fn no_backend_gives_empty_snapshot() {
        let m = RunningMonitor::spawn(
            Vec::new(),
            "direct".into(),
            PathBuf::from("/x"),
            Duration::from_secs(1),
            || {},
        );
        assert_eq!(m.latest().as_deref(), Some(&RunningSnapshot::default()));
    }

    fn polled(kind: MuxKind, files: &[(&str, &[&str])], alive: &[&str]) -> Polled {
        Polled {
            kind,
            alive: alive.iter().map(|a| (*a).to_owned()).collect(),
            files: files
                .iter()
                .map(|(n, f)| ((*n).to_owned(), f.iter().map(PathBuf::from).collect()))
                .collect(),
            status: HashMap::new(),
        }
    }

    #[test]
    fn sessions_of_both_backends_are_running_and_routed_to_their_owner() {
        let s = merge([
            polled(MuxKind::Tmux, &[("omp-a", &["/s/a.jsonl"])], &["omp-a"]),
            polled(
                MuxKind::Host,
                &[("omp-b", &["/s/b.jsonl"]), ("omp-a", &["/s/stale.jsonl"])],
                &["omp-b", "omp-a"],
            ),
        ]);
        assert!(s.is_running("a", Path::new("/s/a.jsonl")));
        assert!(s.is_running("b", Path::new("/s/b.jsonl")));
        assert_eq!(
            s.owner_of("omp-a"),
            Some(MuxKind::Tmux),
            "first backend wins"
        );
        assert_eq!(s.owner_of("omp-b"), Some(MuxKind::Host));
        assert_eq!(s.owner_of("omp-zzz"), None);
        assert_eq!(s.files_of("omp-a"), [PathBuf::from("/s/a.jsonl")]);
    }

    #[test]
    fn titles_become_activity_of_the_owning_backend_only() {
        let title = |t: &str| PaneStatus {
            title: Some(t.to_owned()),
            run_state: None,
            tsp_facts: None,
        };
        let mut tmux = polled(MuxKind::Tmux, &[], &["omp-a", "omp-b", "omp-c"]);
        tmux.status = [
            ("omp-a".to_owned(), title("π > proj")),
            ("omp-b".to_owned(), title("π ⠦ proj")),
            ("omp-c".to_owned(), title("bash")),
        ]
        .into();
        let mut host = polled(MuxKind::Host, &[], &["omp-a"]);
        host.status = [("omp-a".to_owned(), title("π ! stale"))].into();
        let s = merge([tmux, host]);
        assert_eq!(s.activity_of("omp-a"), Activity::Idle, "first backend wins");
        assert_eq!(s.activity_of("omp-b"), Activity::Busy);
        assert_eq!(
            s.activity_of("omp-c"),
            Activity::Unknown,
            "not an omp title"
        );
        assert_eq!(s.activity_of("omp-zzz"), Activity::Unknown);
    }

    #[test]
    fn a_host_run_state_gives_activity_without_an_omp_title() {
        use deck_term::{BlockedKind, RunPhase, RunState};
        let run = |phase| PaneStatus {
            title: Some("omp".to_owned()),
            run_state: Some(RunState::new(phase)),
            tsp_facts: None,
        };
        let mut host = polled(
            MuxKind::Host,
            &[],
            &["omp-w", "omp-d", "omp-q", "omp-plain", "omp-both"],
        );
        host.status = [
            ("omp-w".to_owned(), run(RunPhase::Working)),
            ("omp-d".to_owned(), run(RunPhase::Done)),
            (
                "omp-q".to_owned(),
                run(RunPhase::Blocked {
                    kind: Some(BlockedKind::Question),
                }),
            ),
            (
                "omp-plain".to_owned(),
                PaneStatus {
                    title: Some("omp".to_owned()),
                    run_state: None,
                    tsp_facts: None,
                },
            ),
            // A held report wins over a contradicting classic title.
            (
                "omp-both".to_owned(),
                PaneStatus {
                    title: Some("π > proj".to_owned()),
                    run_state: Some(RunState::new(RunPhase::Working)),
                    tsp_facts: None,
                },
            ),
        ]
        .into();
        let s = merge([host]);
        assert_eq!(s.activity_of("omp-w"), Activity::Busy);
        assert_eq!(s.activity_of("omp-d"), Activity::Idle);
        assert_eq!(s.activity_of("omp-q"), Activity::Attention);
        assert_eq!(s.activity_of("omp-plain"), Activity::Unknown);
        assert_eq!(s.activity_of("omp-both"), Activity::Busy);
    }

    #[test]
    fn a_tsp_document_gives_a_host_session_activity_when_nothing_else_does() {
        use deck_term::TspFacts;
        let docked = |asking, working, composer| PaneStatus {
            title: Some("omp".to_owned()),
            run_state: None,
            tsp_facts: Some(TspFacts {
                asking,
                working,
                composer,
            }),
        };
        let mut host = polled(MuxKind::Host, &[], &["omp-i", "omp-b", "omp-a", "omp-e"]);
        host.status = [
            ("omp-i".to_owned(), docked(false, false, true)),
            ("omp-b".to_owned(), docked(false, true, true)),
            ("omp-a".to_owned(), docked(true, false, false)),
            ("omp-e".to_owned(), docked(false, false, false)),
        ]
        .into();
        let s = merge([host]);
        assert_eq!(s.activity_of("omp-i"), Activity::Idle);
        assert_eq!(s.activity_of("omp-b"), Activity::Busy);
        assert_eq!(s.activity_of("omp-a"), Activity::Attention);
        assert_eq!(s.activity_of("omp-e"), Activity::Unknown);
    }

    #[test]
    fn blind_resolution_always_creates_unique_name() {
        let mut alive = HashSet::new();
        alive.insert("omp-a".to_owned());
        let snap = RunningSnapshot::new(alive, HashMap::new());
        let t = snap.resolve_for(true, "omp-a", Some(Path::new("/x.jsonl")), 42);
        assert_eq!(t, Resolved::Create("omp-a-42".into()));
        let t = snap.resolve_for(false, "omp-a", None, 42);
        assert_eq!(t, Resolved::Attach("omp-a".into()));
    }
}
