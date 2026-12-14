use super::{
    Entry, Item,
    document::{Document, Draw},
    images, rgb,
    selection::{CopyText, Mark, Selection},
};
use crate::{Deck, chrome::*};
use deck_core::agents::{AgentStatus, ImageRef};
use desktop::fleet::{Anchor, PopupTab, status_label};
use gpui::{prelude::*, *};
use std::{cell::RefCell, collections::HashSet, path::PathBuf, rc::Rc, sync::Arc};

const DOC_SLOTS: usize = 32;

struct CachedRow {
    index: usize,
    document: Rc<Document>,
}

struct Report {
    list: ListState,
    document: Document,
}

impl Report {
    fn new() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, px(200.)),
            document: Document::default(),
        }
    }

    fn show(&mut self, source: &str) {
        self.document = Document::markdown(source);
        let old = self.list.item_count();
        let len = self.document.0.len();
        let common = old.min(len);
        if common > 0 {
            self.list.remeasure_items(0..common);
        }
        self.list.splice(common..old, len - common);
    }
}

pub(crate) struct Detail {
    path: PathBuf,
    list: ListState,
    items: Arc<Vec<Item>>,
    expanded: HashSet<usize>,
    rows: RefCell<[Option<CachedRow>; DOC_SLOTS]>,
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
    selection: Option<Selection>,
    dragging: bool,
    autoscroll: bool,
}

impl Detail {
    fn new(path: PathBuf, cx: &Context<Deck>) -> Self {
        let list = ListState::new(0, ListAlignment::Bottom, px(200.));
        list.set_follow_mode(FollowMode::Tail);
        let view = cx.entity().downgrade();
        list.set_scroll_handler(move |_, _, cx| {
            if let Some(view) = view.upgrade() {
                view.update(cx, |_, cx| cx.notify());
            }
        });
        Self {
            path,
            list,
            items: Arc::default(),
            expanded: HashSet::new(),
            rows: RefCell::new(std::array::from_fn(|_| None)),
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
            selection: None,
            dragging: false,
            autoscroll: false,
        }
    }

    fn list(&self) -> &ListState {
        match self.tab {
            PopupTab::Transcript => &self.list,
            PopupTab::Output => &self.output.list,
            PopupTab::Task => &self.task.list,
        }
    }

    fn sync_items(&mut self, items: &Arc<Vec<Item>>, anchor: Option<Anchor>) {
        let changed = !Arc::ptr_eq(&self.items, items);
        if changed {
            // A gateway revision can append, replace a branch, or prepend indexed history.
            // Retain the shared source and invalidate only content whose ordinals changed.
            let common = self
                .items
                .iter()
                .zip(items.iter())
                .take_while(|(old, new)| old == new)
                .count();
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
                self.expanded.retain(|row| *row < common);
                for slot in self.rows.get_mut() {
                    if slot.as_ref().is_some_and(|r| r.index >= common) {
                        *slot = None;
                    }
                }
                if self.tab == PopupTab::Transcript
                    && self.selection.is_some_and(|s| s.sorted()[1].row >= common)
                {
                    self.selection = None;
                    self.dragging = false;
                }
                if self.anchor_row.is_some_and(|row| row >= common) {
                    self.anchor_row = None;
                }
            }
            self.items = Arc::clone(items);
        }
        let requested = anchor.is_some();
        if requested {
            self.anchor = anchor;
            self.anchor_row = None;
        }
        if (changed || requested)
            && self.anchor_row.is_none()
            && let Some(anchor) = &self.anchor
            && let Some(row) = self.items.iter().position(|item| match (anchor, item) {
                (Anchor::Tool(id), Item::ToolCall { call_id, .. }) => id == call_id,
                (Anchor::Response(time), Item::Assistant { at: Some(at), .. }) => time == at,
                _ => false,
            })
        {
            self.anchor_row = Some(row);
            if Entry::new(&self.items[row]).foldable() && self.expanded.insert(row) {
                self.list.remeasure_items(row..row + 1);
            }
            self.list.scroll_to(ListOffset {
                item_ix: row,
                offset_in_item: px(0.),
            });
        }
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
        let document = Rc::new(parsed(entry));
        self.rows.borrow_mut()[index % DOC_SLOTS] = Some(CachedRow {
            index,
            document: document.clone(),
        });
        document
    }

    fn selected(&self) -> bool {
        self.selection.is_some_and(|s| s.0 != s.1)
    }

    fn copy_selection(&self) -> Option<String> {
        let selection = self.selection?;
        let [first, last] = selection.sorted();
        if first == last {
            return None;
        }
        let mut copy = CopyText::new(selection);
        if self.tab == PopupTab::Transcript {
            for row in first.row..=last.row.min(self.items.len().saturating_sub(1)) {
                let Some(item) = self.items.get(row) else {
                    break;
                };
                let entry = Entry::new(item);
                if entry.foldable() && !self.expanded.contains(&row) {
                    continue;
                }
                let start = if row == first.row { first.block } else { 0 };
                let end = if row == last.row {
                    last.block
                } else {
                    usize::MAX
                };
                if let Some(doc) = self.cached(row) {
                    doc.copy(&mut copy, row, start, end);
                } else {
                    parsed(&entry).copy(&mut copy, row, start, end);
                }
            }
        } else {
            let doc = if self.tab == PopupTab::Output {
                &self.output.document
            } else {
                &self.task.document
            };
            for row in first.row..=last.row.min(doc.0.len().saturating_sub(1)) {
                if let Some(block) = doc.0.get(row) {
                    block.copy(&mut copy, row, 0);
                }
            }
        }
        copy.finish()
    }
}

