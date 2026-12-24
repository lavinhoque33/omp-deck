//! The Timeline tab of the agents dashboard: what every agent of one session and its background
//! jobs did when, side by side. The spans come from [`TimelineWatcher`], which only runs while
//! this tab is on screen; this is what they become: lanes, the stretch of time on screen and the
//! blocks to draw for it.

use std::hash::Hash;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use deck_core::agents::{
    AgentStatus, AgentSummary, Span, SpanKind, SpanState, TimelineWatcher, Track,
};

use super::{DashState, hash_of};
use crate::agent_model::held;
use crate::dashboard_model::Status;
use crate::transcript_view::Anchor;

/// The id of the main session's track (subagents have a name).
pub const MAIN: &str = "";

/// Spans of one lane that run at the same time get a row each, up to this many.
const ROWS: usize = 4;
/// Calls of one turn start within this of each other's end and still share a row.
const TOUCH: Duration = Duration::from_millis(100);
const SHORTEST: Duration = Duration::from_secs(10);
/// How much is shown unless the user says otherwise.
const DEFAULT_LEN: Duration = Duration::from_secs(30 * 60);

// ------------------------------------------------------------------ lanes

/// One row on screen: spans of an agent, or of its background jobs, that do not overlap.
#[derive(Clone, Debug, PartialEq)]
pub struct Lane {
    /// [`MAIN`] or the agent.
    pub agent: String,
    pub jobs: bool,
    /// By start. What still runs has no end.
    pub spans: Vec<Arc<Span>>,
}

impl Lane {
    /// Belongs to the same agent and kind of work as `other`.
    pub fn joins(&self, other: &Lane) -> bool {
        self.agent == other.agent && self.jobs == other.jobs
    }

    fn touches(&self, view: &View) -> bool {
        self.spans
            .iter()
            .any(|s| s.start <= view.to && s.end.unwrap_or(view.now) >= view.from)
    }
}

/// How an agent's open work is to be read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct Pulse {
    /// The process is there, so its background jobs may still run.
    alive: bool,
    /// It is in the middle of a turn, so a call without a result still runs.
    working: bool,
    /// And it does so by itself: with no call running, the model is.
    busy: bool,
    /// Its turn is over, but agents it started keep it.
    held: bool,
}

/// `span` as it is known to be now: work of a process that is gone cannot still run.
fn settled(span: &Arc<Span>, runs: bool, last: Option<SystemTime>) -> Arc<Span> {
    if span.end.is_some() || runs {
        return Arc::clone(span);
    }
    let mut span = (**span).clone();
    span.end = Some(last.map_or(span.start, |last| last.max(span.start)));
    span.end_known = false;
    span.state = SpanState::Stopped;
    Arc::new(span)
}

/// Spreads overlapping spans over as few rows as possible.
fn pack(mut spans: Vec<Arc<Span>>) -> Vec<Vec<Arc<Span>>> {
    spans.sort_by_key(|s| s.start);
    let mut rows: Vec<(Option<SystemTime>, Vec<Arc<Span>>)> = Vec::new();
    for span in spans {
        let free = rows
            .iter()
            .position(|(end, _)| end.is_some_and(|end| end <= span.start + TOUCH));
        let row = match free {
            Some(row) => row,
            None if rows.len() < ROWS => {
                rows.push((None, Vec::new()));
                rows.len() - 1
            }
            // More at once than there is room for: on top of what ends first.
            None => (0..rows.len())
                .min_by_key(|&i| (rows[i].0.is_none(), rows[i].0))
                .unwrap_or(0),
        };
        rows[row].0 = span.end;
        rows[row].1.push(span);
    }
    rows.into_iter().map(|(_, spans)| spans).collect()
}

/// `track`'s lanes: its own work first, then the background jobs. `terms` (lowercase) leave only
/// the steps that match, or everything of an agent whose name does.
fn lanes_of(track: &Track, pulse: Pulse, terms: &[String], out: &mut Vec<Arc<Lane>>) {
    let name = if track.id == MAIN {
        "main".to_owned()
    } else {
        track.id.to_lowercase()
    };
    let named = terms.iter().all(|t| name.contains(t.as_str()));
    let hit = |s: &Span| {
        named
            || terms.iter().all(|t| {
                [&s.title, &s.label, &s.detail]
                    .iter()
                    .any(|text| text.to_lowercase().contains(t.as_str()))
            })
    };
    let mut spans: Vec<_> = track
        .spans
        .iter()
        .filter(|s| hit(s))
        .map(|s| settled(s, pulse.working, track.last))
        .collect();
    // omp writes a turn once it is over: until then only the silence shows it.
    if pulse.busy
        && named
        && let Some(last) = track.last
        && track.spans.iter().all(|s| s.end.is_some())
    {
        let (kind, title) = if pulse.held {
            (SpanKind::Wait, "Waiting for its agents")
        } else {
            (SpanKind::Model, "Thinking")
        };
        spans.push(Arc::new(Span {
            key: "now".to_owned(),
            kind,
            state: SpanState::Running,
            title: title.to_owned(),
            label: String::new(),
            detail: String::new(),
            start: last,
            start_known: false,
            end: None,
            end_known: false,
            call: None,
        }));
    }
    let jobs = track
        .jobs
        .iter()
        .filter(|s| hit(s))
        .map(|s| settled(s, pulse.alive, track.last))
        .collect();
    for (jobs, spans) in [(false, spans), (true, jobs)] {
        out.extend(pack(spans).into_iter().map(|spans| {
            Arc::new(Lane {
                agent: track.id.clone(),
                jobs,
                spans,
            })
        }));
    }
}

