//! The Orchestration tab of the agents dashboard: every session that opened sessions of its own
//! (`ompdeck_open_session` / `ompdeck_fan_out`) as a card, its children hanging off a Branch
//! Ledger rail, the card's dependency plans below them (numbered tasks joined by prerequisite
//! arrows), and above the cards the worktree finishes an OmpDeck restart cut off and a Watches
//! card listing which session watches which (`ompdeck_watch_session`). The gateway publishes it
//! all (`Topic::Orchestration`, followed only while this tab is on screen);
//! [`OrchState::set_view`] flattens it once per revision, so painting allocates little per
//! frame beyond the galleys. Clicking a row opens its details in place (no tab switch).
//!
//! The pure parts (flattening, plans, dependency lanes, reasons, totals) are at the top and
//! unit-tested.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use deck_core::ctl::Progress;
use deck_core::orchestration::Risk;
use deck_core::worktree::Worktree;
use deck_service::controller::SessionTarget;
use deck_service::gateway::protocol::{
    OrchEnd, OrchFinish, OrchInterrupted, OrchNode, OrchPlan, OrchReport, OrchTask, OrchTaskState,
    OrchWatch, OrchWorktree, OrchestrationView,
};
use deck_service::status::TabStatus;
use deck_service::statusfmt::short_model_name;

use crate::badge::Hue;
use crate::icons::{
    ICON_ACTIVITY, ICON_ARROW_LEFT_RIGHT, ICON_BAN, ICON_BRAIN, ICON_CIRCLE_ALERT,
    ICON_CIRCLE_CHECK, ICON_CIRCLE_PAUSE, ICON_CIRCLE_X, ICON_CPU, ICON_EYE, ICON_GIT_BRANCH,
    ICON_GIT_MERGE, ICON_HOURGLASS, ICON_MESSAGE_CIRCLE_QUESTION, ICON_NETWORK, ICON_PLAY,
    ICON_TRIANGLE_ALERT, ICON_WORKFLOW, Icon,
};
use crate::model_picker::ModelsCache;
use crate::progress_view;

/// Paths a risk note names before "and N more".
const RISK_NAMES: usize = 3;

// ------------------------------------------------------------------ pure parts

/// Where a node stands, for the card's counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bucket {
    Attention,
    Busy,
    Idle,
    Ended,
}

impl Bucket {
    pub fn of(n: &OrchNode) -> Bucket {
        match n.status {
            _ if !n.live => Bucket::Ended,
            TabStatus::Exited { .. } => Bucket::Ended,
            TabStatus::Attention | TabStatus::Bell => Bucket::Attention,
            TabStatus::Busy => Bucket::Busy,
            TabStatus::Idle if n.busy => Bucket::Busy,
            TabStatus::Idle => Bucket::Idle,
        }
    }

    const EACH: [Bucket; 4] = [Bucket::Attention, Bucket::Busy, Bucket::Idle, Bucket::Ended];
}

/// A folding section: survives revisions and leaving the tab.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Fold {
    Watches,
    Interrupted,
    /// A root card, by its session file.
    Card(PathBuf),
    /// A plan, by its id.
    Plan(String),
}

/// An open details panel.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Detail {
    /// A ledger row, by its session file.
    Node(PathBuf),
    /// A plan task: plan id and 1-based task number.
    Task(String, usize),
}

/// A badge laid out per frame from text built once per revision.
#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    pub icon: Icon,
    pub text: String,
    pub hue: Hue,
}

impl Chip {
    fn new(icon: Icon, text: impl Into<String>, hue: Hue) -> Chip {
        Chip {
            icon,
            text: text.into(),
            hue,
        }
    }
}

/// "1 thing" / "2 things".
fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// One node without its children, the model and thinking already short.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub handle: Option<String>,
    pub target: Option<SessionTarget>,
    pub session_path: PathBuf,
    pub title: String,
    pub cwd: PathBuf,
    pub status: TabStatus,
    pub live: bool,
    pub bucket: Bucket,
    pub model: Option<String>,
    pub thinking: Option<String>,
    pub progress: Option<Progress>,
    /// `progress_view::counts_text` and `ratio` of `progress`.
    pub progress_text: Option<String>,
    pub progress_ratio: Option<f32>,
    pub report: Option<OrchReport>,
    /// Its latest reply (bounded by the gateway), trimmed; `None` when empty.
    pub result: Option<String>,
    /// Dialogs it waits on (answered in Needs you).
    pub decisions: usize,
    /// Merge risk of its worktree; `None` when nothing overlaps and the scan was complete.
    pub risk: Option<Risk>,
    /// [`risk_note`] of `risk`.
    pub risk_note: Option<String>,
    pub worktree: Option<OrchWorktree>,
    pub finish: Option<OrchFinish>,
    /// [`finish_chip`] of `finish`.
    pub finish_chip: Option<(String, Hue)>,
    /// "fan-out <id>" of the fan-out the node belongs to.
    pub fan_out: Option<String>,
    pub cost: Option<f64>,
    /// Some session watches this one (`ompdeck_watch_session`).
    pub watched: bool,
    /// Number of the plan task this session runs, when a plan of the card started it.
    pub task: Option<usize>,
    /// The badges right of its title, built by [`Node::finalize`].
    pub chips: Vec<Chip>,
    pub detail: Detail,
}

impl Node {
    fn of(n: &OrchNode, short: &impl Fn(&str) -> String) -> Node {
        let risk = n
            .risk
            .clone()
            .filter(|r| !r.overlap.is_empty() || !r.conflicts.is_empty() || r.warning.is_some());
        Node {
            handle: n.handle.clone(),
            target: n.target.clone(),
            session_path: n.session_path.clone(),
            title: display_title(&n.title, &n.session_path),
            cwd: n.cwd.clone(),
            status: n.status,
            live: n.live,
            bucket: Bucket::of(n),
            model: n.model.as_deref().map(short),
            thinking: n.thinking.clone().filter(|t| t != "off"),
            progress_text: n.progress.as_ref().and_then(progress_view::counts_text),
            progress_ratio: n.progress.as_ref().and_then(progress_view::ratio),
            progress: n.progress.clone(),
            report: n.last_report.clone(),
            result: trimmed(n.result.as_deref()),
            decisions: n.decisions,
            risk_note: risk.as_ref().and_then(risk_note),
            risk,
            worktree: n.worktree.clone(),
            finish: n.finish.clone(),
            finish_chip: n.finish.as_ref().map(finish_chip),
            fan_out: n.fan_out.as_ref().map(|f| format!("fan-out {f}")),
            cost: n.cost,
            watched: false,
            task: None,
            chips: Vec::new(),
            detail: Detail::Node(n.session_path.clone()),
        }
    }

