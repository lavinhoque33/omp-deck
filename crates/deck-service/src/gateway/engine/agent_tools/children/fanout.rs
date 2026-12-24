//! A fan-out is a dependency plan. Tasks without prerequisites open with the tool call, which
//! then returns at once; every other task launches by itself when all of its prerequisites'
//! initial turns really succeeded. The combined result is one root-fenced, one-shot message.
//! Plans, their child links and every action that must not repeat are written to disk first, so
//! a gateway restart resumes safe waits and surfaces uncertain steps instead of replaying them.
use super::background::WaitRecord;
use super::plans::{self, EntryRecord, Persisted, Phase, PlanRecord, Ready, Revived, Step};
use super::*;
use crate::gateway::protocol::{OrchPlan, OrchTask, OrchTaskState, ServerEvent, Split};
use deck_core::ctl::CtlCommand;

use super::super::worktrees::OpenWorktree;

#[derive(Deserialize)]
struct Args {
    tasks: Vec<Task>,
    #[serde(default = "yes")]
    worktree: bool,
    base: Option<String>,
    cwd: Option<PathBuf>,
    #[serde(default = "yes")]
    forward_questions: bool,
    timeout_seconds: Option<u64>,
}
fn yes() -> bool {
    true
}
#[derive(Deserialize)]
struct Task {
    prompt: String,
    title: Option<String>,
    model: Option<String>,
    branch: Option<String>,
    /// One-based numbers of the tasks that must succeed first.
    #[serde(default)]
    after: Vec<usize>,
}
struct Spec {
    prompt: String,
    title: Option<String>,
    model: Option<String>,
    branch: Option<String>,
}

/// Bounds, text limits and the dependency graph, checked before anything opens.
fn parse_tasks(tasks: Vec<Task>) -> Result<(Vec<Spec>, Vec<Vec<usize>>), String> {
    if !(1..=8).contains(&tasks.len()) {
        return Err("tasks must contain 1 to 8 tasks".into());
    }
    if tasks.iter().any(|t| {
        t.prompt.trim().is_empty()
            || t.prompt.len() > 16 * 1024
            || t.title.as_ref().is_some_and(|s| s.chars().count() > 80)
    }) {
        return Err(
            "Each task needs a prompt of 1..16384 bytes and title of at most 80 characters".into(),
        );
    }
    let raw: Vec<Vec<usize>> = tasks.iter().map(|t| t.after.clone()).collect();
    let after = plans::parse_after(&raw)?;
    let specs = tasks
        .into_iter()
        .map(|t| Spec {
            prompt: t.prompt,
            title: t.title,
            model: t.model,
            branch: t.branch,
        })
        .collect();
    Ok((specs, after))
}

/// A message or launch that must happen at most once: armed only after its intent is durable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gate {
    Idle,
    Armed(u64),
    Sent,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Launch {
    Unstarted,
    /// Chosen to launch; the session opens only once that choice is on disk.
    Gated(u64),
    Begun,
}
struct RetGate {
    gate: Option<u64>,
    until: Instant,
    text: String,
}

#[derive(Default)]
pub(in crate::gateway::engine) struct Groups {
    groups: HashMap<String, Group>,
    /// Recently completed plans, newest first, bounded.
    finished: Vec<OrchPlan>,
    pub(super) restoring_waits: Vec<WaitRecord>,
    pub(super) arm_times: HashMap<String, u64>,
    pub(super) store: plans::Store,
}
struct Group {
    request: u64,
    opener: SessionTarget,
    /// A restored plan is unbound until its opener conversation is open again.
    bound: bool,
    root: PathBuf,
    opener_root: PathBuf,
    cwd: PathBuf,
    validated: bool,
    worktree: bool,
    base: Option<String>,
    forward: bool,
    timeout: Option<u64>,
    entries: Vec<Entry>,
    /// Zero-based prerequisites per entry.
    after: Vec<Vec<usize>>,
    returned: bool,
    ret_gate: Option<RetGate>,
    delivery: Gate,
    created_unix_ms: u64,
    updated_unix_ms: u64,
    sig: Vec<(OrchTaskState, usize, bool)>,
}
struct Entry {
    id: u64,
    spec: Spec,
    handle: Option<String>,
    branch: Option<String>,
    cwd: PathBuf,
    launch: Launch,
    deadline: Option<Instant>,
    waiter: Option<Box<Waiter>>,
    outcome: Option<(&'static str, String)>,
    attention: Gate,
    attention_now: bool,
}
struct Open {
    request: u64,
    event: ServerEvent,
    worktree: Option<OpenWorktree>,
}

impl Entry {
    fn new(id: u64, spec: Spec, cwd: PathBuf) -> Self {
        Self {
            id,
            spec,
            handle: None,
            branch: None,
            cwd,
            launch: Launch::Unstarted,
            deadline: None,
            waiter: None,
            outcome: None,
            attention: Gate::Idle,
            attention_now: false,
        }
    }
    fn phase(&self) -> Phase {
        match &self.outcome {
            Some(("done", _)) => Phase::Succeeded,
            Some(_) => Phase::Dead,
            None if self.launch == Launch::Unstarted => Phase::Waiting,
            None => Phase::Live,
        }
    }
    fn state(&self) -> OrchTaskState {
        match &self.outcome {
            Some((status, _)) => match *status {
                "done" => OrchTaskState::Succeeded,
                "blocked" => OrchTaskState::Blocked,
                "interrupted" => OrchTaskState::Interrupted,
                _ => OrchTaskState::Failed,
            },
            None if self.launch == Launch::Unstarted => OrchTaskState::Waiting,
            None if self.handle.is_none() => OrchTaskState::Opening,
            None if self.attention_now => OrchTaskState::Attention,
            None => OrchTaskState::Running,
        }
    }
    fn record(&self, after: &[usize], registry: &Registry) -> EntryRecord {
        let step = if self.outcome.is_some() {
            Step::Ended
        } else if self.handle.is_some() {
            Step::Running
        } else if self.launch != Launch::Unstarted {
            Step::Opening
        } else {
            Step::Waiting
        };
        EntryRecord {
            title: self.spec.title.clone(),
            model: self.spec.model.clone(),
            branch: self.spec.branch.clone(),
            prompt: matches!(step, Step::Waiting | Step::Running).then(|| self.spec.prompt.clone()),
            after: after.iter().map(|d| d + 1).collect(),
            step,
            handle: self.handle.clone(),
            child_file: self
                .handle
                .as_ref()
                .and_then(|h| registry.entries.get(h))
                .and_then(|c| c.file.clone()),
            opened_branch: self.branch.clone(),
            cwd: self.cwd.clone(),
            status: self.outcome.as_ref().map(|o| o.0.to_owned()),
            text: self.outcome.as_ref().map(|o| o.1.clone()),
            // The absolute deadline fixed when the waiter was built: never recomputed from
            // the monotonic clock, so unchanged plans produce identical snapshots.
            deadline_unix_ms: self
                .waiter
                .as_ref()
                .and_then(|w| w.until_unix_ms)
                .filter(|_| step == Step::Running),
            notified: self.attention != Gate::Idle,
        }
    }
}

impl Group {
    fn new(
        request: u64,
        opener: SessionTarget,
        root: PathBuf,
        cwd: PathBuf,
        entries: Vec<Entry>,
        after: Vec<Vec<usize>>,
        now_unix: u64,
    ) -> Self {
        let mut group = Self {
            request,
            opener,
            bound: true,
            opener_root: root.clone(),
            root,
            cwd,
            validated: false,
            worktree: true,
            base: None,
            forward: true,
            timeout: None,
            entries,
            after,
            returned: false,
            ret_gate: None,
            delivery: Gate::Idle,
            created_unix_ms: now_unix,
            updated_unix_ms: now_unix,
            sig: Vec::new(),
        };
        group.sig = group.signature();
        group
    }