// ------------------------------------------------------------------ the stretch on screen

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub from: SystemTime,
    pub to: SystemTime,
    /// Where running work has got to.
    pub now: SystemTime,
}

fn seconds(from: SystemTime, to: SystemTime) -> f64 {
    match to.duration_since(from) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    }
}

impl View {
    fn len(&self) -> f64 {
        seconds(self.from, self.to).max(0.001)
    }

    /// Where `at` is on a row of this width; outside `0..=width` when it is not on screen.
    pub fn x(&self, at: SystemTime, width: f32) -> f32 {
        (seconds(self.from, at) / self.len() * f64::from(width)) as f32
    }

    pub fn at(&self, x: f32, width: f32) -> SystemTime {
        let part = f64::from((x / width.max(1.)).clamp(0., 1.));
        self.from + Duration::from_secs_f64(self.len() * part)
    }

    /// Round distances from `now` (or the last step of a session that ended), each with its x.
    pub fn ticks(&self, width: f32) -> Vec<(f32, String)> {
        const STEPS: [u64; 19] = [
            1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 21600, 43200,
            86400, 172_800,
        ];
        const APART: f64 = 76.;
        let per = self.len() / f64::from(width.max(1.));
        let step = STEPS
            .into_iter()
            .find(|s| *s as f64 >= per * APART)
            .unwrap_or_else(|| ((per * APART / 86400.).ceil() as u64).max(1) * 86400);
        let first = (seconds(self.to, self.now) / step as f64).ceil().max(0.) as u64;
        let mut out = Vec::new();
        let mut n = first;
        while out.len() < 64 {
            let Some(at) = self.now.checked_sub(Duration::from_secs(n * step)) else {
                break;
            };
            if at < self.from {
                break;
            }
            if n > 0 {
                out.push((self.x(at, width), before(n * step)));
            }
            n += 1;
        }
        out
    }
}

/// `−45 s`, `−1 m 30`, `−10 m`, `−2 h 30`, `−3 d`.
fn before(secs: u64) -> String {
    let (big, small, unit) = match secs {
        0..=59 => return format!("−{secs} s"),
        60..=3599 => (secs / 60, secs % 60, "m"),
        3600..=86399 => (secs / 3600, secs % 3600 / 60, "h"),
        _ => (secs / 86400, secs % 86400 / 3600, "d"),
    };
    if small == 0 {
        format!("−{big} {unit}")
    } else {
        format!("−{big} {unit} {small:02}")
    }
}

/// A rectangle of a lane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Block {
    pub x: f32,
    pub w: f32,
    /// The span it stands for: the most telling one of a run too short to tell apart.
    pub span: usize,
    pub kind: SpanKind,
    pub state: SpanState,
    /// Its start or its end is not in the transcript.
    pub guess: bool,
}

const NARROW: f32 = 3.;

fn rank(state: SpanState) -> u8 {
    match state {
        SpanState::Failed => 3,
        SpanState::Running => 2,
        SpanState::Stopped => 1,
        SpanState::Done => 0,
    }
}

/// What to draw for `lane`, left to right. Neighbours too short to see become one block.
pub fn blocks(lane: &Lane, view: &View, width: f32) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for (i, s) in lane.spans.iter().enumerate() {
        let end = s.end.unwrap_or(view.now);
        if end < view.from || s.start > view.to {
            continue;
        }
        let left = view.x(s.start, width).clamp(0., width);
        let right = view.x(end, width).clamp(left, width);
        let block = Block {
            x: left.min(width - 2.),
            w: (right - left).max(2.),
            span: i,
            kind: s.kind,
            state: s.state,
            guess: !s.start_known || (s.end.is_some() && !s.end_known),
        };
        if let Some(last) = out.last_mut()
            && block.w < NARROW
            && last.w < NARROW * 4.
            && block.x < last.x + last.w + 1.
        {
            last.w = (block.x + block.w - last.x).max(last.w);
            if rank(block.state) > rank(last.state) {
                *last = Block {
                    x: last.x,
                    w: last.w,
                    ..block
                };
            }
            continue;
        }
        out.push(block);
    }
    out
}

