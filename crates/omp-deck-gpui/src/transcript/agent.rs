use super::{
    DOC_SLOTS, Entry, Item,
    cards::Cards,
    document::{Document, Draw, RichRows, Target},
    explorer as index, images,
    selection::{CopyText, Mark, SelectionState},
};
use crate::{
    Composer, Deck,
    changes::recorded::Origin,
    chrome::{ink as rgb, *},
    composer::Edit,
    inventory::tip,
    live::{
        explorer::{self, Action, Finder, Indexed, Place, Scope},
        work::{self, WorkRuns},
    },
};
use deck_core::{
    agents::{AgentStatus, AgentSummary, ImageRef},
    ctl::LiveStatus,
};
use desktop::{
    fleet::{AgentDetail, Anchor, DashTab, DetailAction, PopupTab, roster, status_label},
    recorded::{Recorded, Recorder},
};
use gpui::{prelude::*, *};
use std::{
    cell::RefCell,
    collections::HashSet,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

struct CachedRow {
    index: usize,
    document: Rc<Document>,
}

struct Report {
    list: ListState,
    document: Arc<Document>,
    rich: RichRows,
}

impl Report {
    fn new() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, px(200.)),
            document: Arc::default(),
            rich: RichRows::default(),
        }
    }

    fn show(&mut self, source: &str) {
        self.document = Arc::new(Document::markdown(source));
        self.rich.retain(|_| false);
        let old = self.list.item_count();
        let len = self.document.0.len();
        let common = old.min(len);
        if common > 0 {
            self.list.remeasure_items(0..common);
        }
        self.list.splice(common..old, len - common);
    }
}

struct Message {
    edit: Entity<Composer>,
    sent: Option<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Layout {
    #[default]
    Reading,
    Expanded,
    Compact,
}

#[derive(Default)]
struct Folds {
    layout: Layout,
    // Exceptions, not a list of all open rows: appended items inherit the preset.
    flipped: HashSet<usize>,
}

impl Folds {
    fn expanded(&self, row: usize, entry: &Entry<'_>) -> bool {
        let default = match self.layout {
            Layout::Expanded => true,
            Layout::Compact => false,
            Layout::Reading => {
                !matches!(entry.item, Item::Thinking { .. })
                    && entry.body.len() <= 1200
                    && entry.body.lines().nth(8).is_none()
                    && entry
                        .result_text()
                        .is_none_or(|text| text.len() <= 1200 && text.lines().nth(8).is_none())
            }
        };
        default ^ self.flipped.contains(&row)
    }

    fn toggle(&mut self, row: usize) {
        if !self.flipped.remove(&row) {
            self.flipped.insert(row);
        }
    }

    fn reveal(&mut self, row: usize, entry: &Entry<'_>) -> bool {
        if !entry.foldable() || self.expanded(row, entry) {
            return false;
        }
        self.toggle(row);
        true
    }

    fn excerpt<'a>(&self, row: usize, entry: &Entry<'a>) -> Option<&'a str> {
        if self.layout != Layout::Reading
            || self.flipped.contains(&row)
            || matches!(entry.item, Item::Thinking { .. })
        {
            return None;
        }
        // Bound shaping even when the output is a single minified line.
        let text = entry
            .result_text()
            .filter(|s| !s.is_empty())
            .or_else(|| entry.command())
            .unwrap_or(entry.body)
            .trim_start();
        let prefix = &text[..text.floor_char_boundary(360)];
        let end = prefix
            .match_indices('\n')
            .nth(2)
            .map_or(prefix.len(), |(at, _)| at);
        let excerpt = prefix[..end].trim_end();
        (!excerpt.is_empty()).then_some(excerpt)
    }
}

pub(crate) struct Detail {
    path: Rc<Path>,
    session: PathBuf,
    focus: FocusHandle,
    running_only: bool,
    nav_pos: Option<usize>,
    message: Option<Message>,
    list: ListState,
    items: Arc<Cards>,
    folds: Folds,
    rows: RefCell<[Option<CachedRow>; DOC_SLOTS]>,
    rich: RichRows,
    pub(super) images: images::Cache,
    syntax: desktop::SyntaxCache,
    generation: u64,
    anchor: Option<Anchor>,
    anchor_row: Option<usize>,
    output: Report,
    output_generation: Option<usize>,
    output_message: Option<SharedString>,
    output_truncated: bool,
    task: Report,
    assignment: Option<Arc<str>>,
    tab: PopupTab,
    selection: SelectionState,
    transcript_find: RefCell<Finder>,
    output_find: RefCell<Finder>,
    work: WorkRuns,
}

impl Detail {
    fn new(path: &Path, session: &Path, focus: FocusHandle, cx: &Context<Deck>) -> Self {
        let list = ListState::new(0, ListAlignment::Bottom, px(200.));
        list.set_follow_mode(FollowMode::Tail);
        let view = cx.entity().downgrade();
        list.set_scroll_handler(move |_, _, cx| {
            if let Some(view) = view.upgrade() {
                view.update(cx, |_, cx| cx.notify());
            }
        });
        Self {
            path: Rc::from(path),
            session: session.to_owned(),
            focus,
            running_only: false,
            nav_pos: None,
            message: None,
            list,
            items: Arc::default(),
            folds: Folds::default(),
            rows: RefCell::new(std::array::from_fn(|_| None)),
            rich: RichRows::default(),
            images: Default::default(),
            syntax: Default::default(),
            generation: 0,
            anchor: None,
            anchor_row: None,
            output: Report::new(),
            output_generation: None,
            output_message: None,
            output_truncated: false,
            task: Report::new(),
            assignment: None,
            tab: PopupTab::Transcript,
            selection: SelectionState::default(),
            transcript_find: RefCell::new(Finder::new()),
            output_find: RefCell::new(Finder::new()),
            work: WorkRuns::default(),
        }
    }

    pub(crate) fn explorer_tab(&self) -> Option<PopupTab> {
        (self.tab != PopupTab::Task).then_some(self.tab)
    }

    pub(crate) fn explorer_finder(&self, tab: PopupTab) -> Option<&RefCell<Finder>> {
        match tab {
            PopupTab::Transcript => Some(&self.transcript_find),
            PopupTab::Output => Some(&self.output_find),
            PopupTab::Task => None,
        }
    }

    pub(crate) fn explorer_finder_mut(&mut self, tab: PopupTab) -> Option<&mut Finder> {
        match tab {
            PopupTab::Transcript => Some(self.transcript_find.get_mut()),
            PopupTab::Output => Some(self.output_find.get_mut()),
            PopupTab::Task => None,
        }
    }

    pub(crate) fn explorer_action(
        &mut self,
        tab: PopupTab,
        action: Action,
        w: &mut Window,
        cx: &mut Context<Deck>,
    ) {
        if self.tab != tab {
            return;
        }
        let list = self.list().clone();
        if let (PopupTab::Transcript, Action::Answer(up)) = (tab, action) {
            let prompt = |row: usize| matches!(self.items.get(row), Some(Item::User { .. }));
            let stops = self.work.answers(prompt);
            self.transcript_find.get_mut().answer(&list, &stops, up);
            // Do not let an older externally requested anchor steal the reader back.
            self.anchor = None;
            self.anchor_row = None;
        } else if let Some(at) = self
            .explorer_finder_mut(tab)
            .and_then(|finder| finder.action(Scope::Agent(tab), action, &list, w, cx))
        {
            self.explorer_jump(at);
        }
    }