    /// The opener of a plan the tree does not hold (it opened nothing yet, or has gone).
    fn opener(path: &Path) -> Node {
        Node {
            handle: None,
            target: None,
            session_path: path.to_owned(),
            title: display_title("", path),
            cwd: PathBuf::new(),
            status: TabStatus::Idle,
            live: false,
            bucket: Bucket::Ended,
            model: None,
            thinking: None,
            progress: None,
            progress_text: None,
            progress_ratio: None,
            report: None,
            result: None,
            decisions: 0,
            risk: None,
            risk_note: None,
            worktree: None,
            finish: None,
            finish_chip: None,
            fan_out: None,
            cost: None,
            watched: false,
            task: None,
            chips: Vec::new(),
            detail: Detail::Node(path.to_owned()),
        }
    }

    /// "Finish worktree" applies: a live worktree child whose finish is not running. Merge risk
    /// only warns; it never gates.
    pub fn can_finish(&self) -> bool {
        self.live
            && self.worktree.is_some()
            && !matches!(
                self.finish,
                Some(OrchFinish::Queued { .. } | OrchFinish::Merging)
            )
    }

    pub fn conflicts(&self) -> usize {
        self.risk.as_ref().map_or(0, |r| r.conflicts.len())
    }

    pub fn overlaps(&self) -> usize {
        self.risk.as_ref().map_or(0, |r| r.overlap.len())
    }

    pub fn scan_warning(&self) -> Option<&str> {
        self.risk.as_ref().and_then(|r| r.warning.as_deref())
    }

    /// The ledger row shows its reply on a line of its own: a plan task of the card shows it
    /// otherwise.
    pub fn shows_reply(&self) -> bool {
        self.task.is_none() && self.result.is_some()
    }

    /// Builds the title badges; `in_plan` leaves out what the plan row already says (its
    /// number, its fan-out).
    fn finalize(&mut self, in_plan: bool) {
        let mut chips = Vec::new();
        if let Some(m) = &self.model {
            chips.push(Chip::new(ICON_CPU, m.clone(), Hue::Violet));
        }
        if let Some(t) = &self.thinking {
            chips.push(Chip::new(ICON_BRAIN, t.clone(), Hue::Rose));
        }
        if !in_plan && let Some(t) = self.task {
            chips.push(Chip::new(ICON_WORKFLOW, format!("task #{t}"), Hue::Blue));
        }
        if let Some(b) = self.worktree.as_ref().and_then(|w| w.branch.as_deref()) {
            chips.push(Chip::new(ICON_GIT_BRANCH, b, Hue::Teal));
        }
        if self.decisions > 0 {
            chips.push(Chip::new(
                ICON_MESSAGE_CIRCLE_QUESTION,
                count(self.decisions, "decision", "decisions"),
                Hue::Amber,
            ));
        }
        // Merge risk before the finish state: seen before finishing.
        let conflicts = self.conflicts();
        if conflicts > 0 {
            chips.push(Chip::new(
                ICON_TRIANGLE_ALERT,
                count(conflicts, "likely conflict", "likely conflicts"),
                Hue::Rose,
            ));
        }
        let overlaps = self.overlaps();
        if overlaps > 0 {
            chips.push(Chip::new(
                ICON_ARROW_LEFT_RIGHT,
                count(overlaps, "shared path", "shared paths"),
                Hue::Amber,
            ));
        }
        if self.scan_warning().is_some() {
            chips.push(Chip::new(ICON_CIRCLE_ALERT, "scan incomplete", Hue::Orange));
        }
        if let (Some(f), Some((text, hue))) = (&self.finish, &self.finish_chip) {
            let icon = if matches!(f, OrchFinish::Queued { .. }) {
                ICON_HOURGLASS
            } else {
                ICON_GIT_MERGE
            };
            chips.push(Chip::new(icon, text.clone(), *hue));
        }
        if !in_plan && let Some(f) = &self.fan_out {
            chips.push(Chip::new(ICON_NETWORK, f.clone(), Hue::Blue));
        }
        if self.watched {
            chips.push(Chip::new(ICON_EYE, "watched", Hue::Orange));
        }
        self.chips = chips;
    }
}

/// The text trimmed, `None` when nothing is left.
fn trimmed(s: Option<&str>) -> Option<String> {
    s.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// The first non-blank line.
fn first_line(s: &str) -> &str {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
}

/// What a risk means for finishing, one line per kind; `None` when nothing is at risk.
pub fn risk_note(r: &Risk) -> Option<String> {
    let names = |paths: &[String]| {
        let shown = paths.iter().take(RISK_NAMES).map(String::as_str);
        let mut s = shown.collect::<Vec<_>>().join(", ");
        if paths.len() > RISK_NAMES {
            s.push_str(&format!(" and {} more", paths.len() - RISK_NAMES));
        }
        s
    };
    let mut lines = Vec::new();
    if !r.conflicts.is_empty() {
        lines.push(format!(
            "{} on merge: {}",
            count(
                r.conflicts.len(),
                "path likely conflicts",
                "paths likely conflict"
            ),
            names(&r.conflicts)
        ));
    }
    if !r.overlap.is_empty() {
        lines.push(format!(
            "{} by another session too: {}",
            count(r.overlap.len(), "path changed", "paths changed"),
            names(&r.overlap)
        ));
    }
    if let Some(w) = &r.warning {
        lines.push(format!("Change scan incomplete: {w}"));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// A child row: the node, how deep it hangs, whether it is its parent's last child, whether
/// children hang below it, and for each ancestor level above its own whether that level's rail
/// continues below it.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub depth: usize,
    pub last: bool,
    pub has_children: bool,
    pub guides: Vec<bool>,
    pub node: Node,
}

/// What a task's second line says.
#[derive(Clone, Debug, PartialEq)]
pub enum TaskLine {
    /// Why it waits, is blocked or was interrupted.
    Reason(String),
    /// The first line of its result.
    Reply(String),
}

/// One task of a plan.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskRow {
    /// 1-based, as `after` names it.
    pub number: usize,
    pub title: String,
    pub state: OrchTaskState,
    pub handle: Option<String>,
    /// Prerequisites that exist in the plan (1-based, without itself and repeats).
    pub after: Vec<usize>,
    /// [`task_reason`].
    pub reason: Option<String>,
    /// Its result, else its session's latest reply.
    pub result: Option<String>,
    pub line: Option<TaskLine>,
    /// The session the task runs in, once opened.
    pub node: Option<Node>,
    /// State badge, then the session's badges.
    pub chips: Vec<Chip>,
    pub detail: Detail,
}

/// A prerequisite arrow: task indices (0-based) and the lane its vertical runs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    pub lane: usize,
}