/// The span under `x`, or the closest one within a few pixels: a failure before anything else.
pub fn span_at(lane: &Lane, view: &View, width: f32, x: f32) -> Option<usize> {
    const REACH: f32 = 4.;
    lane.spans
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let left = view.x(s.start, width);
            let right = view.x(s.end.unwrap_or(view.now), width).max(left + 2.);
            let off = (left - x).max(x - right).max(0.);
            (off <= REACH && right >= 0. && left <= width).then_some((
                i,
                off.round() as u32,
                rank(s.state),
                right - left,
            ))
        })
        .min_by(|a, b| {
            (a.1, std::cmp::Reverse(a.2))
                .cmp(&(b.1, std::cmp::Reverse(b.2)))
                .then(a.3.total_cmp(&b.3))
        })
        .map(|(i, ..)| i)
}

// ------------------------------------------------------------------ state

/// A span the user chose; by name, so it survives new ones arriving.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub agent: String,
    pub jobs: bool,
    pub key: String,
}

impl Pick {
    pub fn of(lane: &Lane, span: &Span) -> Pick {
        Pick {
            agent: lane.agent.clone(),
            jobs: lane.jobs,
            key: span.key.clone(),
        }
    }

    pub fn is(&self, lane: &Lane, span: &Span) -> bool {
        self.jobs == lane.jobs && self.agent == lane.agent && self.key == span.key
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Earlier,
    Later,
    Up,
    Down,
}

/// Where a span is shown in full.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// In the conversation of the session, at this tool call when it is one.
    Session(Option<Call>),
    Agent(String, Anchor),
}

/// A tool call as the conversation can be searched for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub id: String,
    pub tool: String,
    /// When it returned.
    pub end: Option<SystemTime>,
}

pub struct TimelineState {
    /// `None`: the focused card's, chosen on show.
    pub session: Option<PathBuf>,
    pub query: String,
    /// How much time is on screen; `None` = everything.
    len: Option<Duration>,
    /// The right edge; `None` = the newest, moving with it.
    to: Option<SystemTime>,
    pub picked: Option<Pick>,
    watcher: Option<TimelineWatcher>,
    watched: Vec<(String, PathBuf)>,
    tracks: Arc<Vec<Arc<Track>>>,
    rev: Option<u64>,
    lanes: Vec<Arc<Lane>>,
    lanes_key: Option<u64>,
    /// Something is still going on.
    running: bool,
    failed: usize,
}

impl Default for TimelineState {
    fn default() -> Self {
        TimelineState {
            session: None,
            query: String::new(),
            len: Some(DEFAULT_LEN),
            to: None,
            picked: None,
            watcher: None,
            watched: Vec::new(),
            tracks: Arc::default(),
            rev: None,
            lanes: Vec::new(),
            lanes_key: None,
            running: false,
            failed: 0,
        }
    }
}

impl TimelineState {
    /// Stops reading the transcripts (the tab is not shown) and drops what was read.
    pub fn stop(&mut self) {
        *self = TimelineState {
            session: self.session.take(),
            len: self.len,
            ..TimelineState::default()
        };
    }

    /// Another session starts empty, with a reader of its own: whatever is still being read for
    /// the one before it can never show up here.
    pub fn show(&mut self, session: PathBuf) {
        if self.session.as_ref() != Some(&session) {
            self.stop();
            self.session = Some(session);
        }
        self.picked = None;
        self.to = None;
    }

    /// Nothing was read yet (it takes a moment after opening).
    pub fn reading(&self) -> bool {
        self.rev.is_none_or(|rev| rev == 0)
    }

    pub fn lanes(&self) -> &[Arc<Lane>] {
        &self.lanes
    }

    pub fn running(&self) -> bool {
        self.running
    }

    pub fn failed(&self) -> usize {
        self.failed
    }

    /// Some transcript was too long to read all of it.
    pub fn earlier(&self) -> bool {
        self.tracks.iter().any(|t| t.earlier)
    }

    pub fn follows(&self) -> bool {
        self.to.is_none()
    }

    pub fn follow(&mut self) {
        self.to = None;
    }

    pub fn len(&self) -> Option<Duration> {
        self.len
    }

    /// Shows `len` of time, everything for `None`, ending where it ended.
    pub fn set_len(&mut self, len: Option<Duration>) {
        self.len = len;
        if len.is_none() {
            self.to = None;
        }
    }

    /// The first start and the last moment there is something to show for.
    fn extent(&self, now: SystemTime) -> (SystemTime, SystemTime) {
        let edge = if self.running {
            now
        } else {
            let end = |s: &Arc<Span>| s.end.unwrap_or(s.start);
            self.lanes
                .iter()
                .flat_map(|l| &l.spans)
                .map(end)
                .max()
                .unwrap_or(now)
        };
        let first = self
            .lanes
            .iter()
            .filter_map(|l| l.spans.first())
            .map(|s| s.start)
            .min()
            .unwrap_or(edge);
        (first.min(edge), edge)
    }

    pub fn view(&self, now: SystemTime) -> View {
        let (first, edge) = self.extent(now);
        let all = edge.duration_since(first).unwrap_or_default().max(SHORTEST);
        let len = self.len.unwrap_or(all).min(all);
        // A little room behind the newest, so that it does not end at the frame.
        let room = len / 50;
        let to = match self.to {
            Some(to) => to.min(edge + room).max(first + len),
            None => edge + room,
        };
        View {
            from: to.checked_sub(len + room).unwrap_or(SystemTime::UNIX_EPOCH),
            to,
            now: edge,
        }
    }

