//! The Activity tab of the agents dashboard: what the subagents of one session did, newest first,
//! as omp's agent hub lists it (responses, tool calls, IRC, lifecycle). The rows come from
//! [`ActivityWatcher`], which only runs while this tab is on screen.
//!
//! The pure parts (filter, scope, search, the transcript anchor a row opens at) are at the top and
//! unit-tested; the painting follows.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use deck_core::agents::{ActivityKind, ActivityRow, ActivityStatus, ActivityWatcher, AgentSummary};

use super::{DashState, hash_of};
use crate::transcript_view::Anchor;

// ------------------------------------------------------------------ pure parts

/// Which events the list shows (omp's hub scopes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Kind {
    #[default]
    All,
    Errors,
    Responses,
    Tools,
}

impl Kind {
    pub const EACH: [Kind; 4] = [Kind::All, Kind::Errors, Kind::Responses, Kind::Tools];

    pub fn label(self) -> &'static str {
        match self {
            Kind::All => "All",
            Kind::Errors => "Errors",
            Kind::Responses => "Responses",
            Kind::Tools => "Tools",
        }
    }

    pub fn admits(self, row: &ActivityRow) -> bool {
        match self {
            Kind::All => true,
            Kind::Errors => matches!(row.status, ActivityStatus::Error | ActivityStatus::Aborted),
            Kind::Responses => row.kind == ActivityKind::Response,
            Kind::Tools => row.kind == ActivityKind::Tool,
        }
    }
}

/// Which agents' events the list shows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Scope {
    #[default]
    All,
    /// This agent only.
    Agent(String),
    /// This agent and everything below it.
    Subtree(String),
}

/// The agent ids `scope` admits; `None` = all of them.
pub fn scope_ids(agents: &[AgentSummary], scope: &Scope) -> Option<HashSet<String>> {
    match scope {
        Scope::All => None,
        Scope::Agent(id) => Some(HashSet::from([id.clone()])),
        Scope::Subtree(root) => {
            let mut ids = HashSet::from([root.clone()]);
            // Parents may follow their children in the list: repeat until nothing is added.
            let mut grew = true;
            while grew {
                grew = false;
                for a in agents {
                    if let Some(p) = &a.parent_id
                        && ids.contains(p)
                        && ids.insert(a.id.clone())
                    {
                        grew = true;
                    }
                }
            }
            Some(ids)
        }
    }
}

/// Whether `row` matches the search text (lowercase, whitespace-separated terms, every one must
/// hit the title, the summary or the agent).
fn row_matches(row: &ActivityRow, terms: &[String]) -> bool {
    terms.iter().all(|t| {
        row.title.to_lowercase().contains(t.as_str())
            || row.summary.to_lowercase().contains(t.as_str())
            || row.agent_id.to_lowercase().contains(t.as_str())
    })
}

/// What a list shows once the agent scope and the search are applied, and how many of each kind
/// that leaves (the chips' counts); `rows` are indices in the watcher's order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub rows: Vec<usize>,
    /// Per [`Kind::EACH`].
    pub counts: [usize; 4],
}

pub fn list(
    rows: &[ActivityRow],
    kind: Kind,
    ids: Option<&HashSet<String>>,
    query: &str,
) -> Listing {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut out = Listing::default();
    for (i, row) in rows.iter().enumerate() {
        if ids.is_some_and(|ids| !ids.contains(&row.agent_id)) || !row_matches(row, &terms) {
            continue;
        }
        for (slot, k) in Kind::EACH.iter().enumerate() {
            if k.admits(row) {
                out.counts[slot] += 1;
            }
        }
        if kind.admits(row) {
            out.rows.push(i);
        }
    }
    out
}

/// Where the agent's transcript opens for `row`: a tool event at its call, a response at the
/// assistant message written then, anything else at the end.
pub fn anchor_of(row: &ActivityRow) -> Anchor {
    match (row.kind, &row.call_id) {
        (ActivityKind::Tool, Some(call)) => Anchor::Tool(call.clone()),
        (ActivityKind::Response, _) => Anchor::Response(row.at),
        _ => Anchor::End,
    }
}

/// The row a list is scrolled to (the first one on screen) and where the listing had it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Held {
    id: String,
    pos: usize,
}

/// How many listing positions `held` moved by since it was recorded (new events arrive at the
/// top, so it only grows), `None` when it left the listing (a filter or scope change).
fn drift(rows: &[ActivityRow], listing: &Listing, held: &Held) -> Option<isize> {
    let id_at = |pos: usize| {
        listing
            .rows
            .get(pos)
            .and_then(|&i| rows.get(i))
            .map(|r| r.id.as_str())
    };
    if id_at(held.pos) == Some(held.id.as_str()) {
        return Some(0);
    }
    (0..listing.rows.len())
        .find(|&p| id_at(p) == Some(held.id.as_str()))
        .map(|p| p as isize - held.pos as isize)
}

