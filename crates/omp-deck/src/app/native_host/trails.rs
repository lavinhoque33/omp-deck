//! What the native session tree ("trails") view needs from the hosted desktop: the tree and the
//! gates of its actions as an owned per-frame snapshot ([`TrailsInput`]), the view state
//! ([`TrailsState`]: filter, search, selection, label and summary questions, the preview store)
//! and the actions, which run through the same `App` handlers as the legacy tree window.
//!
//! The decisions (why Go here / Fork / Re-answer are unavailable, what Go here does about a
//! branch summary, how a label edit ends, which rows a query leaves selectable) come from
//! [`crate::tree_view::shared`], [`crate::tree_view::keys`] and [`crate::tree_layout`], the same
//! functions the egui window calls; the host only draws.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use deck_core::tree::{EntryDetail, NodeKind, SessionTree};

use super::Desktop;
use crate::tree_layout::{self, FuzzySearch, SearchIndex};
use crate::tree_view::keys;
use crate::tree_view::shared::{
    GoPlan, LabelEnd, PREVIEW_CACHE_CAP, branch_summary, fork_blocked, go_blocked, go_plan,
    label_end, reanswer_blocked, row_text_of,
};

pub use crate::tree_layout::{
    Filter, Layout, Row, RowClass, Stats, age, clock, fork_hint, highlight_spans, is_ask_result,
    kind_name, parse_iso,
};
pub use crate::tree_view::geometry::{
    CARD_GAP, CARD_PAD, LANE_W, PAD_L, TOOL_INDENT, gutter, row_height, row_slot, visible_range,
};
pub use crate::tree_view::keys::{Move, label_ok};
pub use crate::tree_view::shared::{
    PreviewData, SummaryChoice, clip, clock_hhmm, cost_amount, entry_title, fmt_count, short_id,
};
pub use crate::tree_view::{TreeAction, TreeInput};

/// Rows a page moves before the list has been measured.
const DEFAULT_PAGE: usize = 12;

/// The title and file of the open tree, shared between frames.
pub struct TrailsHead {
    pub title: String,
    pub session: PathBuf,
}

/// Everything the tree view reads in one frame: owned, so the host can hold it while it calls
/// back into the desktop.
pub struct TrailsInput {
    /// Which opening of the tree this is: a new epoch starts the view state afresh.
    pub epoch: u64,
    pub head: Arc<TrailsHead>,
    pub tree: Option<Arc<SessionTree>>,
    pub revision: u64,
    pub error: Option<String>,
    pub live_leaf: Option<String>,
    pub navigate: Result<(), &'static str>,
    pub fork: Result<(), &'static str>,
    pub label: Result<(), &'static str>,
    pub reanswer: Result<(), &'static str>,
    pub summary_prompt: bool,
    pub busy: Option<&'static str>,
    pub summarizing: bool,
    pub now: i64,
    /// omp's `treeFilterMode`, applied until the user picks a filter.
    pub initial_filter: Option<Filter>,
}

impl TrailsInput {
    /// The borrowed form the shared policy functions take.
    pub fn view(&self) -> TreeInput<'_> {
        TreeInput {
            tree: self.tree.as_ref(),
            revision: self.revision,
            error: self.error.as_deref(),
            session: Some(self.head.session.as_path()),
            live_leaf: self.live_leaf.as_deref(),
            navigate: self.navigate,
            fork: self.fork,
            summary_prompt: self.summary_prompt,
            label: self.label,
            reanswer: self.reanswer,
            busy: self.busy,
            summarizing: self.summarizing,
            now: self.now,
        }
    }
}

/// What the list should do with its scroll position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    None,
    /// Center the leaf row.
    Leaf,
    /// Bring the selected row into view.
    Selected,
}

struct Cached {
    revision: u64,
    leaf: Option<usize>,
    filter: Filter,
    layout: Layout,
    /// Prefix sums of the row slot tops (`rows.len() + 1` entries).
    offsets: Vec<f32>,
}

struct Hits {
    query: String,
    revision: u64,
    filter: Filter,
    leaf: Option<usize>,
    tokens: Vec<String>,
    rows: Vec<bool>,
}

/// A Go here waiting for its answer to "Summarize branch?".
struct SummaryDialog {
    entry: String,
    user: bool,
    choice: SummaryChoice,
}