/// One dependency plan (`ompdeck_fan_out` with `after`) of a card.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanView {
    pub id: String,
    pub fold: Fold,
    /// The opener's title when it is not the card's root (a child that fanned out itself).
    pub opener: Option<String>,
    pub tasks: Vec<TaskRow>,
    pub edges: Vec<Edge>,
    pub lanes: usize,
    /// Per-state counts, "n/m succeeded" first.
    pub summary: Vec<Chip>,
    /// Every task reached an end state.
    pub finished: bool,
    pub updated: SystemTime,
}

/// One root: the session that opened children, its whole tree's cost and decisions, its
/// children's counts and merge risks, and its plans.
#[derive(Clone, Debug, PartialEq)]
pub struct RootCard {
    pub root: Node,
    pub fold: Fold,
    pub total_cost: Option<f64>,
    /// Dialogs the whole tree waits on.
    pub decisions: usize,
    /// Children per [`Bucket::EACH`].
    pub counts: [usize; 4],
    /// Children with likely conflicts, with shared paths, with an incomplete scan.
    pub risky: [usize; 3],
    pub rows: Vec<Row>,
    pub plans: Vec<PlanView>,
}

impl RootCard {
    fn of(r: &OrchNode, short: &impl Fn(&str) -> String) -> RootCard {
        let mut rows = Vec::new();
        let mut guides = Vec::new();
        flatten(&r.children, 1, &mut guides, &mut rows, short);
        let mut counts = [0; 4];
        for row in &rows {
            let i = Bucket::EACH
                .iter()
                .position(|b| *b == row.node.bucket)
                .unwrap_or(0);
            counts[i] += 1;
        }
        RootCard {
            root: Node::of(r, short),
            fold: Fold::Card(r.session_path.clone()),
            total_cost: tree_cost(r),
            decisions: tree_decisions(r),
            counts,
            risky: [0; 3],
            rows,
            plans: Vec::new(),
        }
    }

    /// A card for a plan whose opener the tree does not hold.
    fn opener_only(path: &Path) -> RootCard {
        RootCard {
            root: Node::opener(path),
            fold: Fold::Card(path.to_owned()),
            total_cost: None,
            decisions: 0,
            counts: [0; 4],
            risky: [0; 3],
            rows: Vec::new(),
            plans: Vec::new(),
        }
    }

    fn holds(&self, path: &Path) -> bool {
        self.root.session_path == path || self.rows.iter().any(|r| r.node.session_path == path)
    }
}

/// Flattens the gateway's tree into cards (roots in the gateway's order, children depth first),
/// attaches each plan to the card holding its opener (a card of its own when none does), links
/// tasks to the sessions they run in, and marks watched nodes.
pub fn build(view: &OrchestrationView, short: &impl Fn(&str) -> String) -> Vec<RootCard> {
    let mut cards: Vec<RootCard> = view.roots.iter().map(|r| RootCard::of(r, short)).collect();
    for plan in &view.plans {
        let opener = find_node(&view.roots, &plan.opener);
        let mut pv = plan_view(plan, opener, short);
        let at = cards.iter().position(|c| c.holds(&plan.opener));
        let i = at.unwrap_or_else(|| {
            cards.push(RootCard::opener_only(&plan.opener));
            cards.len() - 1
        });
        let card = &mut cards[i];
        if card.root.session_path != plan.opener {
            pv.opener = card
                .rows
                .iter()
                .find(|r| r.node.session_path == plan.opener)
                .map(|r| r.node.title.clone());
        }
        for t in &pv.tasks {
            let Some(n) = &t.node else { continue };
            if let Some(row) = card
                .rows
                .iter_mut()
                .find(|r| r.node.session_path == n.session_path)
            {
                row.node.task = Some(t.number);
            }
        }
        card.plans.push(pv);
    }
    let watched = |p: &Path| view.watches.iter().any(|w| w.watched.session_path == p);
    for card in &mut cards {
        card.root.watched = watched(&card.root.session_path);
        card.root.finalize(false);
        for row in &mut card.rows {
            let n = &mut row.node;
            n.watched = watched(&n.session_path);
            n.finalize(false);
            card.risky[0] += usize::from(n.conflicts() > 0);
            card.risky[1] += usize::from(n.overlaps() > 0);
            card.risky[2] += usize::from(n.scan_warning().is_some());
        }
        for plan in &mut card.plans {
            for t in &mut plan.tasks {
                let (label, hue, icon) = task_look(t.state);
                t.chips = vec![Chip::new(icon, label, hue)];
                if let Some(n) = &mut t.node {
                    n.watched = watched(&n.session_path);
                    n.task = Some(t.number);
                    n.finalize(true);
                    t.chips.extend(n.chips.iter().cloned());
                }
            }
        }
    }
    cards
}

/// The node at `path` anywhere in the tree.
fn find_node<'a>(nodes: &'a [OrchNode], path: &Path) -> Option<&'a OrchNode> {
    nodes.iter().find_map(|n| {
        if n.session_path == path {
            Some(n)
        } else {
            find_node(&n.children, path)
        }
    })
}

