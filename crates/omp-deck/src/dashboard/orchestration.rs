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

use std::borrow::Cow;
use std::collections::HashSet;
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
use deck_service::statusfmt::{fmt_cost, short_model_name};
use egui::text::LayoutJob;
use egui::{
    Align, Align2, Color32, CursorIcon, Frame, Id, Layout, Margin, Painter, Rect, RichText,
    ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2,
};

use super::DashAction;
use crate::badge::{Badge, Hue};
use crate::icons::{
    ICON_ACTIVITY, ICON_ARROW_LEFT_RIGHT, ICON_BAN, ICON_BRAIN, ICON_CHEVRON_DOWN,
    ICON_CHEVRON_RIGHT, ICON_CIRCLE_ALERT, ICON_CIRCLE_CHECK, ICON_CIRCLE_PAUSE, ICON_CIRCLE_STOP,
    ICON_CIRCLE_X, ICON_COLUMNS_2, ICON_CPU, ICON_EXTERNAL_LINK, ICON_EYE, ICON_EYE_OFF,
    ICON_FOLDER, ICON_GIT_BRANCH, ICON_GIT_MERGE, ICON_HOURGLASS, ICON_INFO,
    ICON_MESSAGE_CIRCLE_QUESTION, ICON_NETWORK, ICON_PLAY, ICON_TRIANGLE_ALERT, ICON_WORKFLOW,
    Icon,
};
use crate::model_picker::ModelsCache;
use crate::progress_view;
use crate::sidebar::{format_age, paint_elbow, rail_color};
use crate::tabs::paint_status;
use crate::theme::{self, Palette};
use crate::widgets::{
    DraftButton, DraftKind, Spin, empty_state, icon_button, icon_text, menu_item, paint_icon,
};

/// Height of a child row without / with its last-report line (each extra line adds
/// `REPORT_H`).
const ROW_H: f32 = 34.0;
const REPORT_H: f32 = 20.0;
/// Horizontal step per nesting level.
const INDENT: f32 = 22.0;
/// Rail position inside a level's indent.
const RAIL_DX: f32 = 9.0;
/// Width of the row hover buttons.
const BTN: f32 = 24.0;
/// Room the eye glyph between a watch's two ends takes.
const EYE_W: f32 = 30.0;
/// Height of a plan task's title line.
const TASK_H: f32 = 32.0;
/// Horizontal step between dependency lanes, and the room left of the first one.
const LANE_W: f32 = 9.0;
const LANE_PAD: f32 = 7.0;
/// Radius of a task's number disc.
const DISC_R: f32 = 10.0;
/// Paths a risk note names before "and N more".
const RISK_NAMES: usize = 3;
/// Tallest a scrolled text or path list in a details panel gets.
const DETAIL_TEXT_H: f32 = 200.0;
/// Where a details panel starts right of its row's box (clear of the row's own child rail).
const DETAIL_DX: f32 = 18.0;

/// How to ask for a plan, shown when no plan exists yet.
const PLAN_TIP: &str = "Dependencies: ask an agent to fan out ordered work, e.g. “Fan out: 1. build the API, 2. build the client, 3. write end-to-end tests after 1 and 2”. ompdeck_fan_out then gets tasks[].after = [1, 2] (1-based task numbers of the same fan-out): a task starts only once every task it lists succeeded, and is marked blocked when one of them fails.";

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

    fn label(self) -> &'static str {
        match self {
            Bucket::Attention => "need you",
            Bucket::Busy => "working",
            Bucket::Idle => "idle",
            Bucket::Ended => "ended",
        }
    }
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

    fn reference(&self) -> NodeRef {
        NodeRef {
            target: self.target.clone(),
            session: self.session_path.clone(),
            title: self.title.clone(),
        }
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

    fn reference(&self) -> NodeRef {
        NodeRef {
            target: self.target.clone(),
            session: self.session_path.clone(),
            title: self.title.clone(),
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

/// The report kind's badge tone.
fn report_hue(kind: &str) -> Hue {
    match kind {
        "done" => Hue::Green,
        "blocked" => Hue::Rose,
        "progress" => Hue::Blue,
        _ => Hue::Violet,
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
    folded: HashSet<Fold>,
    details: HashSet<Detail>,
    /// Task row centres of the plan being painted (reused every frame).
    ys: Vec<f32>,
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

    /// Some card holds a plan (the dependency tip steps aside).
    fn planned(&self) -> bool {
        self.cards.iter().any(|c| !c.plans.is_empty())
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

// ------------------------------------------------------------------ view

/// What the painting reads besides the cards.
struct Look<'a> {
    folded: &'a HashSet<Fold>,
    details: &'a HashSet<Detail>,
    now: SystemTime,
}

/// What a frame's clicks flip, applied once painting is done.
#[derive(Default)]
struct Flip {
    fold: Option<Fold>,
    detail: Option<Detail>,
}

/// Draws the tab into the current ui.
pub fn show(ui: &mut Ui, st: &mut OrchState, out: &mut Vec<DashAction>) {
    let pal = Palette::of_ui(ui);
    if st.rev == 0 {
        ui.horizontal(|ui| {
            ui.add(Spin::new(16.0, pal.accent));
            ui.label(RichText::new("Reading the session tree…").color(pal.weak));
        });
        return;
    }
    if st.is_empty() {
        let sub = format!(
            "When an agent opens sessions of its own — ompdeck_open_session for one, ompdeck_fan_out for up to 8 in parallel worktrees — they show here as a tree under the session that opened them, with their progress, replies, decisions, merge risks, finish state and cost. Sessions watching another session (ompdeck_watch_session) are listed here too.\n\n{PLAN_TIP}"
        );
        empty_state(
            ui,
            ICON_WORKFLOW,
            pal.accent,
            "No orchestrated sessions",
            &sub,
        );
        return;
    }
    let planned = st.planned();
    let mut flip = Flip::default();
    let OrchState {
        cards,
        watches,
        interrupted,
        folded,
        details,
        ys,
        ..
    } = st;
    let look = Look {
        folded,
        details,
        now: SystemTime::now(),
    };
    ScrollArea::vertical()
        .id_salt("orchestration")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            if !planned {
                plan_tip(ui);
            }
            if !interrupted.is_empty() {
                interrupted_card(ui, interrupted, &look, &mut flip, out);
            }
            if !watches.is_empty() {
                watches_card(ui, watches, &look, &mut flip, out);
            }
            for (i, card) in cards.iter().enumerate() {
                root_card(ui, i, card, &look, ys, &mut flip, out);
            }
        });
    if let Some(f) = flip.fold
        && !folded.remove(&f)
    {
        folded.insert(f);
    }
    if let Some(d) = flip.detail
        && !details.remove(&d)
    {
        details.insert(d);
    }
    // Report ages move with the clock.
    ui.ctx().request_repaint_after(Duration::from_secs(30));
}

/// How to get a dependency plan, while none exists.
fn plan_tip(ui: &mut Ui) {
    let pal = Palette::of_ui(ui);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(icon_text(ICON_INFO, 13.0, pal.accent));
        ui.add(egui::Label::new(RichText::new(PLAN_TIP).size(11.5).color(pal.weak)).wrap());
    });
}

/// The frame every card of the tab shares.
fn card_frame(ui: &Ui, stroke: Color32) -> Frame {
    let pal = Palette::of_ui(ui);
    Frame::NONE
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(theme::ui_rad(10))
        .inner_margin(Margin::symmetric(14, 12))
}

fn card_stroke(pal: &Palette) -> Color32 {
    theme::mix(pal.stroke, pal.weak, 0.35)
}

/// The chevron folding a card or section; true when clicked.
fn fold_button(ui: &mut Ui, folded: bool) -> bool {
    let (icon, tip) = if folded {
        (ICON_CHEVRON_RIGHT, "Expand")
    } else {
        (ICON_CHEVRON_DOWN, "Collapse")
    };
    icon_button(ui, icon, tip, false).clicked()
}

fn root_card(
    ui: &mut Ui,
    index: usize,
    card: &RootCard,
    look: &Look<'_>,
    ys: &mut Vec<f32>,
    flip: &mut Flip,
    out: &mut Vec<DashAction>,
) {
    let pal = Palette::of_ui(ui);
    let id = Id::unique(("orch-card", index));
    let folded = look.folded.contains(&card.fold);
    card_frame(ui, card_stroke(pal)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        let header = card_header(ui, card, folded, flip, out);
        if folded {
            return;
        }
        // The rail drops from the root's status marker.
        let rail_top = header.left_center().y + 8.0;
        ui.add_space(8.0);
        let rows_top = ui.cursor().top();
        let left = ui.max_rect().left();
        for row in &card.rows {
            child_row(ui, id, row, left, look, flip, out);
        }
        // The root's rail drops from its status marker to the first child's row, where the
        // rows carry it on.
        if !card.rows.is_empty() && rows_top > rail_top {
            ui.painter().vline(
                left + RAIL_DX,
                rail_top..=rows_top,
                Stroke::new(1.0, rail_color(pal)),
            );
        }
        for plan in &card.plans {
            ui.add_space(10.0);
            plan_section(ui, plan, left, look, ys, flip, out);
        }
    });
}