    /// Moves the stretch on screen by `part` of its length; into the past when negative.
    pub fn pan(&mut self, part: f32, now: SystemTime) {
        let view = self.view(now);
        let by = Duration::from_secs_f64(view.len() * f64::from(part.abs()));
        let (_, edge) = self.extent(now);
        let to = if part < 0. {
            view.to.checked_sub(by).unwrap_or(view.to)
        } else {
            view.to + by
        };
        // Back at the newest: go on from there. Moving into the past always leaves it, however
        // short the way.
        self.to = (part < 0. || to < edge).then_some(to);
        // Stuck at the first span: keep the edge where the view really is.
        if self.to.is_some() {
            self.to = Some(self.view(now).to);
        }
    }

    /// Shows `factor` times as much, the moment at `anchor` (0 to 1) staying in place.
    pub fn zoom(&mut self, factor: f32, anchor: f32, now: SystemTime) {
        let view = self.view(now);
        let (first, edge) = self.extent(now);
        let all = seconds(first, edge).max(SHORTEST.as_secs_f64());
        let len = (view.len() * f64::from(factor)).max(SHORTEST.as_secs_f64());
        if len >= all {
            self.set_len(None);
            return;
        }
        self.len = Some(Duration::from_secs_f64(len));
        if self.to.is_some() {
            let kept = view.at(anchor, 1.);
            let to = kept + Duration::from_secs_f64(len * f64::from(1. - anchor));
            self.to = (to < edge).then_some(to);
        }
    }

    /// The lanes with something on screen.
    pub fn shown(&self, view: &View) -> Vec<usize> {
        (0..self.lanes.len())
            .filter(|&i| self.lanes[i].touches(view))
            .collect()
    }

    pub fn find(&self, pick: &Pick) -> Option<(&Lane, &Arc<Span>)> {
        self.lanes
            .iter()
            .filter(|l| l.jobs == pick.jobs && l.agent == pick.agent)
            .find_map(|l| Some((&**l, l.spans.iter().find(|s| s.key == pick.key)?)))
    }

    /// Chooses the next span in time or the closest one of the next lane.
    pub fn step(&mut self, step: Step, now: SystemTime) {
        let view = self.view(now);
        let shown = self.shown(&view);
        let current = self.picked.as_ref().and_then(|pick| {
            shown.iter().enumerate().find_map(|(row, &l)| {
                let lane = &self.lanes[l];
                let i = lane.spans.iter().position(|s| pick.is(lane, s))?;
                Some((row, l, i))
            })
        });
        let Some((row, l, i)) = current else {
            // The newest of the first lane.
            if let Some(lane) = shown.first().map(|&l| &self.lanes[l])
                && let Some(span) = lane.spans.iter().rfind(|s| s.start <= view.to)
            {
                self.picked = Some(Pick::of(lane, span));
            }
            return;
        };
        let start = self.lanes[l].spans[i].start;
        let next = match step {
            Step::Earlier | Step::Later => {
                // Across the rows of the same agent.
                let mut all: Vec<(SystemTime, usize, usize)> = self
                    .lanes
                    .iter()
                    .enumerate()
                    .filter(|(_, lane)| lane.joins(&self.lanes[l]))
                    .flat_map(|(l, lane)| {
                        let spans = lane.spans.iter().enumerate();
                        spans.map(move |(i, s)| (s.start, l, i))
                    })
                    .collect();
                all.sort();
                let at = all.iter().position(|(_, a, b)| (*a, *b) == (l, i));
                at.and_then(|at| match step {
                    Step::Earlier => all.get(at.checked_sub(1)?),
                    _ => all.get(at + 1),
                })
                .map(|&(_, l, i)| (l, i))
            }
            Step::Up | Step::Down => {
                let row = if step == Step::Up {
                    row.checked_sub(1)
                } else {
                    Some(row + 1)
                };
                row.and_then(|row| shown.get(row)).and_then(|&l| {
                    let away = |s: &Arc<Span>| {
                        let end = s.end.unwrap_or(view.now);
                        seconds(start, s.start).max(seconds(end, start)).max(0.)
                    };
                    let spans = self.lanes[l].spans.iter().enumerate();
                    spans
                        .min_by(|(_, a), (_, b)| away(a).total_cmp(&away(b)))
                        .map(|(i, _)| (l, i))
                })
            }
        };
        if let Some((l, i)) = next {
            self.pick(l, i, now);
        }
    }