/// The label being edited.
struct LabelEdit {
    entry: String,
    /// The label the entry has (blank = none).
    original: String,
}

/// Why each action of one row is unavailable (`None` = available).
pub struct RowGates<'a> {
    pub go: Option<&'a str>,
    pub fork: Option<&'a str>,
    pub label: Option<&'a str>,
    /// The row is the result of an `ask`: Re-answer applies.
    pub ask: bool,
    pub reanswer: Option<&'a str>,
}

/// The view state of the tree.
pub struct TrailsState {
    filter: Filter,
    /// Set once the user picks a filter (so omp's `treeFilterMode` initial value only applies).
    filter_touched: bool,
    search: String,
    cache: Option<Cached>,
    hits: Option<Hits>,
    /// Selected node id.
    selected: Option<String>,
    want: Want,
    /// The view follows the leaf while the session grows.
    pinned: bool,
    /// Rows the list shows at once (PgUp / PgDn step), set by the view.
    page: usize,
    index: SearchIndex,
    index_revision: Option<u64>,
    summary: Option<SummaryDialog>,
    label: Option<LabelEdit>,
    preview: PreviewStore,
}

impl Default for TrailsState {
    fn default() -> TrailsState {
        TrailsState {
            filter: Filter::default(),
            filter_touched: false,
            search: String::new(),
            cache: None,
            hits: None,
            selected: None,
            want: Want::Leaf,
            pinned: true,
            page: DEFAULT_PAGE,
            index: SearchIndex::default(),
            index_revision: None,
            summary: None,
            label: None,
            preview: PreviewStore::default(),
        }
    }
}

impl TrailsState {
    pub fn filter(&self) -> Filter {
        self.filter
    }

    pub fn search(&self) -> &str {
        &self.search
    }

    /// A user-picked filter (not the initial value): it sticks.
    pub fn set_filter(&mut self, filter: Filter) {
        if self.filter != filter {
            self.filter = filter;
            self.want = Want::Selected;
        }
        self.filter_touched = true;
    }

    /// Ctrl+O (`+1`) / Ctrl+Shift+O (`-1`).
    pub fn cycle_filter(&mut self, delta: isize) {
        let next = self.filter.cycled(delta);
        self.set_filter(next);
    }

    pub fn set_search(&mut self, query: &str) {
        if self.search != query {
            self.search = query.to_owned();
        }
    }

    pub fn set_page(&mut self, rows: usize) {
        self.page = rows.max(1);
    }

    /// The laid-out rows under the current filter.
    pub fn layout(&self) -> Option<&Layout> {
        self.cache.as_ref().map(|c| &c.layout)
    }

    /// Prefix sums of the row slot tops (`rows + 1` entries).
    pub fn offsets(&self) -> &[f32] {
        self.cache.as_ref().map_or(&[], |c| &c.offsets)
    }

    /// The row of the selected node.
    pub fn selected_row(&self, tree: &SessionTree) -> Option<usize> {
        let c = self.cache.as_ref()?;
        let i = *tree.index.get(self.selected.as_deref()?)?;
        c.layout.row_of_node(i)
    }

    /// Per-row flags of an active query that matches something.
    pub fn matches(&self) -> Option<&[bool]> {
        self.hits.as_ref().and_then(|h| keys::matching(&h.rows))
    }

    /// Whether a query is active and row `r` is not among its matches.
    pub fn excluded(&self, r: usize) -> bool {
        self.hits
            .as_ref()
            .is_some_and(|h| keys::excluded(&h.rows, r))
    }

    /// The lowercased search words of the current query.
    pub fn tokens(&self) -> &[String] {
        self.hits.as_ref().map_or(&[], |h| &h.tokens)
    }

    /// `(matching rows, listed rows)` while a query is active.
    pub fn match_count(&self) -> Option<(usize, usize)> {
        let h = self.hits.as_ref().filter(|h| !h.rows.is_empty())?;
        Some((h.rows.iter().filter(|m| **m).count(), h.rows.len()))
    }

    /// What the list's scroll position should do now; taking it clears the request.
    pub fn take_want(&mut self) -> Want {
        std::mem::replace(&mut self.want, Want::None)
    }