/// Title + model/thinking, project, counts, decisions, merge risks, total cost and "Stop all
/// children…".
fn card_header(
    ui: &mut Ui,
    card: &RootCard,
    folded: bool,
    flip: &mut Flip,
    out: &mut Vec<DashAction>,
) -> Rect {
    let pal = Palette::of_ui(ui);
    let root = &card.root;
    let resp = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (marker, _) = ui.allocate_exact_size(vec2(18.0, 22.0), Sense::hover());
        paint_status(ui, marker.center(), 15.0, root.status);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if fold_button(ui, folded) {
                flip.fold = Some(card.fold.clone());
            }
            let live = |r: &&Row| r.node.live;
            if DraftButton::new("Stop all children…")
                .icon(ICON_CIRCLE_STOP)
                .kind(DraftKind::Danger)
                .enabled(card.rows.iter().any(|r| r.node.live))
                .show(ui)
                .on_hover_text("Stop every running session this one opened (asks first)")
                .on_disabled_hover_text("None of its sessions is running")
                .clicked()
            {
                // Children without a live target resolve their backend through the session file.
                let nodes = card.rows.iter().filter(live).map(|r| r.node.reference());
                out.push(DashAction::Orch(OrchAction::StopAll(nodes.collect())));
            }
            if card.decisions > 0
                && DraftButton::new(&count(card.decisions, "decision", "decisions"))
                    .icon(ICON_MESSAGE_CIRCLE_QUESTION)
                    .kind(DraftKind::Primary)
                    .show(ui)
                    .on_hover_text(
                        "Sessions of this tree wait on these dialogs: answer them in Needs you",
                    )
                    .clicked()
            {
                out.push(DashAction::Orch(OrchAction::NeedsYou));
            }
            if let Some(c) = card.total_cost {
                crate::badge::show(ui, None, &fmt_cost(c), Hue::Green, 11.5)
                    .on_hover_text("Cost of this session and every session below it");
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let title = ui
                    .add(
                        egui::Label::new(
                            theme::strong(root.title.as_str())
                                .size(14.5)
                                .color(pal.text_strong),
                        )
                        .truncate()
                        .sense(Sense::click()),
                    )
                    .on_hover_text("Open this session")
                    .on_hover_cursor(CursorIcon::PointingHand);
                if title.clicked() {
                    out.push(DashAction::Orch(OrchAction::Open(root.reference())));
                }
            });
        });
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add_space(24.0);
        model_badges(ui, root);
        if root.watched {
            crate::badge::show(ui, Some(ICON_EYE), "watched", Hue::Orange, 11.0)
                .on_hover_text("Another session is watching this one");
        }
        if root.cwd.as_os_str().is_empty() {
            ui.label(
                RichText::new("not in the session tree")
                    .font(theme::label_font(11.0))
                    .color(pal.weak),
            )
            .on_hover_text("The session that made this plan opened nothing yet, or has gone");
        } else {
            ui.label(icon_text(ICON_FOLDER, 11.5, pal.weak));
            ui.label(
                RichText::new(deck_core::sessions::abbreviate_home(&root.cwd))
                    .font(theme::label_font(11.0))
                    .color(pal.weak),
            );
        }
        ui.add_space(6.0);
        for (i, b) in Bucket::EACH.iter().enumerate() {
            let n = card.counts[i];
            if n == 0 {
                continue;
            }
            let hue = match b {
                Bucket::Attention => Hue::Amber,
                Bucket::Busy => Hue::Blue,
                Bucket::Idle => Hue::Teal,
                Bucket::Ended => Hue::Violet,
            };
            crate::badge::show(ui, None, &format!("{n} {}", b.label()), hue, 10.5);
        }
        let [conflicts, overlaps, scans] = card.risky;
        if conflicts > 0 {
            crate::badge::show(
                ui,
                Some(ICON_TRIANGLE_ALERT),
                &format!("{conflicts} with likely conflicts"),
                Hue::Rose,
                10.5,
            )
            .on_hover_text(
                "Sessions whose worktree changes likely conflict on merge: check before finishing",
            );
        }
        if overlaps > 0 {
            crate::badge::show(
                ui,
                Some(ICON_ARROW_LEFT_RIGHT),
                &format!("{overlaps} sharing paths"),
                Hue::Amber,
                10.5,
            )
            .on_hover_text("Sessions whose worktrees change paths another session changes too");
        }
        if scans > 0 {
            crate::badge::show(
                ui,
                Some(ICON_CIRCLE_ALERT),
                &count(scans, "incomplete scan", "incomplete scans"),
                Hue::Orange,
                10.5,
            )
            .on_hover_text(
                "Changes of these worktrees could not be read in full: their risk may be higher",
            );
        }
    });
    resp.response.rect
}

fn model_badges(ui: &mut Ui, n: &Node) {
    if let Some(m) = &n.model {
        crate::badge::show(ui, Some(ICON_CPU), m, Hue::Violet, 11.0);
    }
    if let Some(t) = &n.thinking {
        crate::badge::show(ui, Some(ICON_BRAIN), t, Hue::Rose, 11.0);
    }
}

