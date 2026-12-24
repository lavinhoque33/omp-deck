//! The agents dashboard view: a responsive grid of session cards over the terminal area.
//!
//! The pure parts (what a card says, search/filter/order, grid geometry) live in
//! `dashboard_model.rs`; this module owns the cached state and paints it. Cards are painted
//! directly and culled to the viewport; their heights are a pure function of the data, so the
//! scroll range is exact without measuring while painting.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use deck_core::agents::AgentsSnapshot;
use deck_core::ctl::LiveSnapshot;
use deck_core::fleet::FleetSnapshot;

use crate::agent_manage::{self, Plan, Scope, Select};
use crate::agent_model::AgentsView;
use crate::dashboard_model::{Card, CardKey, FILTERS, StatusFilter};
use crate::model_picker::ModelsCache;

/// One session's subagents: the snapshot built from the fleet, its formatted view and the rows.
pub struct SessionAgents {
    /// Shares the fleet's agent list: the same `Arc` = unchanged.
    snap: Arc<AgentsSnapshot>,
    pub view: AgentsView,
}

/// What the card of one session offers for deleting its subagents: select mode with its checked
/// rows, and the clean-up plan, both against the session's current agents.
#[derive(Default)]
struct ManageState {
    selecting: bool,
    sel: Select,
    /// The session and view version `sel` was pruned and `cleanup` computed for.
    synced: Option<(PathBuf, u64)>,
    cleanup: Plan,
}

impl ManageState {
    fn sync(&mut self, session: &Path, view: &AgentsView) {
        if matches!(&self.synced, Some((p, v)) if p == session && *v == view.version) {
            return;
        }
        self.synced = Some((session.to_path_buf(), view.version));
        let checked = !self.sel.is_empty();
        self.sel.prune(view.agents());
        // Everything that was checked is gone (deleted): nothing left to act on.
        if checked && self.sel.is_empty() {
            self.selecting = false;
        }
        self.cleanup = agent_manage::cleanup(view.agents());
    }
}

/// What the dashboard shows: omp's agent hub has the first two tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DashTab {
    /// The session cards with their subagents.
    #[default]
    Agents,
    /// The events of one session's subagents (see `activity`).
    Activity,
    /// The same session over time, with its background jobs (see `timeline`).
    Timeline,
    /// Sessions that opened sessions, as trees (see `orchestration`).
    Orchestration,
}

pub mod activity;
pub mod orchestration;
pub mod timeline;

/// Dashboard state owned by the app.
pub struct DashState {
    pub tab: DashTab,
    pub activity: activity::ActivityState,
    pub timeline: timeline::TimelineState,
    pub orch: orchestration::OrchState,
    pub open: bool,
    pub query: String,
    pub filter: StatusFilter,
    /// Subagent rows as a tree (who spawned whom) or a flat list.
    pub tree: bool,
    pub(crate) expanded: HashSet<CardKey>,
    pub(crate) expanded_ver: u64,
    /// Scroll this card into view on the next frame.
    scroll_to: Option<CardKey>,
    pub cards: Vec<Card>,
    pub sessions: HashMap<PathBuf, SessionAgents>,
    /// The fleet snapshot the cards were built from (kept so its address stays unique).
    pub fleet: Option<Arc<FleetSnapshot>>,
    /// Hash of everything the cards were built from; unchanged → no rebuild.
    pub sig: Option<u64>,
    counts: [usize; 4],
    manage: HashMap<CardKey, ManageState>,
    /// Cards with a delete request in flight (kept when the dashboard closes: the reply still
    /// arrives).
    pub deleting: HashSet<CardKey>,
}

impl Default for DashState {
    fn default() -> Self {
        DashState {
            tab: DashTab::Agents,
            activity: activity::ActivityState::default(),
            timeline: timeline::TimelineState::default(),
            orch: orchestration::OrchState::default(),
            open: false,
            query: String::new(),
            filter: StatusFilter::All,
            tree: true,
            expanded: HashSet::new(),
            expanded_ver: 0,
            scroll_to: None,
            cards: Vec::new(),
            sessions: HashMap::new(),
            fleet: None,
            sig: None,
            counts: [0; 4],
            manage: HashMap::new(),
            deleting: HashSet::new(),
        }
    }
}

fn hash_of(x: &impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    x.hash(&mut h);
    h.finish()
}

impl DashState {
    /// Shows the dashboard on `tab`; `focus` = the card to expand and scroll into view.
    pub fn show_with(&mut self, focus: Option<CardKey>, tab: DashTab) {
        self.turn_to(tab);
        self.open = true;

        if let Some(key) = focus {
            if self.expanded.insert(key.clone()) {
                self.expanded_ver += 1;
            }
            self.scroll_to = Some(key);
        }
    }

    /// Another tab is on screen: the readers of the others stop and drop what they read.
    pub fn turn_to(&mut self, tab: DashTab) {
        self.tab = tab;
        if tab != DashTab::Activity {
            self.activity.stop();
        }
        if tab != DashTab::Timeline {
            self.timeline.stop();
        }
    }

    /// Hides the dashboard and drops everything derived from the fleet, and what the readers of
    /// its tabs read.
    pub fn close(&mut self) {
        self.open = false;
        self.activity.stop();
        self.timeline.stop();
        self.cards.clear();
        self.sessions.clear();
        self.fleet = None;
        self.sig = None;

        self.scroll_to = None;
        self.counts = [0; 4];
        self.manage.clear();
    }

    pub fn sync_agent_selection(&mut self) {
        for c in &self.cards {
            if let Some(path) = &c.session
                && let Some(session) = self.sessions.get(path)
                && !session.view.agents().is_empty()
            {
                self.manage
                    .entry(c.key.clone())
                    .or_default()
                    .sync(path, &session.view);
            } else {
                self.manage.remove(&c.key);
            }
        }
    }