    pub(crate) fn explorer_refine(
        &mut self,
        tab: PopupTab,
        stamp: u64,
        row: usize,
        point: Point<Pixels>,
    ) -> bool {
        let list = self.list().clone();
        self.explorer_finder_mut(tab)
            .is_some_and(|finder| finder.refine(stamp, row, point, &list))
    }

    pub(crate) fn explorer_accept(
        &mut self,
        tab: PopupTab,
        stamp: u64,
        rows: Vec<usize>,
        indexed: Vec<Indexed>,
        visible: bool,
    ) -> bool {
        if self.tab != tab {
            return false;
        }
        let list = self.list().clone();
        let Some(finder) = self.explorer_finder_mut(tab) else {
            return false;
        };
        if !finder.accept(stamp, rows, indexed) {
            return false;
        }
        if visible && let Some(at) = finder.automatic(&list) {
            self.explorer_jump(at);
        }
        true
    }

    fn explorer_jump(&mut self, at: Place) {
        let list = self.list().clone();
        if self.tab == PopupTab::Transcript {
            let Some(entry) = self.items.entry(at.row) else {
                return;
            };
            self.work.open(at.row, &list);
            let expanded = self.folds.reveal(at.row, &entry);
            let preview = at.block != 0 && self.rich.is_raw(at.row as u64);
            if preview {
                self.rich.set_raw(at.row as u64, false);
                self.rows.get_mut()[at.row % DOC_SLOTS] = None;
                self.selection.clear();
            }
            let revealed = at.block.checked_sub(1).is_some_and(|block| {
                self.row(at.row, &entry)
                    .0
                    .get(block)
                    .is_some_and(|block| block.reveal(&self.rich, at.row, at.start))
            });
            if expanded || revealed || preview {
                list.remeasure_items(at.row..at.row + 1);
            }
            // Do not let an older externally requested anchor steal the reader back.
            self.anchor = None;
            self.anchor_row = None;
        } else if self.tab == PopupTab::Output
            && self
                .output
                .document
                .0
                .get(at.row)
                .is_some_and(|block| block.reveal(&self.output.rich, at.row, at.start))
        {
            list.remeasure_items(at.row..at.row + 1);
        }
        if let Some(finder) = self.explorer_finder_mut(self.tab) {
            finder.jump(&list, at);
        }
    }

    fn explorer_view(&self, cx: &Context<Deck>) -> Option<Div> {
        let tab = self.explorer_tab()?;
        let scope = Scope::Agent(tab);
        let mut finder = self.explorer_finder(tab)?.borrow_mut();
        let len = self.list().item_count();
        if let Some(plan) = finder.plan(len) {
            match tab {
                PopupTab::Transcript => {
                    finder.spawn(plan, scope, Arc::clone(&self.items), index::transcript, cx)
                }
                PopupTab::Output => finder.spawn(
                    plan,
                    scope,
                    Arc::clone(&self.output.document),
                    index::output,
                    cx,
                ),
                PopupTab::Task => unreachable!(),
            }
        }
        Some(finder.render(
            scope,
            len,
            tab == PopupTab::Transcript,
            |at, topic| match tab {
                PopupTab::Transcript => index::transcript_excerpt(&self.items, at, topic),
                PopupTab::Output => index::output_excerpt(&self.output.document, at),
                PopupTab::Task => String::new(),
            },
            cx,
        ))
    }

    fn list(&self) -> &ListState {
        match self.tab {
            PopupTab::Transcript => &self.list,
            PopupTab::Output => &self.output.list,
            PopupTab::Task => &self.task.list,
        }
    }

    /// `fold`: finished work folds into one line (never while everything is expanded).
    fn sync_items(&mut self, items: &Arc<Vec<Item>>, anchor: Option<Anchor>, fold: bool) {
        let fold = fold && self.folds.layout != Layout::Expanded;
        let changed = !Arc::ptr_eq(&self.items.source, items);
        if changed {
            let items = Cards::new(Arc::clone(items));
            // A late result can change a card without changing the list length.
            let common = self.items.common(&items);
            let overlap = self.items.len().min(items.len());
            if common < overlap {
                self.list.remeasure_items(common..overlap);
            }
            if self.items.len() != items.len() {
                self.list
                    .splice(overlap..self.items.len(), items.len() - overlap);
            }
            if common < self.items.len() {
                self.generation = self.generation.wrapping_add(1);
                self.folds.flipped.retain(|row| *row < common);
                self.rich.retain(|row| row < common as u64);
                for slot in self.rows.get_mut() {
                    if slot.as_ref().is_some_and(|r| r.index >= common) {
                        *slot = None;
                    }
                }
                if self.tab == PopupTab::Transcript
                    && self
                        .selection
                        .range
                        .is_some_and(|s| s.sorted()[1].row >= common)
                {
                    self.selection.clear();
                }
                if self.anchor_row.is_some_and(|row| row >= common) {
                    self.anchor_row = None;
                }
            }
            self.transcript_find.get_mut().reshaped(common, items.len());
            self.work.truncate(common);
            for i in common..items.len() {
                if let Some(entry) = items.entry(i) {
                    self.work.set(i, entry.part());
                }
            }
            self.regroup(fold, common);
            self.items = Arc::new(items);
        } else if self.work.folds() != fold {
            self.regroup(fold, self.items.len());
        }
        let requested = anchor.is_some();
        if requested {
            self.anchor = anchor;
            self.anchor_row = None;
        }
        if changed || requested {
            self.reach_anchor();
        }
    }

    /// Shows the tool call `id`; false when the transcript does not have it.
    pub(crate) fn show_call(&mut self, id: &str) -> bool {
        self.anchor = Some(Anchor::Tool(id.to_owned()));
        self.anchor_row = None;
        self.reach_anchor();
        self.anchor_row.is_some()
    }

    /// What the finished work above row `start` changed.
    fn record(&self, start: usize, dir: &Path) -> Option<Recorded> {
        let (rows, sum) = self.work.run(start)?;
        let mut recorder = Recorder::new(dir);
        for entry in rows.filter_map(|row| self.items.entry(row)) {
            recorder.call(entry.item, entry.result);
        }
        (!recorder.is_empty()).then(|| recorder.finish(sum.title()))
    }

    fn reach_anchor(&mut self) {
        if self.anchor_row.is_none()
            && let Some(anchor) = &self.anchor
            && let Some(row) = self.items.iter().position(|item| match (anchor, item) {
                (Anchor::Tool(id), Item::ToolCall { call_id, .. }) => id == call_id,
                (Anchor::Response(time), Item::Assistant { at: Some(at), .. }) => time == at,
                _ => false,
            })
        {
            self.anchor_row = Some(row);
            self.work.open(row, &self.list);
            if let Some(entry) = self.items.entry(row)
                && self.folds.reveal(row, &entry)
            {
                self.list.remeasure_items(row..row + 1);
            }
            self.list.scroll_to(ListOffset {
                item_ix: row,
                offset_in_item: px(0.),
            });
        }
    }