/// The title cut to leave the chips at least part of `[x, right]`, then the chips (clipped at
/// `right`).
#[allow(clippy::too_many_arguments)]
fn paint_title_chips(
    p: &Painter,
    pal: &Palette,
    mut x: f32,
    right: f32,
    cy: f32,
    title: &str,
    color: Color32,
    chips: &[Chip],
) {
    let p = p.with_clip_rect(Rect::from_min_max(
        pos2(x, cy - ROW_H / 2.0),
        pos2(right, cy + ROW_H / 2.0),
    ));
    let badges: Vec<Badge> = chips
        .iter()
        .map(|c| Badge::single(&p, Some(c.icon), &c.text, c.hue.color(pal), 10.5))
        .collect();
    let badges_w: f32 = badges.iter().map(|b| b.width() + 5.0).sum();
    let room = right - x;
    let mut job = LayoutJob::simple_singleline(title.to_owned(), theme::font(12.5), color);
    job.wrap.max_width = (room - 8.0 - badges_w).max(room * 0.4).max(8.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    let g = p.layout_job(job);
    let tw = g.size().x;
    p.galley(pos2(x, cy - g.size().y / 2.0), g, color);
    x += tw + 8.0;
    for b in &badges {
        b.paint_at(&p, x, cy);
        x += b.width() + 5.0;
    }
}

/// A second line: tag badge, the text's first line, the age on the right.
#[allow(clippy::too_many_arguments)]
fn paint_tagged_line(
    p: &Painter,
    pal: &Palette,
    clip: Rect,
    x0: f32,
    y: f32,
    tag: &str,
    hue: Hue,
    text: &str,
    age: Option<String>,
) {
    let pr = p.with_clip_rect(clip);
    let kind = Badge::single(&pr, None, tag, hue.color(pal), 10.0);
    kind.paint_at(&pr, x0, y);
    let mut right = clip.right();
    if let Some(age) = age {
        let g = pr.layout_no_wrap(age, theme::label_font(10.5), pal.weak);
        right -= g.size().x;
        pr.galley(pos2(right, y - g.size().y / 2.0), g, pal.weak);
        right -= 6.0;
    }
    let text_x = x0 + kind.width() + 6.0;
    let pt = pr.with_clip_rect(Rect::from_min_max(
        pos2(text_x, clip.top()),
        pos2(right, clip.bottom()),
    ));
    let g = pt.layout_no_wrap(first_line(text).to_owned(), theme::font(11.5), pal.text);
    pt.galley(pos2(text_x, y - g.size().y / 2.0), g, pal.text);
}

/// The height of a ledger row.
fn row_height(n: &Node) -> f32 {
    ROW_H
        + if n.report.is_some() { REPORT_H } else { 0.0 }
        + if n.shows_reply() { REPORT_H } else { 0.0 }
}

/// One child: rail/elbow, status marker, title + badges (model/thinking, task, branch,
/// decisions, merge risk, finish, fan-out), progress, cost; the last report and the latest
/// reply below. Hover shows the actions the context menu offers too; a click opens its
/// details below it.
fn child_row(
    ui: &mut Ui,
    card: Id,
    row: &Row,
    left: f32,
    look: &Look<'_>,
    flip: &mut Flip,
    out: &mut Vec<DashAction>,
) {
    let pal = Palette::of_ui(ui);
    let n = &row.node;
    let open = look.details.contains(&n.detail);
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, row_height(n)), Sense::click());
    let id = card.with(&n.session_path);
    let hovered = resp.hovered() || ui.rect_contains_pointer(rect);
    let rail = rail_color(pal);
    let rail_x = left + (row.depth - 1) as f32 * INDENT + RAIL_DX;
    let box_x = left + row.depth as f32 * INDENT;
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let stub_y = rect.top() + ROW_H / 2.0;
        // Ancestor rails that continue past this row.
        for (level, cont) in row.guides.iter().enumerate() {
            if *cont {
                let x = left + level as f32 * INDENT + RAIL_DX;
                p.vline(x, rect.top()..=rect.bottom(), Stroke::new(1.0, rail));
            }
        }
        if row.last {
            paint_elbow(p, rail_x, rect.top(), box_x - 2.0, stub_y, rail);
        } else {
            p.vline(rail_x, rect.top()..=rect.bottom(), Stroke::new(1.0, rail));
            p.hline(rail_x..=box_x - 2.0, stub_y, Stroke::new(1.0, rail));
        }
        if row.has_children {
            // Its own children's rail starts below its box.
            let x = box_x + RAIL_DX;
            p.vline(x, stub_y + 10.0..=rect.bottom(), Stroke::new(1.0, rail));
        }
        let body = Rect::from_min_max(
            pos2(box_x, rect.top() + 1.0),
            pos2(rect.right(), rect.bottom() - 1.0),
        );
        paint_row_box(ui, id, body, hovered || open);
        paint_status(ui, pos2(body.left() + 13.0, stub_y), 13.0, n.status);
        let p = ui.painter();
        // Right side first: cost, progress (they keep their room; the title is cut).
        let mut right = body.right() - 8.0;
        let cy = stub_y;
        if hovered {
            right = hover_buttons(ui, body, cy, n, open, flip, out);
        } else {
            if let Some(c) = n.cost {
                let b = Badge::single(p, None, &fmt_cost(c), Hue::Green.color(pal), 10.5);
                right -= b.width();
                b.paint_at(p, right, cy);
                right -= 8.0;
            }
            if let Some(text) = &n.progress_text {
                let g = p.layout_no_wrap(text.clone(), theme::label_font(10.5), pal.weak);
                right -= g.size().x;
                p.galley(pos2(right, cy - g.size().y / 2.0), g, pal.weak);
                right -= 5.0;
                let bar = Rect::from_min_size(pos2(right - 46.0, cy - 2.5), vec2(46.0, 5.0));
                progress_view::paint_mini_bar(p, pal, bar, n.progress_ratio.unwrap_or(0.0));
                right = bar.left() - 8.0;
            }
        }
        let p = ui.painter();
        let color = if n.live { pal.text_strong } else { pal.weak };
        paint_title_chips(
            p,
            pal,
            body.left() + 26.0,
            right,
            cy,
            &n.title,
            color,
            &n.chips,
        );
        // The last report, then the latest reply: badge, first line, age.
        let x0 = body.left() + 26.0;
        let clip = Rect::from_min_max(
            pos2(x0, body.top()),
            pos2(body.right() - 8.0, body.bottom()),
        );
        let mut y = rect.top() + ROW_H + REPORT_H / 2.0 - 4.0;
        if let Some(rep) = &n.report {
            let at = SystemTime::UNIX_EPOCH + Duration::from_millis(rep.at_unix_ms);
            let age = format_age(look.now, at);
            let hue = report_hue(&rep.kind);
            paint_tagged_line(p, pal, clip, x0, y, &rep.kind, hue, &rep.text, Some(age));
            y += REPORT_H;
        }
        if n.shows_reply()
            && let Some(r) = &n.result
        {
            paint_tagged_line(p, pal, clip, x0, y, "reply", Hue::Teal, r, None);
        }
    }
    // Built only while the tooltip shows.
    let resp = if let Some(rep) = &n.report {
        resp.on_hover_ui(|ui| {
            ui.label(format!("{}: {}", rep.kind, rep.text));
        })
    } else {
        resp
    };
    if resp.double_clicked() {
        out.push(DashAction::Orch(OrchAction::Open(n.reference())));
    } else if resp.clicked() {
        flip.detail = Some(n.detail.clone());
    }
    row_menu(&resp, n, open, flip, out);
    if !open {
        return;
    }
    let panel = detail_panel(ui, row.depth as f32 * INDENT + DETAIL_DX, |ui| {
        node_detail(ui, id, n, true, out);
    });
    // The rails carry on beside the panel.
    let p = ui.painter();
    let span = panel.top()..=panel.bottom();
    for (level, cont) in row.guides.iter().enumerate() {
        if *cont {
            p.vline(
                left + level as f32 * INDENT + RAIL_DX,
                span.clone(),
                Stroke::new(1.0, rail),
            );
        }
    }
    if !row.last {
        p.vline(rail_x, span.clone(), Stroke::new(1.0, rail));
    }
    if row.has_children {
        p.vline(box_x + RAIL_DX, span, Stroke::new(1.0, rail));
    }
}