fn parsed(entry: &Entry<'_>) -> Document {
    match entry.item {
        Item::ToolCall { .. } => Document::literal(entry.body, "json"),
        Item::ToolResult { .. } => Document::literal(entry.body, ""),
        _ => Document::markdown(entry.body),
    }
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
    div()
        .flex_none()
        .rounded_md()
        .border_1()
        .border_color(rgb(tone).alpha(0.48))
        .bg(rgb(tone).alpha(0.10))
        .text_color(rgb(tone))
        .text_size(rems(0.8))
        .px_2()
        .py_0p5()
        .child(text.into())
}

fn reader_button(id: &'static str, glyph: &'static str, title: &'static str) -> Stateful<Div> {
    button(id)
        .gap_1()
        .py_1()
        .px_2()
        .text_size(rems(0.83))
        .child(icon(glyph))
        .child(title)
}

impl Deck {
    pub(crate) fn close_detail(&mut self, cx: &mut Context<Self>) {
        self.desktop.close_detail();
        self.release_detail(cx);
        self.request_focus = true;
        cx.notify();
    }

    pub(crate) fn release_detail(&mut self, cx: &mut Context<Self>) {
        if let Some(detail) = self.fleet.detail.take() {
            detail.images.borrow_mut().dispose(cx);
        }
    }

    pub(crate) fn detail_key(&mut self, key: &Keystroke, cx: &mut Context<Self>) {
        if key.key == "escape" {
            return self.close_detail(cx);
        }
        let m = key.modifiers;
        if !(m.control || m.platform) || m.alt || m.shift {
            return;
        }
        match key.key.as_str() {
            "a" => self.detail_select_all(cx),
            "c" => self.detail_copy(false, cx),
            _ => {}
        }
    }

    fn detail_select_all(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = &mut self.fleet.detail else {
            return;
        };
        if let Some(last) = detail.list().item_count().checked_sub(1) {
            detail.selection = Some(Selection(Mark::edge(0, false), Mark::edge(last, true)));
            detail.dragging = false;
            cx.notify();
        }
    }

    fn detail_copy(&mut self, full: bool, cx: &mut Context<Self>) {
        let Some(detail) = &self.fleet.detail else {
            return;
        };
        if !full && detail.selected() {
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
        self.workspace_focus.focus(w, cx);
        cx.stop_propagation();
        detail.list().pause_following_tail();
        detail.dragging = true;
        if e.modifiers.shift
            && let Some(selection) = &mut detail.selection
        {
            selection.1 = at;
        } else if e.click_count >= 2 {
            detail.selection = Some(Selection(Mark { byte: 0, ..at }, Mark { byte: len, ..at }));
        } else {
            detail.selection = Some(Selection(at, at));
        }
        cx.notify();
    }

    pub(super) fn detail_extend(&mut self, tab: PopupTab, at: Mark, cx: &mut Context<Self>) {
        if let Some(detail) = &mut self.fleet.detail
            && detail.tab == tab
            && detail.dragging
            && let Some(selection) = &mut detail.selection
            && selection.1 != at
        {
            selection.1 = at;
            cx.notify();
        }
    }

    pub(super) fn detail_plain_click(&self, tab: PopupTab, at: Mark) -> bool {
        self.fleet
            .detail
            .as_ref()
            .is_some_and(|d| d.tab == tab && d.selection.is_some_and(|s| s.0 == at && s.1 == at))
    }

    fn detail_end_drag(&mut self) {
        if let Some(detail) = &mut self.fleet.detail {
            detail.dragging = false;
        }
    }

    fn detail_drag_scroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = &mut self.fleet.detail else {
            return;
        };
        detail.autoscroll = false;
        if !detail.dragging {
            return;
        }
        let list = detail.list();
        let bounds = list.viewport_bounds();
        if bounds.size.height <= px(0.) || list.item_count() == 0 {
            return;
        }
        let y = window.mouse_position().y;
        let down = y > bounds.bottom();
        if !down && y >= bounds.top() {
            return;
        }
        let spill = if down {
            y - bounds.bottom()
        } else {
            bounds.top() - y
        };
        let step = (px(12.) + spill * 0.30).min(px(48.));
        let before = list.scroll_px_offset_for_scrollbar();
        list.set_offset_from_scrollbar(point(px(0.), before.y + if down { -step } else { step }));
        let mut row = list.logical_scroll_top().item_ix.min(list.item_count() - 1);
        if down {
            while row + 1 < list.item_count()
                && list
                    .bounds_for_item(row + 1)
                    .is_some_and(|b| b.top() < bounds.bottom())
            {
                row += 1;
            }
        }
        let scrolled = before != list.scroll_px_offset_for_scrollbar();
        if let Some(selection) = &mut detail.selection {
            selection.1 = Mark::edge(row, down);
            cx.notify();
        }
        if scrolled {
            detail.autoscroll = true;
            cx.on_next_frame(window, Self::detail_drag_scroll);
        }
    }