    /// Finds the runs of work again, leaving one open that the reader is busy in.
    fn regroup(&mut self, fold: bool, stable: usize) {
        let selected = self
            .selection
            .range
            .filter(|_| self.tab == PopupTab::Transcript)
            .map(|s| s.sorted())
            .filter(|[a, b]| a != b);
        let folds = &self.folds;
        self.work.rebuild(fold, stable, None, &self.list, |run| {
            selected.is_some_and(|[a, b]| a.row < run.end && run.start <= b.row)
                || folds.flipped.iter().any(|row| run.contains(row))
        });
    }

    fn cached(&self, index: usize) -> Option<Rc<Document>> {
        self.rows.borrow()[index % DOC_SLOTS]
            .as_ref()
            .filter(|slot| slot.index == index)
            .map(|slot| Rc::clone(&slot.document))
    }

    fn row(&self, index: usize, entry: &Entry<'_>) -> Rc<Document> {
        if let Some(document) = self.cached(index) {
            return document;
        }
        let raw = self.rich.is_raw(index as u64);
        let document = Rc::new(entry.card_document(raw));
        self.rows.borrow_mut()[index % DOC_SLOTS] = Some(CachedRow {
            index,
            document: document.clone(),
        });
        document
    }

    fn copy_selection(&self) -> Option<String> {
        let selection = self.selection.range?;
        let [first, last] = selection.sorted();
        if first == last {
            return None;
        }
        let mut copy = CopyText::new(selection);
        if self.tab == PopupTab::Transcript {
            for row in first.row..=last.row.min(self.items.len().saturating_sub(1)) {
                let Some(entry) = self.items.entry(row) else {
                    break;
                };
                if !self.work.shown(row).body
                    || entry.foldable() && !self.folds.expanded(row, &entry)
                {
                    continue;
                }
                let start = if row == first.row { first.block } else { 0 };
                let end = if row == last.row {
                    last.block
                } else {
                    usize::MAX
                };
                let choices = self.rich.choices(row as u64);
                if let Some(doc) = self.cached(row) {
                    doc.copy(&mut copy, row, start, end, choices.as_ref());
                } else {
                    self.row(row, &entry)
                        .copy(&mut copy, row, start, end, choices.as_ref());
                }
            }
        } else {
            let report = if self.tab == PopupTab::Output {
                &self.output
            } else {
                &self.task
            };
            for row in first.row..=last.row.min(report.document.0.len().saturating_sub(1)) {
                if let Some(block) = report.document.0.get(row) {
                    let choices = report.rich.choices(row as u64);
                    block.copy(&mut copy, row, 0, choices.as_ref());
                }
            }
        }
        copy.finish()
    }
}

pub(super) fn parsed(entry: &Entry<'_>) -> Document {
    if let Some(prefix) = entry.preview() {
        let source = entry.preview_source();
        if prefix == 0 {
            return Document::markdown(source);
        }
        let mut doc = Document::literal(source[..prefix].trim_end(), "");
        doc.0.extend(Document::markdown(&source[prefix..]).0);
        return doc;
    }
    Document::literal(
        entry.body,
        if matches!(entry.item, Item::ToolCall { .. }) {
            "json"
        } else {
            ""
        },
    )
}

fn paper(content: impl IntoElement) -> Div {
    div()
        .w_full()
        .px_4()
        .flex()
        .justify_center()
        .child(div().w_full().min_w_0().max_w(px(830.)).child(content))
}

fn badge(text: impl Into<SharedString>, tone: u32) -> Div {
    crate::chrome::badge_face(tone)
        .flex_none()
        .child(text.into())
}

fn reader_button(
    id: impl Into<ElementId>,
    glyph: &'static str,
    title: impl Into<SharedString>,
) -> Stateful<Div> {
    let title = title.into();
    (if glyph == "\u{e1b2}" {
        crate::chrome::danger_button(id)
    } else {
        button(id)
    })
    .role(Role::Button)
    .aria_label(title.clone())
    .tab_index(0)
    .focus_visible(|s| lift(s).text_color(rgb(INK)))
    .flex_shrink_0()
    .gap_1()
    .py_1()
    .px_2()
    .text_size(rems(0.78))
    .child(icon(glyph).flex_shrink_0())
    .child(div().min_w_0().truncate().child(title))
}

fn unavailable(b: Stateful<Div>, reason: &'static str) -> Stateful<Div> {
    b.tab_stop(false)
        .opacity(0.55)
        .cursor_not_allowed()
        .tooltip(tip(reason))
}

fn detail_command(
    b: Stateful<Div>,
    path: &Rc<Path>,
    action: impl Fn() -> DetailAction + 'static,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let path = path.clone();
    b.on_click(cx.listener(move |d, _, _, cx| {
        if d.desktop.detail_action(&path, action()) {
            if !d.desktop.detail_open() {
                d.release_detail(cx);
                d.request_focus = true;
            }
            cx.notify();
        }
    }))
}

fn open_agent(
    b: Stateful<Div>,
    path: &Rc<Path>,
    agent: &AgentSummary,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let id = agent.id.clone();
    detail_command(b, path, move || DetailAction::Open(id.clone()), cx)
}

/// If the open agent drops out of the filter, continue from its last visible
/// slot. The filtered roster may shrink by several positions on one update.
fn neighbor_slots(
    len: usize,
    current: Option<usize>,
    remembered: Option<usize>,
) -> (Option<usize>, Option<usize>) {
    let slot = current.or(remembered).unwrap_or(0).min(len);
    let next = slot + usize::from(current.is_some());
    (slot.checked_sub(1), (next < len).then_some(next))
}