/// A details panel `indent` right of the ui's left edge; returns the whole strip it took.
fn detail_panel(ui: &mut Ui, indent: f32, add: impl FnOnce(&mut Ui)) -> Rect {
    let pal = Palette::of_ui(ui);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(indent);
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            ui.add_space(3.0);
            Frame::NONE
                .fill(theme::mix(pal.surface, pal.raised, 0.6))
                .stroke(Stroke::new(1.0, theme::mix(pal.stroke, pal.accent, 0.35)))
                .corner_radius(theme::ui_rad(7))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 6.0;
                    add(ui);
                });
            ui.add_space(5.0);
        });
    })
    .response
    .rect
}

/// A key of a details grid.
fn key(ui: &mut Ui, text: &str) {
    let pal = Palette::of_ui(ui);
    ui.label(
        RichText::new(text)
            .font(theme::label_font(11.0))
            .color(pal.weak),
    );
}

/// A value of a details grid (wraps).
fn value(ui: &mut Ui, text: &str) {
    let pal = Palette::of_ui(ui);
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(pal.text_strong)).wrap());
}

/// A captioned, scrolled list of paths.
fn path_list(ui: &mut Ui, id: Id, caption: &str, icon: Icon, hue: Hue, paths: &[String]) {
    let pal = Palette::of_ui(ui);
    crate::badge::show(ui, Some(icon), caption, hue, 10.5);
    ScrollArea::vertical()
        .id_salt(id)
        .max_height(DETAIL_TEXT_H * 0.6)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for p in paths {
                ui.label(
                    RichText::new(p.as_str())
                        .monospace()
                        .size(11.5)
                        .color(pal.text),
                );
            }
        });
}

/// A captioned, scrolled block of text (a reply, a report).
fn text_block(ui: &mut Ui, id: Id, caption: &str, hue: Hue, text: &str) {
    let pal = Palette::of_ui(ui);
    crate::badge::show(ui, None, caption, hue, 10.5);
    ScrollArea::vertical()
        .id_salt(id)
        .max_height(DETAIL_TEXT_H)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(RichText::new(text).size(12.0).color(pal.text))
                    .wrap()
                    .selectable(true),
            );
        });
}

/// Everything known about a session: where it runs, its worktree and finish, its merge risk,
/// its decisions, its last report and (with `reply`) its latest reply; and what can be done.
fn node_detail(ui: &mut Ui, id: Id, n: &Node, reply: bool, out: &mut Vec<DashAction>) {
    egui::Grid::new(id.with("kv"))
        .num_columns(2)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            key(ui, "Session");
            ui.horizontal_wrapped(|ui| {
                value(ui, &n.title);
                if let Some(h) = &n.handle {
                    crate::badge::show(ui, None, h, Hue::Blue, 10.5)
                        .on_hover_text("The handle its opener's tools take");
                }
                if !n.live {
                    crate::badge::show(ui, None, "not running", Hue::Violet, 10.5);
                }
            });
            ui.end_row();
            if !n.cwd.as_os_str().is_empty() {
                key(ui, "Folder");
                value(ui, &deck_core::sessions::abbreviate_home(&n.cwd));
                ui.end_row();
            }
            key(ui, "File");
            value(ui, &deck_core::sessions::abbreviate_home(&n.session_path));
            ui.end_row();
            if let Some(w) = &n.worktree {
                key(ui, "Worktree");
                value(ui, &deck_core::sessions::abbreviate_home(&w.path));
                ui.end_row();
                if let Some(b) = &w.branch {
                    key(ui, "Branch");
                    match &w.base {
                        Some(base) => value(ui, &format!("{b} → {base}")),
                        None => value(ui, b),
                    }
                    ui.end_row();
                }
            }
            if let Some(f) = &n.finish {
                key(ui, "Finish");
                let text = match f {
                    OrchFinish::Queued { ahead } => format!("Queued, {ahead} ahead"),
                    OrchFinish::Merging => "Merging".to_owned(),
                    OrchFinish::Blocked { reason } => format!("Blocked: {reason}"),
                    OrchFinish::Done { outcome } => format!("Done: {outcome}"),
                };
                value(ui, &text);
                ui.end_row();
            }
            if let Some(t) = &n.progress_text {
                key(ui, "Progress");
                value(ui, t);
                ui.end_row();
            }
            if let Some(c) = n.cost {
                key(ui, "Cost");
                value(ui, &fmt_cost(c));
                ui.end_row();
            }
        });
    if n.decisions > 0 {
        ui.horizontal(|ui| {
            crate::badge::show(
                ui,
                Some(ICON_MESSAGE_CIRCLE_QUESTION),
                &count(n.decisions, "decision waits", "decisions wait"),
                Hue::Amber,
                11.0,
            );
            if DraftButton::new("Answer in Needs you")
                .kind(DraftKind::Primary)
                .show(ui)
                .clicked()
            {
                out.push(DashAction::Orch(OrchAction::NeedsYou));
            }
        });
    }
    if let Some(r) = &n.risk {
        if !r.conflicts.is_empty() {
            let caption = count(
                r.conflicts.len(),
                "likely merge conflict",
                "likely merge conflicts",
            );
            path_list(
                ui,
                id.with("conflicts"),
                &caption,
                ICON_TRIANGLE_ALERT,
                Hue::Rose,
                &r.conflicts,
            );
        }
        if !r.overlap.is_empty() {
            let caption = count(
                r.overlap.len(),
                "path another session changes too",
                "paths other sessions change too",
            );
            path_list(
                ui,
                id.with("overlap"),
                &caption,
                ICON_ARROW_LEFT_RIGHT,
                Hue::Amber,
                &r.overlap,
            );
        }
        if let Some(w) = &r.warning {
            ui.horizontal_wrapped(|ui| {
                crate::badge::show(
                    ui,
                    Some(ICON_CIRCLE_ALERT),
                    "scan incomplete",
                    Hue::Orange,
                    10.5,
                );
                value(ui, w);
            });
        }
    }
    if let Some(rep) = &n.report {
        text_block(
            ui,
            id.with("report"),
            &format!("last report: {}", rep.kind),
            report_hue(&rep.kind),
            &rep.text,
        );
    }
    if reply && let Some(r) = &n.result {
        text_block(ui, id.with("reply"), "latest reply", Hue::Teal, r);
    }
    node_actions(ui, n, out);
}

/// Open / split / finish, as buttons of a details panel.
fn node_actions(ui: &mut Ui, n: &Node, out: &mut Vec<DashAction>) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if DraftButton::new("Open")
            .icon(ICON_EXTERNAL_LINK)
            .show(ui)
            .clicked()
        {
            out.push(DashAction::Orch(OrchAction::Open(n.reference())));
        }
        if DraftButton::new("Split right")
            .icon(ICON_COLUMNS_2)
            .show(ui)
            .clicked()
        {
            out.push(DashAction::Orch(OrchAction::OpenSplit(n.reference())));
        }
        if let Some(w) = &n.worktree
            && DraftButton::new("Finish worktree")
                .icon(ICON_GIT_MERGE)
                .enabled(n.can_finish())
                .show(ui)
                .on_hover_text(&*finish_tip(n))
                .on_disabled_hover_text(&*finish_tip(n))
                .clicked()
        {
            out.push(DashAction::Orch(OrchAction::Finish(w.path.clone())));
        }
    });
}

