//! Reader-local search and outline. The index stores document coordinates, never transcript text.
use crate::{
    Deck,
    chrome::*,
    search::{Changed, Search},
};
use desktop::fleet::PopupTab;
use gpui::{prelude::*, *};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

const BATCH: usize = 192;
const PAGE: usize = 4;
static SERIAL: AtomicU64 = AtomicU64::new(1);
fn serial() -> u64 {
    SERIAL.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    Live(u64),
    Agent(PopupTab),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Place {
    pub row: usize,
    pub block: usize,
    pub piece: usize,
    pub start: usize,
    pub end: usize,
}

impl Place {
    pub fn at(row: usize, block: usize, piece: usize) -> Self {
        Self {
            row,
            block,
            piece,
            start: 0,
            end: 0,
        }
    }

    fn part(self) -> (usize, usize) {
        (self.block, self.piece)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Topic {
    Prompt,
    Response,
    Tool,
    Section,
}

impl Topic {
    fn style(self) -> (&'static str, &'static str, u32) {
        match self {
            Self::Prompt => ("Prompt", "\u{e19f}", BLUE),
            Self::Response => ("Response", "\u{e412}", TEAL),
            Self::Tool => ("Tool activity", "\u{e181}", GOLD),
            Self::Section => ("Section", "\u{e038}", BLUE),
        }
    }
}

pub(crate) struct Needle {
    lower: String,
    plain_ascii: bool,
}

impl Needle {
    fn new(text: &str) -> Option<Self> {
        (!text.trim().is_empty()).then(|| Self {
            lower: text.to_lowercase(),
            plain_ascii: text.is_ascii(),
        })
    }

    pub fn visit(&self, text: &str, mut found: impl FnMut(Range<usize>)) {
        let needle = self.lower.as_bytes();
        if self.plain_ascii && text.is_ascii() {
            let mut end = 0;
            for (start, candidate) in text.as_bytes().windows(needle.len()).enumerate() {
                if start >= end && candidate.eq_ignore_ascii_case(needle) {
                    end = start + needle.len();
                    found(start..end);
                }
            }
            return;
        }
        let mut used = 0;
        for (start, ch) in text.char_indices() {
            if start < used || ch.to_lowercase().next() != self.lower.chars().next() {
                continue;
            }
            let mut query = self.lower.chars();
            for (offset, source) in text[start..].char_indices() {
                let mut lower = source.to_lowercase();
                if !lower.by_ref().all(|c| query.next() == Some(c)) {
                    break;
                }
                if query.as_str().is_empty() {
                    used = start + offset + source.len_utf8();
                    found(start..used);
                    break;
                }
            }
        }
    }
}

// Offsets are local to a node or block, not to the transcript. Keep dense
// matches (such as a one-letter query in command output) compact.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Hit {
    block: u32,
    piece: u32,
    start: u32,
    end: u32,
}

impl Hit {
    fn part(self) -> (usize, usize) {
        (self.block as usize, self.piece as usize)
    }

    fn place(self, row: usize) -> Place {
        let (block, piece) = self.part();
        Place {
            row,
            block,
            piece,
            start: self.start as usize,
            end: self.end as usize,
        }
    }
}

#[derive(Default)]
pub(crate) struct Indexed {
    hits: Vec<Hit>,
    topics: Vec<(Place, Topic)>,
}

impl Indexed {
    pub fn search(&mut self, at: Place, text: &str, query: Option<&Needle>) {
        if let Some(query) = query {
            query.visit(text, |r| {
                self.hits.push(Hit {
                    block: at.block as u32,
                    piece: at.piece as u32,
                    start: r.start as u32,
                    end: r.end as u32,
                });
            });
        }
    }

    pub fn topic(&mut self, at: Place, topic: Topic) {
        self.topics.push((at, topic));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Find,
    Outline,
    Prompts,
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Open(Mode),
    Step(bool),
    Pick(Place),
    Page(Place),
    Close,
    Back,
}

#[derive(Clone, Copy)]
struct Reading {
    offset: ListOffset,
    tail: bool,
}

pub(crate) struct Plan {
    ticket: u64,
    pub rows: Vec<usize>,
    query: Option<Arc<Needle>>,
}

#[derive(Default)]
pub(crate) struct Finder {
    mode: Option<Mode>,
    field: Option<Entity<Search>>,
    return_focus: Option<FocusHandle>,
    query: Option<Arc<Needle>>,
    rows: BTreeMap<usize, Indexed>,
    next: usize,
    dirty: BTreeSet<usize>,
    running: Option<(u64, Task<()>)>,
    total_hits: usize,
    active: Option<Place>,
    page: Option<Place>,
    snippets: RefCell<Vec<(Place, Option<Topic>, SharedString)>>,
    pending: Option<(u64, Place)>,
    origin: Option<Reading>,
    auto: bool,
    ui: u64,
}

impl Finder {
    pub fn new() -> Self {
        Self {
            ui: serial(),
            ..Self::default()
        }
    }

    pub fn deactivate(&mut self) {
        self.mode = None;
        self.return_focus = None;
        self.reset_index();
        self.auto = false;
    }

    pub fn ui(&self) -> u64 {
        self.ui
    }
    pub fn is_open(&self) -> bool {
        self.mode.is_some()
    }
    pub fn finding(&self) -> bool {
        self.mode == Some(Mode::Find)
    }
    pub fn painting(&self) -> bool {
        (self.finding() && self.query.is_some()) || self.pending.is_some()
    }

    pub fn replace(&mut self) {
        self.reset_index();
        self.origin = None;
        self.auto = self.finding();
    }

    fn reset_index(&mut self) {
        self.rows.clear();
        self.next = 0;
        self.dirty.clear();
        self.running = None;
        self.total_hits = 0;
        self.active = None;
        self.page = None;
        self.snippets.get_mut().clear();
        self.pending = None;
        self.ui = serial();
    }

    pub fn invalidate(&mut self, range: Range<usize>) {
        self.snippets
            .get_mut()
            .retain(|(at, _, _)| !range.contains(&at.row));
        for row in range.start..range.end.min(self.next) {
            self.dirty.insert(row);
            if let Some(old) = self.rows.remove(&row) {
                self.total_hits -= old.hits.len();
            }
        }
        if self.active.is_some_and(|at| range.contains(&at.row)) {
            self.active = None;
        }
        if self.pending.is_some_and(|(_, at)| range.contains(&at.row)) {
            self.pending = None;
        }
    }

    pub fn reshaped(&mut self, first: usize, len: usize) {
        self.invalidate(first..len.max(self.next));
        self.next = self.next.min(len);
        self.dirty.retain(|row| *row < len);
        if self
            .origin
            .is_some_and(|p| !p.tail && p.offset.item_ix >= first)
        {
            self.origin = None;
        }
        if self.page.is_some_and(|at| at.row >= first) {
            self.page = None;
        }
    }

    pub fn plan(&mut self, len: usize) -> Option<Plan> {
        if self.mode.is_none() || self.running.is_some() {
            return None;
        }
        let mut rows = Vec::new();
        while rows.len() < BATCH {
            let Some(row) = self.dirty.pop_first() else {
                break;
            };
            if row < len {
                rows.push(row);
            }
        }
        let end = (self.next + BATCH - rows.len()).min(len);
        rows.extend(self.next..end);
        self.next = end;
        if rows.is_empty() {
            return None;
        }
        Some(Plan {
            ticket: serial(),
            rows,
            query: self.query.clone(),
        })
    }

    pub fn spawn<T: Send + 'static>(
        &mut self,
        plan: Plan,
        scope: Scope,
        source: T,
        index: impl FnOnce(T, &[usize], Option<&Needle>) -> Vec<Indexed> + Send + 'static,
        cx: &Context<Deck>,
    ) {
        let ticket = plan.ticket;
        let work = cx.background_executor().spawn(async move {
            let indexed = index(source, &plan.rows, plan.query.as_deref());
            (plan.rows, indexed)
        });
        self.running = Some((
            ticket,
            cx.spawn(async move |deck, cx| {
                let (rows, indexed) = work.await;
                let _ = deck.update(cx, |d, cx| {
                    if d.explorer_accept(scope, ticket, rows, indexed) {
                        cx.notify();
                    }
                });
            }),
        ));
    }

    pub fn accept(&mut self, ticket: u64, rows: Vec<usize>, indexed: Vec<Indexed>) -> bool {
        if !self.running.as_ref().is_some_and(|(id, _)| *id == ticket) {
            return false;
        }
        self.running = None;
        for (row, mut index) in rows.into_iter().zip(indexed) {
            if row >= self.next || self.dirty.contains(&row) {
                continue;
            }
            // Producers visit the pieces of a row in document order.
            debug_assert!(index.hits.is_sorted());
            index.topics.sort_unstable_by_key(|(at, _)| *at);
            self.total_hits += index.hits.len();
            if !index.hits.is_empty() || !index.topics.is_empty() {
                self.rows.insert(row, index);
            }
        }
        true
    }

    pub(crate) fn field_focused(&self, w: &Window, cx: &App) -> bool {
        self.mode == Some(Mode::Find) && self.field.as_ref().is_some_and(|e| e.read(cx).focused(w))
    }

    pub(super) fn changed(&mut self, field: &Entity<Search>, cx: &App) -> bool {
        if self.mode != Some(Mode::Find) || self.field.as_ref() != Some(field) {
            return false;
        }
        self.query = Needle::new(field.read(cx).value()).map(Arc::new);
        self.reset_index();
        self.auto = self.query.is_some();
        true
    }

    pub fn action(
        &mut self,
        scope: Scope,
        action: Action,
        list: &ListState,
        window: &mut Window,
        cx: &mut Context<Deck>,
    ) -> Option<Place> {
        match action {
            Action::Open(mode) => {
                let field_focused = self.field_focused(window, cx);
                if self.mode.is_none() {
                    self.return_focus = window.focused(cx);
                    self.auto = self.query.is_some();
                }
                if self.mode != Some(mode) {
                    self.page = None;
                    self.pending = None;
                    self.active = None;
                    self.auto = mode == Mode::Find && self.query.is_some();
                }
                self.mode = Some(mode);
                if mode == Mode::Find {
                    let field = self.field.get_or_insert_with(|| {
                        let e = cx.new(|cx| Search::new("Find in conversation…", cx));
                        cx.subscribe(&e, move |d, field, _: &Changed, cx| {
                            if d.explorer_scope() == Some(scope)
                                && d.explorer_finder_mut(scope)
                                    .is_some_and(|finder| finder.changed(&field, cx))
                            {
                                cx.notify();
                            }
                        })
                        .detach();
                        e
                    });
                    field.update(cx, |field, cx| field.focus_and_select(window, cx));
                } else if field_focused && let Some(focus) = self.return_focus.as_ref() {
                    focus.focus(window, cx);
                }
            }
            Action::Close => {
                let focused = self.field_focused(window, cx);
                let back = self.return_focus.take();
                self.deactivate();
                if focused && let Some(focus) = back {
                    focus.focus(window, cx);
                }
            }
            Action::Back => {
                if let Some(origin) = self.origin.take() {
                    self.auto = false;
                    self.pending = None;
                    self.active = None;
                    if origin.tail {
                        list.set_follow_mode(FollowMode::Tail);
                    } else {
                        list.scroll_to(origin.offset);
                    }
                }
            }
            Action::Step(reverse) => {
                let mode = self.mode?;
                let base = self.active.or_else(|| {
                    let top = list.logical_scroll_top().item_ix;
                    Some(if reverse {
                        Place {
                            row: top,
                            block: usize::MAX,
                            piece: usize::MAX,
                            start: 0,
                            end: 0,
                        }
                    } else {
                        Place::at(top, 0, 0)
                    })
                });
                return self
                    .neighbour(mode, base, reverse, self.active.is_none())
                    .or_else(|| self.neighbour(mode, None, reverse, true));
            }
            Action::Pick(at) => {
                let mode = self.mode?;
                if self.neighbour(mode, Some(at), false, true) == Some(at) {
                    return Some(at);
                }
            }
            Action::Page(at) => self.page = Some(at),
        }
        None
    }

    pub fn automatic(&self, list: &ListState) -> Option<Place> {
        if !self.auto
            || !self.finding()
            || self.active.is_some()
            || self.total_hits == 0
            || self.running.is_some()
            || self.next < list.item_count()
            || !self.dirty.is_empty()
        {
            return None;
        }
        let top = Place::at(list.logical_scroll_top().item_ix, 0, 0);
        self.neighbour(Mode::Find, Some(top), false, true)
            .or_else(|| self.neighbour(Mode::Find, None, false, true))
    }

    pub fn jump(&mut self, list: &ListState, at: Place) {
        if self.origin.is_none() {
            self.origin = Some(Reading {
                offset: list.logical_scroll_top(),
                tail: list.is_following_tail(),
            });
        }
        self.auto = false;
        self.active = Some(at);
        self.page = None;
        self.pending = Some((serial(), at));
        list.scroll_to(ListOffset {
            item_ix: at.row,
            offset_in_item: px(0.),
        });
    }

    pub fn pending(&self, part: Place) -> Option<(u64, Place)> {
        self.pending
            .filter(|(_, at)| at.row == part.row && at.part() == part.part())
    }

    pub fn refine(
        &mut self,
        stamp: u64,
        row: usize,
        point: Point<Pixels>,
        list: &ListState,
    ) -> bool {
        if !self.pending.is_some_and(|(id, _)| stamp == id) {
            return false;
        }
        self.pending = None;
        let viewport = list.viewport_bounds();
        if point.y >= viewport.top() && point.y + px(22.) <= viewport.bottom() {
            return false;
        }
        let Some(bounds) = list.bounds_for_item(row) else {
            return false;
        };
        list.scroll_to(ListOffset {
            item_ix: row,
            offset_in_item: (point.y - bounds.top() - px(28.)).max(px(0.)),
        });
        true
    }

    pub fn highlights(
        &self,
        part: Place,
        len: usize,
        clipped: Option<&str>,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        if self.mode != Some(Mode::Find) || self.query.is_none() {
            return Vec::new();
        }
        if let Some(text) = clipped {
            let mut out = Vec::new();
            if let Some(query) = &self.query {
                query.visit(text, |r| out.push((r, match_style(false))));
            }
            return out;
        }
        let Some(row) = self.rows.get(&part.row) else {
            return Vec::new();
        };
        let from = row.hits.partition_point(|hit| hit.part() < part.part());
        row.hits[from..]
            .iter()
            .take_while(|hit| hit.part() == part.part())
            .map(|hit| hit.place(part.row))
            .filter(|hit| hit.end <= len)
            .map(|hit| (hit.start..hit.end, match_style(self.active == Some(hit))))
            .collect()
    }

    fn neighbour(
        &self,
        mode: Mode,
        from: Option<Place>,
        reverse: bool,
        inclusive: bool,
    ) -> Option<Place> {
        let accept = |at: Place| {
            from.is_none_or(|from| {
                if reverse {
                    at < from || inclusive && at == from
                } else {
                    at > from || inclusive && at == from
                }
            })
        };
        let values = |ix: usize, row: &Indexed, f: &mut dyn FnMut(Place, Option<Topic>) -> bool| {
            if mode == Mode::Find {
                let split = row.hits.partition_point(|hit| {
                    let at = hit.place(ix);
                    if reverse { accept(at) } else { !accept(at) }
                });
                let hit = if reverse {
                    split.checked_sub(1).and_then(|i| row.hits.get(i))
                } else {
                    row.hits.get(split)
                };
                hit.is_some_and(|hit| f(hit.place(ix), None))
            } else if reverse {
                row.topics
                    .iter()
                    .rev()
                    .any(|(at, kind)| f(*at, Some(*kind)))
            } else {
                row.topics.iter().any(|(at, kind)| f(*at, Some(*kind)))
            }
        };
        let mut result = None;
        let mut candidate = |at, topic| {
            if (mode != Mode::Prompts || topic == Some(Topic::Prompt)) && accept(at) {
                result = Some(at);
                true
            } else {
                false
            }
        };
        if reverse {
            self.rows
                .range(..=from.map_or(usize::MAX, |at| at.row))
                .rev()
                .any(|(&ix, row)| values(ix, row, &mut candidate));
        } else {
            self.rows
                .range(from.map_or(0, |at| at.row)..)
                .any(|(&ix, row)| values(ix, row, &mut candidate));
        }
        result
    }

    pub fn render(
        &self,
        scope: Scope,
        len: usize,
        snippet: impl Fn(Place, Option<Topic>) -> String,
        cx: &Context<Deck>,
    ) -> Div {
        let ui = self.ui;
        let button =
            |id: &'static str, text: &'static str, action, enabled: bool, selected: bool| {
                let control = if matches!(action, Action::Open(_)) {
                    page_tab(id, selected, text)
                } else {
                    (if matches!(action, Action::Close) {
                        crate::chrome::danger_button(id)
                    } else {
                        crate::chrome::raised_button(id)
                    })
                    .text_size(px(12.))
                    .px_2()
                    .py_1()
                    .flex_shrink_0()
                    .child(text)
                };
                control
                    .when(!enabled, |b| b.opacity(0.46).cursor_not_allowed())
                    .when(enabled, |b| {
                        b.on_click(cx.listener(move |d, _, w, cx| {
                            d.explorer_action(scope, ui, action, w, cx)
                        }))
                    })
            };
        let current = self.mode;
        let group = row()
            .flex_wrap()
            .gap_1()
            .child(
                button(
                    "find-conversation",
                    "Find",
                    Action::Open(Mode::Find),
                    true,
                    current == Some(Mode::Find),
                )
                .tooltip(crate::inventory::tip("Find in conversation · Ctrl+F")),
            )
            .child(button(
                "outline-conversation",
                "Outline",
                Action::Open(Mode::Outline),
                true,
                current == Some(Mode::Outline),
            ))
            .child(button(
                "prompt-conversation",
                "Prompts",
                Action::Open(Mode::Prompts),
                true,
                current == Some(Mode::Prompts),
            ))
            .when(self.origin.is_some(), |r| {
                r.child(button(
                    "back-conversation",
                    "Back to reading",
                    Action::Back,
                    true,
                    false,
                ))
            })
            .when(current.is_some(), |r| {
                r.child(button(
                    "close-conversation-find",
                    "Close",
                    Action::Close,
                    true,
                    false,
                ))
            });
        let mut panel = column()
            .flex_shrink_0()
            .px_3()
            .py_1()
            .gap_1()
            .border_b_1()
            .border_color(ink(LINE))
            .bg(ink(PANEL))
            .child(group);
        let Some(mode) = current else {
            return panel;
        };
        let busy = self.running.is_some() || self.next < len || !self.dirty.is_empty();
        if mode == Mode::Find {
            let has_hits = self.total_hits != 0;
            let count = if self.query.is_none() {
                "Literal · ignores case".to_owned()
            } else if busy {
                format!("{} found · searching…", self.total_hits)
            } else if !has_hits {
                "No matches".to_owned()
            } else {
                format!(
                    "{} {}",
                    self.total_hits,
                    if self.total_hits == 1 {
                        "match"
                    } else {
                        "matches"
                    }
                )
            };
            panel = panel
                .child(
                    row()
                        .min_w_0()
                        .gap_1()
                        .child(div().flex_1().min_w_0().children(self.field.clone()))
                        .child(
                            button(
                                "prev-conversation-find",
                                "↑ Prev",
                                Action::Step(true),
                                has_hits,
                                false,
                            )
                            .tooltip(crate::inventory::tip("Previous match · Shift+Enter")),
                        )
                        .child(
                            button(
                                "next-conversation-find",
                                "Next ↓",
                                Action::Step(false),
                                has_hits,
                                false,
                            )
                            .tooltip(crate::inventory::tip("Next match · Enter")),
                        ),
                )
                .child(label(count).text_size(px(11.)));
        }
        let start = self.page.or(self.active.filter(|_| mode == Mode::Find));
        let mut next = self.neighbour(mode, start, false, true);
        let mut entries = column().gap(px(1.)).min_w_0();
        let mut first = None;
        for i in 0..PAGE {
            let Some(at) = next else {
                break;
            };
            first.get_or_insert(at);
            let topic = self
                .rows
                .get(&at.row)
                .and_then(|row| row.topics.iter().find(|(loc, _)| *loc == at))
                .map(|(_, t)| *t)
                .filter(|_| mode != Mode::Find);
            let (name, glyph, tone) = topic.map_or(("Match", "\u{e151}", GOLD), Topic::style);
            let text = {
                let mut cache = self.snippets.borrow_mut();
                if let Some((_, _, text)) = cache
                    .iter()
                    .find(|(place, kind, _)| *place == at && *kind == topic)
                {
                    text.clone()
                } else {
                    let text = snippet(at, topic);
                    let text: SharedString = if text.is_empty() {
                        name.into()
                    } else {
                        text.into()
                    };
                    if cache.len() == PAGE * 2 {
                        cache.remove(0);
                    }
                    cache.push((at, topic, text.clone()));
                    text
                }
            };
            let active = self.active == Some(at);
            let mut highlights = Vec::new();
            if mode == Mode::Find
                && let Some(query) = &self.query
            {
                query.visit(&text, |range| highlights.push((range, match_style(active))));
            }
            entries = entries.child(
                super::super::chrome::button(("conversation-result", i))
                    .w_full()
                    .min_w_0()
                    .justify_start()
                    .py_1()
                    .px_2()
                    .gap_2()
                    .when(active, |b| b.bg(ink(SELECT)).border_color(ink(tone)))
                    .child(
                        icon(glyph)
                            .text_color(ink(tone))
                            .flex_shrink_0()
                            .text_size(px(12.)),
                    )
                    .child(
                        label(name)
                            .flex_shrink_0()
                            .text_color(ink(tone))
                            .text_size(px(11.)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(ink(INK))
                            .text_size(px(12.))
                            .child(StyledText::new(text).with_highlights(highlights)),
                    )
                    .on_click(cx.listener(move |d, _, w, cx| {
                        d.explorer_action(scope, ui, Action::Pick(at), w, cx)
                    })),
            );
            next = self.neighbour(mode, Some(at), false, false);
        }
        if let Some(first) = first {
            let mut previous = None;
            let mut before = first;
            for _ in 0..PAGE {
                let Some(at) = self.neighbour(mode, Some(before), true, false) else {
                    break;
                };
                previous = Some(at);
                before = at;
            }
            panel = panel
                .child(entries)
                .when(previous.is_some() || next.is_some(), |d| {
                    d.child(
                        row()
                            .gap_1()
                            .when_some(previous, |r, at| {
                                r.child(button(
                                    "earlier-conversation-results",
                                    "Earlier results",
                                    Action::Page(at),
                                    true,
                                    false,
                                ))
                            })
                            .when_some(next, |r, at| {
                                r.child(button(
                                    "more-conversation-results",
                                    "More results",
                                    Action::Page(at),
                                    true,
                                    false,
                                ))
                            }),
                    )
                });
        } else if mode != Mode::Find {
            panel = panel.child(label(if busy {
                "Building outline…"
            } else if mode == Mode::Prompts {
                "No user prompts yet"
            } else {
                "No outline entries yet"
            }));
        }
        panel
    }
}

fn match_style(active: bool) -> HighlightStyle {
    HighlightStyle {
        color: Some(ink(INK).into()),
        background_color: Some(ink(GOLD).alpha(if active { 0.65 } else { 0.23 }).into()),
        underline: active.then(|| UnderlineStyle {
            thickness: px(2.),
            color: Some(ink(INK).into()),
            wavy: false,
        }),
        ..Default::default()
    }
}

/// Compute only the snippet the panel is displaying, with context on either side of the match.
pub(crate) fn excerpt(text: &str, at: Place) -> String {
    let start = text.floor_char_boundary(at.start);
    let end = text.ceil_char_boundary(at.end.min(text.len()));
    let from = text.ceil_char_boundary(start.saturating_sub(42));
    let through = text.floor_char_boundary((from + 133).max(end.min(from + 172)).min(text.len()));
    let mut out = String::new();
    if from != 0 {
        out.push_str("… ");
    }
    for word in text[from..through].split_whitespace() {
        if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
        out.push_str(word);
    }
    if through < text.len() {
        out.push_str(" …");
    }
    out
}

pub(crate) fn reveal_layout(
    element: Div,
    scope: Option<Scope>,
    pending: Option<(u64, Place)>,
    layout: TextLayout,
    deck: WeakEntity<Deck>,
) -> Div {
    let Some((stamp, at)) = pending else {
        return element;
    };
    element.relative().child(
        canvas(
            |_, _, _| (),
            move |_, (), w, cx| {
                if let Some(point) = layout.position_for_index(at.start) {
                    w.defer(cx, move |_, cx| {
                        let _ = deck.update(cx, |d, cx| {
                            if let Some(scope) = scope.or_else(|| d.explorer_scope())
                                && d.explorer_refine(scope, stamp, at.row, point)
                            {
                                cx.notify();
                            }
                        });
                    });
                }
            },
        )
        .absolute()
        .inset_0(),
    )
}

/// Groups keep underlying list ordinals intact for selection, cached measurement and search.
#[derive(Default)]
pub(crate) struct ToolRuns {
    ranges: Vec<Range<usize>>,
    closed: BTreeSet<usize>,
}

impl ToolRuns {
    pub fn rebuild(
        &mut self,
        count: usize,
        keep_before: usize,
        is_tool: impl Fn(usize) -> (bool, bool),
    ) -> Option<usize> {
        self.closed.retain(|start| *start < keep_before);
        let mut ranges = Vec::new();
        let mut start = None;
        let mut operations = 0;
        for i in 0..=count {
            let (tool, operation) = if i < count {
                is_tool(i)
            } else {
                (false, false)
            };
            if tool {
                start.get_or_insert(i);
                operations += usize::from(operation);
            } else if let Some(from) = start.take() {
                if operations >= 2 {
                    ranges.push(from..i);
                }
                operations = 0;
            }
        }
        let shared = self
            .ranges
            .iter()
            .zip(&ranges)
            .take_while(|(a, b)| a == b)
            .count();
        let changed = self
            .ranges
            .get(shared)
            .into_iter()
            .chain(ranges.get(shared))
            .map(|range| range.start)
            .min();
        self.ranges = ranges;
        self.closed
            .retain(|start| self.ranges.binary_search_by_key(start, |r| r.start).is_ok());
        changed
    }

    pub(super) fn closed_starts(&self) -> impl Iterator<Item = usize> + '_ {
        self.closed.iter().copied()
    }

    pub(super) fn restore_closed(&mut self, start: usize) {
        if self
            .ranges
            .binary_search_by_key(&start, |r| r.start)
            .is_ok()
        {
            self.closed.insert(start);
        }
    }

    pub fn group(&self, index: usize) -> Option<(Range<usize>, bool)> {
        let at = self.ranges.partition_point(|r| r.end <= index);
        let range = self.ranges.get(at)?.clone();
        range.contains(&index).then(|| {
            let closed = self.closed.contains(&range.start);
            (range, closed)
        })
    }

    pub fn toggle(&mut self, start: usize, list: &ListState) -> bool {
        let Some((range, closed)) = self.group(start).filter(|(r, _)| r.start == start) else {
            return false;
        };
        if closed {
            self.closed.remove(&start);
        } else {
            self.closed.insert(start);
            if range.contains(&list.logical_scroll_top().item_ix) {
                list.scroll_to(ListOffset {
                    item_ix: start,
                    offset_in_item: px(0.),
                });
            }
        }
        list.remeasure_items(range);
        true
    }

    /// The reader remeasures the entire list when switching its fold preset.
    pub(crate) fn open_all(&mut self) {
        self.closed.clear();
    }

    pub fn open(&mut self, row: usize, list: &ListState) {
        if let Some((range, true)) = self.group(row) {
            self.closed.remove(&range.start);
            list.remeasure_items(range);
        }
    }
}

pub(crate) fn tool_group(
    id: impl Into<ElementId>,
    count: usize,
    closed: bool,
    deck: WeakEntity<Deck>,
    action: impl Fn(&mut Deck, &mut Context<Deck>) + 'static,
) -> Stateful<Div> {
    button(id)
        .w_full()
        .min_w_0()
        .py_1()
        .px_2()
        .gap_2()
        .border_color(ink(LINE))
        .bg(ink(SELECT))
        .text_color(ink(GOLD))
        .child(icon(if closed { "\u{e06f}" } else { "\u{e06d}" }))
        .child(icon("\u{e181}").flex_shrink_0())
        .child(
            label(format!("Tool activity · {count} entries"))
                .truncate()
                .text_color(ink(INK)),
        )
        .on_navigate(move |_, _, cx| {
            cx.stop_propagation();
            let _ = deck.update(cx, |d, cx| action(d, cx));
        })
}

#[cfg(test)]
mod tests {
    use super::{Finder, Indexed, Mode, Needle, Place, Topic};

    #[test]
    fn literal_search_preserves_byte_ranges_through_unicode_lowercase_expansion() {
        let source = "🌊İd [A]+, i\u{307}D [a]+ and ID [a].";
        let query = Needle::new("i\u{307}d [a]+").unwrap();
        let mut hits = Vec::new();
        query.visit(source, |bytes| hits.push(&source[bytes]));
        assert_eq!(hits, ["İd [A]+", "i\u{307}D [a]+"]);
    }

    #[test]
    fn traversal_keeps_same_block_matches_distinct_and_skips_invalidated_rows() {
        let mut finder = Finder::new();
        finder.next = 8;
        let query = Needle::new("needle").unwrap();
        let mut first = Indexed::default();
        first.search(Place::at(2, 1, 0), "needle needle", Some(&query));
        first.topic(Place::at(2, 0, 0), Topic::Prompt);
        let mut last = Indexed::default();
        last.search(Place::at(7, 2, 0), "next needle", Some(&query));
        last.topic(Place::at(7, 0, 0), Topic::Response);
        finder.total_hits = 3;
        finder.rows.insert(2, first);
        finder.rows.insert(7, last);

        let a = finder.neighbour(Mode::Find, None, false, true).unwrap();
        let b = finder.neighbour(Mode::Find, Some(a), false, false).unwrap();
        let c = finder.neighbour(Mode::Find, Some(b), false, false).unwrap();
        assert_eq!((a.row, a.start, b.start, c.row), (2, 0, 7, 7));
        assert_eq!(finder.neighbour(Mode::Find, Some(c), true, false), Some(b));
        assert_eq!(
            finder.neighbour(Mode::Prompts, Some(Place::at(2, 0, 0)), false, false),
            None
        );

        finder.invalidate(2..3);
        assert_eq!(finder.neighbour(Mode::Find, None, false, true), Some(c));
    }
}
