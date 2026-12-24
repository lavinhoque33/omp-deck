//! When the agents of a session did what, for the dashboard's Timeline: every model turn, tool
//! call, wait and background job as a span of time, read from omp's transcripts.
//!
//! omp writes almost every time itself: `tool_execution_start` has the start of a call, its
//! `toolResult` the end; a background job starts with the call that launched it and ends where a
//! `job_result`, a `wait` result or an `async-result` says so. A time the file does not have is
//! filled in from its neighbours and marked (`start_known` / `end_known`).

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use memchr::memmem;
use serde::Deserialize;

use super::activity::{
    Content, MessageEntry, ROLE_PEEK, argument_summary, parse, summarize, tombstone_of,
    tool_intent, tool_summary,
};
use super::follow::{Feed, Follower};
use super::scan::is_wait_tool;
use super::tail::{
    self, LineTail, from_epoch_ms, line_timestamp, line_type, parse_iso, result_end, simple_str,
};

/// How far back a transcript is read.
const START_WINDOW: u64 = 4 * 1024 * 1024;
/// Spans kept per track, and how many more may gather before the oldest are dropped.
const MAX_SPANS: usize = 1000;
const MAX_JOBS: usize = 400;
const SPARE: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpanKind {
    /// The model thought or wrote.
    Model,
    Tool,
    /// A call that only waits: for other agents, jobs, messages or the user.
    Wait,
    /// Work a tool call left running in the background.
    Job,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpanState {
    /// Nothing in the transcript ends it.
    Running,
    Done,
    Failed,
    /// Cut off, not finished: the user, a kill or the end of the process.
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    /// The tool call, the assistant message or the job ([`job_key`]). Unique within its list.
    pub key: String,
    pub kind: SpanKind,
    pub state: SpanState,
    /// Tool name, job type, `Reply` or `Thinking`.
    pub title: String,
    /// What it is for, in one line: the agent's own words when it gave any.
    pub label: String,
    /// The command, path or pattern when `label` does not say it.
    pub detail: String,
    pub start: SystemTime,
    pub start_known: bool,
    /// `None` while it runs.
    pub end: Option<SystemTime>,
    pub end_known: bool,
    /// The tool call to show in the transcript (a job: the one that started it).
    pub call: Option<String>,
}

/// One transcript.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    pub id: String,
    /// Model turns, tool calls and waits, in the order they were written. Calls of one turn
    /// overlap.
    pub spans: Vec<Arc<Span>>,
    /// The background jobs its calls started. Agents started with `task` have their own track.
    pub jobs: Vec<Arc<Span>>,
    /// The transcript has more before the first span.
    pub earlier: bool,
    /// The last thing written.
    pub last: Option<SystemTime>,
}

#[derive(Deserialize)]
struct StartLine {
    data: Start,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Start {
    tool_call_id: String,
    tool_name: String,
    #[serde(default)]
    started_at: Option<String>,
    #[serde(default)]
    args: Option<serde_json::Value>,
    #[serde(default)]
    intent: Option<String>,
}

#[derive(Deserialize)]
struct ResultLine {
    message: WithDetails,
}

#[derive(Deserialize)]
struct WithDetails {
    #[serde(default)]
    details: Option<Details>,
}

#[derive(Default, Deserialize)]
struct Details {
    /// The call itself went on in the background.
    #[serde(rename = "async", default)]
    background: Option<Background>,
    /// What a command that returned left running.
    #[serde(rename = "backgroundJobs", default)]
    left: Vec<Left>,
    #[serde(default)]
    jobs: Vec<Job>,
    #[serde(rename = "exitCode", default)]
    exit_code: Option<i64>,
}

#[derive(Deserialize)]
struct Background {
    #[serde(rename = "jobId", default)]
    job_id: Option<String>,
    #[serde(rename = "type", default)]
    kind: Option<String>,
}

#[derive(Deserialize)]
struct Left {
    id: String,
    #[serde(default)]
    label: String,
}

/// A job as a `wait` result (`id`) or an `async-result` (`jobId`) describes it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    #[serde(alias = "jobId")]
    id: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    intent: Option<String>,
    #[serde(default)]
    duration_ms: Option<f64>,
    #[serde(default)]
    settled_at_ms: Option<f64>,
    #[serde(default)]
    agent_id: Option<String>,
}

#[derive(Deserialize)]
struct JobResultLine {
    data: JobResult,
}

#[derive(Deserialize)]
struct JobResult {
    result: JobOutcome,
}

#[derive(Deserialize)]
struct JobOutcome {
    #[serde(default)]
    details: Option<Details>,
    #[serde(rename = "isError", default)]
    is_error: bool,
}