    /// Rebuild the cached layout and search hits when their inputs changed, and keep the
    /// selection where the filter, the query and the growing session want it.
    pub fn sync(&mut self, input: &TrailsInput) {
        if let Some(f) = input.initial_filter
            && !self.filter_touched
            && self.filter != f
        {
            self.filter = f;
            self.cache = None;
            self.want = Want::Selected;
        }
        let Some(tree) = input.tree.as_ref() else {
            self.cache = None;
            self.hits = None;
            return;
        };
        let leaf = input
            .live_leaf
            .as_deref()
            .and_then(|id| tree.index.get(id).copied())
            .or(tree.file_leaf);
        let stale = self.cache.as_ref().is_none_or(|c| {
            c.revision != input.revision || c.leaf != leaf || c.filter != self.filter
        });
        if stale {
            let grown = self
                .cache
                .as_ref()
                .is_some_and(|c| c.revision != input.revision);
            let layout = tree_layout::build(tree, leaf, self.filter);
            let mut offsets = Vec::with_capacity(layout.rows.len() + 1);
            offsets.push(0.0);
            let mut y = 0.0;
            for row in &layout.rows {
                y += row_slot(row.class);
                offsets.push(y);
            }
            let first = self.cache.is_none();
            self.cache = Some(Cached {
                revision: input.revision,
                leaf,
                filter: self.filter,
                layout,
                offsets,
            });
            if let Some(c) = &self.cache {
                // A filter that hides the selection leaves it on the nearest listed ancestor.
                let anchor = self
                    .selected
                    .as_ref()
                    .and_then(|id| tree.index.get(id.as_str()).copied())
                    .and_then(|i| c.layout.nearest_listed(tree, i));
                match anchor {
                    Some(i) if !first => {
                        let id = tree.nodes[i].id.as_str();
                        if self.selected.as_deref() != Some(id) {
                            self.selected = Some(id.to_owned());
                        }
                    }
                    _ => {
                        // omp opens `/tree` on the leaf.
                        self.selected = c
                            .layout
                            .leaf_row
                            .map(|r| tree.nodes[c.layout.rows[r].node].id.clone());
                        if first {
                            self.want = Want::Leaf;
                        }
                    }
                }
                if grown && self.pinned && !first {
                    self.want = Want::Leaf;
                    if let Some(r) = c.layout.leaf_row {
                        self.selected = Some(tree.nodes[c.layout.rows[r].node].id.clone());
                    }
                } else if !first && self.want == Want::None {
                    self.want = Want::Selected;
                }
            }
        }
        let Some(c) = &self.cache else {
            return;
        };
        let current = self.hits.as_ref().is_some_and(|h| {
            h.query == self.search
                && h.revision == c.revision
                && h.filter == c.filter
                && h.leaf == c.leaf
        });
        if !current {
            if self.index_revision != Some(c.revision) {
                self.index.clear();
                self.index_revision = Some(c.revision);
            }
            let tokens = tree_layout::search_tokens(&self.search);
            let search = FuzzySearch::new(&self.search);
            let rows = if search.is_empty() {
                Vec::new()
            } else {
                tree_layout::search_matches(tree, &c.layout, &search, &mut self.index)
            };
            self.hits = Some(Hits {
                query: self.search.clone(),
                revision: c.revision,
                filter: c.filter,
                leaf: c.leaf,
                tokens,
                rows,
            });
            self.follow_matches(tree);
        }
    }

    /// After the query (or what it runs over) changed: a selection the query excludes moves to
    /// the nearest match. Nothing moves when no row matches.
    fn follow_matches(&mut self, tree: &SessionTree) {
        let cur = self.selected_row(tree);
        let Some(rows) = self.matches() else {
            return;
        };
        if cur.is_some_and(|r| rows.get(r).copied().unwrap_or(false)) {
            return;
        }
        let Some(r) = keys::nearest_match(rows, cur) else {
            return;
        };
        self.select(tree, r);
    }

    /// Select row `r` and bring it into view. Resting on the leaf re-engages the live follow;
    /// moving elsewhere stops it.
    pub fn select(&mut self, tree: &SessionTree, r: usize) {
        let Some(c) = &self.cache else {
            return;
        };
        let Some(row) = c.layout.rows.get(r) else {
            return;
        };
        self.selected = Some(tree.nodes[row.node].id.clone());
        self.pinned = row.is_leaf;
        self.want = Want::Selected;
    }

    /// Select row `r` after a click: the list is already showing it.
    pub fn click(&mut self, tree: &SessionTree, r: usize) {
        self.select(tree, r);
        self.want = Want::None;
    }