    /// Chooses the last failure before the chosen span, starting over at the newest.
    pub fn failure(&mut self, now: SystemTime) {
        let before = self
            .picked
            .as_ref()
            .and_then(|pick| self.find(pick))
            .map(|(_, s)| (s.start, s.key.clone()));
        let mut all: Vec<(SystemTime, &str, usize, usize)> = self
            .lanes
            .iter()
            .enumerate()
            .flat_map(|(l, lane)| {
                let failed = |(_, s): &(usize, &Arc<Span>)| s.state == SpanState::Failed;
                let spans = lane.spans.iter().enumerate().filter(failed);
                spans.map(move |(i, s)| (s.start, s.key.as_str(), l, i))
            })
            .collect();
        all.sort();
        let next = before
            .and_then(|(start, key)| {
                all.iter()
                    .rfind(|(at, k, ..)| (*at, *k) < (start, key.as_str()))
            })
            .or(all.last())
            .map(|&(.., l, i)| (l, i));
        if let Some((l, i)) = next {
            self.pick(l, i, now);
        }
    }

    /// Chooses a span and brings it on screen.
    fn pick(&mut self, lane: usize, span: usize, now: SystemTime) {
        let (lane, view) = (&self.lanes[lane], self.view(now));
        let span = &lane.spans[span];
        self.picked = Some(Pick::of(lane, span));
        if span.start < view.from || span.start > view.to {
            let to = span.start + Duration::from_secs_f64(view.len() / 2.);
            self.to = Some(to);
            self.to = Some(self.view(now).to);
        }
    }

    pub fn place(pick: &Pick, span: &Span) -> Place {
        if pick.agent == MAIN {
            return Place::Session(span.call.clone().map(|id| Call {
                id,
                tool: span.title.clone(),
                end: span.end,
            }));
        }
        let anchor = match &span.call {
            Some(call) => Anchor::Tool(call.clone()),
            None if span.start_known && span.kind == SpanKind::Model => {
                Anchor::Response(span.start)
            }
            None => Anchor::End,
        };
        Place::Agent(pick.agent.clone(), anchor)
    }

    fn watch(&mut self, ctx: &crate::runtime::Runtime, agents: Vec<(String, PathBuf)>) {
        if self.watched != agents {
            match &self.watcher {
                Some(w) => w.set_agents(agents.clone()),
                None => {
                    let ctx = ctx.clone();
                    self.watcher = Some(TimelineWatcher::spawn(agents.clone(), move || {
                        ctx.request_repaint();
                    }));
                }
            }
            self.watched = agents;
        }
        if let Some(w) = &self.watcher {
            let rev = w.revision();
            if self.rev != Some(rev) {
                self.rev = Some(rev);
                self.tracks = w.latest();
            }
        }
    }

    /// Lays the lanes out again when the spans, who works or the search changed.
    fn relist(&mut self, pulse: impl Fn(&str) -> Pulse) {
        let pulses: Vec<Pulse> = self.tracks.iter().map(|t| pulse(&t.id)).collect();
        let key = hash_of(&(self.rev, &pulses, &self.query));
        if self.lanes_key == Some(key) {
            return;
        }
        let terms: Vec<String> = self
            .query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        self.lanes.clear();
        for (track, pulse) in self.tracks.iter().zip(pulses) {
            lanes_of(track, pulse, &terms, &mut self.lanes);
        }
        let spans = || self.lanes.iter().flat_map(|l| &l.spans);
        self.running = spans().any(|s| s.end.is_none());
        self.failed = spans().filter(|s| s.state == SpanState::Failed).count();
        self.lanes_key = Some(key);
    }
}