/// One plan: a header (fold, summary, age), then its tasks as numbered rows with their
/// prerequisite arrows in the gutter on the left.
fn plan_section(
    ui: &mut Ui,
    plan: &PlanView,
    left: f32,
    look: &Look<'_>,
    ys: &mut Vec<f32>,
    flip: &mut Flip,
    out: &mut Vec<DashAction>,
) {
    let pal = Palette::of_ui(ui);
    let folded = look.folded.contains(&plan.fold);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if fold_button(ui, folded) {
            flip.fold = Some(plan.fold.clone());
        }
        ui.label(icon_text(ICON_WORKFLOW, 14.0, pal.accent));
        ui.label(theme::strong("Plan").size(13.0).color(pal.text_strong))
            .on_hover_text(format!("Plan {}", plan.id));
        if let Some(o) = &plan.opener {
            ui.label(RichText::new(format!("of {o}")).size(11.5).color(pal.weak));
        }
        if plan.finished {
            crate::badge::show(ui, Some(ICON_CIRCLE_CHECK), "finished", Hue::Teal, 10.5);
        }
        for c in &plan.summary {
            crate::badge::show(ui, Some(c.icon), &c.text, c.hue, 10.5);
        }
        ui.label(
            RichText::new(format!("updated {}", format_age(look.now, plan.updated)))
                .font(theme::label_font(10.5))
                .color(pal.weak),
        );
    });
    if folded {
        return;
    }
    ui.add_space(6.0);
    let gutter = if plan.lanes == 0 {
        0.0
    } else {
        LANE_PAD + plan.lanes as f32 * LANE_W + 4.0
    };
    let box_left = left + gutter;
    ys.clear();
    let mut hot = None;
    for t in &plan.tasks {
        let (cy, hovered) = task_row(ui, plan, t, box_left, look, flip, out);
        ys.push(cy);
        if hovered {
            hot = Some(t.number - 1);
        }
        if look.details.contains(&t.detail) {
            detail_panel(ui, gutter + DETAIL_DX, |ui| task_detail(ui, plan, t, out));
        }
    }
    paint_edges(ui, plan, ys, box_left, hot);
}

/// The prerequisite arrows: out of the prerequisite's box low, along its lane, into the
/// dependent's box high with an arrowhead. Tinted by the prerequisite's state; the arrows of a
/// hovered task stand out.
fn paint_edges(ui: &Ui, plan: &PlanView, ys: &[f32], box_left: f32, hot: Option<usize>) {
    let pal = Palette::of_ui(ui);
    let p = ui.painter();
    for e in &plan.edges {
        let (Some(&y0), Some(&y1)) = (ys.get(e.from), ys.get(e.to)) else {
            continue;
        };
        let (y0, y1) = (y0 + 5.0, y1 - 5.0);
        let x = box_left - LANE_PAD - e.lane as f32 * LANE_W;
        let base = match plan.tasks[e.from].state {
            OrchTaskState::Succeeded => Hue::Green.color(pal),
            OrchTaskState::Failed | OrchTaskState::Blocked | OrchTaskState::Interrupted => {
                Hue::Rose.color(pal)
            }
            _ => rail_color(pal),
        };
        let lit = hot.is_some_and(|h| h == e.from || h == e.to);
        let color = if lit {
            theme::mix(base, pal.accent, 0.5)
        } else {
            base
        };
        let s = Stroke::new(if lit { 2.0 } else { 1.2 }, color);
        p.hline(x..=box_left - 1.0, y0, s);
        p.circle_filled(pos2(x, y0), 2.2, color);
        p.vline(x, y0.min(y1)..=y0.max(y1), s);
        p.hline(x..=box_left - 6.0, y1, s);
        p.add(Shape::convex_polygon(
            vec![
                pos2(box_left - 7.0, y1 - 3.5),
                pos2(box_left - 1.0, y1),
                pos2(box_left - 7.0, y1 + 3.5),
            ],
            color,
            Stroke::NONE,
        ));
    }
}

/// One task: its number disc in its state's tone, title, state and session badges, cost; why
/// it waits / the first line of its result below. Returns the title line's centre and whether
/// it is hovered.
fn task_row(
    ui: &mut Ui,
    plan: &PlanView,
    t: &TaskRow,
    box_left: f32,
    look: &Look<'_>,
    flip: &mut Flip,
    out: &mut Vec<DashAction>,
) -> (f32, bool) {
    let pal = Palette::of_ui(ui);
    let open = look.details.contains(&t.detail);
    let h = TASK_H + if t.line.is_some() { REPORT_H } else { 0.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    let hovered = resp.hovered() || ui.rect_contains_pointer(rect);
    let cy = rect.top() + TASK_H / 2.0;
    if ui.is_rect_visible(rect) {
        let body = Rect::from_min_max(
            pos2(box_left, rect.top() + 1.0),
            pos2(rect.right(), rect.bottom() - 1.0),
        );
        paint_row_box(
            ui,
            Id::unique(("orch-task", plan.id.as_str(), t.number)),
            body,
            hovered || open,
        );
        let (_, hue, _) = task_look(t.state);
        let tone = hue.color(pal);
        let p = ui.painter();
        let disc = pos2(body.left() + 16.0, cy);
        p.circle(
            disc,
            DISC_R,
            tone.gamma_multiply(0.18),
            Stroke::new(1.2, tone),
        );
        p.text(
            disc,
            Align2::CENTER_CENTER,
            t.number.to_string(),
            theme::label_font(10.5),
            tone,
        );
        let mut right = body.right() - 8.0;
        if hovered {
            right = task_buttons(ui, body, cy, t, open, flip, out);
        } else if let Some(c) = t.node.as_ref().and_then(|n| n.cost) {
            let b = Badge::single(p, None, &fmt_cost(c), Hue::Green.color(pal), 10.5);
            right -= b.width();
            b.paint_at(p, right, cy);
            right -= 8.0;
        }
        let p = ui.painter();
        let x0 = body.left() + 32.0;
        let color = if task_finished(t.state) {
            theme::mix(pal.text_strong, pal.weak, 0.35)
        } else {
            pal.text_strong
        };
        paint_title_chips(p, pal, x0, right, cy, &t.title, color, &t.chips);
        let y = rect.top() + TASK_H + REPORT_H / 2.0 - 4.0;
        let clip = Rect::from_min_max(
            pos2(x0, body.top()),
            pos2(body.right() - 8.0, body.bottom()),
        );
        match &t.line {
            Some(TaskLine::Reply(r)) => {
                paint_tagged_line(p, pal, clip, x0, y, "result", Hue::Teal, r, None);
            }
            Some(TaskLine::Reason(r)) => {
                let pr = p.with_clip_rect(clip);
                let (icon, c) = if matches!(t.state, OrchTaskState::Blocked) {
                    (ICON_BAN, Hue::Rose.color(pal))
                } else if matches!(t.state, OrchTaskState::Interrupted) {
                    (ICON_CIRCLE_PAUSE, Hue::Orange.color(pal))
                } else {
                    (ICON_INFO, pal.weak)
                };
                paint_icon(&pr, pos2(x0 + 6.0, y), Align2::CENTER_CENTER, icon, 12.0, c);
                let g = pr.layout_no_wrap(r.clone(), theme::font(11.5), pal.weak);
                pr.galley(pos2(x0 + 16.0, y - g.size().y / 2.0), g, pal.weak);
            }
            None => {}
        }
    }
    let resp = if let Some(r) = &t.reason {
        resp.on_hover_text(r.as_str())
    } else {
        resp
    };
    if resp.double_clicked()
        && let Some(n) = &t.node
    {
        out.push(DashAction::Orch(OrchAction::Open(n.reference())));
    } else if resp.clicked() {
        flip.detail = Some(t.detail.clone());
    }
    task_menu(&resp, t, open, flip, out);
    (cy, hovered)
}

/// A task in full: its prerequisites and dependents, why it waits, its result; then its
/// session's details when it has one.
fn task_detail(ui: &mut Ui, plan: &PlanView, t: &TaskRow, out: &mut Vec<DashAction>) {
    let id = Id::unique(("orch-task-detail", plan.id.as_str(), t.number));
    let name = |n: usize| {
        let o = &plan.tasks[n - 1];
        format!("#{n} {} ({})", o.title, task_look(o.state).0)
    };
    egui::Grid::new(id.with("kv"))
        .num_columns(2)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            key(ui, "Task");
            value(ui, &format!("#{} {}", t.number, t.title));
            ui.end_row();
            key(ui, "State");
            let (label, hue, icon) = task_look(t.state);
            ui.horizontal_wrapped(|ui| {
                crate::badge::show(ui, Some(icon), label, hue, 10.5);
                if let Some(r) = &t.reason {
                    value(ui, r);
                }
            });
            ui.end_row();
            key(ui, "After");
            if t.after.is_empty() {
                value(ui, "nothing: starts right away");
            } else {
                let names: Vec<String> = t.after.iter().map(|&a| name(a)).collect();
                value(ui, &names.join(", "));
            }
            ui.end_row();
            let needed: Vec<String> = plan
                .tasks
                .iter()
                .filter(|o| o.after.contains(&t.number))
                .map(|o| name(o.number))
                .collect();
            if !needed.is_empty() {
                key(ui, "Needed by");
                value(ui, &needed.join(", "));
                ui.end_row();
            }
            if t.node.is_none() {
                key(ui, "Session");
                match &t.handle {
                    Some(h) => value(ui, &format!("{h} (not in the session tree)")),
                    None => value(ui, "not opened yet"),
                }
                ui.end_row();
            }
        });
    if let Some(r) = &t.result {
        text_block(ui, id.with("result"), "result", Hue::Teal, r);
    }
    if let Some(n) = &t.node {
        ui.separator();
        node_detail(ui, id.with("node"), n, false, out);
    }
}