    pub fn cleanup_plan(&self, key: &CardKey) -> Option<&Plan> {
        self.manage.get(key).map(|s| &s.cleanup)
    }

    pub fn status_counts(&self) -> [usize; 4] {
        self.counts
    }

    pub fn picked(&self, key: &CardKey) -> Option<&HashSet<String>> {
        self.manage
            .get(key)
            .filter(|s| s.selecting)
            .map(|s| s.sel.ids())
    }

    pub fn select_agents(&mut self, key: &CardKey, enabled: bool) {
        let s = self.manage.entry(key.clone()).or_default();
        s.selecting = enabled;
        s.sel.clear();
    }

    pub fn pick_agents(
        &mut self,
        key: &CardKey,
        collapsed: &HashSet<String>,
        click: Option<(&str, bool)>,
    ) {
        let Some(state) = self.manage.get_mut(key).filter(|s| s.selecting) else {
            return;
        };
        let Some(session) = self
            .cards
            .iter()
            .find(|c| &c.key == key)
            .and_then(|c| c.session.as_ref())
            .and_then(|p| self.sessions.get(p))
        else {
            return;
        };
        let view = &session.view;
        let agents = view.agents();
        let order =
            crate::agent_model::visible(agents, |i| view.cards[i].live, self.tree, collapsed);
        let ids = order
            .iter()
            .map(|&i| &agents[i])
            .filter(|a| !a.advisor)
            .map(|a| a.id.as_str())
            .collect::<Vec<_>>();
        if let Some((id, shift)) = click {
            if ids.contains(&id) {
                state.sel.click(&ids, id, shift);
            }
        } else {
            state.sel.toggle_all(&ids);
        }
    }

    /// Some card is in select mode.
    pub fn selecting(&self) -> bool {
        self.manage.values().any(|m| m.selecting)
    }

    /// Leaves select mode on every card and forgets what was checked (Esc).
    pub fn cancel_selecting(&mut self) {
        for m in self.manage.values_mut() {
            m.selecting = false;
            m.sel.clear();
        }
    }

    /// `ids` of this card are gone: uncheck them; select mode ends once nothing is left checked.
    pub fn forget_deleted(&mut self, key: &CardKey, ids: &[String]) {
        if let Some(m) = self.manage.get_mut(key) {
            m.sel.remove(ids);
            if m.sel.is_empty() {
                m.selecting = false;
            }
        }
    }

    /// Installs freshly built cards (and the fleet they came from).
    pub fn set_cards(&mut self, cards: Vec<Card>, fleet: Option<Arc<FleetSnapshot>>, sig: u64) {
        self.counts = FILTERS.map(|f| cards.iter().filter(|c| f.admits(c.status)).count());
        self.manage.retain(|k, _| cards.iter().any(|c| &c.key == k));
        self.cards = cards;

        self.sig = Some(sig);
        self.sync_sessions(fleet.as_ref());
        self.fleet = fleet;
    }

    /// One [`SessionAgents`] per reported session; unchanged agent lists keep their `Arc`.
    fn sync_sessions(&mut self, fleet: Option<&Arc<FleetSnapshot>>) {
        let Some(fleet) = fleet else {
            self.sessions.clear();
            return;
        };
        self.sessions
            .retain(|p, _| fleet.sessions.iter().any(|s| &s.session == p));
        for s in &fleet.sessions {
            let fresh = || {
                Arc::new(AgentsSnapshot {
                    session: s.session.clone(),
                    agents: Arc::clone(&s.agents),
                })
            };
            match self.sessions.get_mut(&s.session) {
                Some(sa) => {
                    if !Arc::ptr_eq(&sa.snap.agents, &s.agents) {
                        sa.snap = fresh();
                    }
                }
                None => {
                    self.sessions.insert(
                        s.session.clone(),
                        SessionAgents {
                            snap: fresh(),
                            view: AgentsView::default(),
                        },
                    );
                }
            }
        }
    }

    /// Refreshes the formatted views; `active` = the active tab's session with omp's own live
    /// state of its agents.
    pub fn update_views(
        &mut self,
        active: Option<(&Path, Option<&Arc<LiveSnapshot>>)>,
        models: &ModelsCache,
        now: SystemTime,
    ) {
        for (path, sa) in &mut self.sessions {
            sa.view
                .set_windows(models.generation, || models.context_windows());
            let live = active
                .filter(|(p, _)| *p == path.as_path())
                .and_then(|(_, l)| l);
            sa.view.update(Some(&sa.snap), live, now);
        }
    }
}

pub enum DashAction {
    Close,
    /// Open or focus this card's session (and leave the dashboard).
    OpenCard(CardKey),
    /// A subagent row was clicked.
    Agent {
        session: PathBuf,
        id: String,
    },
    Kill(String),
    Revive(String),
    /// Open a subagent's transcript at the row an Activity event names.
    AgentAt {
        session: PathBuf,
        id: String,
        anchor: crate::transcript_view::Anchor,
    },
    /// Open a subagent in its session's chat view (omp's own "open transcript").
    OpenInChat {
        session: PathBuf,
        id: String,
    },
    /// Ask to delete subagents of a card's session: the plan was computed against what the card
    /// showed; the app confirms first.
    Delete {
        key: CardKey,
        session: PathBuf,
        plan: Plan,
        scope: Scope,
    },
    /// Restart the active session with live control.
    Restart,
    /// An Orchestration card or row asked for something.
    Orch(orchestration::OrchAction),
}