    /// Jump to the live leaf and let the list follow it again.
    pub fn to_leaf(&mut self, tree: &SessionTree) {
        let Some(r) = self.cache.as_ref().and_then(|c| c.layout.leaf_row) else {
            return;
        };
        self.select(tree, r);
        self.want = Want::Leaf;
    }

    /// Whether the selection is the live leaf row.
    pub fn at_leaf(&self, tree: &SessionTree) -> bool {
        match (
            self.selected_row(tree),
            self.layout().and_then(|l| l.leaf_row),
        ) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    /// Move the selection. While a query has matches only they can be selected.
    pub fn go_move(&mut self, input: &TreeInput<'_>, mv: Move) {
        let (Some(tree), Some(c)) = (input.tree, self.cache.as_ref()) else {
            return;
        };
        let cur = self.selected_row(tree);
        let target = self
            .matches()
            .and_then(|rows| keys::match_target(rows, cur, mv, self.page))
            .or_else(|| keys::move_target(tree, &c.layout, cur, mv, self.page));
        if let Some(r) = target
            && Some(r) != cur
        {
            self.select(tree, r);
        }
    }

    /// Why each action of row `r` is unavailable.
    pub fn row_gates<'a>(&self, input: &TreeInput<'a>, r: usize) -> Option<RowGates<'a>> {
        let (tree, c) = (input.tree?, self.cache.as_ref()?);
        let row = c.layout.rows.get(r)?;
        Some(RowGates {
            go: go_blocked(&c.layout, input, r),
            fork: fork_blocked(tree, &c.layout, input, r),
            label: input.label.err(),
            ask: tree_layout::is_ask_result(&tree.nodes[row.node]),
            reanswer: reanswer_blocked(tree, &c.layout, input, r),
        })
    }

    /// Go to row `r`: now, or after asking about a branch summary (`shift` = Shift+Enter).
    pub fn go(&mut self, input: &TreeInput<'_>, r: usize, shift: bool) -> Vec<TreeAction> {
        let (Some(tree), Some(c)) = (input.tree, self.cache.as_ref()) else {
            return Vec::new();
        };
        // The row is dimmed out by the query: not part of the list.
        if self.excluded(r) {
            return Vec::new();
        }
        if let Some(why) = go_blocked(&c.layout, input, r) {
            return vec![TreeAction::Notice(why.to_owned())];
        }
        let n = &tree.nodes[c.layout.rows[r].node];
        let (entry, user) = (n.id.clone(), matches!(n.kind, NodeKind::User));
        match go_plan(input.summary_prompt, shift) {
            GoPlan::Ask => {
                self.summary = Some(SummaryDialog {
                    entry,
                    user,
                    choice: SummaryChoice::None,
                });
                Vec::new()
            }
            GoPlan::Now(summary) => vec![TreeAction::Navigate {
                entry,
                user,
                summary,
            }],
        }
    }

    pub fn fork(&self, input: &TreeInput<'_>, r: usize) -> Vec<TreeAction> {
        let (Some(tree), Some(c)) = (input.tree, self.cache.as_ref()) else {
            return Vec::new();
        };
        if r >= c.layout.rows.len() {
            return Vec::new();
        }
        match fork_blocked(tree, &c.layout, input, r) {
            Some(why) => vec![TreeAction::Notice(why.to_owned())],
            None => {
                let node = c.layout.rows[r].node;
                tree.fork_target(node)
                    .map(|entry| TreeAction::Fork {
                        entry: entry.to_owned(),
                        what: tree_layout::fork_hint(&tree.nodes[node].kind).to_owned(),
                    })
                    .into_iter()
                    .collect()
            }
        }
    }

    pub fn reanswer(&self, input: &TreeInput<'_>, r: usize) -> Vec<TreeAction> {
        let (Some(tree), Some(c)) = (input.tree, self.cache.as_ref()) else {
            return Vec::new();
        };
        if r >= c.layout.rows.len() {
            return Vec::new();
        }
        match reanswer_blocked(tree, &c.layout, input, r) {
            Some(why) => vec![TreeAction::Notice(why.to_owned())],
            None => vec![TreeAction::Reanswer {
                entry: tree.nodes[c.layout.rows[r].node].id.clone(),
            }],
        }
    }

    /// The text Copy puts on the clipboard: the cached entry content, or the row text while
    /// nothing is cached. `None` when there is nothing to copy.
    pub fn copy(&self, input: &TreeInput<'_>, r: usize) -> Option<TreeAction> {
        let (tree, c) = (input.tree?, self.cache.as_ref()?);
        let node = &tree.nodes[c.layout.rows.get(r)?.node];
        let text = self
            .preview
            .cache
            .get(&node.id)
            .map(|d| d.copy_text.as_str())
            .filter(|t| !t.is_empty())
            .map_or_else(|| node.text.clone(), str::to_owned);
        (!text.is_empty()).then_some(TreeAction::Copy {
            text,
            what: "entry text",
        })
    }

    // ------------------------------------------------------------------ label

    /// Open the label field on row `r`.
    pub fn label_begin(&mut self, input: &TreeInput<'_>, r: usize) -> Vec<TreeAction> {
        if let Err(why) = input.label {
            return vec![TreeAction::Notice(why.to_owned())];
        }
        let (Some(tree), Some(c)) = (input.tree, self.cache.as_ref()) else {
            return Vec::new();
        };
        let Some(row) = c.layout.rows.get(r) else {
            return Vec::new();
        };
        let id = tree.nodes[row.node].id.clone();
        let original = tree.labels.get(&id).cloned().unwrap_or_default();
        self.label = Some(LabelEdit {
            entry: id,
            original,
        });
        Vec::new()
    }

    /// The label being edited: (entry id, the label it has).
    pub fn label_edit(&self) -> Option<(&str, &str)> {
        self.label
            .as_ref()
            .map(|l| (l.entry.as_str(), l.original.as_str()))
    }

    pub fn label_cancel(&mut self) {
        self.label = None;
    }

    /// Enter in the label field (or Save): send the label, or just close when nothing changed.
    pub fn label_finish(&mut self, input: &TreeInput<'_>, text: &str) -> Vec<TreeAction> {
        let Some(edit) = self.label.take() else {
            return Vec::new();
        };
        let LabelEnd::Set(label) = label_end(&edit.original, text) else {
            return Vec::new();
        };
        match input.label {
            Ok(()) => vec![TreeAction::SetLabel {
                entry: edit.entry,
                label,
            }],
            Err(why) => {
                self.label = Some(edit);
                vec![TreeAction::Notice(why.to_owned())]
            }
        }
    }

    // ------------------------------------------------------------------ summary question

    /// The answer chosen in the open "Summarize branch?" question.
    pub fn summary_choice(&self) -> Option<SummaryChoice> {
        self.summary.as_ref().map(|d| d.choice)
    }

    pub fn summary_choose(&mut self, choice: SummaryChoice) {
        if let Some(d) = &mut self.summary {
            d.choice = choice;
        }
    }

    pub fn summary_step(&mut self, delta: isize) {
        if let Some(d) = &mut self.summary {
            d.choice = d.choice.step(delta);
        }
    }

    pub fn summary_cancel(&mut self) {
        self.summary = None;
    }

    /// Go with the chosen answer; `instructions` is the custom prompt's text.
    pub fn summary_confirm(&mut self, instructions: &str) -> Vec<TreeAction> {
        let Some(d) = self.summary.take() else {
            return Vec::new();
        };
        vec![TreeAction::Navigate {
            entry: d.entry,
            user: d.user,
            summary: branch_summary(d.choice, instructions),
        }]
    }

    // ------------------------------------------------------------------ preview

    /// The read of the selected entry the view should run on a worker now, if it needs one.
    /// Never asks twice for what is cached or in flight; after `InvalidData` it waits for a
    /// newer tree revision, and a second failure stays a note.
    pub fn preview_job(&mut self, input: &TrailsInput) -> Option<PreviewJob> {
        let tree = input.tree.as_ref()?;
        let c = self.cache.as_ref()?;
        let r = self.selected_row(tree)?;
        let node = c.layout.rows.get(r)?.node;
        let n = tree.nodes.get(node)?;
        let pv = &mut self.preview;
        if pv.cache.contains_key(&n.id) || pv.inflight.as_ref().is_some_and(|f| f.0 == n.id) {
            return None;
        }
        // No entry line (a gateway older than the GUI sends trees without `line`): never
        // request; the reading area shows the row text with an upgrade note.
        n.line?;
        if let Some((failed_at, count)) = pv.invalid.get(&n.id)
            && (*count >= 2 || input.revision <= *failed_at)
        {
            return None;
        }
        pv.inflight = Some((n.id.clone(), input.revision));
        Some(PreviewJob {
            id: n.id.clone(),
            revision: input.revision,
            node,
            session: input.head.session.clone(),
            tree: Arc::clone(tree),
        })
    }

    /// An answer from a worker: cache it by node id.
    pub fn preview_landed(&mut self, answer: PreviewAnswer, tree: &SessionTree) {
        let pv = &mut self.preview;
        if pv
            .inflight
            .as_ref()
            .is_some_and(|f| f.0 == answer.id && f.1 == answer.revision)
        {
            pv.inflight = None;
        }
        match answer.result {
            Ok(detail) => {
                let data = PreviewData::loaded(detail, row_text_of(tree, &answer.id));
                pv.insert(answer.id.clone(), data);
                pv.invalid.remove(&answer.id);
            }
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                // The file changed under the read: drop any stale entry.
                pv.remove(&answer.id);
                let entry = pv.invalid.entry(answer.id).or_insert((answer.revision, 0));
                entry.0 = answer.revision;
                entry.1 = entry.1.saturating_add(1);
            }
            Err(e) => {
                let data = PreviewData::failed(row_text_of(tree, &answer.id), e.to_string());
                pv.insert(answer.id.clone(), data);
                pv.invalid.remove(&answer.id);
            }
        }
    }

    /// What the preview pane has for node `id`.
    pub fn preview(&self, id: &str) -> Option<&PreviewData> {
        self.preview.cache.get(id)
    }

    /// The read of node `id` is running.
    pub fn preview_loading(&self, id: &str) -> bool {
        self.preview.inflight.as_ref().is_some_and(|f| f.0 == id)
    }

    /// The read of node `id` failed twice on a changing file: the pane shows a note instead.
    pub fn preview_gave_up(&self, id: &str) -> bool {
        self.preview.invalid.get(id).is_some_and(|f| f.1 >= 2)
    }
}

