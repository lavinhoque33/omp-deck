//! Fan-out dependency plans: upfront validation, scheduling decisions, and the private,
//! atomic profile-local store that survives a gateway restart. Nothing here touches the
//! engine; uncertain steps are recorded as such and are never replayed.
use super::*;
use crate::gateway::protocol::OrchPlan;
use serde::Serialize;
use std::io::Write;

use super::background::WaitRecord;
use super::cross_sessions::WatchRecord;

pub(super) const VERSION: u32 = 1;
/// Recently completed plans kept for the dashboard (the protocol frame is bounded).
pub(super) const MAX_FINISHED: usize = 8;
const FINISHED_AGE_MS: u64 = 24 * 60 * 60 * 1000;
/// Unfinished plans, waits and watches whose opener never returns are forgotten after this.
pub(super) const MAX_AGE_MS: u64 = 14 * 24 * 60 * 60 * 1000;
/// A task's reply in the orchestration view.
pub(super) const RESULT_VIEW: usize = 512;
/// Foreground tool acknowledgments stop waiting for storage after this.
pub(super) const DEGRADE: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(5);
/// Minimum spacing between snapshot comparisons while nothing asked for durability.
const CHECK: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Waiting,
    Live,
    Succeeded,
    Dead,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ready {
    Wait,
    Launch,
    /// The first prerequisite (0-based) that did not succeed.
    Block(usize),
}

/// Validates one-based `after` references and returns deduplicated zero-based prerequisites.
/// Forward references are fine; self references and cycles are not.
pub(super) fn parse_after(raw: &[Vec<usize>]) -> Result<Vec<Vec<usize>>, String> {
    let count = raw.len();
    let mut after = Vec::with_capacity(count);
    for (index, refs) in raw.iter().enumerate() {
        let mut deps: Vec<usize> = Vec::new();
        for &n in refs {
            if !(1..=count).contains(&n) {
                return Err(format!(
                    "Task {} depends on task {n}, which does not exist (tasks are numbered 1 to {count})",
                    index + 1
                ));
            }
            if n - 1 == index {
                return Err(format!("Task {n} cannot depend on itself"));
            }
            if !deps.contains(&(n - 1)) {
                deps.push(n - 1);
            }
        }
        after.push(deps);
    }
    let mut indegree: Vec<usize> = after.iter().map(Vec::len).collect();
    let mut ready: Vec<usize> = (0..count).filter(|&i| indegree[i] == 0).collect();
    while let Some(done) = ready.pop() {
        for (next, deps) in after.iter().enumerate() {
            if deps.contains(&done) {
                indegree[next] -= 1;
                if indegree[next] == 0 {
                    ready.push(next);
                }
            }
        }
    }
    if indegree.iter().any(|&n| n > 0) {
        let tasks: Vec<String> = indegree
            .iter()
            .enumerate()
            .filter(|(_, n)| **n > 0)
            .map(|(i, _)| (i + 1).to_string())
            .collect();
        return Err(format!(
            "Tasks {} are part of, or depend on, a dependency cycle",
            tasks.join(", ")
        ));
    }
    Ok(after)
}