    pub(crate) fn agent_detail(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(view) = self.desktop.detail() else {
            self.close_detail(cx);
            return div();
        };
        let a = view.agent;
        let state = self
            .fleet
            .detail
            .get_or_insert_with(|| Detail::new(a.path.clone(), cx));
        if state.path != a.path {
            state.images.borrow_mut().dispose(cx);
            *state = Detail::new(a.path.clone(), cx);
        }
        if state.tab != view.tab {
            state.tab = view.tab;
            state.selection = None;
            state.dragging = false;
        }
        state.sync_items(view.items, view.anchor);
        if let Some((text, truncated, generation)) = view.output {
            state.output_truncated = truncated;
            if generation != state.output_generation {
                state.output_generation = generation;
                state
                    .output
                    .show(if generation.is_some() { text } else { "" });
                state.output_message = None;
                state.selection = None;
                state.dragging = false;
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
                state.selection = None;
                state.dragging = false;
            }
            state.assignment = Some(Arc::clone(&a.task));
        }
        let tone = match a.status {
            AgentStatus::Running => BLUE,
            AgentStatus::Done => TEAL,
            AgentStatus::Failed => 0xff8e9e,
            AgentStatus::Aborted | AgentStatus::Interrupted => GOLD,
        };
        let identity = row()
            .gap_3()
            .min_w_0()
            .flex_1()
            .child(
                div()
                    .flex_none()
                    .size(px(36.))
                    .rounded_lg()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(rgb(BLUE).alpha(0.5))
                    .bg(rgb(SELECT))
                    .text_color(rgb(BLUE))
                    .child(icon("\u{e412}").text_size(rems(1.16))),
            )
            .child(
                column()
                    .flex_1()
                    .child(label("Agent workspace"))
                    .child(session_heading(&a.id).text_size(rems(1.28))),
            );
        let header = column()
            .flex_shrink_0()
            .gap_2()
            .px_4()
            .py_3()
            .bg(rgb(PANEL))
            .child(
                row()
                    .child(identity)
                    .child(badge(status_label(a.status), tone))
                    .child(
                        reader_button("close-detail", "\u{e1b2}", "Close")
                            .on_click(cx.listener(|d, _, _, cx| d.close_detail(cx))),
                    ),
            )
            .child(
                row()
                    .min_w_0()
                    .pl(px(48.))
                    .flex_wrap()
                    .gap_2()
                    .child(label("Model"))
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_size(rems(0.86))
                            .child(a.model.clone().unwrap_or_else(|| "Unknown".into())),
                    )
                    .child(label("Effort").ml_2())
                    .child(badge(
                        a.thinking.clone().unwrap_or_else(|| "Unknown".into()),
                        MUTED,
                    )),
            );
        let mut tabs = row().gap_1();
        for (label, glyph, tab) in [
            ("Transcript", "\u{e412}", PopupTab::Transcript),
            ("Output", "\u{e09e}", PopupTab::Output),
            ("Task", "\u{e0b7}", PopupTab::Task),
        ] {
            let active = state.tab == tab;
            tabs = tabs.child(
                reader_button(label, glyph, label)
                    .when(active, |b| {
                        b.bg(rgb(SELECT))
                            .border_color(rgb(BLUE))
                            .text_color(rgb(BLUE))
                    })
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.desktop.detail_tab(tab);
                        cx.notify();
                    })),
            );
        }
        let navigation = row()
            .flex_shrink_0()
            .flex_wrap()
            .gap_2()
            .px_4()
            .py_2()
            .border_t_1()
            .border_b_1()
            .border_color(rgb(LINE))
            .bg(rgb(0x0e1724))
            .child(tabs)
            .child(div().flex_1())
            .when(state.tab == PopupTab::Transcript, |r| {
                let following = state.list.is_following_tail();
                r.child(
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
        let body = column()
            .flex_1()
            .bg(rgb(0x09111d))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|d, event: &MouseDownEvent, _, cx| {
                    if !event.modifiers.shift
                        && let Some(detail) = &mut d.fleet.detail
                        && detail.selection.take().is_some()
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
                Self::detail_list(list, state.tab, cx).into_any_element()
            });
        let counts = format!(
            "{} tokens  ·  ${:.3}",
            deck_service::statusfmt::fmt_tokens(a.tokens),
            a.cost
        );
        let footer =
            row()
                .flex_shrink_0()
                .flex_wrap()
                .gap_2()
                .px_4()
                .py_2()
                .border_t_1()
                .border_color(rgb(LINE))
                .bg(rgb(PANEL))
                .child(label(counts))
                .child(div().flex_1())
                .when(!empty, |r| {
                    r.child(
                        reader_button("select-agent", "\u{e1a2}", "Select all")
                            .on_click(cx.listener(|d, _, _, cx| d.detail_select_all(cx))),
                    )
                })
                .when(state.selected(), |r| {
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
                .when(!view.active, |r| {
                    r.child(
                        button("open-detail-session")
                            .py_1()
                            .child("Open session")
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.desktop.detail_session();
                                if !d.desktop.detail_open() {
                                    d.release_detail(cx);
                                }
                                cx.notify();
                            })),
                    )
                })
                .when(!a.advisor, |r| {
                    r.child(button("view-agent").py_1().child("Open in chat").on_click(
                        cx.listener(|d, _, _, cx| {
                            d.desktop.detail_chat();
                            if !d.desktop.detail_open() {
                                d.release_detail(cx);
                            }
                            cx.notify();
                        }),
                    ))
                });
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x040912b8))
            .flex()
            .items_center()
            .justify_center()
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
                    .is_some_and(|s| s.dragging && !s.autoscroll)
                {
                    d.detail_drag_scroll(w, cx);
                }
            }))
            .child(
                panel()
                    .w(relative(0.93))
                    .max_w(px(1150.))
                    .h(relative(0.91))
                    .shadow(vec![
                        BoxShadow::new(px(0.), px(12.), black().alpha(0.38)).blur_radius(px(38.)),
                    ])
                    .child(header)
                    .child(navigation)
                    .child(body)
                    .child(footer),
            )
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
            let draw = Draw {
                view: view.clone(),
                tab,
                selection: state.selection,
                syntax: &state.syntax,
                generation: if tab == PopupTab::Output {
                    state.output_generation.unwrap_or_default() as u64
                } else {
                    state.generation
                },
                desktop: &deck.desktop,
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
            let Some(item) = state.items.get(index) else {
                return div().into_any();
            };
            let entry = Entry::new(item);
            let expanded = state.expanded.contains(&index);
            let mut pending = Vec::new();
            let row = render_entry(&entry, state, expanded, &draw, at, &mut pending);
            if !pending.is_empty() {
                images::Request {
                    path: state.path.clone(),
                    cache: state.images.clone(),
                    pending,
                    list: state.list.clone(),
                    row: index,
                }
                .load(view.clone(), window, cx);
            }
            row.into_any()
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
    let images: &[ImageRef] = match entry.item {
        Item::User { images, .. } | Item::ToolResult { images, .. } => images,
        _ => &[],
    };
    let tone = crate::live::tint(entry.tone);
    let head = row()
        .min_w_0()
        .text_color(tone)
        .child(icon(entry.glyph).flex_none().text_size(rems(0.92)))
        .child(
            heading(entry.title.clone())
                .min_w_0()
                .text_size(rems(0.89))
                .flex_1(),
        );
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
        card = card.child(
            button(("detail-expand", row))
                .w_full()
                .rounded_none()
                .border_0()
                .shadow(Vec::new())
                .px_3()
                .py_2()
                .when(expanded, |b| {
                    b.bg(rgb(SELECT)).border_b_1().border_color(rgb(LINE))
                })
                .child(head.flex_1())
                .child(icon(if expanded { "\u{e06d}" } else { "\u{e06f}" }))
                .on_click(move |_, _, cx| {
                    let _ = deck.update(cx, |d, cx| {
                        let Some(detail) = &mut d.fleet.detail else {
                            return;
                        };
                        if !detail.expanded.remove(&row) {
                            detail.expanded.insert(row);
                        }
                        if detail
                            .selection
                            .is_some_and(|s| s.0.row == row || s.1.row == row)
                        {
                            detail.selection = None;
                        }
                        detail.list.remeasure_items(row..row + 1);
                        cx.notify();
                    });
                }),
        );
    } else {
        card = card.child(head);
    }
    if !foldable || expanded {
        let document = state.row(at.row, entry);
        let mut body = column()
            .gap_2()
            .text_size(rems(1.0))
            .when(foldable, |b| b.px_3().pb_3());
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
