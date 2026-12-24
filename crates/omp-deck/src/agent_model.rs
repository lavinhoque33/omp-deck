//! Pure model of the Agent Hub panel: status counts, filtering / ordering of the roster, and the
//! strings every card shows. Formatting happens once per snapshot (or age tick), never per frame.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use deck_core::agents::{AgentRow, AgentStatus, AgentSummary, AgentsSnapshot};
use deck_core::ctl::{LiveAgent, LiveSnapshot, LiveStatus};

use crate::sidebar::format_age;
use deck_service::statusfmt::{fmt_tokens, thinking_short};

/// Age strings only change by minutes; they are refreshed at this granularity.
const AGE_BUCKET_SECS: u64 = 15;
const GIST_CHARS: usize = 260;

/// What a chip counts and the status filter selects: the file-inferred status, except that agents
/// omp reports as parked (live link only) form their own bucket instead of counting as done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bucket {
    Running,
    Done,
    Failed,
    Aborted,
    Interrupted,
    Parked,
}

impl Bucket {
    pub fn of(status: AgentStatus, parked: bool) -> Bucket {
        if parked {
            return Bucket::Parked;
        }
        match status {
            AgentStatus::Running => Bucket::Running,
            AgentStatus::Done => Bucket::Done,
            AgentStatus::Failed => Bucket::Failed,
            AgentStatus::Aborted => Bucket::Aborted,
            AgentStatus::Interrupted => Bucket::Interrupted,
        }
    }
}

/// Its turn is over and omp keeps it only for the agents it started.
pub(crate) fn held(a: &AgentRow, running_children: usize) -> bool {
    a.turn_over && running_children > 0
}

/// What an agent is up to, as its row says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    Working,
    /// Until this many of its own subagents finish; for something else when none of them runs.
    Waiting(usize),
    Parked,
    Settled(AgentStatus),
}

impl Default for Doing {
    fn default() -> Self {
        Doing::Settled(AgentStatus::Done)
    }
}

impl Doing {
    fn of(a: &AgentRow, live: Option<LiveStatus>, running_children: usize) -> Doing {
        match a.status {
            _ if live == Some(LiveStatus::Parked) => Doing::Parked,
            AgentStatus::Running if a.waiting || held(a, running_children) => {
                Doing::Waiting(running_children)
            }
            AgentStatus::Running => Doing::Working,
            settled => Doing::Settled(settled),
        }
    }

    pub fn label(self) -> Cow<'static, str> {
        match self {
            Doing::Working => "working".into(),
            Doing::Waiting(0) => "waiting".into(),
            Doing::Waiting(1) => "waiting on 1 agent".into(),
            Doing::Waiting(n) => format!("waiting on {n} agents").into(),
            Doing::Parked => "parked".into(),
            Doing::Settled(status) => status_label(status).into(),
        }
    }

    pub fn show(self) -> Show {
        match self {
            Doing::Working => Show::Working,
            Doing::Waiting(_) => Show::Waiting,
            Doing::Settled(AgentStatus::Failed) => Show::Failed,
            Doing::Parked | Doing::Settled(_) => Show::Done,
        }
    }
}

/// The agents an inspector lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Show {
    #[default]
    All,
    Working,
    Waiting,
    Failed,
    /// Neither at work nor failed: finished, parked or stopped.
    Done,
}

impl Show {
    pub const EACH: [Show; 5] = [
        Show::All,
        Show::Working,
        Show::Waiting,
        Show::Failed,
        Show::Done,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Show::All => "All",
            Show::Working => "Working",
            Show::Waiting => "Waiting",
            Show::Failed => "Failed",
            Show::Done => "Done",
        }
    }
}

pub fn status_label(s: AgentStatus) -> &'static str {
    match s {
        AgentStatus::Running => "running",
        AgentStatus::Done => "done",
        AgentStatus::Failed => "failed",
        AgentStatus::Aborted => "aborted",
        AgentStatus::Interrupted => "interrupted",
    }
}

/// Agents per bucket.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub running: usize,
    pub done: usize,
    pub failed: usize,
    pub aborted: usize,
    pub interrupted: usize,
    pub parked: usize,
}

impl Counts {
    /// `parked(i)`: omp reports agent `i` as parked.
    pub fn of(agents: &[AgentSummary], parked: impl Fn(usize) -> bool) -> Counts {
        let mut c = Counts::default();
        for (i, a) in agents.iter().enumerate() {
            match Bucket::of(a.status, parked(i)) {
                Bucket::Running => c.running += 1,
                Bucket::Done => c.done += 1,
                Bucket::Failed => c.failed += 1,
                Bucket::Aborted => c.aborted += 1,
                Bucket::Interrupted => c.interrupted += 1,
                Bucket::Parked => c.parked += 1,
            }
        }
        c
    }

    pub fn total(&self) -> usize {
        self.running + self.done + self.failed + self.aborted + self.interrupted + self.parked
    }
}

/// Where omp's agent hub puts an agent: running, idle, parked, aborted.
pub fn hub_rank(status: AgentStatus, live: Option<LiveStatus>) -> u8 {
    match (status, live) {
        (AgentStatus::Running, _) => 0,
        (AgentStatus::Done, Some(LiveStatus::Idle)) => 1,
        (AgentStatus::Aborted, _) => 3,
        _ => 2,
    }
}

/// Indices into `agents` in display order; `live(i)` = omp's own word for agent `i`. Tree mode
/// keeps snapshot order (parent before child, depth-first, newest sibling first) except that at
/// every sibling level the subtrees holding a running agent come first (stable: the order inside
/// each group is the snapshot's), and hides collapsed subtrees. Flat mode lists everything in
/// omp's hub order: status (running, idle, parked, aborted), most recent activity, id.
pub fn visible(
    agents: &[AgentSummary],
    live: impl Fn(usize) -> Option<LiveStatus>,
    tree: bool,
    collapsed: &HashSet<String>,
) -> Vec<usize> {
    if !tree {
        let mut out: Vec<usize> = (0..agents.len()).collect();
        out.sort_by(|&x, &y| {
            let (a, b) = (&agents[x], &agents[y]);
            let key = |i: usize, a: &AgentSummary| {
                (
                    hub_rank(a.status, live(i)),
                    std::cmp::Reverse(a.last_activity.or(a.created)),
                )
            };
            key(x, a).cmp(&key(y, b)).then_with(|| a.id.cmp(&b.id))
        });
        return out;
    }
    let by_id: HashMap<&str, usize> = agents
        .iter()
        .enumerate()
        .map(|(i, a)| (a.id.as_str(), i))
        .collect();
    let parent = |i: usize| {
        agents[i]
            .parent_id
            .as_deref()
            .and_then(|p| by_id.get(p).copied())
    };
    let order = running_first(agents, &parent);
    order
        .into_iter()
        .filter(|&i| {
            if collapsed.is_empty() {
                return true;
            }
            let mut cur = parent(i);
            let mut guard = agents.len();
            while let Some(p) = cur {
                if collapsed.contains(&agents[p].id) {
                    return false;
                }
                guard -= 1;
                if guard == 0 {
                    break;
                }
                cur = parent(p);
            }
            true
        })
        .collect()
}