/// What each waiting task may do now. A task whose prerequisite ended without success is
/// blocked, transitively; an unrelated task is never affected.
pub(super) fn settle(phases: &[Phase], after: &[Vec<usize>]) -> Vec<Ready> {
    let mut work = phases.to_vec();
    let mut blocked: Vec<Option<usize>> = vec![None; phases.len()];
    loop {
        let mut changed = false;
        for i in 0..work.len() {
            if work[i] != Phase::Waiting {
                continue;
            }
            if let Some(&dep) = after[i].iter().find(|&&d| work[d] == Phase::Dead) {
                work[i] = Phase::Dead;
                blocked[i] = Some(dep);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    (0..phases.len())
        .map(|i| {
            if phases[i] != Phase::Waiting {
                Ready::Wait
            } else if let Some(dep) = blocked[i] {
                Ready::Block(dep)
            } else if after[i].iter().all(|&d| work[d] == Phase::Succeeded) {
                Ready::Launch
            } else {
                Ready::Wait
            }
        })
        .collect()
}

pub(super) fn dependency_list(after: &[usize]) -> String {
    after
        .iter()
        .map(|d| (d + 1).to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

// ---- durable records -----------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Persisted {
    pub(super) version: u32,
    #[serde(default)]
    pub(super) plans: Vec<PlanRecord>,
    #[serde(default)]
    pub(super) finished: Vec<OrchPlan>,
    #[serde(default)]
    pub(super) waits: Vec<WaitRecord>,
    #[serde(default)]
    pub(super) watches: Vec<WatchRecord>,
}
impl Persisted {
    pub(super) fn is_empty(&self) -> bool {
        self.plans.is_empty()
            && self.finished.is_empty()
            && self.waits.is_empty()
            && self.watches.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::gateway) struct PlanRecord {
    pub(super) id: String,
    pub(super) root: PathBuf,
    pub(super) opener_root: PathBuf,
    pub(super) cwd: PathBuf,
    pub(super) worktree: bool,
    pub(super) base: Option<String>,
    pub(super) forward: bool,
    pub(super) timeout: Option<u64>,
    pub(super) created_unix_ms: u64,
    pub(super) updated_unix_ms: u64,
    /// The combined result was handed (or about to be handed) to the opener; never resent.
    pub(super) delivered: bool,
    pub(super) entries: Vec<EntryRecord>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::gateway) enum Step {
    Waiting,
    /// Launch began; whether the session exists is unknown after a restart.
    Opening,
    Running,
    Ended,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::gateway) struct EntryRecord {
    pub(super) title: Option<String>,
    pub(super) model: Option<String>,
    pub(super) branch: Option<String>,
    /// Kept only while it is still needed: to launch, or as a running turn's identity.
    pub(super) prompt: Option<String>,
    /// One-based prerequisites.
    pub(super) after: Vec<usize>,
    pub(super) step: Step,
    pub(super) handle: Option<String>,
    pub(super) child_file: Option<PathBuf>,
    pub(super) opened_branch: Option<String>,
    pub(super) cwd: PathBuf,
    pub(super) status: Option<String>,
    pub(super) text: Option<String>,
    pub(super) deadline_unix_ms: Option<u64>,
    pub(super) notified: bool,
}

pub(super) enum Revived {
    Waiting,
    Running,
    Ended(&'static str, String),
}

/// Why a persisted child link cannot be trusted, or `Ok` when it is the same child.
pub(super) fn link_matches(
    plan_id: &str,
    plan_root: &Path,
    recorded_file: Option<&Path>,
    child_root: &Path,
    child_file: Option<&Path>,
    child_plan: Option<&str>,
    child_invalidated: bool,
) -> Result<(), &'static str> {
    if child_invalidated {
        return Err("The child session is stale");
    }
    if child_root != plan_root {
        return Err("The child belongs to a different opener conversation");
    }
    if child_plan != Some(plan_id) {
        return Err("The child belongs to a different fan-out");
    }
    match (recorded_file, child_file) {
        (Some(recorded), Some(current)) if recorded == current => Ok(()),
        _ => Err("The child's conversation could not be verified"),
    }
}

/// The restored form of a persisted task. `link` is the registry verdict for a task that had
/// a session; an uncertain launch is surfaced as interrupted, never started again.
pub(super) fn revive(record: &EntryRecord, link: Option<Result<(), &'static str>>) -> Revived {
    let prompt = record
        .prompt
        .as_deref()
        .is_some_and(|p| !p.trim().is_empty());
    match record.step {
        Step::Waiting if prompt => Revived::Waiting,
        Step::Waiting => Revived::Ended("interrupted", "The task's prompt was not saved".into()),
        Step::Opening => Revived::Ended(
            "interrupted",
            "OmpDeck restarted while this task was opening; a session may exist, so it was not launched again"
                .into(),
        ),
        Step::Running => match link {
            Some(Ok(())) if prompt => Revived::Running,
            Some(Ok(())) => Revived::Ended(
                "interrupted",
                "The task's turn identity was not saved".into(),
            ),
            Some(Err(reason)) => Revived::Ended("interrupted", reason.into()),
            None => Revived::Ended("interrupted", "The task's session was not recorded".into()),
        },
        Step::Ended => Revived::Ended(
            static_outcome(record.status.as_deref().unwrap_or("failed")),
            record.text.clone().unwrap_or_default(),
        ),
    }
}

pub(super) fn static_outcome(status: &str) -> &'static str {
    match status {
        "done" => "done",
        "timeout" => "timeout",
        "exited" => "exited",
        "blocked" => "blocked",
        "interrupted" => "interrupted",
        _ => "failed",
    }
}
pub(super) fn static_wait_status(status: &str) -> &'static str {
    match status {
        "invalid" => "invalid",
        "attention" => "attention",
        "exited" => "exited",
        "completed" => "completed",
        "aborted" => "aborted",
        "timeout" => "timeout",
        "idle" => "idle",
        "disabled" => "disabled",
        "stopped" => "stopped",
        _ => "error",
    }
}

/// A restored deadline: exactly the time that is left. An expired one stays expired; a stored
/// value is untrusted, so far-future deadlines are clamped instead of overflowing `Instant`.
pub(super) fn restored_deadline(
    deadline_unix_ms: Option<u64>,
    now_unix_ms: u64,
    now: Instant,
) -> Option<Instant> {
    const LONGEST_MS: u64 = 366 * 24 * 60 * 60 * 1000;
    deadline_unix_ms.map(|at| {
        let left = Duration::from_millis(at.saturating_sub(now_unix_ms).min(LONGEST_MS));
        now.checked_add(left).unwrap_or(now)
    })
}

pub(super) fn unix_deadline(until: Option<Instant>, now: Instant, now_unix_ms: u64) -> Option<u64> {
    until.map(|until| now_unix_ms + until.saturating_duration_since(now).as_millis() as u64)
}

// ---- store ---------------------------------------------------------------------------------

pub(super) struct Ack {
    pub(super) request: u64,
    /// A child whose session file must be announced (and therefore storable) first.
    pub(super) handle: Option<String>,
    pub(super) gate: Option<u64>,
    pub(super) ok: bool,
    pub(super) text: String,
    pub(super) until: Instant,
}

enum Load {
    Idle,
    Loading,
    Retry(Instant),
    Loaded(Box<Persisted>),
    Ready,
}

pub(super) struct Store {
    path: Option<PathBuf>,
    configured: bool,
    closed: bool,
    load: Load,
    generation: u64,
    saved: u64,
    busy: bool,
    force: bool,
    retry: Option<Instant>,
    next_check: Option<Instant>,
    last: Option<Persisted>,
    submitted_nonempty: bool,
    on_disk: bool,
    pub(super) acks: Vec<Ack>,
}

pub(in crate::gateway::engine) const FILE: &str = "agent-plans.json";

/// Not persistent until `configure` names the profile's state file.
impl Default for Store {
    fn default() -> Self {
        let mut store = Self::with_path(None);
        store.configured = false;
        store
    }
}

impl Store {
    /// Points an unconfigured store at its profile-local file, once.
    pub(super) fn configure(&mut self, path: PathBuf) {
        if self.configured || self.closed {
            return;
        }
        self.configured = true;
        self.path = Some(path);
        self.load = Load::Idle;
    }

    pub(super) fn is_configured(&self) -> bool {
        self.configured
    }

    pub(super) fn with_path(path: Option<PathBuf>) -> Self {
        Self {
            load: if path.is_some() {
                Load::Idle
            } else {
                Load::Ready
            },
            configured: true,
            path,
            closed: false,
            generation: 0,
            saved: 0,
            busy: false,
            force: false,
            retry: None,
            next_check: None,
            last: None,
            submitted_nonempty: false,
            on_disk: false,
            acks: Vec::new(),
        }
    }

    /// Shutdown: whatever the engine clears afterwards must never overwrite the file.
    pub(super) fn close(&mut self) {
        self.closed = true;
        self.acks.clear();
    }

    pub(super) fn ready(&self) -> bool {
        matches!(self.load, Load::Ready)
    }

    pub(super) fn start_load(&mut self, now: Instant) -> Option<PathBuf> {
        if self.closed {
            return None;
        }
        match self.load {
            Load::Idle => {}
            Load::Retry(at) if now >= at => {}
            _ => return None,
        }
        self.load = Load::Loading;
        self.path.clone()
    }

    pub(super) fn loaded(&mut self, result: Result<Persisted, String>, now: Instant) {
        match result {
            Ok(data) => {
                self.on_disk = !data.is_empty();
                self.load = Load::Loaded(Box::new(data));
            }
            Err(error) => {
                log::warn!("Cannot restore fan-out plans: {error}");
                self.load = Load::Retry(now + RETRY);
            }
        }
    }

    pub(super) fn take_loaded(&mut self) -> Option<Persisted> {
        if !matches!(self.load, Load::Loaded(_)) {
            return None;
        }
        let Load::Loaded(data) = std::mem::replace(&mut self.load, Load::Ready) else {
            unreachable!()
        };
        Some(*data)
    }

    pub(super) fn retry_in(&self, now: Instant) -> Option<Duration> {
        match self.load {
            Load::Retry(at) => Some(at.saturating_duration_since(now)),
            _ => self.retry.map(|at| at.saturating_duration_since(now)),
        }
    }

    /// A generation a snapshot must reach before an action that must not repeat.
    pub(super) fn gate(&mut self) -> u64 {
        if self.path.is_none() || self.closed {
            return 0;
        }
        self.force = true;
        self.next_check = None;
        self.generation + 1
    }

    /// Write-ahead for a one-shot delivery: the first call records the intent (the stored state
    /// then omits the pending result), the delivery may proceed once that is on disk. A crash
    /// in between loses the result rather than delivering it twice.
    pub(super) fn write_ahead(&mut self, slot: &mut Option<u64>) -> bool {
        let gate = match *slot {
            Some(gate) => gate,
            None => *slot.insert(self.gate()),
        };
        self.durable(gate)
    }

    pub(super) fn durable(&self, gate: u64) -> bool {
        self.path.is_none() || self.saved >= gate
    }

    pub(super) fn pending_work(&self) -> bool {
        self.busy || self.force || !self.acks.is_empty()
    }

    /// Whether a snapshot is worth building now; checked before paying for one.
    pub(super) fn wants_snapshot(&self, now: Instant, has_state: bool) -> bool {
        if self.path.is_none() || self.closed || self.busy || !self.ready() {
            return false;
        }
        if self.retry.is_some_and(|at| now < at) {
            return false;
        }
        if self.force {
            return true;
        }
        if !has_state && !self.on_disk && self.last.as_ref().is_none_or(Persisted::is_empty) {
            return false;
        }
        self.next_check.is_none_or(|at| now >= at)
    }

    /// Starts a save when the state changed (or a gate asked for one).
    pub(super) fn submit(
        &mut self,
        now: Instant,
        mut data: Persisted,
    ) -> Option<(u64, PathBuf, Persisted)> {
        let path = self.path.clone()?;
        self.next_check = Some(now + CHECK);
        self.retry = None;
        data.version = VERSION;
        if !self.force && self.last.as_ref() == Some(&data) {
            return None;
        }
        self.generation += 1;
        self.force = false;
        if data.is_empty() && !self.on_disk {
            self.saved = self.generation;
            self.last = Some(data);
            return None;
        }
        self.busy = true;
        self.submitted_nonempty = !data.is_empty();
        self.last = Some(data.clone());
        Some((self.generation, path, data))
    }

    pub(super) fn saved(&mut self, generation: u64, result: Result<(), String>, now: Instant) {
        self.busy = false;
        match result {
            Ok(()) => {
                self.saved = self.saved.max(generation);
                self.on_disk = self.submitted_nonempty;
            }
            Err(error) => {
                log::warn!("Cannot persist fan-out plans: {error}");
                self.last = None;
                self.retry = Some(now + RETRY);
            }
        }
    }

    /// Acknowledgments whose state is durable (or whose storage keeps failing) can be sent.
    pub(super) fn due_acks(
        &mut self,
        now: Instant,
        links_durable: bool,
        file_known: impl Fn(&str) -> bool,
    ) -> Vec<(Ack, bool)> {
        let mut due = Vec::new();
        let mut i = 0;
        while i < self.acks.len() {
            let known = self.acks[i].handle.as_deref().is_none_or(&file_known);
            // Start one write only after the child became storable, not on every poll.
            if known && self.acks[i].gate.is_none() {
                self.acks[i].gate = Some(self.gate());
            }
            let durable =
                known && self.acks[i].gate.is_some_and(|g| self.durable(g)) && links_durable;
            if durable || now >= self.acks[i].until {
                due.push((self.acks.remove(i), durable));
            } else {
                i += 1;
            }
        }
        due
    }
}

pub(super) const DEGRADED_NOTE: &str =
    "\n(Warning: OmpDeck could not save this state, so it will not survive an OmpDeck restart.)";

// ---- files ---------------------------------------------------------------------------------

pub(super) fn prune(mut data: Persisted, now_unix_ms: u64) -> Persisted {
    data.finished
        .retain(|plan| now_unix_ms.saturating_sub(plan.updated_unix_ms) <= FINISHED_AGE_MS);
    data.finished.sort_by(|a, b| {
        b.updated_unix_ms
            .cmp(&a.updated_unix_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    data.finished.truncate(MAX_FINISHED);
    data.plans
        .retain(|plan| now_unix_ms.saturating_sub(plan.created_unix_ms) <= MAX_AGE_MS);
    data
}

/// Whether this version understands a [`FILE`]; [`read`] also puts a broken one aside.
pub(in crate::gateway::engine) fn readable(bytes: &[u8]) -> Result<(), String> {
    let data: Persisted = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    supported(&data)
}

fn supported(data: &Persisted) -> Result<(), String> {
    if data.version == VERSION {
        Ok(())
    } else {
        Err(format!("unsupported plan state version {}", data.version))
    }
}

pub(super) fn read(path: &Path, now_unix_ms: u64) -> Result<Persisted, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Persisted::default()),
        Err(e) => return Err(e.to_string()),
    };
    match serde_json::from_slice::<Persisted>(&bytes) {
        // Never overwrite state a different OmpDeck version wrote.
        Ok(data) => supported(&data).map(|()| prune(data, now_unix_ms)),
        Err(error) => {
            // Unreadable bytes cannot be trusted or repaired; keep them aside and start clean.
            let mut aside = path.as_os_str().to_owned();
            aside.push(".corrupt");
            let _ = std::fs::rename(path, PathBuf::from(aside));
            log::warn!("Fan-out plan state was unreadable ({error}); starting clean");
            Ok(Persisted::default())
        }
    }
}

pub(super) fn write(path: &Path, data: &Persisted) -> Result<(), String> {
    let dir = path.parent().ok_or("Missing plan state directory")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    let temp = dir.join(format!(
        ".agent-plans-{:016x}.tmp",
        u64::from_le_bytes(bytes)
    ));
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp).map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut file, data).map_err(|e| e.to_string())?;
        file.write_all(b"\n")
            .and_then(|()| file.sync_all())
            .map_err(|e| e.to_string())?;
        std::fs::rename(&temp, path).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        std::fs::File::open(dir)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(raw: &[&[usize]]) -> Vec<Vec<usize>> {
        raw.iter().map(|r| r.to_vec()).collect()
    }

    #[test]
    fn dependencies_allow_forward_fan_in_and_fan_out_and_dedupe() {
        // 1 depends on the later 3 (forward reference); 2 and 4 both wait on 3 (fan-out);
        // 5 waits on 2 and 4 (fan-in) and repeats a reference.
        let after = parse_after(&refs(&[&[3], &[3], &[], &[3], &[2, 4, 2]])).expect("valid dag");
        assert_eq!(after, vec![vec![2], vec![2], vec![], vec![2], vec![1, 3]]);
    }

    #[test]
    fn dependencies_reject_unknown_self_and_cyclic_references() {
        let error = |raw: &[&[usize]]| parse_after(&refs(raw)).unwrap_err();
        assert!(error(&[&[0]]).contains("does not exist"));
        assert!(error(&[&[], &[3]]).contains("does not exist"));
        assert!(error(&[&[1]]).contains("itself"));
        assert!(error(&[&[2], &[1]]).contains("cycle"));
        let long = error(&[&[3], &[], &[2, 4], &[1]]);
        assert!(long.contains("1, 3, 4") && !long.contains('2'), "{long}");
        assert_eq!(
            parse_after(&refs(&[&[]])).unwrap(),
            vec![Vec::<usize>::new()]
        );
    }

    #[test]
    fn settle_launches_only_when_every_prerequisite_succeeded() {
        let after = vec![vec![], vec![], vec![0, 1]];
        use Phase::*;
        assert_eq!(
            settle(&[Succeeded, Live, Waiting], &after)[2],
            Ready::Wait,
            "a running prerequisite keeps the dependent queued"
        );
        assert_eq!(
            settle(&[Succeeded, Succeeded, Waiting], &after)[2],
            Ready::Launch
        );
        assert_eq!(
            settle(&[Succeeded, Waiting, Waiting], &after)[1],
            Ready::Launch
        );
    }

    #[test]
    fn a_failed_prerequisite_blocks_transitively_but_not_unrelated_tasks() {
        // 0 failed; 1 needs 0; 2 needs 1; 3 is unrelated; 4 needs 3 and 0.
        let after = vec![vec![], vec![0], vec![1], vec![], vec![3, 0]];
        use Phase::*;
        let ready = settle(&[Dead, Waiting, Waiting, Waiting, Waiting], &after);
        assert_eq!(ready[1], Ready::Block(0));
        assert_eq!(
            ready[2],
            Ready::Block(1),
            "blocked tasks block their dependents"
        );
        assert_eq!(ready[3], Ready::Launch, "unrelated work progresses");
        assert_eq!(ready[4], Ready::Block(0));
    }

    #[test]
    fn a_still_running_prerequisite_never_unblocks_or_blocks() {
        let after = vec![vec![], vec![0]];
        let ready = settle(&[Phase::Live, Phase::Waiting], &after);
        assert_eq!(ready, vec![Ready::Wait, Ready::Wait]);
    }

    fn record(step: Step) -> EntryRecord {
        EntryRecord {
            title: Some("Build".into()),
            model: None,
            branch: None,
            prompt: Some("do it".into()),
            after: Vec::new(),
            step,
            handle: Some("s-00000001".into()),
            child_file: Some(PathBuf::from("/c.jsonl")),
            opened_branch: None,
            cwd: PathBuf::from("/w"),
            status: None,
            text: None,
            deadline_unix_ms: None,
            notified: false,
        }
    }

    #[test]
    fn an_uncertain_launch_is_interrupted_never_replayed() {
        let Revived::Ended(status, text) = revive(&record(Step::Opening), None) else {
            panic!("opening steps are never launched again");
        };
        assert_eq!(status, "interrupted");
        assert!(text.contains("not launched again"));
        assert!(matches!(
            revive(&record(Step::Waiting), None),
            Revived::Waiting
        ));
        let mut no_prompt = record(Step::Waiting);
        no_prompt.prompt = Some("  ".into());
        assert!(matches!(
            revive(&no_prompt, None),
            Revived::Ended("interrupted", _)
        ));
    }

    #[test]
    fn a_running_task_resumes_only_with_a_verified_link_and_turn_identity() {
        let running = record(Step::Running);
        assert!(matches!(revive(&running, Some(Ok(()))), Revived::Running));
        assert!(matches!(
            revive(&running, Some(Err("different opener"))),
            Revived::Ended("interrupted", _)
        ));
        assert!(matches!(
            revive(&running, None),
            Revived::Ended("interrupted", _)
        ));
        let mut anonymous = record(Step::Running);
        anonymous.prompt = None;
        assert!(matches!(
            revive(&anonymous, Some(Ok(()))),
            Revived::Ended("interrupted", _)
        ));
    }

    #[test]
    fn ended_tasks_keep_their_status_and_unknown_statuses_fail() {
        let mut ended = record(Step::Ended);
        ended.status = Some("done".into());
        ended.text = Some("fine".into());
        assert!(matches!(revive(&ended, None), Revived::Ended("done", t) if t == "fine"));
        ended.status = Some("surprising".into());
        assert!(matches!(revive(&ended, None), Revived::Ended("failed", _)));
    }

    #[test]
    fn child_links_must_match_opener_plan_and_conversation() {
        let root = Path::new("/opener.jsonl");
        let file = Path::new("/c.jsonl");
        let ok = |root2: &Path, file2: Option<&Path>, plan: Option<&str>, stale| {
            link_matches("f-1", root, Some(file), root2, file2, plan, stale)
        };
        assert_eq!(ok(root, Some(file), Some("f-1"), false), Ok(()));
        assert!(ok(Path::new("/other.jsonl"), Some(file), Some("f-1"), false).is_err());
        assert!(ok(root, Some(file), Some("f-2"), false).is_err());
        assert!(ok(root, Some(file), None, false).is_err());
        assert!(ok(root, Some(Path::new("/x.jsonl")), Some("f-1"), false).is_err());
        assert!(ok(root, None, Some("f-1"), false).is_err());
        assert!(ok(root, Some(file), Some("f-1"), true).is_err());
        assert!(link_matches("f-1", root, None, root, Some(file), Some("f-1"), false).is_err());
    }

    #[test]
    fn restored_deadlines_keep_exactly_the_remaining_time() {
        let now = Instant::now();
        let soon = restored_deadline(Some(1_060_000), 1_000_000, now).unwrap();
        assert_eq!(soon.duration_since(now), Duration::from_secs(60));
        let past = restored_deadline(Some(900_000), 1_000_000, now).unwrap();
        assert_eq!(past, now, "an expired deadline stays expired");
        let far = restored_deadline(Some(u64::MAX), 1_000_000, now).unwrap();
        assert!(
            far > now,
            "a corrupt far-future deadline is clamped, not overflowed"
        );
        assert!(restored_deadline(None, 1, now).is_none());
        assert_eq!(
            unix_deadline(Some(now + Duration::from_secs(2)), now, 10),
            Some(2010)
        );
    }

    #[test]
    fn plan_files_round_trip_privately_and_prune_old_history() {
        let dir = tempfile::tempdir().expect("temporary profile");
        let path = dir.path().join("omp-deck/agent-plans.json");
        assert_eq!(read(&path, 0).unwrap(), Persisted::default());
        let plan = |id: &str, updated| OrchPlan {
            id: id.into(),
            opener: PathBuf::from("/o.jsonl"),
            tasks: Vec::new(),
            updated_unix_ms: updated,
        };
        let now = 100 * 24 * 60 * 60 * 1000;
        let mut data = Persisted {
            version: VERSION,
            finished: (0..12)
                .map(|i| plan(&format!("f-{i:02}"), now - i))
                .collect(),
            ..Persisted::default()
        };
        data.finished.push(plan("f-old", now - 2 * FINISHED_AGE_MS));
        write(&path, &data).expect("atomic write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let loaded = read(&path, now).expect("read");
        assert_eq!(loaded.finished.len(), MAX_FINISHED);
        assert_eq!(loaded.finished[0].id, "f-00");
        assert!(loaded.finished.iter().all(|p| p.id != "f-old"));
        let leftovers = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(leftovers, 1, "no temporary files remain");
    }

    #[test]
    fn unreadable_state_is_set_aside_and_other_versions_are_never_overwritten() {
        let dir = tempfile::tempdir().expect("temporary profile");
        let path = dir.path().join("agent-plans.json");
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(read(&path, 0).unwrap(), Persisted::default());
        assert!(!path.exists());
        assert!(dir.path().join("agent-plans.json.corrupt").exists());
        std::fs::write(&path, br#"{"version":99}"#).unwrap();
        assert!(read(&path, 0).unwrap_err().contains("version 99"));
        assert!(path.exists(), "a newer file stays untouched");
    }

    fn plan_with(id: &str) -> Persisted {
        Persisted {
            version: VERSION,
            plans: vec![PlanRecord {
                id: id.into(),
                root: PathBuf::from("/o.jsonl"),
                opener_root: PathBuf::from("/o.jsonl"),
                cwd: PathBuf::from("/w"),
                worktree: false,
                base: None,
                forward: true,
                timeout: None,
                created_unix_ms: 1,
                updated_unix_ms: 1,
                delivered: false,
                entries: vec![record(Step::Waiting)],
            }],
            ..Persisted::default()
        }
    }

    fn ready_store(dir: &Path) -> Store {
        let mut store = Store::with_path(Some(dir.join("plans.json")));
        let now = Instant::now();
        let path = store.start_load(now).expect("load starts");
        store.loaded(read(&path, 0), now);
        assert!(store.take_loaded().is_some());
        store
    }

    #[test]
    fn gates_open_only_after_a_snapshot_containing_the_change_was_written() {
        let dir = tempfile::tempdir().expect("temporary profile");
        let mut store = ready_store(dir.path());
        let now = Instant::now();
        // Nothing to store and nothing on disk: no writes happen at all.
        assert!(!store.wants_snapshot(now, false));
        let gate = store.gate();
        assert!(!store.durable(gate));
        assert!(store.wants_snapshot(now, true));
        let (generation, path, data) = store
            .submit(now, plan_with("f-1"))
            .expect("gate forces a snapshot");
        assert!(generation >= gate, "the snapshot covers the gated change");
        assert!(!store.durable(gate), "still in flight");
        assert!(
            !store.wants_snapshot(now + Duration::from_secs(2), true),
            "one write at a time"
        );
        write(&path, &data).unwrap();
        store.saved(generation, Ok(()), now);
        assert!(store.durable(gate));
        assert_eq!(read(&path, 0).unwrap().plans[0].id, "f-1");
    }

    #[test]
    fn failed_writes_keep_gates_closed_and_retry_later_without_losing_state() {
        let dir = tempfile::tempdir().expect("temporary profile");
        let mut store = ready_store(dir.path());
        let now = Instant::now();
        let gate = store.gate();
        let (generation, _, _) = store.submit(now, plan_with("f-1")).unwrap();
        store.saved(generation, Err("disk full".into()), now);
        assert!(!store.durable(gate));
        assert!(!store.wants_snapshot(now, true), "backs off");
        let later = now + RETRY;
        assert!(store.wants_snapshot(later, true));
        let (retry, _, _) = store.submit(later, plan_with("f-1")).expect("retries");
        assert!(retry > generation);
        store.saved(retry, Ok(()), later);
        assert!(store.durable(gate));
    }

    #[test]
    fn no_storage_means_no_gating_and_closed_stores_never_write() {
        let mut none = Store::with_path(None);
        assert!(none.ready());
        let gate = none.gate();
        assert!(none.durable(gate));
        assert!(!none.wants_snapshot(Instant::now(), true));
        assert!(none.submit(Instant::now(), plan_with("f")).is_none());
        let dir = tempfile::tempdir().expect("temporary profile");
        let mut store = ready_store(dir.path());
        store.close();
        assert!(!store.wants_snapshot(Instant::now(), true));
        assert_eq!(store.gate(), 0);
    }

    #[test]
    fn load_failures_never_allow_writes_until_a_load_succeeds() {
        let mut store = Store::with_path(Some(PathBuf::from("/nonexistent/plans.json")));
        let now = Instant::now();
        assert!(store.start_load(now).is_some());
        assert!(store.start_load(now).is_none(), "one load at a time");
        store.loaded(Err("unreadable".into()), now);
        assert!(!store.ready());
        assert!(!store.wants_snapshot(now, true));
        assert!(store.start_load(now).is_none(), "retry waits");
        assert!(store.start_load(now + RETRY).is_some());
    }

    #[test]
    fn acknowledgments_wait_for_durability_but_degrade_instead_of_hanging() {
        let mut store = Store::with_path(Some(PathBuf::from("/nonexistent/plans.json")));
        let now = Instant::now();
        store.acks.push(Ack {
            request: 1,
            handle: None,
            gate: Some(5),
            ok: true,
            text: "watching".into(),
            until: now + DEGRADE,
        });
        assert!(store.due_acks(now, true, |_| true).is_empty());
        let due = store.due_acks(now + DEGRADE, true, |_| true);
        assert_eq!(due.len(), 1);
        assert!(!due[0].1, "released degraded, not durable");
        store.acks.push(Ack {
            request: 2,
            handle: None,
            gate: Some(0),
            ok: true,
            text: String::new(),
            until: now + DEGRADE,
        });
        assert!(
            store.due_acks(now, false, |_| true).is_empty(),
            "registry links must be durable too"
        );
        store.acks.push(Ack {
            request: 3,
            handle: Some("s-1".into()),
            gate: Some(0),
            ok: true,
            text: String::new(),
            until: now + DEGRADE,
        });
        assert!(
            store
                .due_acks(now, true, |_| false)
                .iter()
                .all(|(a, _)| a.request != 3),
            "a child without a session file is not recoverable yet"
        );
    }
}