/// A plan with its tasks linked to the opener's children (by handle), its arrows in lanes and
/// its summary.
fn plan_view(
    plan: &OrchPlan,
    opener: Option<&OrchNode>,
    short: &impl Fn(&str) -> String,
) -> PlanView {
    let n = plan.tasks.len();
    let tasks: Vec<TaskRow> = plan
        .tasks
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let node = t
                .handle
                .as_deref()
                .and_then(|h| {
                    opener?
                        .children
                        .iter()
                        .find(|c| c.handle.as_deref() == Some(h))
                })
                .map(|c| Node::of(c, short));
            let result = trimmed(t.result.as_deref())
                .or_else(|| node.as_ref().and_then(|n| n.result.clone()));
            let reason = task_reason(&plan.tasks, i);
            let line = match (&reason, &result) {
                (Some(r), _) => Some(TaskLine::Reason(r.clone())),
                (None, Some(r)) => Some(TaskLine::Reply(first_line(r).to_owned())),
                (None, None) => None,
            };
            let mut after = Vec::new();
            for &a in &t.after {
                if (1..=n).contains(&a) && a != i + 1 && !after.contains(&a) {
                    after.push(a);
                }
            }
            let title = if t.title.trim().is_empty() {
                format!("Task {}", i + 1)
            } else {
                t.title.clone()
            };
            TaskRow {
                number: i + 1,
                title,
                state: t.state,
                handle: t.handle.clone(),
                after,
                reason,
                result,
                line,
                node,
                chips: Vec::new(),
                detail: Detail::Task(plan.id.clone(), i + 1),
            }
        })
        .collect();
    let mut edges: Vec<Edge> = tasks
        .iter()
        .enumerate()
        .flat_map(|(to, t)| {
            t.after.iter().map(move |a| Edge {
                from: a - 1,
                to,
                lane: 0,
            })
        })
        .collect();
    let lanes = assign_lanes(&mut edges);
    let (summary, finished) = plan_summary(&plan.tasks);
    PlanView {
        id: plan.id.clone(),
        fold: Fold::Plan(plan.id.clone()),
        opener: None,
        tasks,
        edges,
        lanes,
        summary,
        finished,
        updated: SystemTime::UNIX_EPOCH + Duration::from_millis(plan.updated_unix_ms),
    }
}

/// Puts each arrow's vertical in the first lane free over its whole row span (an arrow ending
/// at a row and one leaving it never share a lane, which would read as one arrow passing
/// through); returns the number of lanes.
pub fn assign_lanes(edges: &mut [Edge]) -> usize {
    edges.sort_by_key(|e| (e.from.min(e.to), e.from.max(e.to)));
    let mut ends: Vec<usize> = Vec::new();
    for e in edges.iter_mut() {
        let (lo, hi) = (e.from.min(e.to), e.from.max(e.to));
        match ends.iter().position(|&end| end < lo) {
            Some(l) => {
                ends[l] = hi;
                e.lane = l;
            }
            None => {
                e.lane = ends.len();
                ends.push(hi);
            }
        }
    }
    ends.len()
}

/// A task state's label, tone and icon.
pub fn task_look(s: OrchTaskState) -> (&'static str, Hue, Icon) {
    match s {
        OrchTaskState::Waiting => ("waiting", Hue::Violet, ICON_HOURGLASS),
        OrchTaskState::Opening => ("starting", Hue::Blue, ICON_PLAY),
        OrchTaskState::Running => ("running", Hue::Blue, ICON_ACTIVITY),
        OrchTaskState::Attention => ("needs you", Hue::Amber, ICON_MESSAGE_CIRCLE_QUESTION),
        OrchTaskState::Succeeded => ("succeeded", Hue::Green, ICON_CIRCLE_CHECK),
        OrchTaskState::Failed => ("failed", Hue::Rose, ICON_CIRCLE_X),
        OrchTaskState::Blocked => ("blocked", Hue::Rose, ICON_BAN),
        OrchTaskState::Interrupted => ("interrupted", Hue::Orange, ICON_CIRCLE_PAUSE),
    }
}

/// The state is final: the task never moves on its own again.
pub fn task_finished(s: OrchTaskState) -> bool {
    matches!(
        s,
        OrchTaskState::Succeeded
            | OrchTaskState::Failed
            | OrchTaskState::Blocked
            | OrchTaskState::Interrupted
    )
}

/// Why task `i` is not running, in words: what it waits for, what blocked it, what a restart
/// did to it. `None` while it runs or once it succeeded or failed (its result says the rest).
pub fn task_reason(tasks: &[OrchTask], i: usize) -> Option<String> {
    let t = &tasks[i];
    let n = tasks.len();
    let valid = |a: usize| (1..=n).contains(&a) && a != i + 1;
    let label = |a: usize| format!("#{a} {}", task_look(tasks[a - 1].state).0);
    // What keeps it from ever starting.
    let mut problems: Vec<String> = Vec::new();
    for &a in &t.after {
        let p = if a == i + 1 {
            "it lists itself".to_owned()
        } else if !(1..=n).contains(&a) {
            format!("#{a} is not a task of this plan")
        } else {
            continue;
        };
        if !problems.contains(&p) {
            problems.push(p);
        }
    }
    if in_cycle(tasks, i) {
        problems.push("its prerequisites wait on it in a cycle".to_owned());
    }
    match t.state {
        OrchTaskState::Waiting => {
            let pending: Vec<String> = t
                .after
                .iter()
                .copied()
                .filter(|&a| valid(a) && tasks[a - 1].state != OrchTaskState::Succeeded)
                .map(label)
                .collect();
            let mut s = if pending.is_empty() {
                "Every prerequisite succeeded; starts next".to_owned()
            } else {
                format!("Waits for {}", pending.join(", "))
            };
            if !problems.is_empty() {
                s.push_str(&format!(" — never starts: {}", problems.join("; ")));
            }
            Some(s)
        }
        OrchTaskState::Blocked => {
            let mut causes: Vec<String> = t
                .after
                .iter()
                .copied()
                .filter(|&a| {
                    valid(a)
                        && matches!(
                            tasks[a - 1].state,
                            OrchTaskState::Failed
                                | OrchTaskState::Blocked
                                | OrchTaskState::Interrupted
                        )
                })
                .map(label)
                .collect();
            causes.extend(problems);
            Some(if causes.is_empty() {
                "Blocked: a prerequisite did not succeed, so it was never started".to_owned()
            } else {
                format!("Blocked by {}; it was never started", causes.join(", "))
            })
        }
        OrchTaskState::Interrupted => Some(
            "Cut off by an OmpDeck restart; never started again on its own — review it and re-run it if still needed"
                .to_owned(),
        ),
        OrchTaskState::Opening => Some("Starting its session…".to_owned()),
        OrchTaskState::Attention => Some("Waits for you: answer it in Needs you".to_owned()),
        OrchTaskState::Running | OrchTaskState::Succeeded | OrchTaskState::Failed => None,
    }
}