    fn signature(&self) -> Vec<(OrchTaskState, usize, bool)> {
        self.entries
            .iter()
            .map(|e| {
                (
                    e.state(),
                    e.outcome.as_ref().map_or(0, |o| o.1.len()),
                    e.handle.is_some(),
                )
            })
            .collect()
    }

    fn tasks(&self) -> Vec<OrchTask> {
        self.entries
            .iter()
            .enumerate()
            .map(|(i, e)| OrchTask {
                title: e
                    .spec
                    .title
                    .clone()
                    .unwrap_or_else(|| format!("Task {}", i + 1)),
                handle: e.handle.clone(),
                after: self.after[i].iter().map(|d| d + 1).collect(),
                state: e.state(),
                result: e.outcome.as_ref().map(|o| cap(&o.1, plans::RESULT_VIEW)),
            })
            .collect()
    }

    fn plan(&self, id: &str) -> OrchPlan {
        OrchPlan {
            id: id.to_owned(),
            opener: self.root.clone(),
            tasks: self.tasks(),
            updated_unix_ms: self.updated_unix_ms,
        }
    }

    fn persists(&self) -> bool {
        self.validated && (self.returned || self.ret_gate.is_some())
    }

    fn record(&self, id: &str, registry: &Registry) -> PlanRecord {
        PlanRecord {
            id: id.to_owned(),
            root: self.root.clone(),
            opener_root: self.opener_root.clone(),
            cwd: self.cwd.clone(),
            worktree: self.worktree,
            base: self.base.clone(),
            forward: self.forward,
            timeout: self.timeout,
            created_unix_ms: self.created_unix_ms,
            updated_unix_ms: self.updated_unix_ms,
            delivered: self.delivery != Gate::Idle,
            entries: self
                .entries
                .iter()
                .enumerate()
                .map(|(i, e)| e.record(&self.after[i], registry))
                .collect(),
        }
    }

    /// The first tool result: handles for what opened, and what is still queued.
    fn return_summary(&self) -> (usize, String) {
        let opened = self.entries.iter().filter(|e| e.handle.is_some()).count();
        let mut lines = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            let title = e.spec.title.as_deref().unwrap_or("child");
            lines.push(if let Some(h) = &e.handle {
                format!(
                    "{}. {h} — {title} — {}",
                    i + 1,
                    e.branch
                        .clone()
                        .unwrap_or_else(|| e.cwd.display().to_string())
                )
            } else if let Some((status, text)) = &e.outcome {
                format!("{}. {status}: {text}", i + 1)
            } else {
                format!(
                    "{}. pending (after task {}) — {title}",
                    i + 1,
                    plans::dependency_list(&self.after[i])
                )
            });
        }
        if opened == 0 {
            lines.push("No sessions opened; the plan did not start.".into());
            return (0, lines.join("\n"));
        }
        if self
            .entries
            .iter()
            .enumerate()
            .any(|(i, e)| !self.after[i].is_empty() && e.handle.is_none() && e.outcome.is_none())
        {
            lines.push(
                "Pending tasks start automatically once every prerequisite's first turn succeeded; a failed prerequisite blocks them."
                    .into(),
            );
        }
        lines.push("Their combined result arrives as one message when all have finished.".into());
        (opened, lines.join("\n"))
    }

    /// The one combined message: every task's identity and status first, then bounded replies.
    fn combined(&self, id: &str) -> (String, String) {
        let done = self
            .entries
            .iter()
            .filter(|e| e.outcome.as_ref().is_some_and(|o| o.0 == "done"))
            .count();
        let headers: Vec<_> = self
            .entries
            .iter()
            .map(|e| {
                let status = e.outcome.as_ref().map_or("pending", |o| o.0);
                cap(
                    &format!(
                        "{} — {} — {status} — {}",
                        e.handle.as_deref().unwrap_or("(not opened)"),
                        e.spec.title.as_deref().unwrap_or("child"),
                        e.branch.as_deref().unwrap_or("(no branch)")
                    ),
                    1024,
                )
            })
            .collect();
        // Reserve every child's identity/status before allocating reply space.
        let mut remaining =
            (16usize * 1024).saturating_sub(headers.iter().map(|h| h.len() + 3).sum::<usize>());
        let mut text = String::with_capacity(16 * 1024);
        for (i, (entry, header)) in self.entries.iter().zip(&headers).enumerate() {
            let reply = cap(
                entry.outcome.as_ref().map_or("", |o| o.1.as_str()),
                2048.min(remaining / (self.entries.len() - i)),
            );
            remaining = remaining.saturating_sub(reply.len());
            text.push_str(header);
            text.push('\n');
            text.push_str(&reply);
            text.push_str("\n\n");
        }
        (
            format!("Fan-out {id} finished ({done}/{} done)", self.entries.len()),
            text,
        )
    }

    fn open_for(&self, index: usize) -> Open {
        let entry = &self.entries[index];
        Open {
            request: entry.id,
            event: ServerEvent::AgentOpenSession {
                request: entry.id,
                opener: self.opener.clone(),
                cwd: self.cwd.clone(),
                prompt: Some(entry.spec.prompt.clone()),
                model: entry.spec.model.clone(),
                placement: Split::None,
                title: entry.spec.title.clone(),
            },
            worktree: self.worktree.then(|| OpenWorktree {
                branch: entry.spec.branch.clone(),
                base: self.base.clone(),
            }),
        }
    }
}

/// A finished initial turn as the plan sees it. Only a recorded successful end is success;
/// idle alone, an unknown end, a timeout, an error or an abort never unblocks dependents.
fn waiter_outcome(waiter: &Waiter, text: &str) -> (&'static str, String) {
    let reply = waiter.scan.reply.as_deref();
    match waiter.status {
        "completed" if matches!(waiter.scan.end, Some(TurnOutcome::Completed)) => {
            ("done", cap(reply.unwrap_or(text), 2048))
        }
        "completed" => (
            "failed",
            "The initial turn ended without a recorded result".to_owned(),
        ),
        status => {
            let label = match status {
                "timeout" => "timeout",
                "exited" => "exited",
                _ => "failed",
            };
            let body = match reply {
                Some(reply) if !text.contains(reply) => format!("{text}\n\n{reply}"),
                _ => text.to_owned(),
            };
            (label, cap(&body, 2048))
        }
    }
}

fn same_opener(a: &SessionTarget, b: &SessionTarget) -> bool {
    a.key == b.key && a.epoch == b.epoch
}