/// Brings the timeline of the chosen session up to date; returns the sessions there are to
/// choose from, in card order.
pub(crate) fn prepare(ctx: &crate::runtime::Runtime, st: &mut DashState) -> Vec<(PathBuf, String)> {
    let sessions: Vec<(PathBuf, String)> = st
        .cards
        .iter()
        .filter_map(|c| Some((c.session.clone()?, c.title.clone())))
        .collect();
    let there = |path: &PathBuf| sessions.iter().any(|(p, _)| p == path);
    let chosen = st.timeline.session.clone().filter(there).or_else(|| {
        let focused = st.cards.iter().find(|c| c.active);
        focused
            .and_then(|c| c.session.clone())
            .or_else(|| sessions.first().map(|(p, _)| p.clone()))
    });
    let Some(session) = chosen else {
        st.timeline.stop();
        return sessions;
    };
    if st.timeline.session.as_ref() != Some(&session) {
        st.timeline.show(session.clone());
    }
    let card = st
        .cards
        .iter()
        .find(|c| c.session.as_ref() == Some(&session));
    let status = card.map(|c| c.status);
    let alive = status.is_some_and(|s| !matches!(s, Status::Exited { .. }));
    let agents = st
        .sessions
        .get(&session)
        .map_or(&[][..], |s| s.view.agents());
    let mut watch = vec![(MAIN.to_owned(), session)];
    watch.extend(agents.iter().map(|a| (a.id.clone(), a.path.clone())));
    st.timeline.watch(ctx, watch);
    let runs = |a: &AgentSummary| alive && a.status == AgentStatus::Running;
    st.timeline.relist(|id| {
        if id == MAIN {
            // One that needs input is in the call that asks, or a bell rang for its last turn.
            let busy = status == Some(Status::Busy);
            return Pulse {
                alive,
                working: busy || status == Some(Status::Attention),
                busy,
                held: false,
            };
        }
        let agent = agents.iter().find(|a| a.id == id && runs(a));
        let children = |a: &AgentSummary| {
            let of = |c: &&AgentSummary| c.parent_id.as_ref() == Some(&a.id) && runs(c);
            agents.iter().filter(of).count()
        };
        Pulse {
            alive,
            working: agent.is_some(),
            busy: agent.is_some(),
            held: agent.is_some_and(|a| held(a, children(a))),
        }
    });
    sessions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: f64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs_f64(1_000_000. + secs)
    }

    fn span(key: &str, start: f64, end: Option<f64>, state: SpanState) -> Arc<Span> {
        Arc::new(Span {
            key: key.to_owned(),
            kind: SpanKind::Tool,
            state,
            title: "bash".to_owned(),
            label: format!("Step {key}"),
            detail: "cargo test".to_owned(),
            start: at(start),
            start_known: true,
            end: end.map(at),
            end_known: end.is_some(),
            call: Some(key.to_owned()),
        })
    }

    fn done(key: &str, start: f64, end: f64) -> Arc<Span> {
        span(key, start, Some(end), SpanState::Done)
    }

    fn track(id: &str, spans: Vec<Arc<Span>>, jobs: Vec<Arc<Span>>, last: f64) -> Arc<Track> {
        Arc::new(Track {
            id: id.to_owned(),
            spans,
            jobs,
            earlier: false,
            last: Some(at(last)),
        })
    }

    const ALL: Pulse = Pulse {
        alive: true,
        working: true,
        busy: true,
        held: false,
    };

    fn state(tracks: Vec<Arc<Track>>, pulse: Pulse, query: &str) -> TimelineState {
        let mut st = TimelineState {
            tracks: Arc::new(tracks),
            rev: Some(1),
            query: query.to_owned(),
            ..TimelineState::default()
        };
        st.relist(|_| pulse);
        st
    }

    fn keys(st: &TimelineState) -> Vec<(&str, bool, Vec<&str>)> {
        st.lanes
            .iter()
            .map(|l| {
                let keys = l.spans.iter().map(|s| s.key.as_str()).collect();
                (l.agent.as_str(), l.jobs, keys)
            })
            .collect()
    }

    #[test]
    fn work_at_the_same_time_gets_rows_of_its_own() {
        let spans = vec![
            done("a", 0., 10.),
            done("b", 2., 4.),
            done("c", 4., 6.),
            span("d", 10., None, SpanState::Running),
        ];
        let jobs = vec![done("j", 1., 3.)];
        let st = state(vec![track("A", spans, jobs, 10.)], ALL, "");
        assert_eq!(
            keys(&st),
            [
                ("A", false, vec!["a", "d"]),
                ("A", false, vec!["b", "c"]),
                ("A", true, vec!["j"]),
            ]
        );
        // Ten at once still fit, on top of each other.
        let many = (0..10).map(|n| done(&n.to_string(), n as f64 / 10., 50.));
        let rows = pack(many.collect());
        assert_eq!(rows.len(), ROWS);
        assert_eq!(rows.iter().map(Vec::len).sum::<usize>(), 10);
    }

    #[test]
    fn another_session_shows_nothing_of_the_one_before() {
        const PATIENCE: Duration = Duration::from_secs(20);
        let dir = tempfile::tempdir().unwrap();
        let session = |name: &str| {
            let path = dir.path().join(format!("{name}.jsonl"));
            let line = |id: &str, failed: bool| {
                format!(
                    "{{\"type\":\"custom\",\"customType\":\"tool_execution_start\",\"data\":{{\"toolCallId\":\"{id}\",\"toolName\":\"bash\",\"startedAt\":\"2026-10-21T10:00:04.100Z\"}},\"id\":\"s\",\"timestamp\":\"2026-10-21T10:00:04.200Z\"}}\n\
                     {{\"type\":\"message\",\"id\":\"r\",\"timestamp\":\"2026-10-21T10:00:10.000Z\",\"message\":{{\"role\":\"toolResult\",\"toolCallId\":\"{id}\",\"toolName\":\"bash\",\"content\":[],\"isError\":{failed},\"timestamp\":1792576810000}}}}\n"
                )
            };
            std::fs::write(&path, line(name, name == "a")).unwrap();
            path
        };
        let (a, b) = (session("a"), session("b"));
        let (wake, woken) = std::sync::mpsc::channel();
        let wake = std::sync::Mutex::new(wake);
        let ctx = crate::runtime::Runtime::new(move |_| {
            let _ = wake.lock().unwrap().send(());
        });
        let mut st = TimelineState::default();
        // As `prepare` does it on every frame; a subagent has the same name in both sessions.
        let frame = |st: &mut TimelineState, session: &PathBuf| {
            st.show(session.clone());
            let agents = [MAIN, "Scout"].map(|id| (id.to_owned(), session.clone()));
            st.watch(&ctx, agents.to_vec());
            st.relist(|_| ALL);
        };
        frame(&mut st, &a);
        while st.reading() {
            woken.recv_timeout(PATIENCE).expect("a is read");
            frame(&mut st, &a);
        }
        // Once per agent.
        assert_eq!((st.failed(), st.lanes()[0].spans[0].key.as_str()), (2, "a"));
        st.picked = Some(Pick::of(&st.lanes[0], &st.lanes[0].spans[0]));

        st.show(b.clone());
        assert!(st.reading() && st.lanes().is_empty() && !st.earlier());
        assert_eq!((st.failed(), st.running(), &st.picked), (0, false, &None));
        frame(&mut st, &b);
        while st.reading() {
            assert!(st.lanes().is_empty());
            woken.recv_timeout(PATIENCE).expect("b is read");
            frame(&mut st, &b);
        }
        let keys = st.lanes().iter().flat_map(|l| &l.spans).map(|s| &s.key);
        assert!(keys.clone().any(|k| k == "b") && !keys.clone().any(|k| k == "a"));
        assert_eq!(st.failed(), 0);

        // A new subagent of the same session starts nothing over.
        st.watch(&ctx, vec![(MAIN.to_owned(), b.clone())]);
        assert!(!st.reading() && !st.lanes().is_empty());
    }

    #[test]
    fn either_of_two_jobs_with_the_same_id_can_be_chosen() {
        // omp's id and the call that started it.
        let (first, second) = ("bash-1\u{1f}c1", "bash-1\u{1f}c2");
        let jobs = vec![done(first, 0., 5.), done(second, 10., 20.)];
        let st = state(
            vec![track("A", Vec::new(), jobs, 20.)],
            Pulse::default(),
            "",
        );
        for key in [first, second] {
            let lane = &st.lanes()[0];
            let span = lane.spans.iter().find(|s| s.key == key).unwrap();
            let (_, found) = st.find(&Pick::of(lane, span)).unwrap();
            assert_eq!(found.start, span.start);
        }
    }

    #[test]
    fn nothing_runs_on_once_the_process_is_gone() {
        let tracks = || {
            vec![track(
                MAIN,
                vec![span("a", 0., None, SpanState::Running)],
                vec![span("j", 5., None, SpanState::Running)],
                20.,
            )]
        };
        let idle = Pulse {
            alive: true,
            ..Pulse::default()
        };
        let st = state(tracks(), idle, "");
        // Between turns the call is over, the job it left behind is not.
        assert_eq!(st.lanes[0].spans[0].state, SpanState::Stopped);
        assert_eq!(st.lanes[0].spans[0].end, Some(at(20.)));
        assert!(!st.lanes[0].spans[0].end_known);
        assert_eq!(st.lanes[1].spans[0].end, None);
        let st = state(tracks(), Pulse::default(), "");
        assert_eq!(st.lanes[1].spans[0].state, SpanState::Stopped);
        // Its last step is where the picture ends, however long ago that was.
        assert_eq!(st.view(at(90_000.)).now, at(20.));
    }

    #[test]
    fn a_turn_omp_has_not_written_yet_shows_as_a_guess() {
        let tracks = || vec![track("A", vec![done("a", 0., 10.)], Vec::new(), 12.)];
        let st = state(tracks(), ALL, "");
        let now = st.lanes[0].spans.last().expect("the turn");
        assert_eq!((now.start, now.end), (at(12.), None));
        assert!(!now.start_known);
        assert_eq!(now.kind, SpanKind::Model);
        let st = state(tracks(), Pulse { held: true, ..ALL }, "");
        assert_eq!(st.lanes[0].spans[1].kind, SpanKind::Wait);
        // Not while a search leaves gaps of its own.
        let st = state(tracks(), ALL, "cargo");
        assert_eq!(keys(&st), [("A", false, vec!["a"])]);
    }

    #[test]
    fn a_search_keeps_matching_steps_or_all_of_a_matching_agent() {
        let mut other = (*done("x", 0., 1.)).clone();
        other.detail = "Src/Main.rs".to_owned();
        let tracks = vec![
            track(MAIN, vec![done("a", 0., 1.), Arc::new(other)], vec![], 1.),
            track("Scout", vec![done("b", 0., 1.)], vec![], 1.),
        ];
        let idle = Pulse::default();
        assert_eq!(
            keys(&state(tracks.clone(), idle, "main.RS")),
            [(MAIN, false, vec!["x"])]
        );
        assert_eq!(
            keys(&state(tracks, idle, "scout")),
            [("Scout", false, vec!["b"])]
        );
    }

    #[test]
    fn the_view_follows_the_newest_until_it_is_moved_and_again_once_back() {
        let spans = vec![done("a", 0., 10.), done("b", 7200., 7210.)];
        let mut st = state(vec![track("A", spans, vec![], 7210.)], ALL, "");
        let view = st.view(at(7300.));
        assert_eq!(view.now, at(7300.));
        assert!(view.from > at(7300. - 1801.) && view.to > view.now);

        st.pan(-0.5, at(7300.));
        assert!(!st.follows());
        let moved = st.view(at(7300.));
        assert!((seconds(moved.to, view.to) - view.len() / 2.).abs() < 1.);
        // It stays there while time goes on.
        assert_eq!(st.view(at(7400.)).to, moved.to);
        st.pan(-50., at(7300.));
        assert!(st.view(at(7300.)).from <= at(0.));
        let far = st.view(at(7300.)).to;
        st.pan(0.1, at(7300.));
        assert!(
            st.view(at(7300.)).to > far,
            "not lost beyond the first step"
        );
        st.pan(80., at(7300.));
        assert!(st.follows());

        // A drag arrives as many short moves.
        for _ in 0..100 {
            st.pan(-0.005, at(7300.));
        }
        let moved = st.view(at(7300.));
        assert!((seconds(moved.to, view.to) - view.len() / 2.).abs() < 1.);

        st.set_len(None);
        let all = st.view(at(7300.));
        assert!(all.from <= at(0.));
        st.zoom(0.5, 0.5, at(7300.));
        assert!((st.view(at(7300.)).len() - all.len() / 2.).abs() < 100.);
    }

    #[test]
    fn short_steps_side_by_side_are_one_block_that_shows_the_failure() {
        let mut spans: Vec<_> = (0..50)
            .map(|n| done(&n.to_string(), n as f64, 0.5 + n as f64))
            .collect();
        spans[20] = span("20", 20., Some(20.5), SpanState::Failed);
        spans.push(done("long", 600., 1200.));
        let lane = Lane {
            agent: "A".to_owned(),
            jobs: false,
            spans,
        };
        let view = View {
            from: at(0.),
            to: at(1200.),
            now: at(1200.),
        };
        let drawn = blocks(&lane, &view, 120.);
        assert!(drawn.len() < 6, "{drawn:?}");
        assert!(drawn.iter().any(|b| b.state == SpanState::Failed));
        let last = drawn.last().expect("the long one");
        assert_eq!((last.x, last.w), (60., 60.));
        // Pointing at the heap finds the failure, pointing next to a bar the bar.
        assert_eq!(span_at(&lane, &view, 120., 2.), Some(20));
        assert_eq!(span_at(&lane, &view, 120., 57.), Some(50));
        assert_eq!(span_at(&lane, &view, 120., 30.), None);
    }

    #[test]
    fn ticks_are_round_and_never_crowded() {
        let view = View {
            from: at(0.),
            to: at(1800.),
            now: at(1800.),
        };
        let ticks = view.ticks(600.);
        assert_eq!(
            ticks.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>(),
            ["−5 m", "−10 m", "−15 m", "−20 m", "−25 m", "−30 m"]
        );
        assert_eq!(ticks[0].0, 500.);
        assert_eq!(before(90), "−1 m 30");
        assert_eq!(before(93_600), "−1 d 02");
    }

    #[test]
    fn failures_are_visited_from_the_newest_and_brought_on_screen() {
        let failed = |key: &str, start: f64| span(key, start, Some(start + 1.), SpanState::Failed);
        let tracks = vec![
            track(
                "A",
                vec![failed("old", 10.), done("x", 8300., 8301.)],
                vec![],
                9001.,
            ),
            track("B", vec![failed("new", 8000.)], vec![], 8001.),
        ];
        let mut st = state(tracks, Pulse::default(), "");
        assert_eq!(st.failed(), 2);
        let now = at(99_999.);
        let mut seen = Vec::new();
        for _ in 0..3 {
            st.failure(now);
            let pick = st.picked.clone().expect("a failure");
            let (_, span) = st.find(&pick).expect("its span");
            let view = st.view(now);
            assert!(view.from <= span.start && span.start <= view.to);
            seen.push(pick.key);
        }
        assert_eq!(seen, ["new", "old", "new"]);

        // By keyboard: along the agent, then to the closest step of the next one.
        st.step(Step::Up, now);
        assert_eq!(st.picked.as_ref().map(|p| p.key.as_str()), Some("x"));
        st.step(Step::Earlier, now);
        assert_eq!(st.picked.as_ref().map(|p| p.key.as_str()), Some("old"));
        st.step(Step::Earlier, now);
        assert_eq!(st.picked.as_ref().map(|p| p.key.as_str()), Some("old"));
    }

    #[test]
    fn a_step_opens_where_it_was_made() {
        let call = done("c", 0., 1.);
        let pick = |agent: &str| Pick {
            agent: agent.to_owned(),
            jobs: false,
            key: "c".to_owned(),
        };
        assert_eq!(
            TimelineState::place(&pick(MAIN), &call),
            Place::Session(Some(Call {
                id: "c".to_owned(),
                tool: call.title.clone(),
                end: Some(at(1.)),
            }))
        );
        let mut reply = (*call).clone();
        reply.call = None;
        reply.kind = SpanKind::Model;
        assert_eq!(
            TimelineState::place(&pick("A"), &reply),
            Place::Agent("A".to_owned(), Anchor::Response(at(0.)))
        );
    }
}