/// Task `i` is reachable from its own prerequisites (a self-listing is reported on its own).
fn in_cycle(tasks: &[OrchTask], i: usize) -> bool {
    let n = tasks.len();
    let mut seen = vec![false; n];
    let mut stack: Vec<usize> = tasks[i]
        .after
        .iter()
        .filter(|&&a| (1..=n).contains(&a) && a != i + 1)
        .map(|a| a - 1)
        .collect();
    while let Some(j) = stack.pop() {
        if j == i {
            return true;
        }
        if std::mem::replace(&mut seen[j], true) {
            continue;
        }
        stack.extend(
            tasks[j]
                .after
                .iter()
                .filter(|&&a| (1..=n).contains(&a))
                .map(|a| a - 1),
        );
    }
    false
}

/// "n/m succeeded" and the count of every other state present; whether all tasks ended.
fn plan_summary(tasks: &[OrchTask]) -> (Vec<Chip>, bool) {
    let of = |s: OrchTaskState| tasks.iter().filter(|t| t.state == s).count();
    let mut out = vec![Chip::new(
        ICON_CIRCLE_CHECK,
        format!("{}/{} succeeded", of(OrchTaskState::Succeeded), tasks.len()),
        Hue::Green,
    )];
    for s in [
        OrchTaskState::Attention,
        OrchTaskState::Running,
        OrchTaskState::Opening,
        OrchTaskState::Waiting,
        OrchTaskState::Failed,
        OrchTaskState::Blocked,
        OrchTaskState::Interrupted,
    ] {
        let c = of(s);
        if c > 0 {
            let (label, hue, icon) = task_look(s);
            out.push(Chip::new(icon, format!("{c} {label}"), hue));
        }
    }
    let finished = !tasks.is_empty() && tasks.iter().all(|t| task_finished(t.state));
    (out, finished)
}

/// The session's title, else its file name.
fn display_title(title: &str, session_path: &Path) -> String {
    if title.trim().is_empty() {
        session_path
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
    } else {
        title.to_owned()
    }
}

/// One end of a watch, the model and thinking already short.
#[derive(Clone, Debug, PartialEq)]
pub struct WatchEnd {
    pub target: Option<SessionTarget>,
    pub session_path: PathBuf,
    pub title: String,
    /// The short ref agents name it by.
    pub ref_: String,
    pub status: TabStatus,
    pub live: bool,
    pub model: Option<String>,
    pub thinking: Option<String>,
}

impl WatchEnd {
    fn of(e: &OrchEnd, short: &impl Fn(&str) -> String) -> WatchEnd {
        WatchEnd {
            target: e.target.clone(),
            session_path: e.session_path.clone(),
            title: display_title(&e.title, &e.session_path),
            ref_: e.ref_.clone(),
            status: e.status,
            live: e.live,
            model: e.model.as_deref().map(short),
            thinking: e.thinking.clone().filter(|t| t != "off"),
        }
    }
}

/// One watch: which session waits on which, since when and how.
#[derive(Clone, Debug, PartialEq)]
pub struct WatchRow {
    pub id: String,
    pub watcher: WatchEnd,
    pub watched: WatchEnd,
    pub since: SystemTime,
    /// The watcher goes on working; the result arrives as a message.
    pub background: bool,
    /// Waits for the watched session's next turn rather than its current one.
    pub next: bool,
}

impl WatchRow {
    fn of(w: &OrchWatch, short: &impl Fn(&str) -> String) -> WatchRow {
        WatchRow {
            id: w.id.clone(),
            watcher: WatchEnd::of(&w.watcher, short),
            watched: WatchEnd::of(&w.watched, short),
            since: SystemTime::UNIX_EPOCH + Duration::from_millis(w.since_unix_ms),
            background: w.background,
            next: w.next,
        }
    }

    /// The mode badge's text and tone.
    pub fn mode(&self) -> (&'static str, Hue) {
        if self.background {
            ("Background", Hue::Blue)
        } else {
            ("Waiting", Hue::Amber)
        }
    }
}

/// The gateway's watches in its order.
pub fn watch_rows(view: &OrchestrationView, short: &impl Fn(&str) -> String) -> Vec<WatchRow> {
    view.watches
        .iter()
        .map(|w| WatchRow::of(w, short))
        .collect()
}

fn flatten(
    children: &[OrchNode],
    depth: usize,
    guides: &mut Vec<bool>,
    rows: &mut Vec<Row>,
    short: &impl Fn(&str) -> String,
) {
    for (i, c) in children.iter().enumerate() {
        let last = i + 1 == children.len();
        rows.push(Row {
            depth,
            last,
            has_children: !c.children.is_empty(),
            guides: guides.clone(),
            node: Node::of(c, short),
        });
        if !c.children.is_empty() {
            guides.push(!last);
            flatten(&c.children, depth + 1, guides, rows, short);
            guides.pop();
        }
    }
}

/// The cost of a node and everything below it; `None` when no node reports one.
pub fn tree_cost(n: &OrchNode) -> Option<f64> {
    let below = n.children.iter().filter_map(tree_cost);
    let mut any = n.cost.is_some();
    let mut sum = n.cost.unwrap_or(0.0);
    for c in below {
        any = true;
        sum += c;
    }
    any.then_some(sum)
}