/// The preview answers: cached by node id (the session file is append-only and an entry's line
/// never changes, so a cached entry stays good across tree revisions; only `InvalidData`
/// invalidates it).
#[derive(Default)]
struct PreviewStore {
    cache: HashMap<String, PreviewData>,
    /// Insertion order of `cache` (for the cap).
    order: VecDeque<String>,
    /// The request on a worker: node id and the tree revision it ran at.
    inflight: Option<(String, u64)>,
    /// `InvalidData` failures by node id: the tree revision of the failed read and how many
    /// consecutive failures.
    invalid: HashMap<String, (u64, u8)>,
}

impl PreviewStore {
    fn insert(&mut self, id: String, data: PreviewData) {
        if !self.cache.contains_key(&id) {
            self.order.push_back(id.clone());
            while self.order.len() > PREVIEW_CACHE_CAP {
                if let Some(old) = self.order.pop_front() {
                    self.cache.remove(&old);
                }
            }
        }
        self.cache.insert(id, data);
    }

    fn remove(&mut self, id: &str) {
        self.cache.remove(id);
        self.order.retain(|o| o != id);
    }
}

/// One worker request: read node `node` of the session file at tree revision `revision`.
pub struct PreviewJob {
    id: String,
    revision: u64,
    node: usize,
    session: PathBuf,
    tree: Arc<SessionTree>,
}

impl PreviewJob {
    /// Blocking: runs on a worker thread.
    pub fn run(self) -> PreviewAnswer {
        let result = deck_core::tree::read_entry(&self.session, &self.tree, self.node);
        PreviewAnswer {
            id: self.id,
            revision: self.revision,
            result,
        }
    }
}

pub struct PreviewAnswer {
    id: String,
    revision: u64,
    result: io::Result<EntryDetail>,
}

impl Desktop {
    /// The session tree view is open.
    pub fn trails_open(&self) -> bool {
        self.app.tree.is_some()
    }

    /// Per frame while the tree is open: the tree (taken from the gateway's cache first) and
    /// the gates of its actions.
    pub fn trails_input(&mut self) -> Option<TrailsInput> {
        self.app.trails_input()
    }

    /// Run what the tree view asked for through the legacy window's handlers.
    pub fn trails_apply(&mut self, action: TreeAction) {
        self.app.tree_apply(action);
    }
}