// ------------------------------------------------------------------ state

/// What the Activity tab remembers.
pub struct ActivityState {
    /// The session whose subagents are listed (`None`: the focused card's, chosen on show).
    pub session: Option<PathBuf>,
    pub kind: Kind,
    pub scope: Scope,
    /// Stick to the newest event.
    pub follow: bool,
    pub query: String,
    watcher: Option<ActivityWatcher>,
    watched: Vec<(String, PathBuf)>,
    pub(crate) rows: Arc<Vec<ActivityRow>>,
    rev: Option<u64>,
    pub(crate) listing: Listing,
    listing_key: Option<u64>,
    /// Scroll to the newest event on the next frame.
    to_top: bool,
    /// The first row on screen when follow is off, and the scroll offset it was seen at.
    held: Option<Held>,
}

impl Default for ActivityState {
    fn default() -> Self {
        ActivityState {
            session: None,
            kind: Kind::All,
            scope: Scope::All,
            follow: true,
            query: String::new(),
            watcher: None,
            watched: Vec::new(),
            rows: Arc::default(),
            rev: None,
            listing: Listing::default(),
            listing_key: None,
            to_top: true,
            held: None,
        }
    }
}

impl ActivityState {
    pub fn reset_reader(&mut self) {
        self.held = None;
        self.to_top = true;
    }

    pub(crate) fn reader_offset(&mut self, current: f32, stride: f32) -> f32 {
        if self.follow || self.to_top {
            self.to_top = false;
            self.held = None;
            return 0.;
        }
        let shift = self
            .held
            .as_ref()
            .and_then(|h| drift(&self.rows, &self.listing, h))
            .unwrap_or(0);
        let offset = (current + shift as f32 * stride).max(0.);
        let pos = (offset / stride) as usize;
        if let Some(row) = self.listing.rows.get(pos).and_then(|&i| self.rows.get(i))
            && self
                .held
                .as_ref()
                .is_none_or(|h| h.pos != pos || h.id != row.id)
        {
            self.held = Some(Held {
                id: row.id.clone(),
                pos,
            });
        }
        offset
    }

    /// Another session starts empty, with a reader of its own: whatever is still being read for
    /// the one before it can never show up here.
    pub fn show(&mut self, session: PathBuf) {
        if self.session.as_ref() != Some(&session) {
            self.stop();
            self.session = Some(session);
            self.scope = Scope::All;
        }
    }

    /// Stops reading the transcripts (the tab is not shown) and drops what was read.
    pub fn stop(&mut self) {
        self.watcher = None;
        self.watched.clear();
        self.rows = Arc::default();
        self.rev = None;
        self.listing = Listing::default();
        self.listing_key = None;
        self.to_top = true;
        self.held = None;
    }