/// The dialogs a node and everything below it wait on.
pub fn tree_decisions(n: &OrchNode) -> usize {
    n.decisions + n.children.iter().map(tree_decisions).sum::<usize>()
}

/// The finish chip's text and tone.
pub fn finish_chip(f: &OrchFinish) -> (String, Hue) {
    match f {
        OrchFinish::Queued { ahead } => (format!("Queued ({ahead} ahead)"), Hue::Amber),
        OrchFinish::Merging => ("Merging".to_owned(), Hue::Blue),
        OrchFinish::Blocked { .. } => ("Blocked".to_owned(), Hue::Rose),
        OrchFinish::Done { .. } => ("Done".to_owned(), Hue::Green),
    }
}

// ------------------------------------------------------------------ state

/// What the tab remembers: the cards, watches and interrupted finishes of the last revision
/// read, and which sections are folded and which details are open.
#[derive(Default)]
pub struct OrchState {
    /// This window follows `Topic::Orchestration`.
    pub subscribed: bool,
    /// Topic revision the cards were built from (0: nothing yet).
    pub rev: u64,
    pub cards: Vec<RootCard>,
    pub watches: Vec<WatchRow>,
    /// Worktree finishes an OmpDeck restart cut off; they wait for review.
    pub interrupted: Vec<OrchInterrupted>,
}

impl OrchState {
    pub fn set_view(&mut self, rev: u64, view: &OrchestrationView, models: &ModelsCache) {
        let short = |sel: &str| {
            models.get(sel).map_or_else(
                || crate::agent_model::short_model(sel),
                |m| short_model_name(&m.name).to_owned(),
            )
        };
        self.cards = build(view, &short);
        self.watches = watch_rows(view, &short);
        self.interrupted = view.interrupted.clone();
        self.rev = rev;
    }

    /// Nothing to show: no tree, watch, plan or interrupted finish.
    pub fn is_empty(&self) -> bool {
        self.cards.is_empty() && self.watches.is_empty() && self.interrupted.is_empty()
    }

    /// The tab left the screen: drop what was read (the topic is unsubscribed by the app).
    /// What is folded or open stays for the next visit.
    pub fn clear(&mut self) {
        self.subscribed = false;
        self.rev = 0;
        self.cards.clear();
        self.watches.clear();
        self.interrupted.clear();
    }
}

/// A session the user acts on.
#[derive(Clone, Debug)]
pub struct NodeRef {
    pub target: Option<SessionTarget>,
    pub session: PathBuf,
    pub title: String,
}

/// What a card or row asked for.
#[derive(Clone, Debug)]
pub enum OrchAction {
    /// Focus its tab, or open it.
    Open(NodeRef),
    /// Open it in a pane to the right.
    OpenSplit(NodeRef),
    /// Finish (commit + merge) its worktree: the sidebar's gated path.
    Finish(PathBuf),
    /// Finish again a worktree whose finish a restart cut off, through the same gated path.
    FinishInterrupted(Worktree),
    Stop(NodeRef),
    /// Stop every live child of a card (asks first, listing them).
    StopAll(Vec<NodeRef>),
    /// End a watch; the watcher gets "Stopped by the user".
    StopWatch {
        id: String,
        /// The watched session's title, for an error toast.
        title: String,
    },
    /// Open the Needs you inbox to answer the dialogs a tree waits on.
    NeedsYou,
}

// The gateway caps orchestration replies at 2048 bytes with a UTF-8 ellipsis. An
// incomplete document may end inside a link, table, or code fence and stays literal.

#[cfg(test)]
mod tests {
    use super::*;

    fn node(title: &str, cost: Option<f64>, children: Vec<OrchNode>) -> OrchNode {
        OrchNode {
            handle: None,
            target: None,
            session_path: PathBuf::from(format!("/s/{title}.jsonl")),
            title: title.to_owned(),
            cwd: PathBuf::from("/p"),
            status: TabStatus::Idle,
            busy: false,
            live: true,
            model: Some("anthropic/claude-x".into()),
            thinking: Some("off".into()),
            progress: None,
            last_report: None,
            worktree: None,
            finish: None,
            fan_out: None,
            cost,
            opened_at_unix_ms: 0,
            result: None,
            decisions: 0,
            risk: None,
            children,
        }
    }

    fn short(s: &str) -> String {
        s.rsplit('/').next().unwrap_or(s).to_owned()
    }