impl Groups {
    // Validation reserves a group slot, but can only release creation for the
    // same still-pending opener conversation that dispatched the worker.
    fn validated(
        &mut self,
        request: u64,
        opener: &SessionTarget,
        root: &Path,
        pending: Option<(&SessionTarget, &Path)>,
    ) -> Option<String> {
        if pending != Some((opener, root)) {
            return None;
        }
        self.groups.iter_mut().find_map(|(id, group)| {
            if group.request != request
                || &group.opener != opener
                || group.opener_root != root
                || group.validated
            {
                return None;
            }
            group.validated = true;
            Some(id.clone())
        })
    }
    pub(super) fn waiter_mut(&mut self, id: u64) -> Option<&mut Waiter> {
        self.groups
            .values_mut()
            .flat_map(|g| &mut g.entries)
            .find(|e| e.id == id)
            .and_then(|e| e.waiter.as_deref_mut())
    }
    pub(in crate::gateway::engine) fn contains(&self, id: u64) -> bool {
        self.groups
            .values()
            .any(|g| g.entries.iter().any(|e| e.id == id))
    }
    pub(super) fn needs_controller(&self, key: &SessionKey, registry: &Registry) -> bool {
        self.groups.values().any(|g| {
            &g.opener.key == key
                || g.entries.iter().any(|e| {
                    e.handle
                        .as_ref()
                        .and_then(|h| registry.entries.get(h))
                        .is_some_and(|c| &c.key == key)
                })
        })
    }
    /// Shutdown or tool reset: nothing cleared here may ever overwrite the stored plans.
    pub(super) fn clear(&mut self) {
        self.groups.clear();
        self.finished.clear();
        self.restoring_waits.clear();
        self.arm_times.clear();
        self.store.close();
    }
    fn push_finished(&mut self, plan: OrchPlan) {
        self.finished.retain(|p| p.id != plan.id);
        self.finished.push(plan);
        self.finished.sort_by(|a, b| {
            b.updated_unix_ms
                .cmp(&a.updated_unix_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        self.finished.truncate(plans::MAX_FINISHED);
    }
    fn has_state(&self, registry: &Registry, cross: &cross_sessions::State) -> bool {
        !self.groups.is_empty()
            || !self.finished.is_empty()
            || !self.restoring_waits.is_empty()
            || registry.entries.values().any(|c| c.background.is_some())
            || cross.has_watches()
            || cross.restoring()
    }
}

fn plan_from_record(record: &PlanRecord) -> OrchPlan {
    OrchPlan {
        id: record.id.clone(),
        opener: record.root.clone(),
        tasks: record
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| OrchTask {
                title: e.title.clone().unwrap_or_else(|| format!("Task {}", i + 1)),
                handle: e.handle.clone(),
                after: e.after.clone(),
                state: match (e.step, e.status.as_deref()) {
                    (Step::Ended, Some("done")) => OrchTaskState::Succeeded,
                    (Step::Ended, Some("blocked")) => OrchTaskState::Blocked,
                    (Step::Ended, Some("interrupted")) => OrchTaskState::Interrupted,
                    (Step::Ended, _) => OrchTaskState::Failed,
                    _ => OrchTaskState::Interrupted,
                },
                result: e.text.as_ref().map(|t| cap(t, plans::RESULT_VIEW)),
            })
            .collect(),
        updated_unix_ms: record.updated_unix_ms,
    }
}

impl Engine {
    pub(super) fn fanout_wait_failed(&mut self, request: u64, text: &str) -> bool {
        let Some(entry) = self
            .agent_tools
            .fan_out
            .groups
            .values_mut()
            .flat_map(|g| &mut g.entries)
            .find(|e| e.id == request)
        else {
            return false;
        };
        if entry.outcome.is_none() {
            entry.outcome = Some(("failed", cap(text, 2048)));
        }
        true
    }

    pub(super) fn fresh_request_id(
        &self,
        taken: &mut std::collections::HashSet<u64>,
    ) -> Result<u64, String> {
        loop {
            let mut bytes = [0; 8];
            getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
            let n = u64::from_le_bytes(bytes);
            if n != 0
                && !self.agent_tools.pending.contains_key(&n)
                && !self.agent_tools.background_request(n)
                && !self.agent_tools.fan_out.contains(n)
                && taken.insert(n)
            {
                return Ok(n);
            }
        }
    }

    pub(in crate::gateway::engine) fn begin_fan_out(
        &mut self,
        request: u64,
        args: serde_json::Value,
        cwd: PathBuf,
    ) -> Result<(), String> {
        self.init_plan_store();
        let args: Args = serde_json::from_value(args).map_err(|e| e.to_string())?;
        let (specs, after) = parse_tasks(args.tasks)?;
        if args
            .timeout_seconds
            .is_some_and(|s| !(1..=86400).contains(&s))
        {
            return Err("timeout_seconds must be 1..86400".into());
        }
        let cwd = args.cwd.unwrap_or(cwd);
        if !cwd.is_absolute() {
            return Err("cwd must be an existing absolute directory".into());
        }
        let pending = &self.agent_tools.pending[&request];
        // Keep the admitted identity unchanged for the worker completion fence.
        let root = pending
            .root
            .clone()
            .ok_or("The opener has no session file")?;
        let opener = pending.target.clone();
        if self
            .agent_tools
            .fan_out
            .groups
            .values()
            .filter(|g| g.opener_root == root || g.root == root)
            .count()
            >= 2
        {
            return Err("At most two active fan-outs per opener".into());
        }
        let id = format!("f-{request:016x}");
        let mut taken = std::collections::HashSet::new();
        let mut entries = Vec::new();
        for spec in specs {
            let child_id = self.fresh_request_id(&mut taken)?;
            entries.push(Entry::new(child_id, spec, cwd.clone()));
        }
        let validation_cwd = cwd.clone();
        let validation_root = root.clone();
        let validation_opener = opener.clone();
        let mut group = Group::new(
            request,
            opener,
            root,
            cwd,
            entries,
            after,
            crate::gateway::unix_ms(),
        );
        group.worktree = args.worktree;
        group.base = args.base;
        group.forward = args.forward_questions;
        group.timeout = args.timeout_seconds;
        self.agent_tools.fan_out.groups.insert(id, group);
        self.spawn_worker("agent-fanout-validation", move || {
            Fin::AgentFanoutValidated {
                request,
                opener: validation_opener,
                result: validate_cwd(&validation_cwd).map(|()| canonical(&validation_root)),
                root: validation_root,
            }
        });
        Ok(())
    }
    pub(in crate::gateway::engine) fn fanout_validated(
        &mut self,
        request: u64,
        opener: SessionTarget,
        root: PathBuf,
        result: Result<PathBuf, String>,
    ) {
        if !self.agent_tool_current(request) {
            return;
        }
        let pending = self
            .agent_tools
            .pending
            .get(&request)
            .and_then(|p| p.root.as_deref().map(|root| (&p.target, root)));
        let Some(id) = self
            .agent_tools
            .fan_out
            .validated(request, &opener, &root, pending)
        else {
            return;
        };
        let result = result.and_then(|canonical_root| {
            if self
                .agent_tools
                .fan_out
                .groups
                .iter()
                .filter(|(other_id, g)| *other_id != &id && g.root == canonical_root)
                .count()
                >= 2
            {
                return Err("At most two active fan-outs per opener".into());
            }
            self.agent_tools
                .fan_out
                .groups
                .get_mut(&id)
                .expect("fan-out")
                .root = canonical_root;
            Ok(())
        });
        if let Err(error) = result {
            self.agent_tools.fan_out.groups.remove(&id);
            self.finish_agent_tool(request, false, error, None);
        }
        self.waker.now();
    }

    /// Whether this group's opener conversation may still start or register children.
    fn fanout_opener_current(&self, group: &Group) -> bool {
        if !group.returned {
            return self.agent_tool_current(group.request);
        }
        group.bound
            && self.sess.find(&group.opener.key).is_some_and(|i| {
                let m = &self.sess.managed[i];
                !m.exited()
                    && m.ctl
                        .session_path()
                        .is_some_and(|p| p == group.opener_root || p == group.root)
            })
    }

    pub(in crate::gateway::engine) fn fanout_open_current(&self, request: u64) -> Option<bool> {
        self.agent_tools
            .fan_out
            .groups
            .values()
            .find(|g| g.entries.iter().any(|e| e.id == request))
            .map(|g| self.fanout_opener_current(g))
    }
    pub(in crate::gateway::engine) fn fanout_worktree_opened(
        &mut self,
        request: u64,
        mut event: ServerEvent,
        result: Result<(PathBuf, String, String), String>,
    ) -> bool {
        let Some(id) = self.agent_tools.fan_out.groups.iter().find_map(|(id, g)| {
            g.entries
                .iter()
                .any(|e| e.id == request)
                .then(|| id.clone())
        }) else {
            return false;
        };
        if !self.cfg.agent_tools.fan_out {
            self.fanout_open_failed(
                &id,
                request,
                "Fan-out was turned off while creating the worktree".into(),
            );
            return true;
        }
        match result {
            Err(error) => self.fanout_open_failed(&id, request, error),
            Ok((path, branch, _)) => {
                let g = self
                    .agent_tools
                    .fan_out
                    .groups
                    .get_mut(&id)
                    .expect("fan-out");
                let entry = g
                    .entries
                    .iter_mut()
                    .find(|e| e.id == request)
                    .expect("entry");
                entry.branch = Some(branch);
                entry.cwd = path.clone();
                if let ServerEvent::AgentOpenSession { cwd, .. } = &mut event {
                    *cwd = path;
                }
                self.fanout_send_open(&id, request, event);
            }
        }
        true
    }
    fn fanout_open_failed(&mut self, id: &str, request: u64, error: String) {
        if let Some(entry) = self
            .agent_tools
            .fan_out
            .groups
            .get_mut(id)
            .and_then(|g| g.entries.iter_mut().find(|e| e.id == request))
        {
            entry.outcome = Some(("failed", cap(&error, 2048)));
            entry.deadline = None;
        }
        self.waker.now();
    }
    fn fanout_send_open(&mut self, id: &str, request: u64, event: ServerEvent) {
        if self.to_desktop(&event) {
            if let Some(entry) = self
                .agent_tools
                .fan_out
                .groups
                .get_mut(id)
                .and_then(|g| g.entries.iter_mut().find(|e| e.id == request))
            {
                entry.deadline = Some(Instant::now() + DELIVERY);
            }
        } else {
            self.fanout_open_failed(id, request, "OmpDeck's window is not open".into());
        }
    }
    pub(in crate::gateway::engine) fn fanout_open_done(
        &mut self,
        request: u64,
        target: &SessionTarget,
        ok: bool,
        text: String,
        opened: Option<SessionTarget>,
    ) -> bool {
        let Some(id) = self.agent_tools.fan_out.groups.iter().find_map(|(id, g)| {
            (same_opener(&g.opener, target) && g.entries.iter().any(|e| e.id == request))
                .then(|| id.clone())
        }) else {
            return false;
        };
        if !self.fanout_opener_current(&self.agent_tools.fan_out.groups[&id]) {
            return true;
        }
        let mut group = self
            .agent_tools
            .fan_out
            .groups
            .remove(&id)
            .expect("fan-out");
        let entry = group
            .entries
            .iter_mut()
            .find(|e| e.id == request)
            .expect("entry");
        if entry.handle.is_some() || entry.outcome.is_some() || entry.launch != Launch::Begun {
            self.agent_tools.fan_out.groups.insert(id, group);
            return true;
        }
        let result = (|| {
            if !ok {
                return Err(text);
            }
            let opened = opened.ok_or("OmpDeck did not identify the opened session")?;
            let handle = self
                .register_child(
                    &group.opener,
                    group.root.clone(),
                    Some(entry.spec.prompt.clone()),
                    group.forward,
                    &opened,
                )?
                .ok_or("The child did not provide a session handle")?;
            let child = self
                .agent_tools
                .children
                .entries
                .get_mut(&handle)
                .expect("registered child");
            child.fan_out = Some(id.clone());
            let mut waiter = Waiter::new(
                handle.clone(),
                child,
                child.last.clone(),
                group.timeout,
                group
                    .timeout
                    .map(|s| Instant::now() + Duration::from_secs(s)),
                false,
                Instant::now(),
            );
            waiter.background_watch = true;
            entry.waiter = Some(Box::new(waiter));
            entry.handle = Some(handle);
            entry.deadline = None;
            Ok(())
        })();
        if let Err(error) = result {
            entry.outcome = Some(("failed", cap(&error, 2048)));
            entry.deadline = None;
        }
        self.agent_tools.fan_out.groups.insert(id, group);
        self.waker.now();
        true
    }
    pub(in crate::gateway::engine) fn drop_fan_out_opener(&mut self, key: &SessionKey) {
        let mut release = Vec::new();
        self.agent_tools.fan_out.groups.retain(|_, g| {
            let keep = &g.opener.key != key;
            if !keep {
                for e in &g.entries {
                    if let Some(c) = e
                        .handle
                        .as_ref()
                        .and_then(|h| self.agent_tools.children.entries.get(h))
                    {
                        release.push(c.key.clone());
                    }
                }
            }
            keep
        });
        for key in release {
            self.release_idle_child_attachment(&key);
        }
    }

    fn release_group_children(&mut self, group: &Group) {
        for e in &group.entries {
            if let Some(c) = e
                .handle
                .as_ref()
                .and_then(|h| self.agent_tools.children.entries.get(h))
            {
                let key = c.key.clone();
                self.release_idle_child_attachment(&key);
            }
        }
    }

    /// Re-binds a restored plan to its opener's conversation, by session file.
    fn bind_fanout_opener(&self, group: &mut Group) -> bool {
        let found = self.sess.managed.iter().find(|m| {
            !m.exited()
                && m.ctl.session_path().is_some_and(|p| {
                    p == group.opener_root || p == group.root || canonical(p) == group.root
                })
        });
        let Some(m) = found else {
            return false;
        };
        group.opener = m.ctl.target().clone();
        group.bound = true;
        true
    }

    /// One plan: initial turns, dependency settling, launches, notices and the final message.
    /// Returns whether the plan stays, and the open requests to send once it is stored again.
    fn step_group(
        &mut self,
        id: &str,
        group: &mut Group,
        now: Instant,
        now_unix: u64,
    ) -> (bool, Vec<Open>) {
        let mut opens = Vec::new();
        if group.returned && now_unix.saturating_sub(group.created_unix_ms) > plans::MAX_AGE_MS {
            self.release_group_children(group);
            return (false, opens);
        }
        if group.returned && !group.bound && !self.bind_fanout_opener(group) {
            return (true, opens);
        }
        if group.returned
            && let Some(i) = self.sess.find(&group.opener.key)
        {
            let current = self.sess.managed[i].ctl.target();
            if current != &group.opener {
                group.opener = current.clone();
            }
        }
        let ended = if !group.returned {
            !self.agent_tool_current(group.request)
        } else {
            self.sess.find(&group.opener.key).is_some_and(|i| {
                let m = &self.sess.managed[i];
                m.exited() || m.ctl.session_path().is_some_and(|p| p != group.opener_root)
            }) || group
                .entries
                .iter()
                .filter(|e| e.outcome.is_none())
                .filter_map(|e| e.handle.as_ref())
                .filter_map(|h| self.agent_tools.children.entries.get(h))
                .any(|c| self.background_opener_ended(c))
        };
        if ended {
            self.release_group_children(group);
            return (false, opens);
        }
        if !group.validated {
            return (true, opens);
        }
        if !self.cfg.agent_tools.fan_out {
            for entry in &mut group.entries {
                if entry.launch != Launch::Begun && entry.outcome.is_none() {
                    entry.outcome =
                        Some(("blocked", "Fan-out was turned off before launch".into()));
                    entry.spec.prompt.clear();
                }
            }
        }

        // Initial turns.
        for entry in &mut group.entries {
            if entry.handle.is_none() && entry.deadline.is_some_and(|d| now >= d) {
                entry.outcome = Some(("failed", "Opening the child timed out".into()));
                entry.deadline = None;
            }
            if entry.outcome.is_some() {
                entry.waiter = None;
                continue;
            }
            let Some(mut waiter) = entry.waiter.take() else {
                continue;
            };
            let result = if waiter.until.is_some_and(|d| now >= d) {
                waiter.status = "timeout";
                Some((true, "Initial turn timed out".to_owned()))
            } else {
                self.step_child_waiter(entry.id, &mut waiter, now)
            };
            // Forwarded questions bypass the generic attention message, not the dashboard.
            entry.attention_now = self.has_forwardable_question(&waiter.handle);
            if let Some((_, text)) = result {
                if waiter.status == "attention" {
                    entry.attention_now = true;
                    if entry.attention == Gate::Idle
                        && self.background_delivery_target(&group.root).is_some()
                    {
                        entry.attention = Gate::Armed(self.agent_tools.fan_out.store.gate());
                    }
                } else {
                    entry.outcome = Some(waiter_outcome(&waiter, &text));
                    entry.spec.prompt = String::new();
                    continue;
                }
            }
            entry.waiter = Some(waiter);
        }

        // Dependencies: a prerequisite that ended without success blocks its dependents.
        let phases: Vec<Phase> = group.entries.iter().map(Entry::phase).collect();
        let mut launchable = Vec::new();
        for (i, ready) in plans::settle(&phases, &group.after).into_iter().enumerate() {
            match ready {
                Ready::Block(dep) => {
                    group.entries[i].outcome = Some((
                        "blocked",
                        format!("Blocked: task {} did not succeed", dep + 1),
                    ));
                    group.entries[i].spec.prompt = String::new();
                }
                // Prerequisite-free tasks are opened by the tool call itself.
                Ready::Launch if !group.after[i].is_empty() => launchable.push(i),
                _ => {}
            }
        }

        if !group.returned {
            if group.ret_gate.is_none() {
                if let Some(i) = (0..group.entries.len()).find(|&i| {
                    let e = &group.entries[i];
                    group.after[i].is_empty()
                        && e.launch == Launch::Unstarted
                        && e.outcome.is_none()
                }) {
                    group.entries[i].launch = Launch::Begun;
                    opens.push(group.open_for(i));
                    return (true, opens);
                }
                let roots_settled = group
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| group.after[*i].is_empty())
                    .all(|(_, e)| e.handle.is_some() || e.outcome.is_some());
                if roots_settled {
                    let (opened, text) = group.return_summary();
                    if opened == 0 {
                        self.finish_agent_tool(group.request, false, text, None);
                        return (false, opens);
                    }
                    group.ret_gate = Some(RetGate {
                        gate: None,
                        until: now + plans::DEGRADE,
                        text,
                    });
                }
            }
            let released = group.ret_gate.as_mut().map(|g| {
                // A snapshot taken before the last file was announced cannot restore its waiter.
                let known = group
                    .entries
                    .iter()
                    .filter_map(|e| e.handle.as_ref())
                    .all(|h| {
                        self.agent_tools
                            .children
                            .entries
                            .get(h)
                            .is_some_and(|c| c.file.is_some())
                    });
                let durable = known
                    && self.agent_tools.fan_out.store.write_ahead(&mut g.gate)
                    && self.child_links_durable();
                (durable, durable || now >= g.until)
            });
            if let Some((durable, true)) = released {
                let gate = group.ret_gate.take().expect("return gate");
                let text = if durable {
                    gate.text
                } else {
                    gate.text + plans::DEGRADED_NOTE
                };
                group.returned = true;
                self.finish_agent_tool(group.request, true, text, None);
            } else {
                return (true, opens);
            }
        }

        // A disconnected GUI delays eligible work; disabling the tool cancels queued work.
        // Neither starts anything while this gateway is about to be replaced.
        let gates_ok = group.bound
            && self.barrier.is_none()
            && self.cfg.agent_tools.fan_out
            && self.desktop_conn().is_some()
            && self.fanout_opener_current(group);
        for i in 0..group.entries.len() {
            if let Launch::Gated(gate) = group.entries[i].launch
                && group.entries[i].outcome.is_none()
                && group.entries[i].handle.is_none()
                && self.agent_tools.fan_out.store.durable(gate)
            {
                if gates_ok {
                    group.entries[i].launch = Launch::Begun;
                    opens.push(group.open_for(i));
                } else {
                    group.entries[i].launch = Launch::Unstarted;
                }
            }
        }
        if gates_ok && !launchable.is_empty() {
            let gate = self.agent_tools.fan_out.store.gate();
            for i in launchable {
                let entry = &mut group.entries[i];
                if entry.launch == Launch::Unstarted && entry.outcome.is_none() {
                    entry.launch = Launch::Gated(gate);
                }
            }
        }

        // Questions the user must see.
        for entry in &mut group.entries {
            if let Gate::Armed(gate) = entry.attention {
                if entry.outcome.is_some() || !entry.attention_now {
                    entry.attention = Gate::Idle;
                } else if self.agent_tools.fan_out.store.durable(gate) {
                    if let Some(index) = self.background_delivery_target(&group.root) {
                        self.deliver_child_message(
                            index,
                            CtlCommand::Deliver {
                                kind: deck_core::ctl::DeliverKind::Wait,
                                root: group.root.clone(),
                                title: format!(
                                    "Fan-out {id}: {} needs your attention",
                                    entry.spec.title.as_deref().unwrap_or("child")
                                ),
                                text: String::new(),
                                details: None,
                                trigger_turn: true,
                            },
                        );
                        entry.attention = Gate::Sent;
                    } else {
                        entry.attention = Gate::Idle;
                    }
                }
            }
        }

        // The combined result, once per plan and never after an uncertain send.
        if group.entries.iter().all(|e| e.outcome.is_some()) {
            match group.delivery {
                Gate::Idle => {
                    if self.background_delivery_target(&group.root).is_some() {
                        group.delivery = Gate::Armed(self.agent_tools.fan_out.store.gate());
                    }
                }
                Gate::Armed(gate) if self.agent_tools.fan_out.store.durable(gate) => {
                    if let Some(index) = self.background_delivery_target(&group.root) {
                        let (title, text) = group.combined(id);
                        self.deliver_child_message(
                            index,
                            CtlCommand::Deliver {
                                kind: deck_core::ctl::DeliverKind::Wait,
                                root: group.root.clone(),
                                title,
                                text,
                                details: Some(serde_json::json!({"fan_out":id})),
                                trigger_turn: true,
                            },
                        );
                        group.delivery = Gate::Sent;
                        self.release_group_children(group);
                        group.updated_unix_ms = now_unix;
                        let plan = group.plan(id);
                        self.agent_tools.fan_out.push_finished(plan);
                        return (false, opens);
                    }
                    group.delivery = Gate::Idle;
                }
                _ => {}
            }
        }

        let sig = group.signature();
        if sig != group.sig {
            group.sig = sig;
            group.updated_unix_ms = now_unix;
        }
        (true, opens)
    }

    pub(in crate::gateway::engine) fn step_fan_outs(&mut self, now: Instant) {
        let now_unix = crate::gateway::unix_ms();
        self.step_plan_store(now, now_unix);
        let ids: Vec<_> = self.agent_tools.fan_out.groups.keys().cloned().collect();
        for id in ids {
            let mut group = self
                .agent_tools
                .fan_out
                .groups
                .remove(&id)
                .expect("fan-out");
            let (keep, opens) = self.step_group(&id, &mut group, now, now_unix);
            if !keep {
                continue;
            }
            self.agent_tools.fan_out.groups.insert(id.clone(), group);
            for open in opens {
                if let Some(args) = open.worktree {
                    self.begin_agent_worktree_open(open.request, open.event, args);
                } else {
                    self.fanout_send_open(&id, open.request, open.event);
                }
            }
        }
        let cutoff = now_unix.saturating_sub(24 * 60 * 60 * 1000);
        self.agent_tools
            .fan_out
            .finished
            .retain(|p| p.updated_unix_ms >= cutoff);
        self.save_plans(now, now_unix);
        if !self.agent_tools.fan_out.groups.is_empty() {
            self.wake_within(POLL);
        }
    }

    /// The projection the orchestration view shows: live plans first by recency, then recent
    /// completed ones. Prompts never leave the gateway.
    pub(in crate::gateway::engine) fn orchestration_plans(&self) -> Vec<OrchPlan> {
        let groups = &self.agent_tools.fan_out;
        let mut plans: Vec<OrchPlan> = groups
            .groups
            .iter()
            .filter(|(_, g)| g.validated)
            .map(|(id, g)| g.plan(id))
            .collect();
        plans.extend(groups.finished.iter().cloned());
        plans.sort_by(|a, b| {
            b.updated_unix_ms
                .cmp(&a.updated_unix_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        plans
    }

    // ---- durability -----------------------------------------------------------------------

    fn plan_snapshot(&mut self, now_unix: u64) -> Persisted {
        let registry = &self.agent_tools.children;
        let groups = &mut self.agent_tools.fan_out;
        let mut plan_records: Vec<PlanRecord> = groups
            .groups
            .iter()
            .filter(|(_, g)| g.persists())
            .map(|(id, g)| g.record(id, registry))
            .collect();
        plan_records.sort_by(|a, b| a.id.cmp(&b.id));
        groups.arm_times.retain(|handle, _| {
            registry
                .entries
                .get(handle)
                .is_some_and(|c| c.background.is_some())
        });
        let mut waits: Vec<WaitRecord> = Vec::new();
        for (handle, child) in &registry.entries {
            if let Some(watch) = &child.background {
                let armed = *groups.arm_times.entry(handle.clone()).or_insert(now_unix);
                waits.extend(watch.record(handle, child, armed));
            }
        }
        waits.extend(groups.restoring_waits.iter().cloned());
        waits.sort_by(|a, b| a.handle.cmp(&b.handle));
        Persisted {
            version: plans::VERSION,
            plans: plan_records,
            finished: groups.finished.clone(),
            waits,
            watches: self.agent_tools.cross_sessions.records(),
        }
    }

    fn step_plan_store(&mut self, now: Instant, now_unix: u64) {
        self.init_plan_store();
        if let Some(path) = self.agent_tools.fan_out.store.start_load(now) {
            self.spawn_worker("plan-load", move || {
                Fin::AgentChildren(WorkerResult::PlansLoaded(plans::read(&path, now_unix)))
            });
        }
        if self.child_registry_loaded()
            && let Some(data) = self.agent_tools.fan_out.store.take_loaded()
        {
            self.restore_plans(data, now, now_unix);
        }
        if let Some(wait) = self.agent_tools.fan_out.store.retry_in(now) {
            self.wake_within(wait);
        }
    }

    fn save_plans(&mut self, now: Instant, now_unix: u64) {
        if !self.agent_tools.fan_out.store.acks.is_empty() {
            let links = self.child_links_durable();
            let registry = &self.agent_tools.children;
            let known = |handle: &str| {
                registry
                    .entries
                    .get(handle)
                    .is_some_and(|c| c.file.is_some() || c.invalidated)
            };
            for (ack, durable) in self.agent_tools.fan_out.store.due_acks(now, links, known) {
                let text = if durable {
                    ack.text
                } else {
                    ack.text + plans::DEGRADED_NOTE
                };
                self.finish_agent_tool(ack.request, ack.ok, text, None);
            }
        }
        let has_state = self
            .agent_tools
            .fan_out
            .has_state(&self.agent_tools.children, &self.agent_tools.cross_sessions);
        if self
            .agent_tools
            .fan_out
            .store
            .wants_snapshot(now, has_state)
        {
            let data = self.plan_snapshot(now_unix);
            if let Some((generation, path, data)) = self.agent_tools.fan_out.store.submit(now, data)
            {
                self.spawn_worker("plan-save", move || {
                    Fin::AgentChildren(WorkerResult::PlansSaved {
                        generation,
                        result: plans::write(&path, &data),
                    })
                });
            }
        }
        let store = &self.agent_tools.fan_out.store;
        if store.pending_work() {
            self.wake_within(POLL);
        } else if has_state {
            self.wake_within(Duration::from_secs(1));
        }
    }

    fn restore_plans(&mut self, data: Persisted, now: Instant, now_unix: u64) {
        let Persisted {
            plans: records,
            finished,
            waits,
            watches,
            ..
        } = data;
        for plan in finished {
            self.agent_tools.fan_out.push_finished(plan);
        }
        for record in records {
            if self.agent_tools.fan_out.groups.contains_key(&record.id) {
                continue;
            }
            let id = record.id.clone();
            if record.delivered {
                // Its combined result was handed over (or was about to be): never resend.
                self.agent_tools
                    .fan_out
                    .push_finished(plan_from_record(&record));
                continue;
            }
            if let Some(group) = self.revive_group(record, now, now_unix) {
                self.agent_tools.fan_out.groups.insert(id, group);
            }
        }
        self.agent_tools.fan_out.restoring_waits.extend(waits);
        self.agent_tools.cross_sessions.restore(watches);
        self.waker.now();
    }

    /// A stored plan as a live one. Only waits that verify against the restored child registry
    /// resume; a launch in progress is surfaced as interrupted and never launched again.
    fn revive_group(&mut self, record: PlanRecord, now: Instant, now_unix: u64) -> Option<Group> {
        if record.entries.is_empty() || record.entries.len() > 8 {
            return None;
        }
        let raw: Vec<Vec<usize>> = record.entries.iter().map(|e| e.after.clone()).collect();
        let after = match plans::parse_after(&raw) {
            Ok(after) => after,
            Err(error) => {
                log::warn!("Dropping stored fan-out {}: {error}", record.id);
                return None;
            }
        };
        let mut taken = std::collections::HashSet::new();
        let mut entries = Vec::new();
        for stored in &record.entries {
            let link = stored.handle.as_ref().map(|handle| {
                match self.agent_tools.children.entries.get(handle) {
                    None => Err("The child session is no longer registered"),
                    Some(child) => plans::link_matches(
                        &record.id,
                        &record.root,
                        stored.child_file.as_deref(),
                        &child.opener_root,
                        child.file.as_deref(),
                        child.fan_out.as_deref(),
                        child.invalidated,
                    ),
                }
            });
            let mut entry = Entry::new(
                self.fresh_request_id(&mut taken).ok()?,
                Spec {
                    prompt: stored.prompt.clone().unwrap_or_default(),
                    title: stored.title.clone(),
                    model: stored.model.clone(),
                    branch: stored.branch.clone(),
                },
                stored.cwd.clone(),
            );
            entry.handle = stored.handle.clone();
            entry.branch = stored.opened_branch.clone();
            entry.attention = if stored.notified {
                Gate::Sent
            } else {
                Gate::Idle
            };
            match plans::revive(stored, link) {
                Revived::Waiting => {
                    entry.handle = None;
                    entry.branch = None;
                }
                Revived::Running => {
                    entry.launch = Launch::Begun;
                    let handle = stored.handle.clone().expect("verified child link");
                    let child = self
                        .agent_tools
                        .children
                        .entries
                        .get_mut(&handle)
                        .expect("verified child link");
                    // The initial turn is still identified by the exact prompt that started it.
                    child.last = Some(Baseline {
                        offset: 0,
                        prompt: entry.spec.prompt.clone(),
                    });
                    let until = plans::restored_deadline(stored.deadline_unix_ms, now_unix, now);
                    let mut waiter = Waiter::new(
                        handle,
                        child,
                        child.last.clone(),
                        record.timeout,
                        until,
                        false,
                        now,
                    );
                    waiter.background_watch = true;
                    waiter.until_unix_ms = stored.deadline_unix_ms;
                    entry.waiter = Some(Box::new(waiter));
                }
                Revived::Ended(status, text) => {
                    entry.launch = Launch::Begun;
                    entry.outcome = Some((status, text));
                    entry.spec.prompt = String::new();
                }
            }
            entries.push(entry);
        }
        let mut group = Group::new(
            0,
            SessionTarget {
                key: SessionKey::direct(),
                epoch: crate::controller::ServiceEpoch::current(),
                generation: 0,
            },
            record.root,
            record.cwd,
            entries,
            after,
            record.created_unix_ms,
        );
        group.opener_root = record.opener_root;
        group.bound = false;
        group.validated = true;
        group.returned = true;
        group.worktree = record.worktree;
        group.base = record.base;
        group.forward = record.forward;
        group.timeout = record.timeout;
        group.updated_unix_ms = record.updated_unix_ms;
        group.sig = group.signature();
        Some(group)
    }
}

fn validate_cwd(cwd: &Path) -> Result<(), String> {
    if cwd.is_absolute() && cwd.is_dir() {
        Ok(())
    } else {
        Err("cwd must be an existing absolute directory".into())
    }
}
fn cap(text: &str, limit: usize) -> String {
    const MARK: &str = "\n[… truncated]";
    if text.len() <= limit {
        text.to_owned()
    } else {
        format!(
            "{}{MARK}",
            utf8_prefix(text, limit.saturating_sub(MARK.len()))
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> SessionTarget {
        SessionTarget {
            key: SessionKey::host("omp-deck-test-fanout", "opener"),
            epoch: crate::controller::ServiceEpoch::current(),
            generation: 1,
        }
    }
    fn spec(title: &str) -> Spec {
        Spec {
            prompt: format!("do {title}"),
            title: Some(title.into()),
            model: None,
            branch: None,
        }
    }
    fn group(after: Vec<Vec<usize>>) -> Group {
        let entries = after
            .iter()
            .enumerate()
            .map(|(i, _)| {
                Entry::new(
                    i as u64 + 1,
                    spec(&format!("t{}", i + 1)),
                    PathBuf::from("/w"),
                )
            })
            .collect();
        Group::new(
            9,
            target(),
            PathBuf::from("/o.jsonl"),
            PathBuf::from("/w"),
            entries,
            after,
            1_000,
        )
    }
    fn task(prompt: &str, after: &[usize]) -> Task {
        Task {
            prompt: prompt.into(),
            title: None,
            model: None,
            branch: None,
            after: after.to_vec(),
        }
    }

    #[test]
    fn worker_validation_rejects_missing_cwd_and_non_directory() {
        let dir = tempfile::tempdir().expect("temporary fan-out cwd");
        assert!(validate_cwd(dir.path()).is_ok());
        assert!(validate_cwd(&dir.path().join("missing")).is_err());
        let file = dir.path().join("file");
        std::fs::write(&file, b"not a directory").expect("temporary file");
        assert!(validate_cwd(&file).is_err());
        assert!(validate_cwd(Path::new("relative")).is_err());
    }

    #[test]
    fn validation_completion_is_fenced_by_pending_request_opener_and_root() {
        let opener = target();
        let root = PathBuf::from("normalized-session.jsonl");
        let mut groups = Groups::default();
        let mut group = group(vec![vec![]]);
        group.request = 17;
        group.opener = opener.clone();
        group.root = root.clone();
        group.opener_root = root.clone();
        groups.groups.insert("fanout".into(), group);
        let mut replacement = opener.clone();
        replacement.generation += 1;
        let other_root = Path::new("replacement-session.jsonl");
        // Delayed success after cancellation or a conversation switch cannot
        // release child creation, even before the next actor step.
        assert!(groups.validated(17, &opener, &root, None).is_none());
        assert!(
            groups
                .validated(17, &opener, &root, Some((&replacement, &root)))
                .is_none()
        );
        assert!(
            groups
                .validated(17, &opener, &root, Some((&opener, other_root)))
                .is_none()
        );
        assert!(
            groups
                .validated(18, &opener, &root, Some((&opener, &root)))
                .is_none()
        );
        assert!(
            groups
                .validated(17, &replacement, &root, Some((&replacement, &root)))
                .is_none()
        );
        assert!(
            groups
                .validated(17, &opener, other_root, Some((&opener, other_root)))
                .is_none()
        );
        assert!(!groups.groups["fanout"].validated);
        assert_eq!(
            groups.validated(17, &opener, &root, Some((&opener, &root))),
            Some("fanout".into())
        );
        assert!(groups.groups["fanout"].validated);
        assert!(
            groups
                .validated(17, &opener, &root, Some((&opener, &root)))
                .is_none()
        );
        groups.clear();
        assert!(
            groups
                .validated(17, &opener, &root, Some((&opener, &root)))
                .is_none()
        );
    }

    #[test]
    fn combined_reply_caps_include_the_utf8_safe_marker() {
        let reply = "🦀".repeat(4096);
        let child = cap(&reply, 2048);
        assert!(child.len() <= 2048);
        assert!(child.ends_with("[… truncated]"));
        let total = cap(&format!("{}{}", reply, reply), 16 * 1024);
        assert!(total.len() <= 16 * 1024);
        assert!(total.ends_with("[… truncated]"));
        assert_eq!(cap("complete", 2048), "complete");
    }

    #[test]
    fn task_arguments_are_validated_before_anything_opens() {
        assert!(parse_tasks(Vec::new()).is_err());
        assert!(parse_tasks((0..9).map(|_| task("x", &[])).collect()).is_err());
        assert!(parse_tasks(vec![task("   ", &[])]).is_err());
        assert!(parse_tasks(vec![task(&"x".repeat(16 * 1024 + 1), &[])]).is_err());
        assert!(
            parse_tasks(vec![task("a", &[2]), task("b", &[1])]).is_err(),
            "cycle"
        );
        assert!(parse_tasks(vec![task("a", &[1])]).is_err(), "self");
        assert!(parse_tasks(vec![task("a", &[3])]).is_err(), "unknown");
        let (specs, after) =
            parse_tasks(vec![task("a", &[2]), task("b", &[]), task("c", &[1, 2])]).expect("dag");
        assert_eq!(specs.len(), 3);
        assert_eq!(after, vec![vec![1], vec![], vec![0, 1]]);
        let tasks: Vec<Task> = serde_json::from_value(serde_json::json!([
            {"prompt": "x"}, {"prompt": "y", "after": [1]}
        ]))
        .expect("after is optional");
        assert!(tasks[0].after.is_empty() && tasks[1].after == vec![1]);
    }

    #[test]
    fn task_states_follow_outcome_launch_and_attention() {
        let mut entry = Entry::new(1, spec("a"), PathBuf::from("/w"));
        assert_eq!(entry.state(), OrchTaskState::Waiting);
        assert_eq!(entry.phase(), Phase::Waiting);
        entry.launch = Launch::Gated(3);
        assert_eq!(
            entry.state(),
            OrchTaskState::Opening,
            "a gated launch is already opening"
        );
        assert_eq!(entry.phase(), Phase::Live);
        entry.handle = Some("s-1".into());
        assert_eq!(entry.state(), OrchTaskState::Running);
        entry.attention_now = true;
        assert_eq!(entry.state(), OrchTaskState::Attention);
        assert_eq!(entry.phase(), Phase::Live, "attention is not success");
        for (status, state, phase) in [
            ("done", OrchTaskState::Succeeded, Phase::Succeeded),
            ("failed", OrchTaskState::Failed, Phase::Dead),
            ("timeout", OrchTaskState::Failed, Phase::Dead),
            ("exited", OrchTaskState::Failed, Phase::Dead),
            ("blocked", OrchTaskState::Blocked, Phase::Dead),
            ("interrupted", OrchTaskState::Interrupted, Phase::Dead),
        ] {
            entry.outcome = Some((status, "x".into()));
            assert_eq!((entry.state(), entry.phase()), (state, phase), "{status}");
        }
    }

    fn waiter(status: &'static str, end: Option<TurnOutcome>, reply: Option<&str>) -> Waiter {
        let mut waiter =
            Waiter::from_file("s-1".into(), None, None, None, None, false, Instant::now());
        waiter.status = status;
        waiter.scan.end = end;
        waiter.scan.reply = reply.map(str::to_owned);
        waiter
    }

    #[test]
    fn only_a_recorded_successful_turn_end_counts_as_success() {
        let ok = waiter("completed", Some(TurnOutcome::Completed), Some("built"));
        assert_eq!(waiter_outcome(&ok, "finished").0, "done");
        assert_eq!(waiter_outcome(&ok, "finished").1, "built");
        for (status, end, expected) in [
            ("completed", Some(TurnOutcome::Unknown), "failed"),
            ("completed", None, "failed"),
            (
                "error",
                Some(TurnOutcome::Error(Some("boom".into()))),
                "failed",
            ),
            ("aborted", Some(TurnOutcome::Aborted), "failed"),
            ("timeout", None, "timeout"),
            ("exited", None, "exited"),
            ("idle", None, "failed"),
            ("invalid", None, "failed"),
        ] {
            let waiter = waiter(status, end, None);
            let (label, _) = waiter_outcome(&waiter, "text");
            assert_eq!(label, expected, "{status}");
            assert_ne!(label, "done");
        }
        let partial = waiter("timeout", None, Some("half done"));
        let (_, text) = waiter_outcome(&partial, "Initial turn timed out");
        assert!(text.contains("timed out") && text.contains("half done"));
    }

    #[test]
    fn the_first_result_lists_handles_failures_and_queued_tasks() {
        let mut g = group(vec![vec![], vec![], vec![0], vec![0, 1]]);
        g.entries[0].handle = Some("s-0000000a".into());
        g.entries[0].branch = Some("wt/a".into());
        g.entries[1].outcome = Some(("failed", "no window".into()));
        g.entries[3].outcome = Some(("blocked", "Blocked: task 2 did not succeed".into()));
        let (opened, text) = g.return_summary();
        assert_eq!(opened, 1);
        let lines: Vec<_> = text.lines().collect();
        assert!(lines[0].starts_with("1. s-0000000a — t1 — wt/a"));
        assert_eq!(lines[1], "2. failed: no window");
        assert!(lines[2].starts_with("3. pending (after task 1) — t3"));
        assert!(lines[3].starts_with("4. blocked:"));
        assert!(text.contains("start automatically"));
        assert!(text.ends_with("when all have finished."));
        let none = group(vec![vec![]]);
        assert!(!none.return_summary().1.contains("start automatically"));
    }

    #[test]
    fn plan_views_carry_one_based_dependencies_bounded_results_and_no_prompts() {
        let mut g = group(vec![vec![], vec![0]]);
        g.entries[0].handle = Some("s-0000000a".into());
        g.entries[0].outcome = Some(("done", "🦀".repeat(1024)));
        let plan = g.plan("f-1");
        assert_eq!(plan.opener, PathBuf::from("/o.jsonl"));
        assert_eq!(plan.tasks[1].after, vec![1]);
        assert_eq!(plan.tasks[0].state, OrchTaskState::Succeeded);
        assert_eq!(plan.tasks[1].state, OrchTaskState::Waiting);
        assert!(plan.tasks[0].result.as_ref().unwrap().len() <= plans::RESULT_VIEW);
        assert_eq!(plan.tasks[1].result, None);
        let json = serde_json::to_string(&plan).unwrap();
        assert!(!json.contains("do t1") && !json.contains("do t2"));
    }

    #[test]
    fn stored_plans_keep_prompts_only_where_they_are_still_needed() {
        let registry = Registry::default();
        let mut g = group(vec![vec![], vec![0], vec![0]]);
        g.entries[0].handle = Some("s-0000000a".into());
        g.entries[0].launch = Launch::Begun;
        g.entries[2].launch = Launch::Gated(4);
        let record = g.record("f-1", &registry);
        let steps: Vec<_> = record.entries.iter().map(|e| e.step).collect();
        assert_eq!(steps, vec![Step::Running, Step::Waiting, Step::Opening]);
        assert_eq!(record.entries[0].prompt.as_deref(), Some("do t1"));
        assert_eq!(record.entries[1].prompt.as_deref(), Some("do t2"));
        assert_eq!(
            record.entries[2].prompt, None,
            "an opening task is never relaunched"
        );
        assert_eq!(record.entries[1].after, vec![1]);
        g.entries[0].outcome = Some(("done", "ok".into()));
        let ended = g.record("f-1", &registry);
        assert_eq!(ended.entries[0].step, Step::Ended);
        assert_eq!(ended.entries[0].prompt, None);
        assert!(!ended.delivered);
        g.delivery = Gate::Armed(2);
        assert!(g.record("f-1", &registry).delivered, "armed counts as sent");
    }

    #[test]
    fn restart_restores_a_dag_with_failed_roots_blocked_and_running_prerequisites_intact() {
        // Build (running), Refused (failed to open), Check after Build, Blocked after both.
        let mut g = group(vec![vec![], vec![], vec![0], vec![0, 1]]);
        g.entries[0].handle = Some("s-0000000a".into());
        g.entries[0].launch = Launch::Begun;
        g.entries[1].outcome = Some(("failed", "no window".into()));
        g.entries[3].outcome = Some(("blocked", "Blocked: task 2 did not succeed".into()));
        let record = g.record("f-1", &Registry::default());
        let json = serde_json::to_string(&record).unwrap();
        let record: PlanRecord = serde_json::from_str(&json).unwrap();
        let link = |handle: &str| (handle == "s-0000000a").then_some(Ok::<(), &'static str>(()));
        let revived: Vec<_> = record
            .entries
            .iter()
            .map(|e| plans::revive(e, e.handle.as_deref().and_then(link)))
            .collect();
        assert!(matches!(revived[0], Revived::Running));
        assert!(matches!(&revived[1], Revived::Ended("failed", t) if t == "no window"));
        assert!(matches!(revived[2], Revived::Waiting));
        assert!(matches!(revived[3], Revived::Ended("blocked", _)));
        // The restored graph still launches only Check, and only after Build succeeds.
        let after = plans::parse_after(
            &record
                .entries
                .iter()
                .map(|e| e.after.clone())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        use Phase::*;
        assert_eq!(
            plans::settle(&[Live, Dead, Waiting, Dead], &after)[2],
            Ready::Wait
        );
        assert_eq!(
            plans::settle(&[Succeeded, Dead, Waiting, Dead], &after)[2],
            Ready::Launch
        );
    }

    #[test]
    fn a_wrong_opener_or_missing_child_interrupts_instead_of_resuming() {
        let mut g = group(vec![vec![]]);
        g.entries[0].handle = Some("s-0000000a".into());
        let record = g.record("f-1", &Registry::default());
        let stored = &record.entries[0];
        let wrong_opener = plans::link_matches(
            "f-1",
            Path::new("/o.jsonl"),
            Some(Path::new("/c.jsonl")),
            Path::new("/someone-else.jsonl"),
            Some(Path::new("/c.jsonl")),
            Some("f-1"),
            false,
        );
        assert!(matches!(
            plans::revive(stored, Some(wrong_opener)),
            Revived::Ended("interrupted", _)
        ));
        assert!(matches!(
            plans::revive(stored, None),
            Revived::Ended("interrupted", _)
        ));
    }

    #[test]
    fn delivered_plans_restore_as_history_only() {
        let mut g = group(vec![vec![], vec![0]]);
        g.entries[0].outcome = Some(("done", "ok".into()));
        g.entries[1].outcome = Some(("blocked", "Blocked".into()));
        let mut record = g.record("f-1", &Registry::default());
        record.delivered = true;
        let plan = plan_from_record(&record);
        assert_eq!(plan.tasks[0].state, OrchTaskState::Succeeded);
        assert_eq!(plan.tasks[1].state, OrchTaskState::Blocked);
        assert_eq!(plan.tasks[1].after, vec![1]);
        let mut groups = Groups::default();
        for i in 0..12 {
            groups.push_finished(OrchPlan {
                id: format!("f-{i}"),
                opener: PathBuf::from("/o.jsonl"),
                tasks: Vec::new(),
                updated_unix_ms: i,
            });
        }
        assert_eq!(groups.finished.len(), plans::MAX_FINISHED);
        assert_eq!(groups.finished[0].id, "f-11");
    }

    #[test]
    fn the_combined_message_reserves_every_task_header_before_replies() {
        let mut g = group(vec![vec![], vec![0], vec![1]]);
        g.entries[0].handle = Some("s-0000000a".into());
        g.entries[0].outcome = Some(("done", "x".repeat(5000)));
        g.entries[1].outcome = Some(("failed", "boom".into()));
        g.entries[2].outcome = Some(("blocked", "Blocked: task 2 did not succeed".into()));
        let (title, text) = g.combined("f-9");
        assert_eq!(title, "Fan-out f-9 finished (1/3 done)");
        assert!(text.len() <= 16 * 1024);
        assert!(text.contains("(not opened) — t3 — blocked"));
        assert!(text.contains("s-0000000a — t1 — done"));
        assert!(text.contains("Blocked: task 2 did not succeed"));
    }

    #[test]
    fn same_opener_ignores_the_generation_but_not_the_epoch_or_key() {
        let a = target();
        let mut b = a.clone();
        b.generation += 5;
        assert!(same_opener(&a, &b));
        b.key = SessionKey::host("omp-deck-test-fanout", "other");
        assert!(!same_opener(&a, &b));
    }
}