/// `label` for the bar, `detail` when it says something else.
fn wording(name: &str, args: Option<&serde_json::Value>, intent: Option<&str>) -> (String, String) {
    let null = serde_json::Value::Null;
    let args = args.unwrap_or(&null);
    let what = argument_summary(name, args);
    match tool_intent(args, intent) {
        Some(intent) => {
            let what = what.filter(|what| *what != intent);
            (intent, what.unwrap_or_default())
        }
        None if args.is_null() => (String::new(), String::new()),
        None => (tool_summary(name, args, None), String::new()),
    }
}

fn kind_of(tool: &str) -> SpanKind {
    if is_wait_tool(tool) || tool == "ask" {
        SpanKind::Wait
    } else {
        SpanKind::Tool
    }
}

/// Between a job's id and the call that started it; in neither of them.
const OF_CALL: char = '\u{1f}';

/// omp gives a job's id to a later one again once it was restarted (`bash-1`), so the call that
/// started it is part of its name. The same however much of the transcript was read.
fn job_key(id: &str, call: Option<&str>) -> String {
    match call {
        Some(call) => format!("{id}{OF_CALL}{call}"),
        None => id.to_owned(),
    }
}

/// Whether `span` is a job omp calls `id`.
fn is_job(span: &Span, id: &str) -> bool {
    let rest = span.key.strip_prefix(id);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(OF_CALL))
}

/// Drops the oldest spans once `SPARE` too many gathered; returns how many.
fn trim(spans: &mut Vec<Arc<Span>>, max: usize) -> usize {
    if spans.len() < max + SPARE {
        return 0;
    }
    let old = spans.len() - max;
    spans.drain(..old);
    old
}

#[derive(Default)]
struct TrackFeed {
    track: Track,
    /// Calls without a result, by id: where they are in `track.spans`.
    open: HashMap<String, usize>,
    /// The last message was the model's.
    replying: bool,
    killed: bool,
}

impl TrackFeed {
    fn new(id: String, earlier: bool) -> Self {
        TrackFeed {
            track: Track {
                id,
                earlier,
                ..Track::default()
            },
            ..TrackFeed::default()
        }
    }

    fn apply_line(&mut self, line: &[u8]) {
        let at = line_timestamp(line);
        match line_type(line) {
            Some("message") => self.apply_message(line, at),
            Some("custom") => self.apply_custom(line, at),
            Some("custom_message") => {
                if simple_str(line, "customType", 120) == Some("async-result")
                    && let Some(at) = at
                    && let Some(CustomDetails { details: Some(d) }) = parse(line, "async-result")
                {
                    for job in d.jobs {
                        self.job_note(job, at);
                    }
                }
            }
            _ => {}
        }
        self.track.last = self.track.last.max(at);
    }

    fn apply_message(&mut self, line: &[u8], at: Option<SystemTime>) {
        let head = &line[..line.len().min(ROLE_PEEK)];
        let Some(role) = simple_str(head, "role", ROLE_PEEK) else {
            return;
        };
        match role {
            "assistant" => {
                // omp writes every result before it asks the model again, so a call still open
                // here never got one.
                if !std::mem::replace(&mut self.replying, true) {
                    self.cut_off(self.track.last, false);
                }
                self.apply_assistant(line, at);
            }
            "toolResult" => {
                self.replying = false;
                self.apply_result(line, at);
            }
            _ => self.replying = false,
        }
    }

    fn apply_assistant(&mut self, line: &[u8], at: Option<SystemTime>) {
        let Some(entry) = parse::<MessageEntry>(line, "assistant") else {
            return;
        };
        let message = entry.message;
        let Some(start) = message.timestamp.and_then(from_epoch_ms).or(at) else {
            return;
        };
        let took = message
            .duration
            .filter(|ms| ms.is_finite() && *ms >= 0.)
            .map(|ms| Duration::from_millis(ms as u64));
        let end = took
            .and_then(|took| start.checked_add(took))
            .or(at)
            .unwrap_or(start)
            .max(start);
        let (text, parts) = match message.content {
            Some(Content::Text(text)) => (text, Vec::new()),
            Some(Content::Parts(parts)) => {
                let text = parts
                    .iter()
                    .filter(|p| p.kind.as_deref() == Some("text"))
                    .find_map(|p| p.text.clone().filter(|t| !t.trim().is_empty()));
                (text.unwrap_or_default(), parts)
            }
            None => (String::new(), Vec::new()),
        };
        let mut span = Span {
            key: entry.id.unwrap_or_default(),
            kind: SpanKind::Model,
            state: match message.stop_reason.as_deref() {
                Some("error") => SpanState::Failed,
                Some("aborted") => SpanState::Stopped,
                _ => SpanState::Done,
            },
            title: if text.is_empty() { "Thinking" } else { "Reply" }.to_owned(),
            label: summarize(&text),
            detail: String::new(),
            start,
            start_known: message.timestamp.is_some(),
            end: Some(end),
            end_known: took.is_some() || at.is_some(),
            call: None,
        };
        if let Some(error) = message.error_message {
            let error = summarize(&error);
            if span.label.is_empty() {
                span.label = error;
            } else {
                span.detail = error;
            }
        }
        self.push(span);
        for part in parts {
            if part.kind.as_deref() != Some("toolCall") {
                continue;
            }
            let (Some(call), Some(name)) = (part.id, part.name) else {
                continue;
            };
            let (label, detail) = wording(&name, part.arguments.as_ref(), part.intent.as_deref());
            if let Some(&i) = self.open.get(&call) {
                let span = Arc::make_mut(&mut self.track.spans[i]);
                (span.label, span.detail) = (label, detail);
                continue;
            }
            self.call(call, name, label, detail, end, false);
        }
    }