    #[test]
    fn the_tree_flattens_depth_first_with_continuing_rails_and_last_marks() {
        // root ─ a ─ a1
        //      │    └ a2
        //      └ b
        let a = node(
            "a",
            None,
            vec![node("a1", None, vec![]), node("a2", None, vec![])],
        );
        let root = node("root", None, vec![a, node("b", None, vec![])]);
        let cards = build(&view(vec![root], vec![]), &short);
        let rows: Vec<(&str, usize, bool, bool, Vec<bool>)> = cards[0]
            .rows
            .iter()
            .map(|r| {
                (
                    r.node.title.as_str(),
                    r.depth,
                    r.last,
                    r.has_children,
                    r.guides.clone(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                ("a", 1, false, true, vec![]),
                ("a1", 2, false, false, vec![true]),
                ("a2", 2, true, false, vec![true]),
                ("b", 1, true, false, vec![]),
            ]
        );
        // "off" thinking is not shown; the model is shortened.
        assert_eq!(cards[0].root.thinking, None);
        assert_eq!(cards[0].root.model.as_deref(), Some("claude-x"));
    }

    #[test]
    fn totals_add_the_whole_tree_and_counts_cover_the_children_only() {
        let mut busy = node("busy", Some(0.5), vec![node("deep", Some(0.25), vec![])]);
        busy.busy = true;
        busy.decisions = 2;
        let mut gone = node("gone", None, vec![]);
        gone.live = false;
        let mut asks = node("asks", Some(1.0), vec![]);
        asks.status = TabStatus::Attention;
        asks.decisions = 1;
        let mut root = node("root", Some(2.0), vec![busy, gone, asks]);
        root.decisions = 1;
        let cards = build(&view(vec![root], vec![]), &short);
        assert_eq!(cards[0].total_cost, Some(3.75));
        // need you, working, idle (deep), ended.
        assert_eq!(cards[0].counts, [1, 1, 1, 1]);
        assert_eq!(cards[0].decisions, 4, "the root's own dialogs count too");
        assert_eq!(tree_cost(&node("x", None, vec![])), None);
    }

    #[test]
    fn a_running_or_queued_finish_cannot_be_started_again() {
        let mut n = node("w", None, vec![]);
        n.worktree = Some(OrchWorktree {
            path: "/wt".into(),
            branch: Some("b".into()),
            base: None,
        });
        let mut nn = Node::of(&n, &short);
        assert!(nn.can_finish());
        nn.finish = Some(OrchFinish::Queued { ahead: 2 });
        assert!(!nn.can_finish());
        nn.finish = Some(OrchFinish::Blocked { reason: "x".into() });
        assert!(nn.can_finish(), "a blocked finish may be retried");
        assert_eq!(
            finish_chip(&OrchFinish::Queued { ahead: 2 }).0,
            "Queued (2 ahead)"
        );
    }

    fn risk(overlap: &[&str], conflicts: &[&str], warning: Option<&str>) -> Risk {
        Risk {
            overlap: overlap.iter().map(|s| s.to_string()).collect(),
            conflicts: conflicts.iter().map(|s| s.to_string()).collect(),
            warning: warning.map(str::to_owned),
        }
    }

    #[test]
    fn merge_risk_warns_before_finish_without_gating_it() {
        let mut w = node("w", None, vec![]);
        w.worktree = Some(OrchWorktree {
            path: "/wt".into(),
            branch: Some("wt/w".into()),
            base: Some("main".into()),
        });
        w.risk = Some(risk(
            &["src/a.rs", "src/b.rs", "src/c.rs", "src/d.rs"],
            &["src/a.rs"],
            Some("git diff timed out"),
        ));
        w.finish = Some(OrchFinish::Blocked {
            reason: "dirty".into(),
        });
        let mut calm = node("calm", None, vec![]);
        calm.risk = Some(risk(&[], &[], None));
        let cards = build(
            &view(vec![node("root", None, vec![w, calm])], vec![]),
            &short,
        );
        let (w, calm) = (&cards[0].rows[0].node, &cards[0].rows[1].node);
        assert!(
            w.can_finish(),
            "risk only warns; a blocked finish may be retried"
        );
        assert_eq!(cards[0].risky, [1, 1, 1]);
        assert_eq!(calm.risk, None, "an empty, complete scan is no risk");
        let texts: Vec<&str> = w.chips.iter().map(|c| c.text.as_str()).collect();
        let at = |t: &str| texts.iter().position(|x| *x == t).unwrap();
        assert!(
            at("1 likely conflict") < at("Blocked"),
            "risk shows before the finish"
        );
        assert!(at("4 shared paths") < at("Blocked"));
        assert!(at("scan incomplete") < at("Blocked"));
        let note = w.risk_note.as_deref().unwrap();
        assert!(
            note.contains("1 path likely conflicts on merge: src/a.rs"),
            "{note}"
        );
        assert!(
            note.contains("src/a.rs, src/b.rs, src/c.rs and 1 more"),
            "{note}"
        );
        assert!(
            note.contains("Change scan incomplete: git diff timed out"),
            "{note}"
        );
    }

    fn task(title: &str, after: &[usize], state: OrchTaskState) -> OrchTask {
        OrchTask {
            title: title.to_owned(),
            handle: None,
            after: after.to_vec(),
            state,
            result: None,
        }
    }

    fn plan(id: &str, opener: &str, tasks: Vec<OrchTask>) -> OrchPlan {
        OrchPlan {
            id: id.to_owned(),
            opener: PathBuf::from(format!("/s/{opener}.jsonl")),
            tasks,
            updated_unix_ms: 5_000,
        }
    }

    #[test]
    fn lanes_never_share_a_row_span_and_multi_prerequisite_tasks_get_one_arrow_each() {
        use OrchTaskState::*;
        // 3 after 1 and 2; 4 after 3; 5 after 1.
        let p = plan(
            "p",
            "root",
            vec![
                task("api", &[], Succeeded),
                task("client", &[], Running),
                task("tests", &[1, 2, 2], Waiting),
                task("docs", &[3], Waiting),
                task("bench", &[1], Waiting),
            ],
        );
        let pv = plan_view(&p, None, &short);
        let mut arrows: Vec<(usize, usize)> = pv.edges.iter().map(|e| (e.from, e.to)).collect();
        arrows.sort();
        assert_eq!(arrows, vec![(0, 2), (0, 4), (1, 2), (2, 3)], "repeats drop");
        for (i, a) in pv.edges.iter().enumerate() {
            for b in &pv.edges[i + 1..] {
                if a.lane == b.lane {
                    let (alo, ahi) = (a.from.min(a.to), a.from.max(a.to));
                    let (blo, bhi) = (b.from.min(b.to), b.from.max(b.to));
                    assert!(ahi < blo || bhi < alo, "{a:?} and {b:?} share a lane");
                }
            }
            assert!(a.lane < pv.lanes);
        }
        assert_eq!(pv.tasks[2].after, vec![1, 2]);
    }

    #[test]
    fn reasons_name_what_a_task_waits_on_or_what_blocked_it() {
        use OrchTaskState::*;
        let tasks = vec![
            task("a", &[], Succeeded),
            task("b", &[], Failed),
            task("c", &[1, 2], Blocked),
            task("d", &[1, 3], Waiting),
            task("e", &[10, 5], Waiting),
            task("f", &[7], Waiting),
            task("g", &[6], Waiting),
            task("h", &[], Interrupted),
            task("i", &[1], Waiting),
        ];
        let r = |i: usize| task_reason(&tasks, i);
        assert_eq!(r(0), None);
        assert_eq!(r(1), None, "a failure speaks through its result");
        assert_eq!(r(2).unwrap(), "Blocked by #2 failed; it was never started");
        assert_eq!(r(3).unwrap(), "Waits for #3 blocked");
        let e = r(4).unwrap();
        assert!(e.contains("#10 is not a task of this plan"), "{e}");
        assert!(e.contains("it lists itself"), "{e}");
        assert!(r(5).unwrap().contains("cycle"));
        assert!(r(6).unwrap().contains("cycle"));
        assert!(r(7).unwrap().contains("never started again on its own"));
        assert_eq!(r(8).unwrap(), "Every prerequisite succeeded; starts next");
    }

    #[test]
    fn plans_link_tasks_to_sessions_and_show_each_reply_once() {
        use OrchTaskState::*;
        let mut a = node("a", Some(0.5), vec![]);
        a.handle = Some("h1".into());
        a.result = Some("  \nall green\nsecond line".into());
        a.decisions = 1;
        let mut loose = node("loose", None, vec![]);
        loose.result = Some("done by hand".into());
        let root = node("root", None, vec![a, loose]);
        let mut t1 = task("build", &[], Succeeded);
        t1.handle = Some("h1".into());
        let t2 = task("ship", &[1], Waiting);
        let mut v = view(vec![root], vec![]);
        v.plans = vec![plan("p1", "root", vec![t1, t2])];
        let cards = build(&v, &short);
        assert_eq!(cards.len(), 1);
        let card = &cards[0];
        let pv = &card.plans[0];
        assert_eq!(pv.opener, None, "the root's own plan");
        let linked = pv.tasks[0].node.as_ref().unwrap();
        assert_eq!(linked.model.as_deref(), Some("claude-x"));
        assert_eq!(pv.tasks[0].line, Some(TaskLine::Reply("all green".into())));
        assert_eq!(pv.tasks[1].node, None, "no session yet");
        assert_eq!(
            pv.tasks[1].line,
            Some(TaskLine::Reason(
                "Every prerequisite succeeded; starts next".into()
            ))
        );
        // The planned session's reply shows on the task, the other one on its ledger row.
        assert_eq!(card.rows[0].node.task, Some(1));
        assert!(!card.rows[0].node.shows_reply());
        assert!(card.rows[1].node.shows_reply());
        // The task's badges: state first, the session's model next, no repeated "#1".
        let chips: Vec<&str> = pv.tasks[0].chips.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(chips, vec!["succeeded", "claude-x", "1 decision"]);
        let row_chips: Vec<&str> = card.rows[0]
            .node
            .chips
            .iter()
            .map(|c| c.text.as_str())
            .collect();
        assert!(row_chips.contains(&"task #1"));
        assert_eq!(pv.summary[0].text, "1/2 succeeded");
        assert!(!pv.finished);
    }

    #[test]
    fn a_plan_without_its_opener_in_the_tree_gets_a_card_and_a_nested_opener_is_named() {
        use OrchTaskState::*;
        let mut v = view(
            vec![node("root", None, vec![node("child", None, vec![])])],
            vec![],
        );
        v.plans = vec![
            plan(
                "gone",
                "elsewhere",
                vec![task("x", &[], Failed), task("y", &[1], Blocked)],
            ),
            plan("nested", "child", vec![task("z", &[], Waiting)]),
        ];
        let cards = build(&v, &short);
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].plans[0].opener.as_deref(), Some("child"));
        let lone = &cards[1];
        assert_eq!(lone.root.title, "elsewhere");
        assert!(lone.rows.is_empty() && !lone.root.live);
        let done = &lone.plans[0];
        assert!(done.finished, "a completed plan still shows");
        let summary: Vec<&str> = done.summary.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(summary, vec!["0/2 succeeded", "1 failed", "1 blocked"]);
    }