    /// Follows exactly `agents` (id, transcript), starting the watcher on first use.
    fn watch(&mut self, ctx: &crate::runtime::Runtime, agents: Vec<(String, PathBuf)>) {
        if self.watched != agents {
            match &self.watcher {
                Some(w) => w.set_agents(agents.clone()),
                None => {
                    let ctx = ctx.clone();
                    self.watcher = Some(ActivityWatcher::spawn(agents.clone(), move || {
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
                self.rows = w.latest();
            }
        }
    }

    /// Re-lists when the rows or what filters them changed.
    fn relist(&mut self, agents: &[AgentSummary]) {
        let key = hash_of(&(
            self.rev,
            self.kind,
            &self.scope,
            &self.query,
            self.session.as_deref(),
            self.watched.len(),
        ));
        if self.listing_key == Some(key) {
            return;
        }
        let ids = scope_ids(agents, &self.scope);
        self.listing = list(&self.rows, self.kind, ids.as_ref(), &self.query);
        self.listing_key = Some(key);
    }
}

// ------------------------------------------------------------------ view

/// The sessions with subagents the dashboard knows: `(path, title)` in card order.
pub(crate) fn sessions_with_agents(st: &DashState) -> Vec<(PathBuf, String)> {
    st.cards
        .iter()
        .filter_map(|c| {
            let path = c.session.as_ref()?;
            let sa = st.sessions.get(path)?;
            (sa.view.counts.total() > 0).then(|| (path.clone(), c.title.clone()))
        })
        .collect()
}

pub(crate) fn prepare(
    ctx: &crate::runtime::Runtime,
    st: &mut DashState,
    sessions: &[(PathBuf, String)],
) -> Option<PathBuf> {
    let focused = st
        .cards
        .iter()
        .find(|c| c.active)
        .and_then(|c| c.session.clone());
    let chosen = st
        .activity
        .session
        .clone()
        .filter(|s| sessions.iter().any(|(p, _)| p == s))
        .or_else(|| {
            focused
                .filter(|f| sessions.iter().any(|(p, _)| p == f))
                .or_else(|| sessions.first().map(|(p, _)| p.clone()))
        });
    let Some(session) = chosen else {
        st.activity.stop();
        return None;
    };
    st.activity.show(session.clone());
    let agents = st.sessions.get(&session)?.view.agents();
    let watch: Vec<(String, PathBuf)> = agents
        .iter()
        .map(|a| (a.id.clone(), a.path.clone()))
        .collect();
    // Scope: an agent that is gone is no scope.
    if let Scope::Agent(id) | Scope::Subtree(id) = &st.activity.scope
        && !agents.iter().any(|a| &a.id == id)
    {
        st.activity.scope = Scope::All;
    }
    st.activity.watch(ctx, watch);
    st.activity.relist(agents);
    Some(session)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn row(id: &str, agent: &str, kind: ActivityKind, status: ActivityStatus) -> ActivityRow {
        ActivityRow {
            id: id.to_owned(),
            agent_id: agent.to_owned(),
            at: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(100),
            kind,
            title: match kind {
                ActivityKind::Response => "Response".to_owned(),
                ActivityKind::Tool => "bash".to_owned(),
                ActivityKind::Irc => "IRC from Main".to_owned(),
                ActivityKind::Lifecycle => "Spawned".to_owned(),
            },
            summary: format!("summary of {id}"),
            status,
            call_id: (kind == ActivityKind::Tool).then(|| format!("call-{id}")),
        }
    }

    fn agent(id: &str, parent: Option<&str>) -> AgentSummary {
        std::sync::Arc::new(deck_core::agents::AgentRow {
            id: id.to_owned(),
            parent_id: parent.map(str::to_owned),
            depth: 0,
            path: PathBuf::from(format!("/x/{id}.jsonl")),
            advisor: false,
            agent: None,
            model: None,
            model_role: None,
            thinking: None,
            task_gist: String::new(),
            task: std::sync::Arc::from(""),
            status: deck_core::agents::AgentStatus::Done,
            error: None,
            current: None,
            current_intent: false,
            waiting: false,
            turn_over: false,
            created: None,
            last_activity: None,
            duration: None,
            requests: 0,
            tool_calls: 0,
            tokens: 0,
            cost: 0.0,
            context_tokens: None,
            output_path: None,
        })
    }

    fn rows() -> Vec<ActivityRow> {
        use ActivityKind::{Irc, Lifecycle, Response, Tool};
        use ActivityStatus::{Aborted, Error, Pending, Success};
        vec![
            row("1", "A", Tool, Pending),
            row("2", "A.k", Response, Success),
            row("3", "A.k", Tool, Error),
            row("4", "B", Lifecycle, Aborted),
            row("5", "A", Irc, Success),
        ]
    }

    #[test]
    fn another_session_lists_nothing_of_the_one_before() {
        let mut st = ActivityState::default();
        st.show(PathBuf::from("/a.jsonl"));
        st.rows = Arc::new(rows());
        st.rev = Some(3);
        st.relist(&[]);
        assert_eq!(st.listing.counts[0], 5);
        // The same session again keeps everything.
        st.show(PathBuf::from("/a.jsonl"));
        assert_eq!(st.listing.counts[0], 5);
        st.show(PathBuf::from("/b.jsonl"));
        st.relist(&[]);
        assert!(st.rows.is_empty() && st.listing.rows.is_empty() && st.rev.is_none());
    }

    #[test]
    fn kinds_follow_omps_hub_scopes() {
        let rows = rows();
        let pick = |k: Kind| -> Vec<usize> { list(&rows, k, None, "").rows };
        assert_eq!(pick(Kind::All), [0, 1, 2, 3, 4]);
        // Errors are failed tools and aborted agents, not every non-success.
        assert_eq!(pick(Kind::Errors), [2, 3]);
        assert_eq!(pick(Kind::Responses), [1]);
        assert_eq!(pick(Kind::Tools), [0, 2]);
    }

    #[test]
    fn the_chips_count_what_the_scope_and_search_leave_whatever_the_kind() {
        let rows = rows();
        let ids = HashSet::from(["A".to_owned(), "A.k".to_owned()]);
        let l = list(&rows, Kind::Tools, Some(&ids), "");
        assert_eq!(l.rows, [0, 2]);
        // All, Errors, Responses, Tools.
        assert_eq!(l.counts, [4, 1, 1, 2]);
        let l = list(&rows, Kind::All, None, "summary  OF 3 ");
        assert_eq!(l.rows, [2], "terms are case-insensitive and all must hit");
        let l = list(&rows, Kind::All, None, "b");
        assert_eq!(
            l.rows,
            [0, 2, 3],
            "matches the title (bash) and the agent (B)"
        );
    }

    #[test]
    fn a_subtree_scope_includes_every_descendant_however_the_list_is_ordered() {
        // Children listed before their parent.
        let agents = [
            agent("A.k.deep", Some("A.k")),
            agent("A.k", Some("A")),
            agent("A", None),
            agent("B", None),
        ];
        let ids = scope_ids(&agents, &Scope::Subtree("A".into())).expect("scoped");
        let mut got: Vec<&str> = ids.iter().map(String::as_str).collect();
        got.sort_unstable();
        assert_eq!(got, ["A", "A.k", "A.k.deep"]);
        let one = scope_ids(&agents, &Scope::Agent("A".into())).expect("scoped");
        assert_eq!(one.len(), 1);
        assert!(scope_ids(&agents, &Scope::All).is_none());
    }

    #[test]
    fn a_row_opens_the_transcript_at_its_call_its_message_or_the_end() {
        use ActivityKind::{Irc, Lifecycle, Response, Tool};
        use ActivityStatus::Success;
        let tool = row("t", "A", Tool, Success);
        assert_eq!(anchor_of(&tool), Anchor::Tool("call-t".into()));
        let resp = row("r", "A", Response, Success);
        assert_eq!(anchor_of(&resp), Anchor::Response(resp.at));
        assert_eq!(anchor_of(&row("i", "A", Irc, Success)), Anchor::End);
        assert_eq!(anchor_of(&row("l", "A", Lifecycle, Success)), Anchor::End);
        // A tool row without a call id has no call to scroll to.
        let mut orphan = row("o", "A", Tool, Success);
        orphan.call_id = None;
        assert_eq!(anchor_of(&orphan), Anchor::End);
    }

    #[test]
    fn stopping_drops_the_watcher_and_everything_read() {
        let mut s = ActivityState {
            watched: vec![("A".into(), "/x".into())],
            listing_key: Some(7),
            ..ActivityState::default()
        };
        s.stop();
        assert!(s.watcher.is_none());
        assert!(s.watched.is_empty());
        assert_eq!(s.listing_key, None);
    }

    #[test]
    fn paused_native_reader_keeps_partial_row_when_events_arrive() {
        let mut reader = ActivityState {
            follow: false,
            to_top: false,
            ..ActivityState::default()
        };
        let events = |names: &[&str]| {
            Arc::new(
                names
                    .iter()
                    .map(|id| row(id, "A", ActivityKind::Tool, ActivityStatus::Success))
                    .collect::<Vec<_>>(),
            )
        };
        reader.rows = events(&["a", "b", "c"]);
        reader.listing = list(&reader.rows, Kind::All, None, "");
        assert_eq!(reader.reader_offset(68., 60.), 68.);
        reader.rows = events(&["x", "a", "b", "c"]);
        reader.listing = list(&reader.rows, Kind::All, None, "");
        assert_eq!(reader.reader_offset(68., 60.), 128.);
        assert_eq!(reader.reader_offset(128., 60.), 128.);
        reader.follow = true;
        assert_eq!(reader.reader_offset(128., 60.), 0.);
    }

    #[test]
    fn rows_arriving_above_the_one_being_read_shift_it_by_their_count() {
        use ActivityKind::Tool;
        use ActivityStatus::Success;
        let ids = |names: &[&str]| -> Vec<ActivityRow> {
            names.iter().map(|n| row(n, "A", Tool, Success)).collect()
        };
        // Newest first; the reader's first visible row is `c` at position 2.
        let held = Held {
            id: "c".to_owned(),
            pos: 2,
        };
        let before = ids(&["a", "b", "c", "d"]);
        let listing = list(&before, Kind::All, None, "");
        assert_eq!(drift(&before, &listing, &held), Some(0));
        // Two events arrive on top: `c` is now at 4.
        let after = ids(&["x", "y", "a", "b", "c", "d"]);
        let listing = list(&after, Kind::All, None, "");
        assert_eq!(drift(&after, &listing, &held), Some(2));
        // A filter that drops the row leaves nothing to keep in place.
        let listing = list(&after, Kind::All, None, "no such text");
        assert_eq!(drift(&after, &listing, &held), None);
    }
}