fn reader_header(
    view: &AgentDetail<'_>,
    state: &mut Detail,
    tree: bool,
    collapsed: &HashSet<String>,
    cx: &Context<Deck>,
) -> crate::scrollbar::Area {
    let a = view.agent;
    let roster_view = view.roster;
    let agents = roster_view.agents();
    let selected = agents.iter().position(|agent| agent.path == a.path);
    let card = selected.and_then(|i| roster_view.cards.get(i));
    let (status, tone) = if card.is_some_and(|c| c.live == Some(LiveStatus::Parked)) {
        ("parked", GOLD)
    } else {
        let tone = match a.status {
            AgentStatus::Running => BLUE,
            AgentStatus::Done => TEAL,
            AgentStatus::Failed => 0xff8e9e,
            AgentStatus::Aborted | AgentStatus::Interrupted => GOLD,
        };
        (status_label(a.status), tone)
    };
    let mut order = roster(agents, |i| roster_view.cards[i].live, tree, collapsed);
    if state.running_only {
        order.retain(|&i| agents[i].status == AgentStatus::Running);
    }
    let pos = selected.and_then(|i| order.iter().position(|&j| j == i));
    let (previous, next) = neighbor_slots(order.len(), pos, state.nav_pos);
    if pos.is_some() {
        state.nav_pos = pos;
    }
    let nav_button = |id, glyph, text, to: Option<usize>| {
        let b = reader_button(id, glyph, text);
        match to {
            Some(p) => {
                let agent = &agents[order[p]];
                open_agent(b.tooltip(tip(&agent.id)), &state.path, agent, cx)
            }
            None => unavailable(b, "No further agents in this roster"),
        }
    };
    let position = match pos {
        Some(p) => format!("{} / {}", p + 1, order.len()),
        None if order.is_empty() => "No matching agents".to_owned(),
        None => format!("Outside filter · {} matching", order.len()),
    };
    let mut lineage = row()
        .id("reader-lineage")
        .map(crate::scrollbar::horizontal)
        .min_w_0()
        .gap_1()
        .child(label("Parent").flex_shrink_0());
    if let Some(parent) = a.parent_id.as_deref() {
        let b = reader_button("agent-parent", "\u{e0e2}", parent.to_owned())
            .max_w(rems(12.))
            .tooltip(tip(parent));
        lineage = lineage.child(
            if let Some(agent) = agents.iter().find(|x| x.id == parent) {
                open_agent(b, &state.path, agent, cx)
            } else {
                unavailable(b, "Parent transcript unavailable")
            },
        );
    } else {
        lineage = lineage.child(label("Main session").flex_shrink_0());
    }
    let mut children = agents
        .iter()
        .enumerate()
        .filter(|(_, x)| x.parent_id.as_deref() == Some(a.id.as_str()))
        .peekable();
    if children.peek().is_some() {
        lineage = lineage
            .child(label("Children").ml_2().flex_shrink_0())
            .children(children.map(|(i, child)| {
                open_agent(
                    reader_button(("agent-child", i), "\u{e0e2}", child.id.clone())
                        .max_w(rems(12.))
                        .tooltip(tip(&child.id)),
                    &state.path,
                    child,
                    cx,
                )
            }));
    }
    column()
        .id("reader-header")
        .flex_shrink_0()
        .max_h(relative(0.52))
        .map(crate::scrollbar::vertical)
        .gap_1()
        .px_3()
        .py_2()
        .bg(rgb(PANEL))
        .child(
            row()
                .min_w_0()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .size(rems(1.9))
                        .rounded_lg()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_1()
                        .border_color(rgb(BLUE).alpha(0.5))
                        .bg(rgb(SELECT))
                        .text_color(rgb(BLUE))
                        .child(icon("\u{e412}").text_size(rems(1.04))),
                )
                .child(
                    column()
                        .min_w_0()
                        .flex_1()
                        .child(label("Agent workspace"))
                        .child(session_heading(&a.id).truncate().text_size(rems(1.06))),
                )
                .child(badge(status, tone))
                .child(
                    reader_button("close-detail", "\u{e1b2}", "Close")
                        .tooltip(tip("Close agent workspace (Esc)"))
                        .on_click(cx.listener(|d, _, w, cx| d.close_detail(w, cx))),
                ),
        )
        .child(
            row()
                .min_w_0()
                .flex_wrap()
                .gap_2()
                .child(label("Model"))
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_size(rems(0.8))
                        .child(a.model.clone().unwrap_or_else(|| "Unknown".into())),
                )
                .child(label("Thinking"))
                .child(badge(
                    card.filter(|c| !c.thinking.is_empty())
                        .map(|c| c.thinking.clone())
                        .or_else(|| a.thinking.clone())
                        .unwrap_or_else(|| "Unknown".into()),
                    MUTED,
                )),
        )
        .child(lineage)
        .child(
            row()
                .id("reader-roster-nav")
                .map(crate::scrollbar::horizontal)
                .min_w_0()
                .gap_1()
                .child(nav_button(
                    "reader-previous",
                    "\u{e06e}",
                    "Previous",
                    previous,
                ))
                .child(label(position).flex_shrink_0())
                .child(nav_button("reader-next", "\u{e06f}", "Next", next))
                .child(div().flex_1())
                .child(
                    reader_button(
                        "reader-running-filter",
                        "\u{e038}",
                        if state.running_only {
                            "Running only"
                        } else {
                            "All agents"
                        },
                    )
                    .when(state.running_only, chosen)
                    .tooltip(tip(if state.running_only {
                        "Show all agents in Previous and Next"
                    } else {
                        "Only show running agents in Previous and Next"
                    }))
                    .on_click(cx.listener(|d, _, _, cx| {
                        if let Some(detail) = &mut d.fleet.detail {
                            detail.running_only = !detail.running_only;
                            cx.notify();
                        }
                    })),
                ),
        )
}

fn reader_composer(state: &Detail, view: &AgentDetail<'_>, cx: &Context<Deck>) -> Option<Div> {
    let message = state.message.as_ref()?;
    let pending = message.sent.is_some() || view.message_pending;
    let send = reader_button(
        "send-detail-message",
        "\u{e152}",
        if pending { "Sending…" } else { "Send" },
    );
    let send = if pending {
        unavailable(send, "Waiting for the agent to receive this message")
    } else if !view.gates.message {
        unavailable(send, "This agent cannot receive messages right now")
    } else if message.edit.read(cx).value().trim().is_empty() {
        unavailable(send, "Enter a message to send")
    } else {
        send.tooltip(tip("Enter sends · Shift+Enter adds a line"))
            .text_color(rgb(BLUE))
            .on_click(cx.listener(|d, _, _, cx| d.send_detail_message(cx)))
    };
    Some(
        column()
            .gap_1()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .child(
                row()
                    .items_start()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .capture_action(cx.listener(|d, action: &Edit, _, cx| {
                                if matches!(action, Edit::Submit) {
                                    cx.stop_propagation();
                                    d.send_detail_message(cx);
                                }
                            }))
                            .child(message.edit.clone()),
                    )
                    .child(send)
                    .child(
                        reader_button("cancel-detail-message", "\u{e1b2}", "Close")
                            .tooltip(tip("Discard this draft (Esc)"))
                            .on_click(cx.listener(|d, _, w, cx| d.cancel_detail_message(w, cx))),
                    ),
            )
            .when_some(view.message_error, |d, why| {
                d.child(
                    label(why.to_owned())
                        .id("detail-message-error")
                        .line_clamp(2)
                        .text_color(rgb(0xff8e9e))
                        .tooltip(tip(why)),
                )
            }),
    )
}

impl Deck {
    pub(crate) fn close_detail(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.desktop.close_detail();
        self.release_detail(cx);
        self.workspace_focus.focus(w, cx);
        self.restore_fleet_reader_focus();
        self.request_focus = true;
        cx.notify();
    }

    pub(crate) fn focus_detail(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = &self.fleet.detail else {
            return;
        };
        match &detail.message {
            Some(message) => message.edit.update(cx, |edit, cx| edit.focus(w, cx)),
            None => detail.focus.focus(w, cx),
        }
    }

    pub(crate) fn release_detail(&mut self, cx: &mut Context<Self>) {
        if let Some(detail) = self.fleet.detail.take() {
            detail.images.borrow_mut().dispose(cx);
        }
    }