    /// A tool call that starts now.
    fn call(
        &mut self,
        id: String,
        name: String,
        label: String,
        detail: String,
        start: SystemTime,
        start_known: bool,
    ) {
        self.push(Span {
            key: id.clone(),
            kind: kind_of(&name),
            state: SpanState::Running,
            title: name,
            label,
            detail,
            start,
            start_known,
            end: None,
            end_known: false,
            call: Some(id.clone()),
        });
        self.open.insert(id, self.track.spans.len() - 1);
    }

    fn push(&mut self, span: Span) {
        let dropped = trim(&mut self.track.spans, MAX_SPANS);
        if dropped > 0 {
            self.track.earlier = true;
            self.open.retain(|_, i| match i.checked_sub(dropped) {
                Some(moved) => {
                    *i = moved;
                    true
                }
                None => false,
            });
        }
        self.track.spans.push(Arc::new(span));
    }

    fn apply_result(&mut self, line: &[u8], at: Option<SystemTime>) {
        let Some(call) = simple_str(line, "toolCallId", ROLE_PEEK + 200) else {
            return;
        };
        let tool = simple_str(line, "toolName", ROLE_PEEK + 400).unwrap_or_default();
        let (failed, returned) = result_end(line);
        let Some(end) = returned.or(at) else {
            return;
        };
        // Only a call that left work running and a wait have details worth reading; a key in
        // the output itself is escaped and does not match.
        let waited = is_wait_tool(tool) && memmem::find(line, b"\"jobs\":").is_some();
        let details = if waited
            || memmem::find(line, b"\"async\":").is_some()
            || memmem::find(line, b"\"backgroundJobs\":").is_some()
        {
            parse::<ResultLine>(line, "tool result").and_then(|l| l.message.details)
        } else {
            None
        }
        .unwrap_or_default();
        let known = self.open.remove(call).map(|i| {
            let span = Arc::make_mut(&mut self.track.spans[i]);
            span.end = Some(end.max(span.start));
            span.end_known = true;
            span.state = if failed {
                SpanState::Failed
            } else {
                SpanState::Done
            };
            // Started its agents and went on.
            if details.background.is_some() {
                span.kind = SpanKind::Tool;
            }
            Arc::clone(&self.track.spans[i])
        });
        let job = |id: &str, title: String| Span {
            key: job_key(id, Some(call)),
            kind: SpanKind::Job,
            state: SpanState::Running,
            title,
            label: known.as_ref().map_or_else(String::new, |c| c.label.clone()),
            detail: known
                .as_ref()
                .map_or_else(String::new, |c| c.detail.clone()),
            start: known.as_ref().map_or(end, |c| c.start),
            start_known: known.as_ref().is_some_and(|c| c.start_known),
            end: None,
            end_known: false,
            call: Some(call.to_owned()),
        };
        if let Some(Background { job_id, kind }) = details.background
            && kind.as_deref() != Some("task")
        {
            self.start_job(job(
                job_id.as_deref().unwrap_or(call),
                kind.unwrap_or_else(|| tool.to_owned()),
            ));
        }
        let several = details.left.len() > 1;
        for left in details.left {
            let mut span = job(&left.id, tool.to_owned());
            // Somewhere in the command; the call says only when the command began.
            span.start_known = false;
            span.detail = summarize(&left.label);
            if several || span.label.is_empty() {
                std::mem::swap(&mut span.label, &mut span.detail);
            }
            self.start_job(span);
        }
        if waited {
            for job in details.jobs {
                self.job_note(job, end);
            }
        }
    }