/// The task row's hover buttons; returns the x left of them.
fn task_buttons(
    ui: &mut Ui,
    body: Rect,
    cy: f32,
    t: &TaskRow,
    open: bool,
    flip: &mut Flip,
    out: &mut Vec<DashAction>,
) -> f32 {
    let mut right = body.right() - 6.0;
    let mut place = |ui: &mut Ui, icon: Icon, tip: &str| -> bool {
        let r = Rect::from_center_size(pos2(right - BTN / 2.0, cy), vec2(BTN, BTN));
        right -= BTN + 3.0;
        row_button(ui, r, icon, tip, true, false)
    };
    if place(ui, ICON_INFO, details_label(open)) {
        flip.detail = Some(t.detail.clone());
    }
    if let Some(n) = &t.node {
        if place(ui, ICON_COLUMNS_2, "Open in split right") {
            out.push(DashAction::Orch(OrchAction::OpenSplit(n.reference())));
        }
        if place(ui, ICON_EXTERNAL_LINK, "Open (focus its tab or open it)") {
            out.push(DashAction::Orch(OrchAction::Open(n.reference())));
        }
    }
    right - 4.0
}

fn details_label(open: bool) -> &'static str {
    if open { "Hide details" } else { "Show details" }
}

/// The task's context menu: details, and its session's actions once it has one.
fn task_menu(
    resp: &egui::Response,
    t: &TaskRow,
    open: bool,
    flip: &mut Flip,
    out: &mut Vec<DashAction>,
) {
    theme::context_menu(resp, 230.0, |ui| {
        if menu_item(ui, ICON_INFO, details_label(open), None, true, false).clicked() {
            flip.detail = Some(t.detail.clone());
            ui.close();
        }
        let Some(n) = &t.node else { return };
        node_menu_items(ui, n, out);
    });
}

/// The row box: the outline pops on hover.
fn paint_row_box(ui: &Ui, id: Id, body: Rect, hovered: bool) {
    let pal = Palette::of_ui(ui);
    let hov = ui
        .ctx()
        .animate_bool_with_time(id.with("hov"), hovered, 0.1);
    let p = ui.painter();
    let r = theme::ui_rad(7);
    p.rect_filled(
        body,
        r,
        theme::hover_fill(pal).gamma_multiply(0.25 + 0.6 * hov),
    );
    p.rect_stroke(
        body,
        r,
        Stroke::new(
            1.0,
            theme::mix(theme::mix(pal.stroke, pal.weak, 0.25), pal.accent, hov),
        ),
        StrokeKind::Inside,
    );
}

/// Worktree finishes an OmpDeck restart cut off (child sessions' and manual or phone ones):
/// each with what it was doing, finished again only through the usual gated Finish.
fn interrupted_card(
    ui: &mut Ui,
    list: &[OrchInterrupted],
    look: &Look<'_>,
    flip: &mut Flip,
    out: &mut Vec<DashAction>,
) {
    let pal = Palette::of_ui(ui);
    let folded = look.folded.contains(&Fold::Interrupted);
    let orange = Hue::Orange.color(pal);
    card_frame(ui, theme::mix(card_stroke(pal), orange, 0.55)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(icon_text(ICON_CIRCLE_PAUSE, 15.0, orange));
            ui.label(
                theme::strong("Interrupted finishes")
                    .size(14.5)
                    .color(pal.text_strong),
            );
            crate::badge::show(ui, None, &list.len().to_string(), Hue::Orange, 10.5);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if fold_button(ui, folded) {
                    flip.fold = Some(Fold::Interrupted);
                }
            });
        });
        ui.add_space(2.0);
        ui.add(
            egui::Label::new(
                RichText::new(
                    "An OmpDeck restart cut these worktree finishes off. Nothing is retried on its own: review each worktree, then finish it again.",
                )
                .size(11.5)
                .color(pal.weak),
            )
            .wrap(),
        );
        if folded {
            return;
        }
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.y = 6.0;
        for it in list {
            interrupted_row(ui, it, out);
        }
    });
}