    pub(crate) fn detail_key(
        &mut self,
        key: &Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if key.key == "escape" {
            if self
                .fleet
                .detail
                .as_ref()
                .is_some_and(|d| d.message.is_some())
            {
                self.cancel_detail_message(w, cx);
            } else {
                self.close_detail(w, cx);
            }
            return true;
        }
        if self
            .fleet
            .detail
            .as_ref()
            .and_then(|detail| detail.message.as_ref())
            .is_some_and(|message| message.edit.read(cx).focused(w))
        {
            return false;
        }
        let m = key.modifiers;
        if !(m.control || m.platform) || m.alt || m.shift {
            return false;
        }
        match key.key.as_str() {
            "a" => self.detail_select_all(cx),
            "c" => self.detail_copy(false, cx),
            _ => return false,
        }
        true
    }

    fn cancel_detail_message(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(detail) = &mut self.fleet.detail
            && detail.message.take().is_some()
        {
            detail.focus.focus(w, cx);
            cx.notify();
        }
    }

    fn send_detail_message(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = &mut self.fleet.detail else {
            return;
        };
        let Some(message) = detail.message.as_mut().filter(|draft| draft.sent.is_none()) else {
            return;
        };
        let text = message.edit.read(cx).value().trim();
        if !text.is_empty()
            && self
                .desktop
                .detail_action(&detail.path, DetailAction::Message(text.to_owned()))
        {
            message.sent = Some(text.to_owned());
            cx.notify();
        }
    }

    fn detail_select_all(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = &mut self.fleet.detail else {
            return;
        };
        let list = detail.list().clone();
        if detail.selection.all(&list) {
            cx.notify();
        }
    }

    fn detail_copy(&mut self, full: bool, cx: &mut Context<Self>) {
        let Some(detail) = &self.fleet.detail else {
            return;
        };
        if !full && detail.selection.selected() {
            if let Some(text) = detail.copy_selection() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            return;
        }
        match detail.tab {
            PopupTab::Output if detail.output_generation.is_some() => {
                self.desktop.copy_agent_output();
                cx.notify();
            }
            PopupTab::Task => {
                if let Some(task) = detail.assignment.as_deref().filter(|task| !task.is_empty()) {
                    cx.write_to_clipboard(ClipboardItem::new_string(task.to_owned()));
                }
            }
            _ => {}
        }
    }

    pub(super) fn detail_select(
        &mut self,
        tab: PopupTab,
        at: Mark,
        len: usize,
        e: &MouseDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(detail) = &mut self.fleet.detail else {
            return;
        };
        if detail.tab != tab {
            return;
        }
        detail.focus.focus(w, cx);
        cx.stop_propagation();
        let list = detail.list().clone();
        detail.selection.begin(&list, at, len, e);
        cx.notify();
    }

    pub(super) fn detail_extend(&mut self, tab: PopupTab, at: Mark, cx: &mut Context<Self>) {
        if let Some(detail) = &mut self.fleet.detail
            && detail.tab == tab
            && detail.selection.extend(at)
        {
            cx.notify();
        }
    }

    pub(super) fn detail_plain_click(&self, tab: PopupTab, at: Mark) -> bool {
        self.fleet
            .detail
            .as_ref()
            .is_some_and(|d| d.tab == tab && d.selection.plain_click(at))
    }

    fn detail_end_drag(&mut self) {
        if let Some(detail) = &mut self.fleet.detail {
            detail.selection.dragging = false;
        }
    }