/// Depth-first order of the whole forest with, at each sibling level, the subtrees that contain a
/// running agent lifted in front of the others. Without a running agent that is the snapshot's
/// own order, which is returned as it is.
fn running_first(agents: &[AgentSummary], parent: &impl Fn(usize) -> Option<usize>) -> Vec<usize> {
    let n = agents.len();
    let mut lifted = vec![false; n];
    for (i, a) in agents.iter().enumerate() {
        if a.status != AgentStatus::Running {
            continue;
        }
        // Mark the agent and its ancestors, stopping at the first one already marked.
        let mut cur = Some(i);
        let mut guard = n;
        while let Some(c) = cur {
            if lifted[c] || guard == 0 {
                break;
            }
            lifted[c] = true;
            guard -= 1;
            cur = parent(c);
        }
    }
    if !lifted.contains(&true) {
        return (0..n).collect();
    }
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut roots = Vec::new();
    for i in 0..n {
        match parent(i) {
            Some(p) if p != i => kids[p].push(i),
            _ => roots.push(i),
        }
    }
    let mut out = Vec::with_capacity(n);
    let mut seen = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let push_level = |stack: &mut Vec<usize>, level: &[usize]| {
        // Popped from the back: push the not-lifted group first, each group reversed.
        stack.extend(level.iter().rev().filter(|&&k| !lifted[k]));
        stack.extend(level.iter().rev().filter(|&&k| lifted[k]));
    };
    push_level(&mut stack, &roots);
    while let Some(i) = stack.pop() {
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        out.push(i);
        push_level(&mut stack, &kids[i]);
    }
    // A parent cycle has no root: keep such rows (in snapshot order) rather than lose them.
    out.extend((0..n).filter(|&i| !seen[i]));
    out
}

// ------------------------------------------------------------------ formatting

/// `850ms`, `12.3s`, `4m 05s`, `1h 02m`.
pub fn fmt_duration(d: Duration) -> String {
    let ms = d.as_millis();
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let secs = d.as_secs();
    match secs {
        0..=59 => format!("{:.1}s", d.as_secs_f64()),
        60..=3599 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60),
    }
}

/// Sub-cent costs keep four decimals (`$0.0091`), as omp's roster does.
pub fn fmt_agent_cost(cost: f64) -> String {
    let c = if cost.is_finite() { cost.max(0.0) } else { 0.0 };
    if c > 0.0 && c < 0.01 {
        format!("${c:.4}")
    } else {
        format!("${c:.2}")
    }
}

/// `provider/id:level` → `id` (the thinking level is shown separately).
pub fn short_model(model: &str) -> String {
    let id = model.rsplit('/').next().unwrap_or(model);
    id.split(':').next().unwrap_or(id).to_owned()
}

/// The agent's thinking level: its latest `thinking_level_change`, else the `:level` suffix of
/// its model selector.
pub fn agent_thinking(a: &AgentSummary) -> Option<&str> {
    a.thinking.as_deref().or_else(|| {
        a.model
            .as_deref()
            .and_then(|m| m.rsplit('/').next())
            .and_then(|id| id.split_once(':'))
            .map(|(_, level)| level)
            .filter(|l| !l.is_empty())
    })
}

/// Whitespace collapsed to single spaces, cut to `max` chars with an ellipsis.
pub fn one_line(text: &str, max: usize) -> String {
    let mut out = String::with_capacity(text.len().min(max + 4));
    let mut chars = 0;
    for word in text.split_whitespace() {
        let need = usize::from(!out.is_empty()) + word.chars().count();
        if chars + need > max {
            let room = max.saturating_sub(chars + usize::from(!out.is_empty()));
            if !out.is_empty() {
                out.push(' ');
            }
            out.extend(word.chars().take(room));
            out.push('…');
            return out;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        chars += need;
    }
    out
}

fn tokens_text(n: u64) -> String {
    format!("{} tok", fmt_tokens(n))
}

/// Elapsed time to show: a running agent has no final duration yet, so it is `now - created`.
pub fn live_duration(a: &AgentSummary, now: SystemTime) -> Option<Duration> {
    if a.status == AgentStatus::Running
        && let Some(created) = a.created
    {
        return now.duration_since(created).ok();
    }
    a.duration
}

/// What one metric badge counts. Each kind has its own colour, so the card reads as separate
/// facts instead of one grey run of text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricKind {
    Cost,
    Time,
    Requests,
    Tools,
    Tokens,
}

/// One formatted metric of a card: `$0.0091`, `12.3s`, `4 req`, `9 tools`, `15K tok`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metric {
    pub kind: MetricKind,
    pub text: String,
}

/// The card's metric badges in display order (the last ones are dropped first when narrow).
pub fn metrics(a: &AgentSummary, now: SystemTime) -> Vec<Metric> {
    let m = |kind, text: String| Metric { kind, text };
    let mut out = vec![m(MetricKind::Cost, fmt_agent_cost(a.cost))];
    if let Some(d) = live_duration(a, now) {
        out.push(m(MetricKind::Time, fmt_duration(d)));
    }
    out.push(m(MetricKind::Requests, format!("{} req", a.requests)));
    out.push(m(MetricKind::Tools, format!("{} tools", a.tool_calls)));
    out.push(m(MetricKind::Tokens, tokens_text(a.tokens)));
    out
}

/// Age of the last activity (falling back to creation); `"now"` when unknown.
pub fn agent_age(a: &AgentSummary, now: SystemTime) -> String {
    a.last_activity
        .or(a.created)
        .map_or_else(|| "now".to_owned(), |t| format_age(now, t))
}

// ------------------------------------------------------------------ cached view

/// How full an agent's context window is.
#[derive(Clone, Debug, PartialEq)]
pub struct CtxUse {
    /// 0 – 1.
    pub frac: f32,
    /// `Context 45K / 200K`.
    pub tip: String,
}

/// Everything one roster card shows, formatted.
#[derive(Clone, Debug, Default)]
pub struct CardView {
    pub short_model: String,
    /// omp's short thinking level (`med`, `xhigh`); empty when unknown or `off`.
    pub thinking: String,
    /// The model role the agent runs under, uppercased (`TASK`); empty when unknown.
    pub role: String,
    /// The agent that spawned it (`None`: the main session).
    pub parent: Option<String>,
    /// IRC messages the main session has not read yet (live only).
    pub unread: u32,
    /// The context window in use; `None` while the tokens or the model's window are unknown.
    pub ctx: Option<CtxUse>,
    pub metrics: Vec<Metric>,
    pub age: String,
    pub gist: String,
    /// Direct children in the snapshot.
    pub children: usize,
    /// omp's own state for this agent while the control link is up (`None`: file inference only).
    pub live: Option<LiveStatus>,
    pub doing: Doing,
}