fn interrupted_row(ui: &mut Ui, it: &OrchInterrupted, out: &mut Vec<DashAction>) {
    let pal = Palette::of_ui(ui);
    let wt = &it.worktree;
    let label = wt.branch.clone().unwrap_or_else(|| {
        wt.path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    });
    Frame::NONE
        .stroke(Stroke::new(1.0, theme::mix(pal.stroke, pal.weak, 0.25)))
        .corner_radius(theme::ui_rad(7))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(icon_text(ICON_GIT_BRANCH, 13.0, Hue::Teal.color(pal)));
                ui.label(theme::strong(label.as_str()).size(12.5).color(pal.text_strong));
                ui.label(
                    RichText::new(deck_core::sessions::abbreviate_home(&wt.path))
                        .font(theme::label_font(11.0))
                        .color(pal.weak),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if DraftButton::new("Finish again")
                        .icon(ICON_GIT_MERGE)
                        .show(ui)
                        .on_hover_text("Finish this worktree through the usual gated Finish: its session is asked to commit and merge, then the worktree is removed")
                        .clicked()
                    {
                        out.push(DashAction::Orch(OrchAction::FinishInterrupted(wt.clone())));
                    }
                });
            });
            ui.add(
                egui::Label::new(RichText::new(it.reason.as_str()).size(11.5).color(pal.text))
                    .wrap(),
            );
        });
}

/// Which session watches which (`ompdeck_watch_session`), above the trees.
fn watches_card(
    ui: &mut Ui,
    watches: &[WatchRow],
    look: &Look<'_>,
    flip: &mut Flip,
    out: &mut Vec<DashAction>,
) {
    let pal = Palette::of_ui(ui);
    let folded = look.folded.contains(&Fold::Watches);
    card_frame(ui, card_stroke(pal)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(icon_text(ICON_EYE, 15.0, pal.accent));
            ui.label(theme::strong("Watches").size(14.5).color(pal.text_strong));
            crate::badge::show(ui, None, &watches.len().to_string(), Hue::Blue, 10.5);
            ui.label(
                RichText::new("Sessions waiting on another session's turn")
                    .size(11.5)
                    .color(pal.weak),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if fold_button(ui, folded) {
                    flip.fold = Some(Fold::Watches);
                }
            });
        });
        if folded {
            return;
        }
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.y = 4.0;
        for w in watches {
            watch_row(ui, w, look.now, out);
        }
    });
}

/// One watch: watcher (title + model/thinking) → eye → watched (status marker, title +
/// model/thinking); since and Background/Waiting on the right. Hover shows the actions the
/// context menu offers too.
fn watch_row(ui: &mut Ui, w: &WatchRow, now: SystemTime, out: &mut Vec<DashAction>) {
    let pal = Palette::of_ui(ui);
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::click());
    let hovered = resp.hovered() || ui.rect_contains_pointer(rect);
    if !ui.is_rect_visible(rect) {
        watch_menu(&resp, w, out);
        return;
    }
    let body = rect.shrink2(vec2(0.0, 1.0));
    paint_row_box(ui, Id::unique(("orch-watch", w.id.as_str())), body, hovered);
    let cy = body.center().y;
    // Right side first: the hover buttons, then the mode badge and the age, which stay visible
    // while the buttons show (the ends are cut instead).
    let mut right = if hovered {
        watch_buttons(ui, body, cy, w, out) - 4.0
    } else {
        body.right() - 8.0
    };
    let p = ui.painter();
    let (mode, hue) = w.mode();
    let icon = (!w.background).then_some(ICON_HOURGLASS);
    let b = Badge::single(p, icon, mode, hue.color(pal), 10.5);
    right -= b.width();
    b.paint_at(p, right, cy);
    right -= 8.0;
    let age = p.layout_no_wrap(format_age(now, w.since), theme::label_font(10.5), pal.weak);
    right -= age.size().x;
    p.galley(pos2(right, cy - age.size().y / 2.0), age, pal.weak);
    right -= 10.0;
    let left = body.left() + 10.0;
    let half = ((right - left - EYE_W) / 2.0).max(0.0);
    paint_end(ui, &w.watcher, left, half, cy, false);
    paint_icon(
        ui.painter(),
        pos2(left + half + EYE_W / 2.0, cy),
        Align2::CENTER_CENTER,
        ICON_EYE,
        14.0,
        pal.accent,
    );
    paint_end(ui, &w.watched, left + half + EYE_W, half, cy, true);
    // Built only while the tooltip shows.
    let resp = resp.on_hover_ui(|ui| watch_tip(ui, w));
    if resp.double_clicked() {
        out.push(DashAction::Orch(OrchAction::Open(w.watched.reference())));
    }
    watch_menu(&resp, w, out);
}

/// One end of a watch inside `[x, x + w]`: the watched end's status marker, the title (cut to
/// leave the model/thinking their room) and the model/thinking badges.
fn paint_end(ui: &Ui, e: &WatchEnd, mut x: f32, w: f32, cy: f32, marker: bool) {
    let pal = Palette::of_ui(ui);
    let end = x + w;
    if marker {
        paint_status(ui, pos2(x + 6.0, cy), 12.0, e.status);
        x += 18.0;
    }
    let p = ui.painter().with_clip_rect(Rect::from_min_max(
        pos2(x, cy - ROW_H / 2.0),
        pos2(end, cy + ROW_H / 2.0),
    ));
    let model = e
        .model
        .as_deref()
        .map(|m| Badge::single(&p, Some(ICON_CPU), m, Hue::Violet.color(pal), 10.5));
    let thinking = e
        .thinking
        .as_deref()
        .map(|t| Badge::single(&p, Some(ICON_BRAIN), t, Hue::Rose.color(pal), 10.5));
    let badges = model.iter().chain(thinking.iter());
    let badges_w: f32 = badges.clone().map(|b| b.width() + 5.0).sum();
    let color = if e.live { pal.text_strong } else { pal.weak };
    // The title keeps at least half the room; badges past the end are clipped.
    let room = end - x;
    let mut job = LayoutJob::simple_singleline(e.title.clone(), theme::font(12.5), color);
    job.wrap.max_width = (room - 8.0 - badges_w).max(room * 0.5).max(8.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    let title = p.layout_job(job);
    let tw = title.size().x;
    p.galley(pos2(x, cy - title.size().y / 2.0), title, color);
    x += tw + 8.0;
    for b in badges {
        b.paint_at(&p, x, cy);
        x += b.width() + 5.0;
    }
}

/// The watch row's hover buttons; returns the x left of them.
fn watch_buttons(ui: &mut Ui, body: Rect, cy: f32, w: &WatchRow, out: &mut Vec<DashAction>) -> f32 {
    let mut right = body.right() - 6.0;
    let mut place = |ui: &mut Ui, icon: Icon, tip: &str, danger: bool| -> bool {
        let r = Rect::from_center_size(pos2(right - BTN / 2.0, cy), vec2(BTN, BTN));
        right -= BTN + 3.0;
        row_button(ui, r, icon, tip, true, danger)
    };
    if place(ui, ICON_EYE_OFF, STOP_WATCH_TIP, true) {
        out.push(stop_watch(w));
    }
    if place(ui, ICON_EYE, "Open watched", false) {
        out.push(DashAction::Orch(OrchAction::Open(w.watched.reference())));
    }
    if place(ui, ICON_EXTERNAL_LINK, "Open watcher", false) {
        out.push(DashAction::Orch(OrchAction::Open(w.watcher.reference())));
    }
    right - 4.0
}

const STOP_WATCH_TIP: &str = "Stop watching: the watcher gets “Stopped by the user”";

fn stop_watch(w: &WatchRow) -> DashAction {
    DashAction::Orch(OrchAction::StopWatch {
        id: w.id.clone(),
        title: w.watched.title.clone(),
    })
}

/// The same actions as the watch row's hover buttons.
fn watch_menu(resp: &egui::Response, w: &WatchRow, out: &mut Vec<DashAction>) {
    theme::context_menu(resp, 230.0, |ui| {
        if menu_item(ui, ICON_EXTERNAL_LINK, "Open watcher", None, true, false).clicked() {
            out.push(DashAction::Orch(OrchAction::Open(w.watcher.reference())));
            ui.close();
        }
        if menu_item(ui, ICON_EYE, "Open watched", None, true, false).clicked() {
            out.push(DashAction::Orch(OrchAction::Open(w.watched.reference())));
            ui.close();
        }
        ui.separator();
        if menu_item(ui, ICON_EYE_OFF, "Stop watching", None, true, true)
            .on_hover_text(STOP_WATCH_TIP)
            .clicked()
        {
            out.push(stop_watch(w));
            ui.close();
        }
    });
}

/// Who watches whom (with the refs agents use), until when and how.
fn watch_tip(ui: &mut Ui, w: &WatchRow) {
    let pal = Palette::of_ui(ui);
    let end = |ui: &mut Ui, key: &str, e: &WatchEnd| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(key).color(pal.weak));
            ui.label(RichText::new(e.title.as_str()).color(pal.text_strong));
            crate::badge::show(ui, None, &e.ref_, Hue::Blue, 10.5);
        });
    };
    end(ui, "Watcher", &w.watcher);
    end(ui, "Watched", &w.watched);
    ui.label(if w.next {
        "Until the watched session's next turn ends"
    } else {
        "Until the watched session's current turn ends"
    });
    ui.label(if w.background {
        "Background: the watcher keeps working and gets the result as a message"
    } else {
        "Waiting: the watcher's turn is blocked until then"
    });
}