    fn detail_drag_scroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = &mut self.fleet.detail else {
            return;
        };
        let list = detail.list().clone();
        if detail.selection.scroll(&list, window.mouse_position().y) {
            cx.notify();
        }
        if detail.selection.autoscroll {
            cx.on_next_frame(window, Self::detail_drag_scroll);
        }
    }

    fn review_agent_work(&mut self, start: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some((session, agent)) = self.desktop.detail_of() else {
            return;
        };
        let origin = Origin::Agent {
            session: session.to_owned(),
            agent: agent.to_owned(),
        };
        let dir = self
            .preview_root(session)
            .map(Path::to_owned)
            .unwrap_or_default();
        if let Some(data) = self
            .fleet
            .detail
            .as_ref()
            .and_then(|detail| detail.record(start, &dir))
        {
            self.open_recorded(data, dir, origin, w, cx);
        }
    }

    pub(crate) fn agent_detail(&mut self, w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let dashboard_tree = self
            .desktop
            .dashboard()
            .filter(|dash| dash.tab == DashTab::Agents)
            .map(|dash| dash.tree);
        let fold = self.desktop.preferences().fold_work;
        let Some(mut view) = self.desktop.detail() else {
            self.close_detail(w, cx);
            return div().into_any();
        };
        let a = view.agent;
        let collapsed = dashboard_tree
            .and(view.card)
            .and_then(|key| self.fleet.collapsed.get(key));
        let state = self.fleet.detail.get_or_insert_with(|| {
            let focus = cx.focus_handle();
            focus.focus(w, cx);
            Detail::new(&a.path, view.session, focus, cx)
        });
        if state.path.as_ref() != a.path.as_path() || state.session.as_path() != view.session {
            state.images.borrow_mut().dispose(cx);
            let mut next = Detail::new(&a.path, view.session, state.focus.clone(), cx);
            if state.session.as_path() == view.session {
                next.running_only = state.running_only;
                next.folds.layout = state.folds.layout;
            }
            *state = next;
        }
        if state.tab != view.tab {
            if let Some(finder) = state.explorer_finder_mut(state.tab) {
                finder.deactivate();
            }
            state.tab = view.tab;
            state.selection.clear();
        }
        state.sync_items(view.items, view.anchor.take(), fold);
        if let Some((text, truncated, generation)) = view.output {
            state.output_truncated = truncated;
            if generation != state.output_generation {
                state.output_generation = generation;
                state.output_find.get_mut().replace();
                state
                    .output
                    .show(if generation.is_some() { text } else { "" });
                state.output_message = None;
                state.selection.clear();
            }
            if generation.is_none() && state.output_message.as_deref() != Some(text) {
                state.output_message = Some(text.to_owned().into());
            }
        }
        if view.tab == PopupTab::Task
            && !state
                .assignment
                .as_ref()
                .is_some_and(|task| Arc::ptr_eq(task, &a.task))
        {
            if state.assignment.as_deref() != Some(a.task.as_ref()) {
                state.task.show(&a.task);
                state.generation = state.generation.wrapping_add(1);
                state.selection.clear();
            }
            state.assignment = Some(Arc::clone(&a.task));
        }
        if let Some(message) = &mut state.message {
            if !view.active {
                // Losing the active control link also loses its request history.
                // This is not an acknowledgement that the message was delivered.
                message.sent = None;
            } else if !view.message_pending
                && let Some(sent) = message.sent.take()
                && view.message_error.is_none()
                && message.edit.read(cx).value().trim() == sent
            {
                if message.edit.read(cx).focused(w) {
                    state.focus.focus(w, cx);
                }
                state.message = None;
            }
        }
        let empty = HashSet::new();
        let header = reader_header(
            &view,
            state,
            dashboard_tree.unwrap_or(true),
            collapsed.unwrap_or(&empty),
            cx,
        );
        let editor = reader_composer(state, &view, cx);
        let mut tabs = row()
            .id("reader-page-tabs")
            .role(Role::TabList)
            .gap_1()
            .flex_shrink_0();
        for (label, glyph, tab) in [
            ("Transcript", "\u{e412}", PopupTab::Transcript),
            ("Output", "\u{e09e}", PopupTab::Output),
            ("Task", "\u{e0b7}", PopupTab::Task),
        ] {
            let active = state.tab == tab;
            tabs = tabs.child(detail_command(
                page_tab(
                    ("reader-tab", tab as usize),
                    active,
                    row()
                        .gap_1()
                        .child(icon(glyph).flex_shrink_0())
                        .child(div().min_w_0().truncate().child(label)),
                ),
                &state.path,
                move || DetailAction::Tab(tab),
                cx,
            ));
        }
        let navigation = row()
            .id("reader-tabs")
            .map(crate::scrollbar::horizontal)
            .flex_shrink_0()
            .min_w_0()
            .gap_2()
            .px_3()
            .py_1()
            .border_t_1()
            .border_b_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .child(tabs)
            .child(div().flex_1())
            .when(state.tab == PopupTab::Transcript, |r| {
                let following = state.list.is_following_tail();
                let mut presets = row().gap_1().flex_none();
                for (layout, name, hint) in [
                    (
                        Layout::Reading,
                        "Reading",
                        "Open short blocks and preview long output. Keep thinking folded.",
                    ),
                    (
                        Layout::Expanded,
                        "Expand all",
                        "Open every block, including thinking",
                    ),
                    (
                        Layout::Compact,
                        "Collapse all",
                        "Show only headings for tools, thinking and summaries",
                    ),
                ] {
                    let selected = state.folds.layout == layout && state.folds.flipped.is_empty();
                    presets = presets.child(
                        choice(("agent-layout", layout as usize), selected)
                            .px_2()
                            .py_1()
                            .text_size(rems(0.78))
                            .child(name)
                            .tooltip(tip(hint))
                            .on_click(cx.listener(move |d, _, _, cx| {
                                if let Some(detail) = &mut d.fleet.detail {
                                    detail.folds.layout = layout;
                                    detail.folds.flipped.clear();
                                    detail.work.forget();
                                    detail.selection.clear();
                                    detail.list.remeasure_items(0..detail.items.len());
                                    cx.notify();
                                }
                            })),
                    );
                }
                r.child(presets).child(
                    reader_button(
                        "follow-detail",
                        "\u{e042}",
                        if following {
                            "Following latest"
                        } else {
                            "Follow latest"
                        },
                    )
                    .when(following, |b| b.text_color(rgb(TEAL)))
                    .on_click(cx.listener(|d, _, _, cx| {
                        if let Some(detail) = &mut d.fleet.detail {
                            detail.anchor = None;
                            detail.anchor_row = None;
                            detail.list.set_follow_mode(FollowMode::Tail);
                            cx.notify();
                        }
                    })),
                )
            })
            .when(
                state.tab == PopupTab::Output && state.output_truncated,
                |r| r.child(badge("Preview · clipped", GOLD)),
            );
        let list = state.list().clone();
        let empty = list.item_count() == 0;
        let message = match state.tab {
            PopupTab::Transcript => "No recorded messages yet".into(),
            PopupTab::Output => state
                .output_message
                .clone()
                .unwrap_or_else(|| "No output text".into()),
            PopupTab::Task => "No task was recorded".into(),
        };
        let explorer = state.explorer_view(cx);
        let body = column()
            .flex_1()
            .min_h_0()
            .bg(rgb(0x09111d))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|d, event: &MouseDownEvent, _, cx| {
                    if !event.modifiers.shift
                        && let Some(detail) = &mut d.fleet.detail
                        && detail.selection.clear()
                    {
                        cx.notify();
                    }
                }),
            )
            .child(if empty {
                column()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(label(message))
                    .into_any()
            } else {
                crate::scrollbar::scrollable(
                    ("agent-scroll", state.tab as usize),
                    &list,
                    Self::detail_list(list.clone(), state.tab, cx),
                )
                .into_any_element()
            });
        let counts = format!(
            "{} tokens  ·  ${:.3}",
            deck_service::statusfmt::fmt_tokens(a.tokens),
            a.cost
        );
        let mut commands = row()
            .id("reader-tools")
            .flex_wrap()
            .max_h(rems(3.2))
            .map(crate::scrollbar::vertical)
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(detail_command(
                reader_button("copy-agent-path", "\u{e09e}", "Copy path")
                    .tooltip(tip("Copy transcript path")),
                &state.path,
                || DetailAction::CopyPath,
                cx,
            ))
            .when(a.output_path.is_some(), |r| {
                r.child(detail_command(
                    reader_button("open-agent-output", "\u{e0b9}", "Open output file"),
                    &state.path,
                    || DetailAction::OpenOutput,
                    cx,
                ))
            })
            .when(view.gates.kill, |r| {
                r.child(detail_command(
                    reader_button("kill-detail-agent", "\u{e083}", "Kill…")
                        .text_color(rgb(0xff8e9e))
                        .tooltip(tip("Kill this agent (asks first)")),
                    &state.path,
                    || DetailAction::Kill,
                    cx,
                ))
            })
            .when(view.gates.revive, |r| {
                r.child(detail_command(
                    reader_button("revive-detail-agent", "\u{e148}", "Revive")
                        .tooltip(tip("Revive this agent")),
                    &state.path,
                    || DetailAction::Revive,
                    cx,
                ))
            })
            .when(view.gates.message && state.message.is_none(), |r| {
                let path = state.path.clone();
                r.child(
                    reader_button("message-detail-agent", "\u{e152}", "Message").on_click(
                        cx.listener(move |d, _, w, cx| {
                            let Some(detail) = &mut d.fleet.detail else {
                                return;
                            };
                            if detail.path != path || detail.message.is_some() {
                                return;
                            }
                            let edit = cx.new(|cx| Composer::field("", cx));
                            cx.observe(&edit, |_, _, cx| cx.notify()).detach();
                            edit.update(cx, |e, cx| e.focus(w, cx));
                            detail.message = Some(Message { edit, sent: None });
                            cx.notify();
                        }),
                    ),
                )
            });
        if !view.active {
            commands = commands.child(detail_command(
                reader_button("open-detail-session", "\u{e0b9}", "Open session"),
                &state.path,
                || DetailAction::OpenSession,
                cx,
            ));
        }
        commands = commands
            .when(!empty, |r| {
                r.child(
                    reader_button("select-agent", "\u{e1a2}", "Select all")
                        .on_click(cx.listener(|d, _, _, cx| d.detail_select_all(cx))),
                )
            })
            .when(state.selection.selected(), |r| {
                r.child(
                    reader_button("copy-agent-selection", "\u{e09e}", "Copy selection")
                        .on_click(cx.listener(|d, _, _, cx| d.detail_copy(false, cx))),
                )
            })
            .when(
                state.tab == PopupTab::Output && state.output_generation.is_some(),
                |r| {
                    r.child(
                        reader_button("copy-agent-output", "\u{e09e}", "Copy full output")
                            .when(state.output_truncated, |b| b.text_color(rgb(BLUE)))
                            .on_click(cx.listener(|d, _, _, cx| d.detail_copy(true, cx))),
                    )
                },
            )
            .when(state.tab == PopupTab::Task && !a.task.is_empty(), |r| {
                r.child(
                    reader_button("copy-agent-task", "\u{e09e}", "Copy task")
                        .on_click(cx.listener(|d, _, _, cx| d.detail_copy(true, cx))),
                )
            })
            .child(label(counts).flex_shrink_0());
        let primary = reader_button("view-agent", "\u{e0ba}", "Open in chat").map(raised);
        let footer = row()
            .flex_shrink_0()
            .gap_1()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .child(commands)
            .child(match view.chat_blocked {
                Some(why) => unavailable(primary, why),
                None => detail_command(primary, &state.path, || DetailAction::OpenChat, cx),
            });
        panel()
            .id("agent-workspace")
            .track_focus(&state.focus)
            .tab_group()
            .tab_stop(false)
            .flex_1()
            .min_h_0()
            .min_w_0()
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|d, _, _, _| d.detail_end_drag()),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|d, _, _, _| d.detail_end_drag()),
            )
            .on_mouse_move(cx.listener(|d, event: &MouseMoveEvent, w, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    d.detail_end_drag();
                } else if d
                    .fleet
                    .detail
                    .as_ref()
                    .is_some_and(|s| s.selection.dragging && !s.selection.autoscroll)
                {
                    d.detail_drag_scroll(w, cx);
                }
            }))
            .child(header)
            .child(navigation)
            .children(explorer)
            .child(body)
            .children(editor)
            .child(footer)
            .into_any_element()
    }

    fn detail_list(list_state: ListState, tab: PopupTab, cx: &Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        list(list_state, move |index, window, cx| {
            let Some(entity) = view.upgrade() else {
                return div().into_any();
            };
            let deck = entity.read(cx);
            let Some(state) = deck.fleet.detail.as_ref().filter(|s| s.tab == tab) else {
                return div().into_any();
            };
            let finder = state.explorer_finder(tab).map(RefCell::borrow);
            let draw = Draw {
                view: view.clone(),
                target: Target::Agent(tab),
                list: state.list(),
                rich_rows: match tab {
                    PopupTab::Transcript => &state.rich,
                    PopupTab::Output => &state.output.rich,
                    PopupTab::Task => &state.task.rich,
                },
                rich_key: index as u64,
                syntax_origin: None,
                selection: state.selection.range,
                finder: finder.as_deref(),
                syntax: &state.syntax,
                generation: if tab == PopupTab::Output {
                    state.output_generation.unwrap_or_default() as u64
                } else {
                    state.generation
                },
                desktop: &deck.desktop,
                project_root: if tab == PopupTab::Transcript
                    && !matches!(
                        state.items.get(index),
                        Some(Item::ToolResult { .. } | Item::ToolCall { .. })
                    ) {
                    deck.preview_root(&state.path)
                } else {
                    None
                },
            };
            let at = Mark {
                row: index,
                block: 0,
                piece: 0,
                byte: 0,
            };
            if tab != PopupTab::Transcript {
                let doc = if tab == PopupTab::Output {
                    &state.output.document
                } else {
                    &state.task.document
                };
                let Some(block) = doc.0.get(index) else {
                    return div().into_any();
                };
                return paper(block.render(at, &draw)).py_2().into_any();
            }
            let Some(entry) = state.items.entry(index) else {
                return div().into_any();
            };
            let shown = state.work.shown(index);
            if !shown.body && shown.line.is_none() {
                return div().h(px(0.)).into_any();
            }
            let expanded = entry.foldable() && state.folds.expanded(index, &entry);
            let mut pending = Vec::new();
            let row = shown
                .body
                .then(|| render_entry(&entry, state, expanded, &draw, at, &mut pending));
            let request = (!pending.is_empty()).then(|| images::Request {
                path: state.path.to_path_buf(),
                cache: state.images.clone(),
                pending,
            });
            let result = if let Some((sum, closed)) = shown.line {
                let stamp = state.transcript_find.borrow().ui();
                let generation = state.generation;
                let name = state
                    .items
                    .entry(sum.first)
                    .map(|entry| entry.title)
                    .unwrap_or_default();
                let control = work::line(
                    ("agent-work", index),
                    sum,
                    name,
                    closed,
                    view.clone(),
                    move |d, cx| {
                        if let Some(detail) = &mut d.fleet.detail
                            && detail.tab == PopupTab::Transcript
                            && detail.generation == generation
                            && detail.transcript_find.get_mut().ui() == stamp
                            && detail.work.toggle(index, &detail.list)
                        {
                            cx.notify();
                        }
                    },
                )
                .children(work::review(
                    ("agent-review", index),
                    sum,
                    view.clone(),
                    move |d, w, cx| {
                        if d.fleet
                            .detail
                            .as_ref()
                            .is_some_and(|detail| detail.generation == generation)
                        {
                            d.review_agent_work(index, w, cx);
                        }
                    },
                ));
                column()
                    .w_full()
                    .child(paper(control).pt_2())
                    .children(row)
                    .into_any()
            } else {
                row.map_or_else(|| div().into_any(), |row| row.into_any())
            };
            drop(finder);
            if let Some(request) = request {
                request.load(view.clone(), window, cx);
            }
            result
        })
        .flex_1()
        .min_h_0()
    }
}