    #[test]
    fn interrupted_finishes_alone_are_not_an_empty_tab() {
        let mut st = OrchState::default();
        assert!(st.is_empty());
        st.interrupted.push(OrchInterrupted {
            worktree: Worktree {
                path: "/repo-wt/x".into(),
                primary: "/repo".into(),
                branch: Some("wt/x".into()),
            },
            reason: "was 2nd in the finish queue".into(),
        });
        assert!(!st.is_empty());
        st.clear();
        assert!(st.is_empty());
    }

    fn view(roots: Vec<OrchNode>, watches: Vec<OrchWatch>) -> OrchestrationView {
        OrchestrationView {
            roots,
            watches,
            ..Default::default()
        }
    }

    fn end(title: &str, ref_: &str) -> OrchEnd {
        OrchEnd {
            session_path: PathBuf::from(format!("/s/{title}.jsonl")),
            title: title.to_owned(),
            target: None,
            model: Some("openai/gpt-y".into()),
            thinking: Some("off".into()),
            status: TabStatus::Busy,
            live: true,
            ref_: ref_.to_owned(),
        }
    }

    #[test]
    fn watches_become_rows_and_mark_the_watched_tree_nodes() {
        let root = node(
            "root",
            None,
            vec![node("a", None, vec![]), node("b", None, vec![])],
        );
        let watch = OrchWatch {
            id: "w1".into(),
            watcher: end("other", "1234abcd"),
            watched: end("a", "deadbeef"),
            since_unix_ms: 1_000,
            background: true,
            next: false,
        };
        let v = view(vec![root], vec![watch]);
        let cards = build(&v, &short);
        let marked: Vec<(&str, bool)> = std::iter::once(&cards[0].root)
            .chain(cards[0].rows.iter().map(|r| &r.node))
            .map(|n| (n.title.as_str(), n.watched))
            .collect();
        assert_eq!(marked, vec![("root", false), ("a", true), ("b", false)]);
        let rows = watch_rows(&v, &short);
        assert_eq!(rows.len(), 1);
        let w = &rows[0];
        assert_eq!(
            (w.watcher.title.as_str(), w.watched.ref_.as_str()),
            ("other", "deadbeef")
        );
        assert_eq!(w.watched.model.as_deref(), Some("gpt-y"));
        assert_eq!(w.watched.thinking, None, "\"off\" thinking is not shown");
        assert_eq!(w.since, SystemTime::UNIX_EPOCH + Duration::from_secs(1));
        assert_eq!(w.mode().0, "Background");
        let waiting = WatchRow {
            background: false,
            ..w.clone()
        };
        assert_eq!(waiting.mode().0, "Waiting");
    }
}