/// `needle`'s characters appear in `hay` in order (not necessarily adjacent): omp's fuzzy filter.
pub fn fuzzy(needle: &str, hay: &str) -> bool {
    let mut it = hay.chars();
    needle.chars().all(|c| it.any(|h| h == c))
}

/// Search a lowercased token without retaining a second assignment. Skip straight to
/// candidate starts in ASCII; use Unicode lowercasing for mixed-script text and the
/// standard library's substring search for long pastes (avoid quadratic comparisons).
fn contains_lower(hay: &str, needle: &str) -> bool {
    if needle.len() > 64 || !hay.is_ascii() {
        return hay.to_lowercase().contains(needle);
    }
    let Some(&first) = needle.as_bytes().first() else {
        return true;
    };
    let Some(last) = hay.len().checked_sub(needle.len()) else {
        return false;
    };
    let bytes = hay.as_bytes();
    memchr::memchr2_iter(first, first.to_ascii_uppercase(), &bytes[..=last])
        .any(|i| bytes[i..i + needle.len()].eq_ignore_ascii_case(needle.as_bytes()))
}

/// Whether one search token (lowercase, no whitespace) hits agent `a`: a substring of its id,
/// agent name, model, gist or full task, case-insensitively, or with `fuzzy_name` its characters
/// in order through `id agent` (omp's hub filters fuzzily over id and name).
///
/// Nothing is cached per agent: a token holds no whitespace, so it can only match inside one
/// field, and lowercasing field by field equals lowercasing them joined by whitespace (Unicode's
/// context-dependent final sigma never looks across whitespace). The full task is scanned last.
pub fn agent_hit(a: &AgentRow, token: &str, fuzzy_name: bool) -> bool {
    let agent = a.agent.as_deref().unwrap_or("");
    contains_lower(&a.id, token)
        || contains_lower(agent, token)
        || a.model.as_deref().is_some_and(|m| contains_lower(m, token))
        || contains_lower(&a.task_gist, token)
        || (fuzzy_name && name_fuzzy(&a.id, agent, token))
        || contains_lower(&a.task, token)
}

/// [`fuzzy`] over lowercase `id agent`; ASCII names are lowercased on the fly.
fn name_fuzzy(id: &str, agent: &str, needle: &str) -> bool {
    if id.is_ascii() && agent.is_ascii() {
        let mut it = id
            .bytes()
            .chain(agent.bytes())
            .map(|b| char::from(b.to_ascii_lowercase()));
        return needle.chars().all(|c| it.any(|h| h == c));
    }
    fuzzy(needle, &format!("{id} {agent}").to_lowercase())
}

/// The context bar of `a`: its tokens against the window of its model (`windows`: `provider/id`
/// → tokens). `None` while either is unknown.
fn ctx_use(a: &AgentSummary, windows: &HashMap<String, u64>) -> Option<CtxUse> {
    let used = a.context_tokens.filter(|&t| t > 0)?;
    let model = a.model.as_deref()?;
    let window = windows
        .get(crate::omp_settings::split_level(model).0)
        .copied()
        .filter(|&w| w > 0)?;
    Some(CtxUse {
        frac: (used as f64 / window as f64).clamp(0.0, 1.0) as f32,
        tip: format!("Context {} / {}", fmt_tokens(used), fmt_tokens(window)),
    })
}

/// omp's aggregate over a set of agents (the hub's header subtitle): cost, time worked, requests
/// and tokens.
pub fn aggregate(agents: &[AgentSummary], now: SystemTime) -> Vec<Metric> {
    let (mut cost, mut req, mut tokens) = (0.0, 0u64, 0u64);
    let mut time = Duration::ZERO;
    let mut timed = false;
    for a in agents {
        cost += a.cost;
        req += u64::from(a.requests);
        tokens += a.tokens;
        if let Some(d) = live_duration(a, now) {
            time += d;
            timed = true;
        }
    }
    let m = |kind, text: String| Metric { kind, text };
    let mut out = vec![m(MetricKind::Cost, fmt_agent_cost(cost))];
    if timed {
        out.push(m(MetricKind::Time, fmt_duration(time)));
    }
    out.push(m(MetricKind::Requests, format!("{req} req")));
    out.push(m(MetricKind::Tokens, tokens_text(tokens)));
    out
}

/// The file-inferred snapshot with the live registry laid over it: omp knows what is running,
/// idle between turns, parked or killed, and what tool a running agent is in. Unchanged → the
/// same `Arc` (no copy); changed → a new list sharing every untouched row with `base`.
pub fn overlay(base: &Arc<AgentsSnapshot>, live: &LiveSnapshot) -> Arc<AgentsSnapshot> {
    let by_id: HashMap<&str, &LiveAgent> = live.agents.iter().map(|l| (l.id.as_str(), l)).collect();
    let mut edits: Vec<(usize, AgentStatus, Option<String>)> = Vec::new();
    for (i, a) in base.agents.iter().enumerate() {
        let Some(l) = by_id.get(a.id.as_str()) else {
            continue;
        };
        let (status, current) = match l.status {
            LiveStatus::Running => (
                AgentStatus::Running,
                l.activity.clone().or_else(|| a.current.clone()),
            ),
            LiveStatus::Aborted => (AgentStatus::Aborted, a.current.clone()),
            // Between turns: the file may still look "running" (or "aborted", after a revive)
            // until its last entry settles; the agent is waiting for input, not working.
            LiveStatus::Idle => (
                if matches!(a.status, AgentStatus::Running | AgentStatus::Aborted) {
                    AgentStatus::Done
                } else {
                    a.status
                },
                a.current.clone(),
            ),
            // Parked agents keep whatever the files say.
            LiveStatus::Parked => (
                if a.status == AgentStatus::Running {
                    AgentStatus::Done
                } else {
                    a.status
                },
                a.current.clone(),
            ),
        };
        if status != a.status || current != a.current {
            edits.push((i, status, current));
        }
    }
    if edits.is_empty() {
        return Arc::clone(base);
    }
    let mut agents = Vec::clone(&base.agents);
    for (i, status, current) in edits {
        let row = Arc::make_mut(&mut agents[i]);
        row.status = status;
        row.current_intent &= row.current == current;
        row.current = current;
    }
    Arc::new(AgentsSnapshot {
        session: base.session.clone(),
        agents: Arc::new(agents),
    })
}