    fn start_job(&mut self, job: Span) {
        if trim(&mut self.track.jobs, MAX_JOBS) > 0 {
            self.track.earlier = true;
        }
        self.track.jobs.push(Arc::new(job));
    }

    /// Something in the transcript tells how a job is doing at `at`.
    fn job_note(&mut self, note: Job, at: SystemTime) {
        if note.kind == "task" || note.agent_id.is_some() {
            return;
        }
        let state = match note.status.as_str() {
            "running" | "queued" | "pending" => SpanState::Running,
            "completed" => SpanState::Done,
            "failed" => SpanState::Failed,
            _ => SpanState::Stopped,
        };
        let took = note
            .duration_ms
            .filter(|ms| ms.is_finite() && *ms >= 0.)
            .map(|ms| Duration::from_millis(ms as u64));
        let settled = note.settled_at_ms.and_then(from_epoch_ms);
        // Ids come back once omp was restarted: the last one is meant.
        let mut jobs = self.track.jobs.iter_mut().rev();
        if let Some(job) = jobs.find(|j| is_job(j, &note.id)) {
            if state == SpanState::Running {
                return;
            }
            let job = Arc::make_mut(job);
            if job.end.is_none() || !job.end_known {
                let end = settled
                    .or_else(|| job.start.checked_add(took?))
                    .unwrap_or(at);
                job.end = Some(end.max(job.start));
                job.end_known = settled.is_some() || took.is_some();
            }
            job.state = state;
            return;
        }
        // Its start is before the part of the transcript that was read.
        let until = settled.unwrap_or(at);
        let label = summarize(note.intent.as_deref().unwrap_or(&note.label));
        let command = summarize(&note.label);
        self.start_job(Span {
            key: job_key(&note.id, None),
            kind: SpanKind::Job,
            state,
            title: note.kind,
            detail: if command == label {
                String::new()
            } else {
                command
            },
            label,
            start: took
                .and_then(|took| until.checked_sub(took))
                .unwrap_or(until),
            // An `async-result` can arrive long after the job ended.
            start_known: took.is_some() && (settled.is_some() || state == SpanState::Running),
            end: (state != SpanState::Running).then_some(until),
            end_known: settled.is_some(),
            call: None,
        });
    }

    fn apply_custom(&mut self, line: &[u8], at: Option<SystemTime>) {
        match simple_str(line, "customType", 120) {
            Some("tool_execution_start") => {
                let Some(StartLine { data }) = parse(line, "tool start") else {
                    return;
                };
                let started = data.started_at.and_then(|s| parse_iso(s.as_bytes()));
                let Some(start) = started.or(at) else {
                    return;
                };
                if let Some(&i) = self.open.get(&data.tool_call_id) {
                    let span = Arc::make_mut(&mut self.track.spans[i]);
                    span.start = start;
                    span.start_known = true;
                    return;
                }
                let (label, detail) =
                    wording(&data.tool_name, data.args.as_ref(), data.intent.as_deref());
                self.call(
                    data.tool_call_id,
                    data.tool_name,
                    label,
                    detail,
                    start,
                    true,
                );
            }
            Some("job_result") => {
                let (Some(call), Some(at)) = (simple_str(line, "toolCallId", ROLE_PEEK), at) else {
                    return;
                };
                let Some(outcome) =
                    parse::<JobResultLine>(line, "job result").map(|l| l.data.result)
                else {
                    return;
                };
                let details = outcome.details.unwrap_or_default();
                let failed = outcome.is_error || details.exit_code.is_some_and(|c| c != 0);
                // omp writes this for a call that went on in the background itself, one job, and
                // names it. Commands a call left running end by a `wait` or an `async-result`.
                let id = details.background.and_then(|b| b.job_id);
                let mut jobs = self.track.jobs.iter_mut().filter(|j| {
                    j.end.is_none()
                        && j.call.as_deref() == Some(call)
                        && id.as_deref().is_none_or(|id| is_job(j, id))
                });
                // Not said which of several: the transcript may tell later.
                if let (Some(job), None) = (jobs.next(), jobs.next()) {
                    let job = Arc::make_mut(job);
                    job.end = Some(at.max(job.start));
                    job.end_known = true;
                    job.state = if failed {
                        SpanState::Failed
                    } else {
                        SpanState::Done
                    };
                }
            }
            // The process ended, or another one took over after it had.
            Some("session_exit") => self.stop_everything(at, at.is_some()),
            Some("session_activation") => self.stop_everything(self.track.last.or(at), false),
            _ => {}
        }
    }

    /// Ends the calls that never got a result.
    fn cut_off(&mut self, at: Option<SystemTime>, known: bool) {
        for (_, i) in self.open.drain() {
            stop(&mut self.track.spans[i], at, known);
        }
    }