fn render_entry(
    entry: &Entry<'_>,
    state: &Detail,
    expanded: bool,
    draw: &Draw<'_>,
    at: Mark,
    pending: &mut Vec<String>,
) -> Div {
    let alert = entry.color == GOLD;
    let foldable = entry.foldable();
    let images = entry_images(entry.result.unwrap_or(entry.item));
    let head = if let Some(finder) = draw.finder.filter(|finder| finder.painting()) {
        let at = Place::at(at.row, 0, 0);
        let styled = StyledText::new(entry.title.clone()).with_highlights(finder.highlights(
            at,
            entry.title.len(),
            None,
        ));
        let layout = styled.layout().clone();
        let text = div()
            .min_w_0()
            .flex_1()
            .truncate()
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(rems(0.89))
            .child(styled);
        row()
            .min_w_0()
            .text_color(crate::live::tint(entry.tone))
            .child(icon(entry.glyph).flex_none().text_size(rems(0.92)))
            .child(explorer::reveal_layout(
                text,
                Some(Scope::Agent(PopupTab::Transcript)),
                finder.pending(at),
                layout,
                draw.view.clone(),
            ))
    } else {
        entry_heading(entry)
    };
    let head = if let Some(Item::ToolResult {
        is_error,
        truncated,
        ..
    }) = entry.result
    {
        let (label, tone) = if *is_error {
            ("Error", 0xff8e9e)
        } else {
            ("Done", TEAL)
        };
        head.child(badge(label, tone))
            .when(*truncated, |h| h.child(badge("Truncated", GOLD)))
    } else {
        head
    };
    let mut card = column()
        .gap_2()
        .min_w_0()
        .when(alert, |c| {
            c.rounded_lg()
                .bg(rgb(0x2a2414))
                .border_1()
                .border_color(rgb(GOLD).alpha(0.65))
                .px_3()
                .py_2()
                .text_color(rgb(GOLD))
        })
        .when(foldable, |c| {
            c.rounded_lg()
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(PANEL))
                .overflow_hidden()
        })
        .when(
            matches!(
                entry.item,
                Item::User {
                    from_agent: false,
                    ..
                }
            ),
            |c| {
                c.rounded_lg()
                    .border_1()
                    .border_color(rgb(0x40658d))
                    .bg(rgb(0x0b1523))
                    .px_3()
                    .py_2()
            },
        );
    if foldable {
        let deck = draw.view.clone();
        let row = at.row;
        let generation = state.generation;
        let head = if !expanded && let Some(text) = state.folds.excerpt(row, entry) {
            column()
                .min_w_0()
                .gap_1()
                .child(head)
                .when_some(
                    entry
                        .command()
                        .filter(|_| entry.result_text().is_some_and(|s| !s.is_empty())),
                    |c, command| {
                        c.child(
                            div()
                                .font_family(output_family())
                                .truncate()
                                .text_size(rems(0.86))
                                .child(command[..command.floor_char_boundary(360)].to_owned()),
                        )
                    },
                )
                .child(
                    div()
                        .font_family(output_family())
                        .text_size(rems(0.82))
                        .text_color(rgb(MUTED))
                        .line_clamp(3)
                        .child(format!("{text}…")),
                )
        } else {
            head
        };
        let header = fold_header(("detail-expand", row), head, expanded);
        card = card.child(header.on_click(move |_, _, cx| {
            let _ = deck.update(cx, |d, cx| {
                let Some(detail) = &mut d.fleet.detail else {
                    return;
                };
                if detail.generation != generation {
                    return;
                }
                detail.folds.toggle(row);
                if detail
                    .selection
                    .range
                    .is_some_and(|s| s.0.row == row || s.1.row == row)
                {
                    detail.selection.clear();
                }
                detail.list.remeasure_items(row..row + 1);
                cx.notify();
            });
        }));
    } else {
        card = card.child(head);
    }
    if !foldable || expanded {
        let document = state.row(at.row, entry);
        let mut body = column()
            .gap_2()
            .text_size(rems(1.0))
            .when(foldable, |b| b.px_3().pb_3());
        if entry.switchable()
            || entry.arguments().is_some()
            || entry
                .result
                .is_some_and(|result| Entry::new(result).switchable())
        {
            let deck = draw.view.clone();
            let generation = state.generation;
            let row = at.row;
            let raw = state.rich.is_raw(row as u64);
            let source = Arc::clone(&state.items);
            let controls = super::preview_actions(
                ("agent-markdown", row),
                raw,
                move |_| Some(Entry::new(source.get(row)?).body.to_owned()),
                move |cx| {
                    let _ = deck.update(cx, |d, cx| {
                        let Some(detail) = d
                            .fleet
                            .detail
                            .as_mut()
                            .filter(|detail| detail.generation == generation)
                        else {
                            return;
                        };
                        detail.rich.set_raw(row as u64, !raw);
                        detail.rows.get_mut()[row % DOC_SLOTS] = None;
                        detail.selection.clear();
                        detail.list.remeasure_items(row..row + 1);
                        cx.notify();
                    });
                },
            );
            body = body.child(controls);
        }
        if let Item::Irc {
            note: Some(note), ..
        } = entry.item
        {
            body = body.child(label(note.clone()));
        }
        for (block, content) in document.0.iter().enumerate() {
            body = body.child(content.render(Mark { block, ..at }, draw));
        }
        for image in images {
            body = body.child(images::preview(&state.images, image, pending));
        }
        if !document.0.is_empty() || !images.is_empty() {
            card = card.child(body);
        }
    }
    paper(card).py_2()
}