/// Roster + header totals for the current snapshot.
#[derive(Default)]
pub struct AgentsView {
    /// File-inferred snapshot (identity decides rebuilds).
    base: Option<Arc<AgentsSnapshot>>,
    live: Option<Arc<LiveSnapshot>>,
    /// `base` with the live overlay: what the UI shows.
    snap: Option<Arc<AgentsSnapshot>>,
    /// Refresh granule last applied: seconds while an agent runs (live durations), else
    /// [`AGE_BUCKET_SECS`] buckets.
    bucket: Option<u64>,
    age_bucket: Option<u64>,
    /// Bumps whenever the shown snapshot (not just ages) changed.
    pub version: u64,
    /// Bumps only when the file-inferred snapshot changed (text layouts depend on it, not on the
    /// live overlay).
    pub base_version: u64,
    /// Bumps on every refresh (snapshot, age or running duration).
    pub tick: u64,
    pub cards: Vec<CardView>,
    /// Context window (tokens) per `provider/id`, from omp's model catalogue; refreshed by
    /// [`AgentsView::set_windows`].
    windows: HashMap<String, u64>,
    windows_gen: Option<u64>,
    windows_dirty: bool,
    /// [`AgentMeta`] per agent, same order as the snapshot: what the chat view borrows to
    /// enrich rows omp's TSP leaves bare. Rebuilt with the cards (not per frame).
    metas: Vec<crate::chat_view::AgentMeta>,
    pub counts: Counts,
    /// `$1.23 · 4.2M tok · 120 req · 340 tools`.
    pub totals: String,
    /// [`aggregate`] of every agent, refreshed with the cards and every second while one runs.
    pub aggregate: Vec<Metric>,
}

impl AgentsView {
    /// Context windows of omp's model catalogue (`provider/id` → tokens), for the context bars.
    /// `generation` identifies the catalogue: `build` only runs when it moved.
    pub fn set_windows(&mut self, generation: u64, build: impl FnOnce() -> HashMap<String, u64>) {
        if self.windows_gen != Some(generation) {
            self.windows = build();
            self.windows_gen = Some(generation);
            self.windows_dirty = true;
        }
    }

    pub fn agents(&self) -> &[AgentSummary] {
        self.snap.as_ref().map_or(&[], |s| s.agents.as_slice())
    }

    /// Agents per [`Show::EACH`].
    pub fn shown_counts(&self) -> [usize; 5] {
        Show::EACH.map(|show| match show {
            Show::All => self.cards.len(),
            show => self.cards.iter().filter(|c| c.doing.show() == show).count(),
        })
    }

    /// The agents `show` admits and every word of `query` matches: the running ones first,
    /// otherwise in snapshot order.
    pub fn listed(&self, show: Show, query: &str) -> Vec<usize> {
        let query = query.to_lowercase();
        let agents = self.agents();
        let mut rows: Vec<usize> = (0..agents.len().min(self.cards.len()))
            .filter(|&i| show == Show::All || self.cards[i].doing.show() == show)
            .filter(|&i| {
                query
                    .split_whitespace()
                    .all(|token| agent_hit(&agents[i], token, true))
            })
            .collect();
        rows.sort_by_key(|&i| agents[i].status != AgentStatus::Running);
        rows
    }

    /// The chat view's per-frame borrow: identity + model per subagent id.
    pub fn metas(&self) -> &[crate::chat_view::AgentMeta] {
        &self.metas
    }