/// The row's hover buttons (right-aligned, vertically centred on the title line); returns the
/// x left of them.
fn hover_buttons(
    ui: &mut Ui,
    body: Rect,
    cy: f32,
    n: &Node,
    open: bool,
    flip: &mut Flip,
    out: &mut Vec<DashAction>,
) -> f32 {
    let mut right = body.right() - 6.0;
    let mut place = |ui: &mut Ui, icon: Icon, tip: &str, enabled: bool, danger: bool| -> bool {
        let r = Rect::from_center_size(pos2(right - BTN / 2.0, cy), vec2(BTN, BTN));
        right -= BTN + 3.0;
        row_button(ui, r, icon, tip, enabled, danger)
    };
    if place(ui, ICON_CIRCLE_STOP, stop_tip(n), n.live, true) {
        out.push(DashAction::Orch(OrchAction::Stop(n.reference())));
    }
    if n.worktree.is_some()
        && place(ui, ICON_GIT_MERGE, &finish_tip(n), n.can_finish(), false)
        && let Some(w) = &n.worktree
    {
        out.push(DashAction::Orch(OrchAction::Finish(w.path.clone())));
    }
    if place(ui, ICON_INFO, details_label(open), true, false) {
        flip.detail = Some(n.detail.clone());
    }
    if place(ui, ICON_COLUMNS_2, "Open in split right", true, false) {
        out.push(DashAction::Orch(OrchAction::OpenSplit(n.reference())));
    }
    if place(
        ui,
        ICON_EXTERNAL_LINK,
        "Open (focus its tab or open it)",
        true,
        false,
    ) {
        out.push(DashAction::Orch(OrchAction::Open(n.reference())));
    }
    right - 4.0
}

fn stop_tip(n: &Node) -> &'static str {
    if n.live {
        "Stop session (asks first)"
    } else {
        "The session is not running"
    }
}

/// Why Finish is off, else what it does, with the merge risk to check first.
fn finish_tip(n: &Node) -> Cow<'static, str> {
    match &n.finish {
        Some(OrchFinish::Queued { .. }) => "Already queued to finish".into(),
        Some(OrchFinish::Merging) => "Already finishing".into(),
        _ if !n.live => "The session is not running".into(),
        _ => {
            let what =
                "Finish worktree: ask its agent to commit and merge, then remove the worktree";
            match &n.risk_note {
                Some(note) => format!("{what}\n\n⚠ {note}").into(),
                None => what.into(),
            }
        }
    }
}

fn row_button(ui: &mut Ui, rect: Rect, icon: Icon, tip: &str, enabled: bool, danger: bool) -> bool {
    let pal = Palette::of_ui(ui);
    let resp = ui.interact(
        rect,
        ui.scope_id()
            .with(("orch-btn", rect.min.x as i32, rect.min.y as i32)),
        Sense::click(),
    );
    let hov = resp.hovered() && enabled;
    let tint = if !enabled {
        pal.weak.gamma_multiply(0.5)
    } else if danger {
        pal.danger
    } else {
        pal.glyph
    };
    let p = ui.painter();
    p.rect(
        rect,
        theme::ui_rad(5),
        if hov {
            theme::hover_fill(pal).gamma_multiply(1.6)
        } else {
            pal.surface
        },
        Stroke::new(
            1.0,
            if hov {
                if danger { pal.danger } else { pal.accent }
            } else {
                pal.stroke
            },
        ),
        StrokeKind::Inside,
    );
    paint_icon(p, rect.center(), Align2::CENTER_CENTER, icon, 14.0, tint);
    let resp = resp.on_hover_text(tip);
    enabled && resp.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// The same actions as the hover buttons.
fn row_menu(
    resp: &egui::Response,
    n: &Node,
    open: bool,
    flip: &mut Flip,
    out: &mut Vec<DashAction>,
) {
    theme::context_menu(resp, 230.0, |ui| {
        if menu_item(ui, ICON_INFO, details_label(open), None, true, false).clicked() {
            flip.detail = Some(n.detail.clone());
            ui.close();
        }
        node_menu_items(ui, n, out);
    });
}

/// Open, split, finish, decisions and stop for a session.
fn node_menu_items(ui: &mut Ui, n: &Node, out: &mut Vec<DashAction>) {
    if menu_item(ui, ICON_EXTERNAL_LINK, "Open", None, true, false).clicked() {
        out.push(DashAction::Orch(OrchAction::Open(n.reference())));
        ui.close();
    }
    if menu_item(ui, ICON_COLUMNS_2, "Open in split right", None, true, false).clicked() {
        out.push(DashAction::Orch(OrchAction::OpenSplit(n.reference())));
        ui.close();
    }
    if n.decisions > 0
        && menu_item(
            ui,
            ICON_MESSAGE_CIRCLE_QUESTION,
            "Answer in Needs you",
            None,
            true,
            false,
        )
        .clicked()
    {
        out.push(DashAction::Orch(OrchAction::NeedsYou));
        ui.close();
    }
    if let Some(w) = &n.worktree {
        let r = menu_item(
            ui,
            ICON_GIT_MERGE,
            "Finish worktree",
            None,
            n.can_finish(),
            false,
        );
        let r = match &n.risk_note {
            Some(note) if n.can_finish() => r.on_hover_text(format!("⚠ {note}")),
            _ => r.on_disabled_hover_text(&*finish_tip(n)),
        };
        if r.clicked() {
            out.push(DashAction::Orch(OrchAction::Finish(w.path.clone())));
            ui.close();
        }
    }
    ui.separator();
    let r = menu_item(ui, ICON_CIRCLE_STOP, "Stop session…", None, n.live, true)
        .on_disabled_hover_text(stop_tip(n));
    if r.clicked() {
        out.push(DashAction::Orch(OrchAction::Stop(n.reference())));
        ui.close();
    }
}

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
        assert!(finish_tip(w).contains("likely conflicts on merge"));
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