    fn stop_everything(&mut self, at: Option<SystemTime>, known: bool) {
        self.cut_off(at, known);
        for job in &mut self.track.jobs {
            if job.end.is_none() {
                stop(job, at, known);
            }
        }
    }
}

fn stop(span: &mut Arc<Span>, at: Option<SystemTime>, known: bool) {
    let span = Arc::make_mut(span);
    span.end = Some(at.map_or(span.start, |at| at.max(span.start)));
    span.end_known = known;
    span.state = SpanState::Stopped;
}

#[derive(Deserialize)]
struct CustomDetails {
    #[serde(default)]
    details: Option<Details>,
}

struct Watched {
    path: PathBuf,
    tail: LineTail,
    feed: TrackFeed,
    /// The feed as last published.
    shown: Arc<Track>,
}

impl Watched {
    fn new(id: String, path: PathBuf) -> io::Result<Self> {
        let mut tail = LineTail::new(path.clone());
        tail.seek_start_window(START_WINDOW)?;
        let feed = TrackFeed::new(id, tail.offset() > 0);
        Ok(Watched {
            path,
            tail,
            shown: Arc::new(feed.track.clone()),
            feed,
        })
    }

    fn refresh(&mut self, stop: &AtomicBool) -> io::Result<bool> {
        let mut changed = false;
        while !stop.load(Ordering::Relaxed) {
            let chunk = self.tail.poll()?;
            if chunk.reset {
                self.feed = TrackFeed::new(std::mem::take(&mut self.feed.track.id), false);
                changed = true;
            }
            for line in tail::lines(&chunk.data) {
                self.feed.apply_line(line);
                changed = true;
            }
            if !chunk.more {
                break;
            }
        }
        if !self.feed.killed
            && let Ok(md) = fs::symlink_metadata(tombstone_of(&self.path))
            && md.is_file()
        {
            self.feed.killed = true;
            let at = md.modified().ok();
            self.feed
                .stop_everything(at.or(self.feed.track.last), at.is_some());
            changed = true;
        }
        if changed {
            self.shown = Arc::new(self.feed.track.clone());
        }
        Ok(changed)
    }
}

/// Reads the spans of a set of transcripts.
#[derive(Default)]
pub struct Timeline {
    watched: Vec<Watched>,
}

impl Feed for Timeline {
    type View = Vec<Arc<Track>>;
    const THREAD: &'static str = "deck-timeline";

    fn follow(&mut self, agents: Vec<(String, PathBuf)>) -> bool {
        let order = |w: &[Watched]| w.iter().map(|w| w.path.clone()).collect::<Vec<_>>();
        let before = order(&self.watched);
        let mut old: HashMap<PathBuf, Watched> = self
            .watched
            .drain(..)
            .map(|w| (w.path.clone(), w))
            .collect();
        for (id, path) in agents {
            // A transcript that is not there yet is tried again with the next poll.
            if let Some(w) = old.remove(&path) {
                self.watched.push(w);
            } else if let Ok(w) = Watched::new(id, path) {
                self.watched.push(w);
            }
        }
        order(&self.watched) != before
    }

    fn refresh(&mut self, stop: &AtomicBool) -> io::Result<bool> {
        let mut changed = false;
        let mut error = None;
        self.watched.retain_mut(|w| match w.refresh(stop) {
            Ok(read) => {
                changed |= read;
                true
            }
            Err(e) => {
                if !matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
                ) {
                    error = Some(e);
                    return true;
                }
                changed = true;
                false
            }
        });
        match error {
            Some(e) => Err(e),
            None => Ok(changed),
        }
    }

    fn view(&self) -> Vec<Arc<Track>> {
        self.watched.iter().map(|w| Arc::clone(&w.shown)).collect()
    }
}