pub(super) fn entry_images(item: &Item) -> &[ImageRef] {
    match item {
        Item::User { images, .. } | Item::ToolResult { images, .. } => images,
        _ => &[],
    }
}

pub(super) fn entry_heading(entry: &Entry<'_>) -> Div {
    row()
        .min_w_0()
        .text_color(crate::live::tint(entry.tone))
        .child(icon(entry.glyph).flex_none().text_size(rems(0.92)))
        .child(
            heading(entry.title.clone())
                .min_w_0()
                .text_size(rems(0.89))
                .flex_1()
                .truncate(),
        )
}

pub(super) fn fold_header(id: impl Into<ElementId>, title: Div, expanded: bool) -> Stateful<Div> {
    crate::chrome::section_header(id)
        .w_full()
        .px_3()
        .py_2()
        .child(title.flex_1())
        .child(icon(if expanded { "\u{e06d}" } else { "\u{e06f}" }))
}

#[cfg(test)]
mod tests {
    use super::{Entry, Folds, Item, Layout, neighbor_slots};

    #[test]
    fn reading_opens_short_results_and_search_reveals_closed_rows() {
        let result = |text: String| Item::ToolResult {
            name: "bash".into(),
            call_id: "run".into(),
            text,
            is_error: false,
            truncated: false,
            details: None,
            images: vec![],
        };
        let short = result("ok\n".repeat(8));
        let long = result("a\nb\nc\nd\ne\nf\ng\nh\ni".into());
        let short = Entry::new(&short);
        let long = Entry::new(&long);
        let mut folds = Folds::default();
        assert!(folds.expanded(0, &short));
        assert!(!folds.expanded(1, &long));
        assert_eq!(folds.excerpt(1, &long), Some("a\nb\nc"));
        folds.toggle(0);
        assert!(!folds.expanded(0, &short));
        assert_eq!(folds.excerpt(0, &short), None);
        assert!(folds.reveal(0, &short));
        assert!(folds.reveal(1, &long));
        assert!(!folds.reveal(1, &long));
        assert!(folds.expanded(1, &long));
    }

    #[test]
    fn new_rows_follow_the_preset_and_previews_end_on_character_boundaries() {
        let thinking = Item::Thinking {
            text: "consider".into(),
        };
        let note = Entry::new(&thinking);
        let mut folds = Folds::default();
        assert!(!folds.expanded(1, &note));
        assert_eq!(folds.excerpt(1, &note), None);
        let output = Item::ToolCall {
            name: "eval".into(),
            call_id: "test".into(),
            intent: None,
            summary: "inspect".into(),
            args: format!("x{}", "界".repeat(500)),
            args_value: None,
        };
        let entry = Entry::new(&output);
        assert_eq!(folds.excerpt(0, &entry).unwrap().len(), 358);
        folds.layout = Layout::Expanded;
        assert!(folds.expanded(2, &note));
        assert!(folds.expanded(3, &entry));
        folds.layout = Layout::Compact;
        assert!(!folds.expanded(3, &entry));
        assert_eq!(folds.excerpt(3, &entry), None);
    }

    #[test]
    fn removed_agent_keeps_its_place_in_the_filtered_roster() {
        assert_eq!(neighbor_slots(4, Some(2), None), (Some(1), Some(3)));
        assert_eq!(neighbor_slots(3, None, Some(2)), (Some(1), Some(2)));
        assert_eq!(neighbor_slots(2, None, Some(4)), (Some(1), None));
        assert_eq!(neighbor_slots(0, None, Some(4)), (None, None));
    }
}