    /// Rebuild when the snapshot or the live overlay (by identity or content) changed, ages when
    /// their bucket did, and the metrics of running agents once per second. True when anything did.
    pub fn update(
        &mut self,
        base: Option<&Arc<AgentsSnapshot>>,
        live: Option<&Arc<LiveSnapshot>>,
        now: SystemTime,
    ) -> bool {
        let secs = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let age_bucket = secs / AGE_BUCKET_SECS;
        let bucket = if self.counts.running > 0 {
            secs
        } else {
            age_bucket
        };
        let base_same = match (&self.base, base) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let live_same = match (&self.live, live) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || **a == **b,
            (None, None) => true,
            _ => false,
        };
        let same = base_same && live_same && !self.windows_dirty;
        if same && self.bucket == Some(bucket) {
            return false;
        }
        let rebuilt = !same;
        if rebuilt {
            if !base_same {
                self.base = base.cloned();
                self.base_version += 1;
            }
            if !live_same {
                self.live = live.cloned();
            }
            self.snap = match (&self.base, &self.live) {
                (Some(b), Some(l)) => Some(overlay(b, l)),
                (b, _) => b.clone(),
            };
            self.version += 1;
            self.windows_dirty = false;
            self.rebuild_all(now);
        }
        if let Some(s) = &self.snap {
            let ages = rebuilt || self.age_bucket != Some(age_bucket);
            for (card, a) in self.cards.iter_mut().zip(s.agents.iter()) {
                if ages {
                    card.age = agent_age(a, now);
                }
                if !rebuilt && a.status == AgentStatus::Running {
                    card.metrics = metrics(a, now);
                }
            }
            if rebuilt || self.counts.running > 0 {
                self.aggregate = aggregate(&s.agents, now);
            }
        }
        self.age_bucket = Some(age_bucket);
        self.bucket = Some(bucket);
        self.tick += 1;
        true
    }

    fn rebuild_all(&mut self, now: SystemTime) {
        let Some(snap) = self.snap.clone() else {
            self.cards.clear();
            self.metas.clear();
            self.counts = Counts::default();
            self.totals.clear();
            self.aggregate.clear();
            return;
        };
        let agents = snap.agents.as_slice();
        // All children of an agent, and those that run.
        let mut children: HashMap<&str, (usize, usize)> = HashMap::new();
        for a in agents {
            if let Some(p) = a.parent_id.as_deref() {
                let (all, running) = children.entry(p).or_default();
                *all += 1;
                *running += usize::from(a.status == AgentStatus::Running);
            }
        }
        let live: HashMap<&str, &LiveAgent> = self
            .live
            .as_ref()
            .map(|l| l.agents.iter().map(|a| (a.id.as_str(), a)).collect())
            .unwrap_or_default();
        self.cards = agents
            .iter()
            .map(|a| {
                let l = live.get(a.id.as_str());
                let (children, running) = children.get(a.id.as_str()).copied().unwrap_or_default();
                CardView {
                    short_model: a.model.as_deref().map(short_model).unwrap_or_default(),
                    thinking: agent_thinking(a)
                        .filter(|t| *t != "off")
                        .map(|t| thinking_short(t).to_owned())
                        .unwrap_or_default(),
                    role: a
                        .model_role
                        .as_deref()
                        .map(str::to_uppercase)
                        .unwrap_or_default(),
                    parent: a.parent_id.clone(),
                    unread: l.and_then(|l| l.unread).unwrap_or(0),
                    ctx: ctx_use(a, &self.windows),
                    metrics: metrics(a, now),
                    age: String::new(),
                    gist: one_line(&a.task_gist, GIST_CHARS),
                    children,
                    live: l.map(|l| l.status),
                    doing: Doing::of(a, l.map(|l| l.status), running),
                }
            })
            .collect();
        self.metas = agents.iter().map(crate::chat_view::AgentMeta::of).collect();
        self.counts = Counts::of(agents, |i| {
            self.cards
                .get(i)
                .is_some_and(|c| c.live == Some(LiveStatus::Parked))
        });
        let (mut cost, mut tokens, mut req, mut tools) = (0.0, 0u64, 0u64, 0u64);
        for a in agents {
            cost += a.cost;
            tokens += a.tokens;
            req += u64::from(a.requests);
            tools += u64::from(a.tool_calls);
        }
        self.totals = format!(
            "{} · {} · {req} req · {tools} tools",
            fmt_agent_cost(cost),
            tokens_text(tokens)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::agents::AgentRow;
    use std::path::PathBuf;

    fn agent(id: &str, parent: Option<&str>, status: AgentStatus, secs: u64) -> AgentSummary {
        Arc::new(AgentRow {
            id: id.to_owned(),
            parent_id: parent.map(str::to_owned),
            depth: 0,
            path: PathBuf::from(format!("/x/{id}.jsonl")),
            advisor: false,
            agent: Some("task".to_owned()),
            model: Some("anthropic/claude-sonnet-5-5:medium".to_owned()),
            model_role: None,
            thinking: None,
            task_gist: format!("do {id}"),
            task: Arc::from(""),
            status,
            error: None,
            current: None,
            current_intent: false,
            waiting: false,
            turn_over: false,
            created: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)),
            last_activity: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)),
            duration: None,
            requests: 1,
            tool_calls: 2,
            tokens: 1500,
            cost: 0.0091,
            context_tokens: None,
            output_path: None,
        })
    }

    fn fixture() -> (Vec<AgentSummary>, Vec<String>) {
        // Snapshot order: parent before child, newest first among siblings.
        let agents = vec![
            agent("Beta", None, AgentStatus::Running, 30),
            agent("Beta.Leaf", Some("Beta"), AgentStatus::Failed, 31),
            agent("Alpha", None, AgentStatus::Done, 20),
            agent("Alpha.Kid", Some("Alpha"), AgentStatus::Done, 21),
            agent(
                "Alpha.Kid.Deep",
                Some("Alpha.Kid"),
                AgentStatus::Aborted,
                22,
            ),
        ];
        let search = agents
            .iter()
            .map(|a| format!("{} task {}", a.id, a.task_gist).to_lowercase())
            .collect();
        (agents, search)
    }

    fn ids(agents: &[AgentSummary], idx: &[usize]) -> Vec<String> {
        idx.iter().map(|&i| agents[i].id.clone()).collect()
    }

    #[test]
    fn tree_keeps_snapshot_order_and_honours_collapse() {
        let (a, _) = fixture();
        let all = visible(&a, |_| None, true, &HashSet::new());
        assert_eq!(
            ids(&a, &all),
            ["Beta", "Beta.Leaf", "Alpha", "Alpha.Kid", "Alpha.Kid.Deep"]
        );
        let collapsed: HashSet<String> = ["Alpha".to_owned()].into();
        let v = visible(&a, |_| None, true, &collapsed);
        assert_eq!(ids(&a, &v), ["Beta", "Beta.Leaf", "Alpha"]);
    }

    #[test]
    fn tree_hides_collapsed_subtrees_only() {
        let (a, _) = fixture();
        let collapsed: HashSet<String> = ["Alpha.Kid".to_owned()].into();
        let v = visible(&a, |_| None, true, &collapsed);
        assert_eq!(ids(&a, &v), ["Beta", "Beta.Leaf", "Alpha", "Alpha.Kid"]);
    }

    /// Two roots with a running descendant among quiet ones.
    fn mixed() -> Vec<AgentSummary> {
        use AgentStatus::{Done, Failed, Running};
        vec![
            agent("A", None, Done, 10),
            agent("A1", Some("A"), Done, 11),
            agent("A2", Some("A"), Running, 12),
            agent("B", None, Done, 20),
            agent("B1", Some("B"), Failed, 21),
            agent("C", None, Running, 30),
            agent("C1", Some("C"), Done, 31),
            agent("D", None, Done, 40),
        ]
    }

    #[test]
    fn a_running_child_lifts_its_whole_parent_subtree() {
        let a = mixed();
        let v = visible(&a, |_| None, true, &HashSet::new());
        // A (holds A2) and C (runs) lead; inside A the running A2 precedes its quiet sibling;
        // B and D keep their relative order behind them, each parent still before its child.
        assert_eq!(ids(&a, &v), ["A", "A2", "A1", "C", "C1", "B", "B1", "D"]);
    }

    #[test]
    fn without_a_running_agent_tree_order_is_the_snapshot_order() {
        let mut a = mixed();
        for x in &mut a {
            Arc::make_mut(x).status = AgentStatus::Done;
        }
        let v = visible(&a, |_| None, true, &HashSet::new());
        assert_eq!(v, (0..a.len()).collect::<Vec<_>>());
    }

    #[test]
    fn a_collapsed_subtree_stays_hidden_but_keeps_its_lifted_place() {
        let a = mixed();
        let collapsed: HashSet<String> = ["A".to_owned()].into();
        let v = visible(&a, |_| None, true, &collapsed);
        assert_eq!(ids(&a, &v), ["A", "C", "C1", "B", "B1", "D"]);
        let collapsed: HashSet<String> = ["C".to_owned(), "B".to_owned()].into();
        let v = visible(&a, |_| None, true, &collapsed);
        assert_eq!(ids(&a, &v), ["A", "A2", "A1", "C", "B", "D"]);
    }

    #[test]
    fn deep_running_agents_lift_every_ancestor_level() {
        use AgentStatus::{Done, Running};
        let a = vec![
            agent("P", None, Done, 1),
            agent("Q", None, Done, 2),
            agent("Q.x", Some("Q"), Done, 3),
            agent("Q.y", Some("Q"), Done, 4),
            agent("Q.y.deep", Some("Q.y"), Running, 5),
        ];
        let v = visible(&a, |_| None, true, &HashSet::new());
        assert_eq!(ids(&a, &v), ["Q", "Q.y", "Q.y.deep", "Q.x", "P"]);
    }

    #[test]
    fn a_status_change_rebuilds_the_view_so_the_order_is_recomputed() {
        let base = Arc::new(AgentsSnapshot {
            agents: Arc::new(
                mixed()
                    .into_iter()
                    .map(|mut x| {
                        Arc::make_mut(&mut x).status = AgentStatus::Done;
                        x
                    })
                    .collect(),
            ),
            ..AgentsSnapshot::default()
        });
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
        let mut view = AgentsView::default();
        view.update(Some(&base), None, now);
        let quiet = view.version;
        let first = visible(view.agents(), |_| None, true, &HashSet::new());
        assert_eq!(first, (0..8).collect::<Vec<_>>());
        // omp reports D running: the version moves (what the rows' cache keys on) and D leads.
        let live = live_of(vec![live_agent("D", LiveStatus::Running, None)]);
        view.update(Some(&base), Some(&live), now);
        assert_ne!(view.version, quiet);
        let lifted = visible(view.agents(), |_| None, true, &HashSet::new());
        assert_eq!(ids(view.agents(), &lifted)[0], "D");
    }

    #[test]
    fn flat_follows_omps_hub_order() {
        let (mut a, _) = fixture();
        // Aborted sinks below everything that merely stopped, whatever its recency.
        let v = visible(&a, |_| None, false, &HashSet::new());
        assert_eq!(
            ids(&a, &v),
            ["Beta", "Beta.Leaf", "Alpha.Kid", "Alpha", "Alpha.Kid.Deep"]
        );
        // Idle (omp says it waits for input) sits between running and parked: Alpha is idle, so
        // it leads the quiet ones although Beta.Leaf is the more recent.
        let live = |i: usize| (a[i].id == "Alpha").then_some(LiveStatus::Idle);
        let v = visible(&a, live, false, &HashSet::new());
        assert_eq!(
            ids(&a, &v),
            ["Beta", "Alpha", "Beta.Leaf", "Alpha.Kid", "Alpha.Kid.Deep"]
        );
        // Equal status and activity: by id.
        for x in &mut a {
            let x = Arc::make_mut(x);
            x.status = AgentStatus::Done;
            x.last_activity = None;
            x.created = None;
        }
        let v = visible(&a, |_| None, false, &HashSet::new());
        assert_eq!(
            ids(&a, &v),
            ["Alpha", "Alpha.Kid", "Alpha.Kid.Deep", "Beta", "Beta.Leaf"]
        );
        // Collapsing does not apply to the flat list.
        let collapsed: HashSet<String> = ["Alpha".to_owned()].into();
        assert_eq!(visible(&a, |_| None, false, &collapsed).len(), 5);
    }

    #[test]
    fn fuzzy_matches_characters_in_order() {
        assert!(fuzzy("ab34", "ab34.tworowsresearch task"));
        assert!(fuzzy("trr", "ab34.tworowsresearch task"));
        assert!(fuzzy("", "anything"));
        assert!(!fuzzy("rt", "tr"));
        assert!(!fuzzy("xyz", "ab34.tworowsresearch task"));
    }

    #[test]
    fn the_context_bar_needs_tokens_and_the_models_window() {
        let mut a = agent("X", None, AgentStatus::Done, 1);
        let row = Arc::make_mut(&mut a);
        row.model = Some("anthropic/claude-x:high".to_owned());
        row.context_tokens = Some(50_000);
        let windows: HashMap<String, u64> = [("anthropic/claude-x".to_owned(), 200_000)].into();
        let c = ctx_use(&a, &windows).expect("window known");
        assert_eq!(c.tip, "Context 50K / 200K");
        assert!((c.frac - 0.25).abs() < 1e-6);
        // The window unknown, the tokens unknown, or over the window (clamped).
        assert_eq!(ctx_use(&a, &HashMap::new()), None);
        Arc::make_mut(&mut a).context_tokens = None;
        assert_eq!(ctx_use(&a, &windows), None);
        Arc::make_mut(&mut a).context_tokens = Some(900_000);
        assert_eq!(ctx_use(&a, &windows).map(|c| c.frac), Some(1.0));
    }

    #[test]
    fn a_new_catalogue_rebuilds_the_cards_once() {
        let mut a = agent("X", None, AgentStatus::Done, 1);
        let row = Arc::make_mut(&mut a);
        row.model = Some("anthropic/claude-x".to_owned());
        row.context_tokens = Some(1000);
        let snap = Arc::new(AgentsSnapshot {
            agents: Arc::new(vec![a]),
            ..AgentsSnapshot::default()
        });
        let mut v = AgentsView::default();
        let t = SystemTime::UNIX_EPOCH;
        v.update(Some(&snap), None, t);
        assert!(v.cards[0].ctx.is_none());
        v.set_windows(1, || [("anthropic/claude-x".to_owned(), 4000)].into());
        assert!(v.update(Some(&snap), None, t));
        assert_eq!(v.cards[0].ctx.as_ref().map(|c| c.frac), Some(0.25));
        // The same generation does not even ask for the windows again.
        v.set_windows(1, || unreachable!("generation unchanged"));
        let version = v.version;
        v.update(Some(&snap), None, t);
        assert_eq!(v.version, version);
    }

    #[test]
    fn the_aggregate_sums_cost_time_requests_and_tokens() {
        let mut a = agent("A", None, AgentStatus::Done, 1);
        let mut b = agent("B", None, AgentStatus::Done, 2);
        let (a_row, b_row) = (Arc::make_mut(&mut a), Arc::make_mut(&mut b));
        (a_row.cost, a_row.requests, a_row.tokens, a_row.duration) =
            (0.5, 3, 1000, Some(Duration::from_secs(30)));
        (b_row.cost, b_row.requests, b_row.tokens, b_row.duration) =
            (0.25, 4, 500, Some(Duration::from_secs(45)));
        let text: Vec<String> = aggregate(&[a, b], SystemTime::UNIX_EPOCH)
            .into_iter()
            .map(|m| m.text)
            .collect();
        assert_eq!(text, ["$0.75", "1m 15s", "7 req", "1.5K tok"]);
    }
    #[test]
    fn parked_agents_form_their_own_bucket() {
        let (a, _) = fixture();
        // The two done agents: only the first is parked by omp.
        let done: Vec<usize> = (0..a.len())
            .filter(|&i| a[i].status == AgentStatus::Done)
            .collect();
        let parked = |i: usize| i == done[0];
        let c = Counts::of(&a, parked);
        assert_eq!((c.done, c.parked), (1, 1));
        assert_eq!(c.total(), a.len());
    }

    #[test]
    fn counts_and_totals() {
        let (a, _) = fixture();
        let c = Counts::of(&a, |_| false);
        assert_eq!((c.running, c.done, c.failed, c.aborted), (1, 2, 1, 1));
        assert_eq!(c.total(), 5);
        let snap = Arc::new(AgentsSnapshot {
            session: PathBuf::from("/x.jsonl"),
            agents: Arc::new(a),
        });
        let mut v = AgentsView::default();
        assert!(v.update(Some(&snap), None, SystemTime::UNIX_EPOCH));
        assert_eq!(v.totals, "$0.05 · 7.5K tok · 5 req · 10 tools");
        assert_eq!(v.cards[2].children, 1);
        assert!(!v.update(Some(&snap), None, SystemTime::UNIX_EPOCH));
        assert_eq!(v.version, 1);
    }

    #[test]
    fn duration_cost_and_text_formatting() {
        assert_eq!(fmt_duration(Duration::from_millis(850)), "850ms");
        assert_eq!(fmt_duration(Duration::from_millis(12_340)), "12.3s");
        assert_eq!(fmt_duration(Duration::from_secs(245)), "4m 05s");
        assert_eq!(fmt_duration(Duration::from_secs(3720)), "1h 02m");
        assert_eq!(fmt_agent_cost(0.0091), "$0.0091");
        assert_eq!(fmt_agent_cost(0.0), "$0.00");
        assert_eq!(fmt_agent_cost(1.234), "$1.23");
        assert_eq!(
            short_model("anthropic/claude-sonnet-5-5:medium"),
            "claude-sonnet-5-5"
        );
        assert_eq!(one_line("a\n\n  b   c", 20), "a b c");
        assert_eq!(one_line("alpha beta gamma", 8), "alpha be…");
        let a = agent("X", None, AgentStatus::Done, 1);
        let texts = |a: &AgentSummary, now| -> Vec<String> {
            metrics(a, now).into_iter().map(|m| m.text).collect()
        };
        assert_eq!(
            texts(&a, SystemTime::UNIX_EPOCH),
            ["$0.0091", "1 req", "2 tools", "1.5K tok"]
        );
        let kinds: Vec<MetricKind> = metrics(&a, SystemTime::UNIX_EPOCH)
            .iter()
            .map(|m| m.kind)
            .collect();
        assert_eq!(
            kinds,
            [
                MetricKind::Cost,
                MetricKind::Requests,
                MetricKind::Tools,
                MetricKind::Tokens
            ]
        );
    }

    #[test]
    fn running_agents_show_elapsed_time_others_their_recorded_duration() {
        let mut a = agent("X", None, AgentStatus::Running, 100);
        Arc::make_mut(&mut a).duration = Some(Duration::from_secs(1));
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(165);
        assert_eq!(live_duration(&a, now), Some(Duration::from_secs(65)));
        assert!(metrics(&a, now).iter().any(|m| m.text == "1m 05s"));
        Arc::make_mut(&mut a).status = AgentStatus::Done;
        assert_eq!(live_duration(&a, now), Some(Duration::from_secs(1)));
    }

    #[test]
    fn view_refreshes_running_metrics_every_second_and_idle_views_do_not() {
        let mk = |status| {
            Arc::new(AgentsSnapshot {
                agents: Arc::new(vec![agent("X", None, status, 100)]),
                ..AgentsSnapshot::default()
            })
        };
        let t = |s| SystemTime::UNIX_EPOCH + Duration::from_secs(s);
        let running = mk(AgentStatus::Running);
        let mut v = AgentsView::default();
        assert!(v.update(Some(&running), None, t(160)));
        assert!(
            v.update(Some(&running), None, t(161)),
            "running view ticks per second"
        );
        assert!(v.cards[0].metrics.iter().any(|m| m.text == "1m 01s"));
        let done = mk(AgentStatus::Done);
        let mut idle = AgentsView::default();
        assert!(idle.update(Some(&done), None, t(160)));
        assert!(
            !idle.update(Some(&done), None, t(161)),
            "idle view only per age bucket"
        );
    }

    #[test]
    fn search_hits_model_and_full_task_text() {
        let mut a = agent("X", None, AgentStatus::Done, 1);
        let filler = "lorem ipsum ".repeat(5000);
        Arc::make_mut(&mut a).task = Arc::from(format!("{filler}Refactor the Frobnicator module"));
        assert!(agent_hit(&a, "frobnicator", false), "deep in the full task");
        assert!(agent_hit(&a, "sonnet", false), "model");
        assert!(agent_hit(&a, "x", false), "id");
        assert!(agent_hit(&a, "do", false), "gist");
        assert!(!agent_hit(&a, "frobnicators", false));
        assert!(!agent_hit(&a, "modulex", false));
    }

    #[test]
    fn unicode_task_text_matches_like_lowercasing_the_whole_text() {
        let mut a = agent("X", None, AgentStatus::Done, 1);
        Arc::make_mut(&mut a).task = Arc::from("Πήγαινε στην ΟΔΟΣ Straße, \u{212A}elvin ÉCOLE");
        // Tokens as the dashboard's search box makes them.
        let hit = |q: &str| {
            q.split_whitespace()
                .map(str::to_lowercase)
                .all(|t| agent_hit(&a, &t, false))
        };
        assert!(hit("ΟΔΟΣ"), "final sigma, upper-case query");
        assert!(hit("οδος"), "final sigma, lower-case query");
        assert!(hit("straße"));
        assert!(hit("kelvin"), "Kelvin sign lowercases to ASCII k");
        assert!(hit("école"));
        assert!(hit("πήγαινε στην"), "every token");
        assert!(!hit("strasse"), "no case folding beyond lowercase");
        assert!(!hit("οδοσ"), "a word-final sigma stays final");
        // ASCII text never matches a non-ASCII token.
        let mut b = agent("Y", None, AgentStatus::Done, 1);
        Arc::make_mut(&mut b).task = Arc::from("plain ascii text");
        assert!(!agent_hit(&b, "ascìi", false));
    }

    #[test]
    fn fuzzy_name_spans_id_and_agent_including_non_ascii() {
        let a = agent("Scout-3", None, AgentStatus::Done, 1);
        assert!(agent_hit(&a, "sc3", true));
        assert!(agent_hit(&a, "stk", true), "id into agent name");
        assert!(!agent_hit(&a, "sc3", false), "fuzzy only when asked");
        let mut b = agent("Ärger", None, AgentStatus::Done, 1);
        Arc::make_mut(&mut b).agent = Some("Ölsucher".to_owned());
        assert!(agent_hit(&b, "ärö", true));
        assert!(!agent_hit(&b, "öä", true));
    }

    fn live_agent(id: &str, status: LiveStatus, activity: Option<&str>) -> LiveAgent {
        LiveAgent {
            id: id.to_owned(),
            name: "task".to_owned(),
            parent: None,
            status,
            activity: activity.map(str::to_owned),
            live: status != LiveStatus::Parked,
            streaming: None,
            session_file: None,
            model: None,
            unread: None,
        }
    }

    fn live_of(agents: Vec<LiveAgent>) -> Arc<LiveSnapshot> {
        Arc::new(LiveSnapshot {
            agents,
            ..LiveSnapshot::default()
        })
    }

    #[test]
    fn live_state_overrides_file_inference_for_matching_ids_only() {
        let (agents, _) = fixture();
        let base = Arc::new(AgentsSnapshot {
            agents: Arc::new(agents),
            ..AgentsSnapshot::default()
        });
        let live = live_of(vec![
            // Beta ran per the file and still runs; the tool name comes from omp.
            live_agent("Beta", LiveStatus::Running, Some("running bash")),
            // Done per the file, killed since.
            live_agent("Alpha", LiveStatus::Aborted, None),
            live_agent("Alpha.Kid", LiveStatus::Parked, None),
            live_agent("Unknown.Id", LiveStatus::Running, None),
        ]);
        let shown = overlay(&base, &live);
        let by = |id: &str| shown.agents.iter().find(|a| a.id == id).cloned();
        let beta = by("Beta").expect("Beta");
        assert_eq!(beta.status, AgentStatus::Running);
        assert_eq!(beta.current.as_deref(), Some("running bash"));
        assert_eq!(by("Alpha").expect("Alpha").status, AgentStatus::Aborted);
        // Parked keeps what the file says (it finished); the view marks it parked.
        assert_eq!(by("Alpha.Kid").expect("Kid").status, AgentStatus::Done);
        // Not in the live list: untouched.
        assert_eq!(by("Beta.Leaf").expect("Leaf").status, AgentStatus::Failed);
        assert_eq!(shown.agents.len(), base.agents.len());
        // Rows the overlay did not change are the base's own (no copy).
        for (b, s) in base.agents.iter().zip(shown.agents.iter()) {
            let edited = b.id == "Beta" || b.id == "Alpha";
            assert_eq!(Arc::ptr_eq(b, s), !edited, "{}", b.id);
        }
    }

    #[test]
    fn file_running_agent_that_omp_reports_idle_is_not_running() {
        let base = Arc::new(AgentsSnapshot {
            agents: Arc::new(vec![agent("A", None, AgentStatus::Running, 1)]),
            ..AgentsSnapshot::default()
        });
        let shown = overlay(
            &base,
            &live_of(vec![live_agent("A", LiveStatus::Idle, None)]),
        );
        assert_eq!(shown.agents[0].status, AgentStatus::Done);
    }

    #[test]
    fn revived_agent_that_is_idle_is_no_longer_shown_aborted() {
        let base = Arc::new(AgentsSnapshot {
            agents: Arc::new(vec![agent("A", None, AgentStatus::Aborted, 1)]),
            ..AgentsSnapshot::default()
        });
        let idle = overlay(
            &base,
            &live_of(vec![live_agent("A", LiveStatus::Idle, None)]),
        );
        assert_eq!(idle.agents[0].status, AgentStatus::Done);
        let parked = overlay(
            &base,
            &live_of(vec![live_agent("A", LiveStatus::Parked, None)]),
        );
        assert_eq!(parked.agents[0].status, AgentStatus::Aborted);
    }

    #[test]
    fn overlay_without_changes_shares_the_snapshot() {
        let base = Arc::new(AgentsSnapshot {
            agents: Arc::new(vec![agent("A", None, AgentStatus::Done, 1)]),
            ..AgentsSnapshot::default()
        });
        let live = live_of(vec![live_agent("A", LiveStatus::Idle, None)]);
        assert!(Arc::ptr_eq(&overlay(&base, &live), &base));
    }

    #[test]
    fn view_marks_live_agents_and_counts_the_overlaid_status() {
        let base = Arc::new(AgentsSnapshot {
            agents: Arc::new(vec![
                agent("A", None, AgentStatus::Done, 1),
                agent("B", None, AgentStatus::Done, 2),
            ]),
            ..AgentsSnapshot::default()
        });
        let mut v = AgentsView::default();
        let t = SystemTime::UNIX_EPOCH;
        v.update(Some(&base), None, t);
        assert!(v.cards.iter().all(|c| c.live.is_none()));
        assert_eq!(v.counts.running, 0);
        let live = live_of(vec![
            live_agent("A", LiveStatus::Running, None),
            live_agent("B", LiveStatus::Parked, None),
        ]);
        assert!(v.update(Some(&base), Some(&live), t));
        assert_eq!(v.cards[0].live, Some(LiveStatus::Running));
        assert_eq!(v.cards[1].live, Some(LiveStatus::Parked));
        assert_eq!(v.counts.running, 1);
        // The live link only changed what is shown: layouts keyed on the file snapshot hold.
        assert_eq!(v.base_version, 1);
        // Disconnect: back to file inference.
        assert!(v.update(Some(&base), None, t));
        assert!(v.cards.iter().all(|c| c.live.is_none()));
        assert_eq!(v.counts.running, 0);
    }

    #[test]
    fn an_agent_waiting_for_its_own_agents_is_not_counted_as_working() {
        let running = |id: &str, parent, waiting| {
            let mut a = agent(id, parent, AgentStatus::Running, 1);
            Arc::make_mut(&mut a).waiting = waiting;
            a
        };
        let base = Arc::new(AgentsSnapshot {
            agents: Arc::new(vec![
                agent("Old", None, AgentStatus::Failed, 1),
                running("Lead", None, true),
                running("Lead.One", Some("Lead"), false),
                running("Lead.Two", Some("Lead"), false),
                agent("Lead.Done", Some("Lead"), AgentStatus::Done, 1),
                running("Alone", None, true),
            ]),
            ..AgentsSnapshot::default()
        });
        let mut v = AgentsView::default();
        v.update(Some(&base), None, SystemTime::UNIX_EPOCH);
        let said: Vec<_> = v.cards.iter().map(|c| c.doing.label()).collect();
        assert_eq!(
            said,
            [
                "failed",
                "waiting on 2 agents",
                "working",
                "working",
                "done",
                "waiting"
            ]
        );
        // All, working, waiting, failed, done.
        assert_eq!(v.shown_counts(), [6, 2, 2, 1, 1]);
        assert_eq!(v.listed(Show::All, ""), [1, 2, 3, 5, 0, 4]);
        assert_eq!(v.listed(Show::Waiting, ""), [1, 5]);
        assert_eq!(v.listed(Show::Working, "LEAD two"), [3]);
        assert!(v.listed(Show::Failed, "lead").is_empty());

        // A turn that ended leaves omp waiting for the agents it started, if any still run.
        let over = |id: &str| {
            let mut a = running(id, None, false);
            Arc::make_mut(&mut a).turn_over = true;
            a
        };
        let left = Arc::new(AgentsSnapshot {
            agents: Arc::new(vec![
                over("Lead"),
                running("Lead.One", Some("Lead"), false),
                over("Alone"),
            ]),
            ..AgentsSnapshot::default()
        });
        v.update(Some(&left), None, SystemTime::UNIX_EPOCH);
        let said: Vec<_> = v.cards.iter().map(|c| c.doing.label()).collect();
        assert_eq!(said, ["waiting on 1 agent", "working", "working"]);

        // omp says it is between turns: not waiting on anybody.
        let live = live_of(vec![live_agent("Lead", LiveStatus::Idle, None)]);
        v.update(Some(&base), Some(&live), SystemTime::UNIX_EPOCH);
        assert_eq!(v.cards[1].doing.label(), "done");
    }

    #[test]
    fn identical_live_content_does_not_rebuild() {
        let base = Arc::new(AgentsSnapshot {
            agents: Arc::new(vec![agent("A", None, AgentStatus::Done, 1)]),
            ..AgentsSnapshot::default()
        });
        let mut v = AgentsView::default();
        let t = SystemTime::UNIX_EPOCH;
        v.update(
            Some(&base),
            Some(&live_of(vec![live_agent("A", LiveStatus::Idle, None)])),
            t,
        );
        let version = v.version;
        // The extension pushes a fresh (equal) snapshot every second.
        let again = live_of(vec![live_agent("A", LiveStatus::Idle, None)]);
        assert!(!v.update(Some(&base), Some(&again), t));
        assert_eq!(v.version, version);
    }
}