/// Follows a set of transcripts; `latest()` has a track for each one that can be read, in the
/// order they were given.
pub type TimelineWatcher = Follower<Timeline>;

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(lines: &[&str]) -> TrackFeed {
        let mut feed = TrackFeed::new("A".to_owned(), false);
        for line in lines {
            feed.apply_line(line.as_bytes());
        }
        feed
    }

    /// Seconds after 10:00:00.
    fn secs(at: SystemTime) -> f64 {
        let base = parse_iso(b"2026-10-21T10:00:00.000Z").unwrap();
        at.duration_since(base).unwrap().as_secs_f64()
    }

    fn times(span: &Span) -> (f64, Option<f64>) {
        (secs(span.start), span.end.map(secs))
    }

    // 1792576800000 = 2026-10-21T10:00:00.000Z
    const ASK_TWO: &str = r#"{"type":"message","id":"m1","parentId":null,"timestamp":"2026-10-21T10:00:04.000Z","message":{"role":"assistant","content":[{"type":"text","text":"Running both"},{"type":"toolCall","id":"c1","name":"bash","arguments":{"i":"Testing the service","command":"cargo test -p deck-service"}},{"type":"toolCall","id":"c2","name":"read","arguments":{"path":"src/lib.rs"}}],"duration":3000.4,"stopReason":"toolUse","timestamp":1792576801000}}"#;
    const C1_STARTS: &str = r#"{"type":"custom","customType":"tool_execution_start","data":{"toolCallId":"c1","toolName":"bash","startedAt":"2026-10-21T10:00:04.100Z"},"id":"s1","parentId":"m1","timestamp":"2026-10-21T10:00:04.200Z"}"#;
    // Written once the call before it is back.
    const C2_FAILS: &str = r#"{"type":"message","id":"r2","parentId":"m1","timestamp":"2026-10-21T10:00:30.000Z","message":{"role":"toolResult","toolCallId":"c2","toolName":"read","content":[{"type":"text","text":"no \"isError\":false here"}],"details":{},"isError":true,"timestamp":1792576805000}}"#;
    const C1_IS_A_JOB: &str = r#"{"type":"message","id":"r1","parentId":"m1","timestamp":"2026-10-21T10:00:10.000Z","message":{"role":"toolResult","toolCallId":"c1","toolName":"bash","content":[],"details":{"async":{"state":"running","jobId":"cargo-test","type":"bash"}},"isError":false,"timestamp":1792576810000}}"#;

    #[test]
    fn a_turn_its_calls_and_the_job_one_left_behind() {
        let mut feed = feed(&[ASK_TWO, C1_STARTS, C1_IS_A_JOB, C2_FAILS]);
        let spans = &feed.track.spans;
        assert_eq!(spans.len(), 3);
        assert_eq!(
            (
                spans[0].kind,
                spans[0].title.as_str(),
                spans[0].label.as_str()
            ),
            (SpanKind::Model, "Reply", "Running both")
        );
        assert_eq!(times(&spans[0]), (1., Some(4.)));
        assert_eq!(
            (spans[1].label.as_str(), spans[1].detail.as_str()),
            ("Testing the service", "cargo test -p deck-service")
        );
        assert_eq!(times(&spans[1]), (4.1, Some(10.)));
        assert!(spans[1].start_known && spans[1].end_known);
        // No start of its own in the file: it can only have begun after the turn.
        assert_eq!(times(&spans[2]), (4., Some(5.)));
        assert!(!spans[2].start_known);
        assert_eq!(spans[2].state, SpanState::Failed);

        let job = &feed.track.jobs[0];
        assert!(is_job(job, "cargo-test") && !is_job(job, "cargo"));
        assert_eq!((job.kind, job.state), (SpanKind::Job, SpanState::Running));
        assert_eq!(times(job), (4.1, None));
        assert_eq!(job.call.as_deref(), Some("c1"));
        assert_eq!(job.label, "Testing the service");

        feed.apply_line(br#"{"type":"custom","customType":"job_result","data":{"toolCallId":"c1","toolName":"bash","result":{"content":[{"type":"text","text":"boom"}],"details":{"exitCode":101}}},"id":"j","parentId":"r1","timestamp":"2026-10-21T10:01:00.000Z","runtime":{"version":"19.8.9"}}"#);
        let job = &feed.track.jobs[0];
        assert_eq!(times(job), (4.1, Some(60.)));
        assert_eq!(job.state, SpanState::Failed);
        assert!(job.end_known);
    }

    #[test]
    fn a_wait_ends_the_jobs_it_heard_about_but_not_the_agents() {
        let feed = feed(&[
            ASK_TWO,
            C1_STARTS,
            C1_IS_A_JOB,
            C2_FAILS,
            r#"{"type":"custom","customType":"tool_execution_start","data":{"toolCallId":"w","toolName":"wait","startedAt":"2026-10-21T10:00:31.000Z"},"id":"s3","parentId":"r2","timestamp":"2026-10-21T10:00:31.000Z"}"#,
            r#"{"type":"message","id":"r3","parentId":"s3","timestamp":"2026-10-21T10:00:50.000Z","message":{"role":"toolResult","toolCallId":"w","toolName":"wait","content":[],"details":{"jobs":[{"id":"cargo-test","type":"bash","status":"failed","label":"cargo test","durationMs":36000,"settledAtMs":1792576840100},{"id":"lint","type":"bash","status":"running","label":"cargo clippy","intent":"Linting","durationMs":120000},{"id":"Scout","type":"task","status":"completed","label":"look","agentId":"Scout","durationMs":9}]},"isError":false,"timestamp":1792576850000}}"#,
        ]);
        let wait = feed.track.spans.last().unwrap();
        assert_eq!((wait.kind, wait.state), (SpanKind::Wait, SpanState::Done));
        assert_eq!(times(wait), (31., Some(50.)));
        let [test, lint] = feed.track.jobs.as_slice() else {
            panic!("{:?}", feed.track.jobs);
        };
        assert_eq!(times(test), (4.1, Some(40.1)));
        assert_eq!(test.state, SpanState::Failed);
        assert!(is_job(lint, "lint") && lint.end.is_none());
        assert_eq!(lint.label, "Linting");
        let begun = parse_iso(b"2026-10-21T09:58:50.000Z").unwrap();
        assert_eq!((lint.start, lint.start_known), (begun, true));
    }

    #[test]
    fn commands_left_running_by_a_finished_call_are_jobs() {
        let feed = feed(&[
            ASK_TWO,
            C1_STARTS,
            r#"{"type":"message","id":"r1","parentId":"m1","timestamp":"2026-10-21T10:00:10.000Z","message":{"role":"toolResult","toolCallId":"c1","toolName":"bash","content":[],"details":{"backgroundJobs":[{"id":"xvfb-1","token":3,"label":"Xvfb :9","observeOnly":true},{"id":"wm-1","token":4,"label":"openbox"}],"wallTimeMs":12},"isError":false,"timestamp":1792576810000}}"#,
            r#"{"type":"custom_message","customType":"async-result","content":"…","details":{"jobs":[{"jobId":"wm-1","type":"bash","status":"cancelled","label":"openbox","intent":"Testing the service","durationMs":20000,"holdsRun":false}]},"id":"a","parentId":"r1","timestamp":"2026-10-21T10:00:59.000Z"}"#,
        ]);
        let [server, wm] = feed.track.jobs.as_slice() else {
            panic!("{:?}", feed.track.jobs);
        };
        assert_eq!((server.label.as_str(), server.end), ("Xvfb :9", None));
        assert_eq!(server.detail, "Testing the service");
        assert!(!server.start_known);
        // Told long after it ended, and how long it ran.
        assert_eq!(times(wm), (4.1, Some(24.1)));
        assert_eq!((wm.state, wm.end_known), (SpanState::Stopped, true));
    }

    /// Call `c1` going on as the background job `id` at 10:00:`at`.
    fn goes_on(call: &str, id: &str, at: u64) -> String {
        C1_IS_A_JOB
            .replace("\"c1\"", &format!("\"{call}\""))
            .replace("cargo-test", id)
            .replace(
                "1792576810000",
                &(1_792_576_800_000 + at * 1000).to_string(),
            )
    }

    #[test]
    fn an_id_omp_gives_again_after_a_restart_names_another_job() {
        let restart = r#"{"type":"custom","customType":"session_activation","data":{},"id":"x","parentId":"r1","timestamp":"2026-10-21T10:00:20.000Z"}"#;
        let finished = r#"{"type":"custom_message","customType":"async-result","content":"…","details":{"jobs":[{"jobId":"bash-1","type":"bash","status":"completed","label":"x","durationMs":5000}]},"id":"a","parentId":"r1","timestamp":"2026-10-21T10:00:59.000Z"}"#;
        let lines = [
            ASK_TWO.to_owned(),
            goes_on("c1", "bash-1", 10),
            restart.to_owned(),
            goes_on("c2", "bash-1", 30),
            finished.to_owned(),
        ];
        let read = |from: usize| {
            let lines: Vec<&str> = lines[from..].iter().map(String::as_str).collect();
            feed(&lines).track.jobs
        };
        let all = read(0);
        let states: Vec<_> = all.iter().map(|j| (j.call.as_deref(), j.state)).collect();
        assert_eq!(
            states,
            [
                (Some("c1"), SpanState::Stopped),
                (Some("c2"), SpanState::Done)
            ]
        );
        assert_ne!(all[0].key, all[1].key);
        assert!(all.iter().all(|j| is_job(j, "bash-1")));
        // Reading only the end of the transcript gives the second one the same name.
        assert_eq!(read(3)[0].key, all[1].key);
    }

    #[test]
    fn an_outcome_goes_to_the_job_it_names_and_to_none_when_it_does_not_say() {
        let two = r#"{"type":"message","id":"r1","parentId":"m1","timestamp":"2026-10-21T10:00:10.000Z","message":{"role":"toolResult","toolCallId":"c1","toolName":"bash","content":[],"details":{"backgroundJobs":[{"id":"one","label":"a"},{"id":"two","label":"b"}]},"isError":false,"timestamp":1792576810000}}"#;
        let result = |details: &str| {
            format!(
                r#"{{"type":"custom","customType":"job_result","data":{{"toolCallId":"c1","toolName":"bash","result":{{"content":[],"details":{details}}}}},"id":"j","parentId":"r1","timestamp":"2026-10-21T10:01:00.000Z"}}"#
            )
        };
        let states = |details: &str| {
            let feed = feed(&[ASK_TWO, C1_STARTS, two, &result(details)]);
            let states: Vec<_> = feed.track.jobs.iter().map(|j| j.state).collect();
            states
        };
        use SpanState::{Failed, Running};
        assert_eq!(states(r#"{"exitCode":1}"#), [Running, Running]);
        assert_eq!(
            states(r#"{"exitCode":1,"async":{"state":"failed","jobId":"one","type":"bash"}}"#),
            [Failed, Running]
        );
    }

    #[test]
    fn a_result_fails_by_its_own_flag_wherever_it_stands() {
        let line = |details: &str, rest: &str| {
            format!(
                r#"{{"type":"message","id":"r1","parentId":"m1","timestamp":"2026-10-21T10:00:10.000Z","message":{{"role":"toolResult","toolCallId":"c1","toolName":"edit","content":[{{"type":"text","text":"\"isError\":true"}}],"details":{details},{rest}}}}}"#
            )
        };
        let end = |line: String| {
            let (failed, at) = result_end(line.as_bytes());
            (failed, at.map(secs))
        };
        let nested = r#"{"perFileResults":[{"isError":true,"timestamp":5}]}"#;
        assert_eq!(
            end(line(nested, r#""isError":false,"timestamp":1792576810000"#)),
            (false, Some(10.))
        );
        let long = format!(
            r#""isError":true,"useless":true,"timestamp":1792576810000,"prunedAt":1792576890000,"note":"{}""#,
            "x".repeat(400)
        );
        assert_eq!(end(line("{}", &long)), (true, Some(10.)));
        assert_eq!(
            end(line("{}", r#""timestamp":1792576810000"#)),
            (false, Some(10.))
        );
    }

    #[test]
    fn work_the_process_took_with_it_is_stopped_and_its_end_a_guess() {
        let mut feed = feed(&[ASK_TWO, C1_STARTS, C1_IS_A_JOB]);
        // Resumed the next day: the read never returned and the job is gone.
        feed.apply_line(br#"{"type":"custom","customType":"session_activation","data":{},"id":"x","parentId":"r1","timestamp":"2026-10-22T09:00:00.000Z"}"#);
        let read = &feed.track.spans[2];
        assert_eq!((read.state, read.end_known), (SpanState::Stopped, false));
        assert_eq!(times(read), (4., Some(10.)));
        let job = &feed.track.jobs[0];
        assert_eq!((job.state, job.end_known), (SpanState::Stopped, false));
        assert_eq!(times(job), (4.1, Some(10.)));
    }

    #[test]
    fn a_call_without_a_result_ends_with_the_next_turn() {
        let next = ASK_TWO
            .replace("\"c1\"", "\"d1\"")
            .replace("\"c2\"", "\"d2\"")
            .replace("1792576801000", "1792576860000")
            .replace("10:00:04.000Z", "10:01:04.000Z");
        // Consecutive turns run side by side: nothing between them says the first calls ended.
        let feed = feed(&[ASK_TWO, C1_STARTS, &next]);
        assert_eq!(feed.track.spans[1].state, SpanState::Running);
        let user = r#"{"type":"message","id":"u","parentId":"m1","timestamp":"2026-10-21T10:00:50.000Z","message":{"role":"user","content":"go on","timestamp":1792576850000}}"#;
        let feed = self::feed(&[ASK_TWO, C1_STARTS, user, &next]);
        let states: Vec<_> = feed.track.spans.iter().map(|s| s.state).collect();
        assert_eq!(
            states,
            [
                SpanState::Done,
                SpanState::Stopped,
                SpanState::Stopped,
                SpanState::Done,
                SpanState::Running,
                SpanState::Running
            ]
        );
    }

    #[test]
    fn the_oldest_spans_go_first_and_open_calls_keep_their_place() {
        let mut feed = feed(&[]);
        for n in 0..MAX_SPANS + SPARE {
            let line = ASK_TWO
                .replace("\"c1\"", &format!("\"a{n}\""))
                .replace("\"c2\"", &format!("\"b{n}\""));
            feed.apply_line(line.as_bytes());
        }
        assert!(feed.track.earlier);
        assert!(feed.track.spans.len() <= MAX_SPANS + SPARE);
        for (id, &i) in &feed.open {
            assert_eq!(&feed.track.spans[i].key, id);
        }
    }
}
