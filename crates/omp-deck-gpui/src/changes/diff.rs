use super::diff_document::{
    Document, Lane, Mark, Offsets, Selection, SplitRow, line_content, syntax_side, syntax_source,
    token_color,
};
use super::*;
use std::{collections::BTreeMap, rc::Rc};

const LINE_HEIGHT: Pixels = px(22.);
const GLYPH: Pixels = px(7.4);

pub(super) struct Diff {
    pub(super) list: ListState,
    pub(super) folded_threads: HashSet<u64>,
    pub(super) thread_rows: BTreeMap<usize, Vec<u64>>,
    pub(super) editor_row: Option<usize>,
    pub(super) reveal_draft: bool,
    editor_focus: Option<FocusHandle>,
    model: Option<usize>,
    file: Option<FileKey>,
    epoch: u64,
    doc: Document,
    split: bool,
    syntax: desktop::SyntaxCache,
    syntax_generation: u64,
    selection: Option<Selection>,
    dragging: bool,
    autoscroll: bool,
    seeking: bool,
    offset: Pixels,
    width: Pixels,
}

impl Default for Diff {
    fn default() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, px(180.)),
            folded_threads: HashSet::new(),
            thread_rows: BTreeMap::new(),
            editor_row: None,
            editor_focus: None,
            reveal_draft: false,
            model: None,
            file: None,
            epoch: 0,
            doc: Document::default(),
            split: false,
            syntax: Default::default(),
            syntax_generation: 0,
            selection: None,
            dragging: false,
            autoscroll: false,
            seeking: false,
            offset: px(0.),
            width: px(0.),
        }
    }
}

impl Diff {
    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }
    pub(super) fn is_current<T>(&self, epoch: u64, model: &T) -> bool {
        self.epoch == epoch && self.model == Some(model as *const T as usize)
    }
    pub(super) fn clear_selection(&mut self) -> bool {
        self.selection.take().is_some()
    }
    pub(super) fn end_drag(&mut self) {
        self.dragging = false;
        self.seeking = false;
    }
    pub(super) fn reset_document(&mut self) {
        self.model = None;
        self.file = None;
        self.syntax = Default::default();
        self.doc = Document::default();
        self.reset_layout();
        self.folded_threads.clear();
    }
    fn reset_layout(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.list
            .reset_with_uniform_height(self.doc.len(self.split), LINE_HEIGHT);
        self.thread_rows.clear();
        self.editor_row = None;
        self.editor_focus = None;
        self.selection = None;
        self.end_drag();
        self.offset = px(0.);
    }
    fn change_layout(&mut self, split: bool) {
        if self.split == split {
            return;
        }
        let top = self.list.logical_scroll_top().item_ix;
        let current = if self.split {
            self.doc
                .row(top, Lane::After)
                .or_else(|| self.doc.row(top, Lane::Before))
        } else {
            self.doc.row(top, Lane::Unified)
        };
        self.split = split;
        self.reset_layout();
        if let Some(row) = current {
            self.list.scroll_to(ListOffset {
                item_ix: self.doc.slot(row, split),
                offset_in_item: px(0.),
            });
        }
    }
    fn gutter(&self) -> Pixels {
        (GLYPH * self.doc.digits.max(2) as f32) + px(17.)
    }
    fn width_needed(&self) -> Pixels {
        GLYPH * self.doc.widest as f32 + px(28.)
    }
    fn max_offset(&self) -> Pixels {
        let lane = if self.split {
            self.width * 0.5 - self.gutter()
        } else {
            self.width - self.gutter() * 2.
        };
        (self.width_needed() - lane.max(px(24.))).max(px(0.))
    }
    fn attach_threads(
        &mut self,
        rows: BTreeMap<usize, Vec<u64>>,
        editor: Option<(usize, Option<FocusHandle>)>,
    ) {
        if self.thread_rows != rows {
            for slot in self.thread_rows.keys().chain(rows.keys()).copied() {
                if self.thread_rows.get(&slot) != rows.get(&slot) {
                    self.list.remeasure_items(slot..slot + 1);
                }
            }
            self.thread_rows = rows;
        }
        let (next_row, next_focus) =
            editor.map_or((None, None), |(slot, focus)| (Some(slot), focus));
        if self.editor_row != next_row || self.editor_focus != next_focus {
            if let Some(old) = self.editor_row {
                self.list.splice(old..old + 1, 1);
            }
            if let Some(slot) = next_row {
                self.list
                    .splice_focusable(slot..slot + 1, [next_focus.clone()]);
            }
            self.editor_row = next_row;
            self.editor_focus = next_focus;
        }
        if std::mem::take(&mut self.reveal_draft)
            && let Some(slot) = self.editor_row
        {
            // Place the code above the editor near the top, even before the variable-height
            // editor has been measured. This also leaves room for Shift+click on nearby lines.
            if self
                .list
                .bounds_for_item(slot)
                .is_none_or(|b| b.bottom() + px(132.) > self.list.viewport_bounds().bottom())
            {
                self.list.scroll_to(ListOffset {
                    item_ix: slot.saturating_sub(2),
                    offset_in_item: px(0.),
                });
            }
        }
    }
}

struct Hit {
    layout: TextLayout,
    offsets: Offsets,
}
impl Hit {
    fn byte_at(&self, x: Pixels) -> usize {
        let byte = self
            .layout
            .index_for_position(point(x, self.layout.bounds().center().y))
            .unwrap_or_else(|i| i);
        self.offsets.source(byte)
    }
}

impl Deck {
    pub(super) fn file_diff(&mut self, compact: bool, width: Pixels, cx: &Context<Self>) -> Div {
        let Some(v) = self.desktop.changes() else {
            return div();
        };
        let DiffPane::Ready(shown) = &v.diff else {
            if self.review.diff.model.is_some() {
                self.review.diff.reset_document();
            }
            let message = match &v.diff {
                DiffPane::Idle => "Select a file to review its changes.",
                DiffPane::Loading => "Loading diff…",
                DiffPane::Failed(e) => e.as_str(),
                DiffPane::Ready(_) => unreachable!(),
            };
            return card_surface()
                .flex_1()
                .items_center()
                .justify_center()
                .p_3()
                .when(matches!(v.diff, DiffPane::Loading), |p| {
                    p.child(busy_ring())
                })
                .child(label(message.to_owned()));
        };
        let state = &mut self.review.diff;
        let new_model = &shown.model as *const _ as usize;
        let model = &shown.model;
        if Some(new_model) != state.model {
            let previous = state.list.logical_scroll_top();
            let same_file = state.model.is_some() && state.file.as_ref() == Some(&shown.key);
            state.model = Some(new_model);
            state.syntax_generation = state.syntax_generation.wrapping_add(1);
            state.doc = Document::new(
                model.rows().len(),
                model.display_columns().1,
                model
                    .rows()
                    .iter()
                    .map(|r| (r.kind, r.old, r.new, model.text_of(r))),
            );
            state.reset_layout();
            if same_file {
                state.list.scroll_to(previous);
            } else {
                state.folded_threads.clear();
                state.syntax = Default::default();
            }
            state.file = Some(shown.key.clone());
        }
        state.width = width;
        state.offset = state.offset.min(state.max_offset());
        let slot_for = |loc: &Loc| {
            if loc.path != shown.key.path || loc.section != shown.key.section {
                return None;
            }
            state
                .doc
                .comment_row(loc.span.side, loc.span.end)
                .or_else(|| state.doc.comment_row(loc.span.side, loc.span.start))
                .map(|i| state.doc.slot(i, state.split))
        };
        let mut threads = BTreeMap::<_, Vec<_>>::new();
        if let Some(review) = v.root.as_ref().and_then(|root| v.reviews.of(root)) {
            for c in review.comments() {
                if let Some(slot) = c.loc.as_ref().and_then(&slot_for) {
                    threads.entry(slot).or_default().push(c.id);
                }
            }
        }
        let editor = v
            .root
            .as_ref()
            .and_then(|root| self.review.drafts.get(root))
            .and_then(|d| slot_for(d.loc.as_ref()?).map(|slot| (slot, d.focus.clone())));
        state.attach_threads(threads, editor);
        if let Some((key, side, start, end)) = self.review.jump.take()
            && key == shown.key
            && let Some(i) = state
                .doc
                .comment_row(side, end)
                .or_else(|| state.doc.comment_row(side, start))
        {
            let slot = state.doc.slot(i, state.split);
            if let Some(ids) = state.thread_rows.get(&slot)
                && let Some(id) = ids.first()
            {
                state.folded_threads.remove(id);
            }
            state.list.scroll_to(ListOffset {
                item_ix: slot.saturating_sub(2),
                offset_in_item: px(0.),
            });
        }
        let split = state.split;
        let highlight = |side: usize, key: &'static str| {
            self.desktop
                .syntax(&state.syntax, key, state.syntax_generation, || {
                    syntax_source(
                        &shown.key.path,
                        model.rows().iter().map(|r| {
                            (
                                r.kind,
                                if side == 0 {
                                    r.old.is_some()
                                } else {
                                    r.new.is_some()
                                },
                                model.text_of(r),
                            )
                        }),
                    )
                })
        };
        let highlights = if shown.binary || model.rows().is_empty() {
            [None, None]
        } else {
            [highlight(0, "diff-before"), highlight(1, "diff-after")]
        };
        let mut header = row()
            .flex_wrap()
            .gap_1()
            .px_2()
            .py_1()
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(pill(format!("+{}", shown.added), TEAL))
            .child(pill(format!("−{}", shown.removed), RED))
            .when(shown.binary, |r| r.child(label("Binary file")))
            .when(shown.truncated, |r| r.child(pill("Truncated diff", GOLD)))
            .child(div().flex_1());
        for (name, mode) in [("Unified", false), ("Side by side", true)] {
            header = header.child(
                control(name)
                    .py_0()
                    .px_2()
                    .child(name)
                    .when(split == mode, |b| {
                        b.bg(rgb(SELECT))
                            .text_color(rgb(BLUE))
                            .border_color(rgb(BLUE))
                    })
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.review.diff.change_layout(mode);
                        cx.notify();
                    })),
            );
        }
        let mut editor = card_surface().flex_1().bg(rgb(CANVAS)).child(header);
        if !shown.binary && !model.rows().is_empty() {
            let hint = if compact {
                "Gutter: comment · Shift: extend"
            } else {
                "Click gutter to comment · Shift+click extends · Drag code to select · Ctrl+C copies"
            };
            editor = editor.child(
                row()
                    .gap_1()
                    .px_2()
                    .py(px(2.))
                    .flex_shrink_0()
                    .bg(rgb(SURFACE))
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(label(hint).truncate())
                    .when(split, |r| {
                        r.child(div().flex_1())
                            .child(label("Before / After").flex_none())
                    }),
            );
        }
        if model.rows().is_empty() {
            return editor.child(
                label(if shown.binary {
                    "No text preview for binary changes."
                } else {
                    "No line changes to show."
                })
                .p_3(),
            );
        }
        let deck = cx.entity().downgrade();
        let epoch = state.epoch;
        editor = editor.child(
            list(state.list.clone(), move |slot, _, app| {
                let Some(deck_entity) = deck.upgrade() else {
                    return div().into_any_element();
                };
                deck_entity
                    .read(app)
                    .diff_row(slot, epoch, &highlights, &deck)
                    .into_any_element()
            })
            .min_h_0()
            .flex_1(),
        );
        if state.max_offset() > px(0.) {
            let full = state.width + state.max_offset();
            let ratio = (state.width / full).clamp(0.08, 1.);
            let shift = state.offset / state.max_offset() * (1. - ratio);
            editor = editor.child(
                div()
                    .id("diff-hscroll")
                    .h(px(13.))
                    .w_full()
                    .flex_none()
                    .relative()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(SURFACE))
                    .child(
                        div()
                            .absolute()
                            .top(px(2.))
                            .bottom(px(2.))
                            .left(relative(shift))
                            .w(relative(ratio))
                            .rounded_full()
                            .bg(rgb(BLUE).alpha(0.62)),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|d, e: &MouseDownEvent, w, cx| {
                            d.review.diff.seeking = true;
                            d.seek_diff_x(e.position.x, cx);
                            w.prevent_default();
                        }),
                    ),
            );
        }
        editor
    }

    fn diff_row(
        &self,
        slot: usize,
        epoch: u64,
        highlights: &[Option<desktop::Hl>; 2],
        deck: &WeakEntity<Deck>,
    ) -> Div {
        let Some(view) = self.desktop.changes() else {
            return div();
        };
        let DiffPane::Ready(shown) = &view.diff else {
            return div();
        };
        let state = &self.review.diff;
        if !state.is_current(epoch, &shown.model) {
            return div();
        }
        let model = &shown.model;
        let editor = view
            .root
            .as_ref()
            .and_then(|root| self.review.drafts.get(root))
            .and_then(|d| d.loc.as_ref())
            .filter(|l| l.section == shown.key.section && l.path == shown.key.path);
        let review = view.root.as_ref().and_then(|root| view.reviews.of(root));
        let cell = |i: usize, lane: Lane, wide: bool| {
            let r = &model.rows()[i];
            let text = line_content(r.kind, r.old.is_some() || r.new.is_some(), model.text_of(r));
            let source = &highlights[syntax_side(lane, r.kind)];
            let mut spans = Vec::new();
            let (display, offsets) = Offsets::show(text, model.display_columns().1);
            if let Some(tokens) = source
                .as_ref()
                .and_then(|hl| hl.line(state.doc.syntax_index(i, lane, r.kind), text))
            {
                let mut start = 0;
                for token in tokens {
                    let end = token.end as usize;
                    if end > start && end <= text.len() && text.is_char_boundary(end) {
                        let (a, b) = (offsets.display(start), offsets.display(end));
                        if a < b
                            && let Some(color) = token_color(token.tok)
                        {
                            spans.push((
                                a..b,
                                HighlightStyle {
                                    color: Some(rgb(color).into()),
                                    ..Default::default()
                                },
                            ));
                        }
                        start = end;
                    }
                }
            }
            let selected = state
                .selection
                .filter(|s| s.lane == lane)
                .and_then(|s| s.range(slot, text));
            if let Some(range) = &selected {
                let (a, b) = (offsets.display(range.start), offsets.display(range.end));
                if a < b {
                    spans = combine_highlights(
                        spans,
                        [(
                            a..b,
                            HighlightStyle {
                                background_color: Some(rgb(BLUE).alpha(0.42).into()),
                                ..Default::default()
                            },
                        )],
                    )
                    .collect();
                }
            }
            let styled = StyledText::new(display).with_highlights(spans);
            let hit = Rc::new(Hit {
                layout: styled.layout().clone(),
                offsets,
            });
            let commentable = model
                .commentable(i)
                .filter(|(s, _)| wide || (*s == Side::Old) == (lane == Lane::Before));
            let comment_key = commentable.map(|(s, n)| (s, n, i, epoch));
            let marked = commentable
                .zip(editor)
                .is_some_and(|((s, n), loc)| loc.span.contains(s, n));
            let has_thread = commentable.is_some_and(|(side, line)| {
                review
                    .zip(state.thread_rows.get(&slot))
                    .is_some_and(|(review, ids)| {
                        ids.iter()
                            .filter_map(|&id| review.get(id)?.loc.as_ref())
                            .any(|loc| loc.span.contains(side, line))
                    })
            });
            let color = match r.kind {
                RowKind::Hunk => BLUE,
                RowKind::Meta | RowKind::NoNewline => MUTED,
                _ => INK,
            };
            let extra = if r.kind == RowKind::Add {
                "+"
            } else if r.kind == RowKind::Del {
                "−"
            } else {
                ""
            };
            let mut code = div()
                .id(("diff-code", i))
                .relative()
                .min_w_0()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .cursor(CursorStyle::IBeam)
                .child(
                    div()
                        .absolute()
                        .left(-state.offset)
                        .top(px(2.))
                        .pl_1()
                        .whitespace_nowrap()
                        .child(styled),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    listen(deck, {
                        let hit = hit.clone();
                        move |d, e: &MouseDownEvent, w, cx| {
                            let at = Mark {
                                slot,
                                byte: hit.byte_at(e.position.x),
                            };
                            d.start_diff_selection(epoch, lane, at, e, w, cx);
                        }
                    }),
                );
            if selected.as_ref().is_some_and(|r| r.is_empty()) && text.is_empty() {
                code = code.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .h_full()
                        .w(GLYPH)
                        .bg(rgb(BLUE).alpha(0.36)),
                );
            }
            let number = |number: Option<u32>, side: Side| {
                let actionable = comment_key.filter(|(s, _, _, _)| *s == side);
                let v = number.map(|n| n.to_string()).unwrap_or_default();
                let b = div()
                    .h_full()
                    .w(state.gutter())
                    .flex_none()
                    .px_1()
                    .flex()
                    .items_center()
                    .justify_end()
                    .text_color(rgb(if has_thread && actionable.is_some() {
                        GOLD
                    } else {
                        MUTED
                    }))
                    .bg(rgb(if marked && actionable.is_some() {
                        SELECT
                    } else {
                        SURFACE
                    }))
                    .child(v);
                if let Some((_, _, i, epoch)) = actionable {
                    b.id(if side == Side::Old {
                        "old-gutter"
                    } else {
                        "new-gutter"
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(SELECT)).text_color(rgb(BLUE)))
                    .tooltip(crate::inventory::tip(
                        "Add line comment · Shift+click to extend",
                    ))
                    .on_click(listen(deck, move |d, e: &ClickEvent, w, cx| {
                        d.review_edit(None, Some((i, e.modifiers().shift, epoch)), w, cx)
                    }))
                    .into_any_element()
                } else {
                    b.into_any_element()
                }
            };
            let band = div()
                .id((
                    "diff-cell",
                    if lane == Lane::Before { 0usize } else { 1usize },
                ))
                .flex()
                .items_center()
                .h_full()
                .min_w_0()
                .w(if wide { relative(1.) } else { relative(0.5) })
                .flex_none()
                .overflow_hidden()
                .text_color(rgb(color))
                .when(r.kind == RowKind::Add, |r| r.bg(rgb(TEAL).alpha(0.12)))
                .when(r.kind == RowKind::Del, |r| r.bg(rgb(RED).alpha(0.12)))
                .when(r.kind == RowKind::Hunk, |r| r.bg(rgb(BLUE).alpha(0.14)))
                .when(!wide && lane == Lane::After, |r| {
                    r.border_l_1().border_color(rgb(LINE))
                })
                .when(wide || lane == Lane::Before, |cell| {
                    cell.child(number(r.old, Side::Old))
                })
                .when(wide || lane == Lane::After, |cell| {
                    cell.child(number(r.new, Side::New))
                })
                .child(
                    div()
                        .w(px(14.))
                        .flex_none()
                        .text_center()
                        .text_color(rgb(if r.kind == RowKind::Add { TEAL } else { RED }))
                        .child(extra),
                )
                .child(code);
            (band.into_any_element(), Some(hit))
        };
        let blank = || {
            (
                div()
                    .w(relative(0.5))
                    .flex_none()
                    .h_full()
                    .bg(rgb(SURFACE))
                    .into_any_element(),
                None,
            )
        };
        let mut content = div()
            .id(("diff-line", slot))
            .flex()
            .h(LINE_HEIGHT)
            .w_full()
            .min_w_0()
            .font_family("JetBrains Mono")
            .text_size(px(12.))
            .line_height(px(17.));
        let mut shared = None;
        let (mut left, mut right) = (None, None);
        match (state.split, state.doc.pair(slot)) {
            (false, _) => {
                let (band, hit) = cell(slot, Lane::Unified, true);
                shared = hit;
                content = content.child(band);
            }
            (true, Some(SplitRow::Shared(i)))
                if !matches!(model.rows()[i].kind, RowKind::Context) =>
            {
                let lane = state.selection.map_or(Lane::After, |s| s.lane);
                let (band, hit) = cell(i, lane, true);
                shared = hit;
                content = content.child(band);
            }
            (true, Some(pair)) => {
                let (a, b) = match pair {
                    SplitRow::Shared(i) => (Some(i), Some(i)),
                    SplitRow::Pair(a, b) => (a, b),
                };
                let (old, a_hit) = a.map_or_else(blank, |i| cell(i, Lane::Before, false));
                let (new, b_hit) = b.map_or_else(blank, |i| cell(i, Lane::After, false));
                (left, right) = (a_hit, b_hit);
                content = content.child(old).child(new);
            }
            (true, None) => {}
        }
        let content = content.on_mouse_move(listen(deck, move |d, e: &MouseMoveEvent, _, cx| {
            if e.pressed_button != Some(MouseButton::Left)
                || !d.review.diff.dragging
                || d.review.diff.epoch != epoch
            {
                return;
            }
            if let Some(sel) = &mut d.review.diff.selection
                && let Some(hit) = shared.as_ref().or_else(|| {
                    if sel.lane == Lane::Before {
                        left.as_ref()
                    } else {
                        right.as_ref()
                    }
                })
            {
                let head = Mark {
                    slot,
                    byte: hit.byte_at(e.position.x),
                };
                if sel.head != head {
                    sel.head = head;
                    cx.notify();
                }
            }
        }));
        div().child(
            column()
                .id(("diff-item", slot))
                .w_full()
                .on_scroll(listen(deck, |d, e: &ScrollEvent, _, cx| {
                    let delta = e.delta.pixel_delta(px(24.));
                    let dx = if e.modifiers.shift && delta.x == px(0.) {
                        delta.y
                    } else {
                        delta.x
                    };
                    let state = &mut d.review.diff;
                    if dx == px(0.)
                        || state.max_offset() == px(0.)
                        || (!e.modifiers.shift && delta.y.abs() > dx.abs())
                    {
                        return;
                    }
                    let next = (state.offset - dx).clamp(px(0.), state.max_offset());
                    if state.offset != next {
                        state.offset = next;
                        cx.notify();
                    }
                    cx.stop_propagation();
                }))
                .child(content)
                .when_some(self.inline_review(slot, deck), |r, thread| r.child(thread)),
        )
    }

    fn start_diff_selection(
        &mut self,
        epoch: u64,
        lane: Lane,
        at: Mark,
        e: &MouseDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self.desktop.changes() else {
            return;
        };
        let DiffPane::Ready(shown) = &v.diff else {
            return;
        };
        let state = &mut self.review.diff;
        if !state.is_current(epoch, &shown.model) {
            return;
        }
        let Some(r) = state
            .doc
            .row(at.slot, lane)
            .and_then(|i| shown.model.rows().get(i))
        else {
            return;
        };
        if let Some(focus) = &self.review.focus {
            focus.focus(w, cx);
        }
        let text = line_content(
            r.kind,
            r.old.is_some() || r.new.is_some(),
            shown.model.text_of(r),
        );
        if e.modifiers.shift
            && let Some(sel) = &mut state.selection
            && sel.lane == lane
        {
            sel.head = at;
        } else {
            let (a, b) = match e.click_count {
                0 | 1 => (at.byte, at.byte),
                2 => {
                    let visible = text
                        .char_indices()
                        .nth(shown.model.display_columns().1)
                        .map_or(text, |(end, _)| &text[..end]);
                    let (a, b) = desktop::word_at(
                        visible,
                        visible[..visible.floor_char_boundary(at.byte)]
                            .chars()
                            .count(),
                    );
                    (
                        visible
                            .char_indices()
                            .nth(a)
                            .map_or(visible.len(), |(p, _)| p),
                        visible
                            .char_indices()
                            .nth(b)
                            .map_or(visible.len(), |(p, _)| p),
                    )
                }
                _ => (0, text.len()),
            };
            state.selection = Some(Selection {
                lane,
                anchor: Mark {
                    slot: at.slot,
                    byte: a,
                },
                head: Mark {
                    slot: at.slot,
                    byte: b,
                },
            });
        }
        state.dragging = true;
        w.prevent_default();
        cx.notify();
    }

    fn seek_diff_x(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let state = &mut self.review.diff;
        let bounds = state.list.viewport_bounds();
        let ratio = (bounds.size.width / (bounds.size.width + state.max_offset())).clamp(0.08, 1.);
        let travel = bounds.size.width * (1. - ratio);
        if travel > px(0.) {
            let shift =
                ((x - bounds.left() - bounds.size.width * ratio / 2.) / travel).clamp(0., 1.);
            state.offset = state.max_offset() * shift;
            cx.notify();
        }
    }

    pub(super) fn diff_drag_move(
        &mut self,
        p: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.review.diff;
        if state.seeking {
            self.seek_diff_x(p.x, cx);
            return;
        }
        let bounds = state.list.viewport_bounds();
        if state.dragging && !state.autoscroll && (p.y < bounds.top() || p.y >= bounds.bottom()) {
            state.autoscroll = true;
            cx.on_next_frame(window, Self::diff_drag_scroll);
        }
    }

    fn diff_drag_scroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.review.diff;
        state.autoscroll = false;
        if !state.dragging || self.desktop.changes().is_none_or(|v| v.show_checkpoints) {
            return;
        }
        let list = &state.list;
        let bounds = list.viewport_bounds();
        let count = list.item_count();
        if count == 0 || bounds.size.height <= px(0.) {
            return;
        }
        let y = window.mouse_position().y;
        let down = y >= bounds.bottom();
        if !down && y >= bounds.top() {
            return;
        }
        let old = list.scroll_px_offset_for_scrollbar();
        let spill = if down {
            y - bounds.bottom()
        } else {
            bounds.top() - y
        };
        let step = (px(12.) + spill * 0.30).min(px(54.));
        list.set_offset_from_scrollbar(point(px(0.), old.y + if down { -step } else { step }));
        let top = list.logical_scroll_top().item_ix.min(count - 1);
        let mut edge = top;
        if down {
            while edge + 1 < count
                && list
                    .bounds_for_item(edge + 1)
                    .is_some_and(|b| b.top() < bounds.bottom())
            {
                edge += 1;
            }
        }
        let scrolled = old != list.scroll_px_offset_for_scrollbar();
        let mut changed = false;
        if let Some(sel) = &mut state.selection {
            let next = if down {
                (top..=edge)
                    .rev()
                    .find(|&i| state.doc.row(i, sel.lane).is_some())
            } else {
                (top..count).find(|&i| state.doc.row(i, sel.lane).is_some())
            };
            if let Some(slot) = next {
                let head = Mark {
                    slot,
                    byte: if down { usize::MAX } else { 0 },
                };
                changed = sel.head != head;
                sel.head = head;
            }
        }
        if changed || scrolled {
            cx.notify();
        }
        if scrolled {
            state.autoscroll = true;
            cx.on_next_frame(window, Self::diff_drag_scroll);
        }
    }

    pub(super) fn select_diff_all(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.review.diff;
        let count = state.doc.len(state.split);
        if count > 0 {
            let lane = if state.split {
                state.selection.map_or(Lane::After, |s| s.lane)
            } else {
                Lane::Unified
            };
            state.selection = Some(Selection {
                lane,
                anchor: Mark { slot: 0, byte: 0 },
                head: Mark {
                    slot: count - 1,
                    byte: usize::MAX,
                },
            });
            cx.notify();
        }
    }

    pub(super) fn copy_diff_selection(&self, cx: &mut Context<Self>) {
        let state = &self.review.diff;
        let Some(selection) = state.selection else {
            return;
        };
        let Some(v) = self.desktop.changes() else {
            return;
        };
        let DiffPane::Ready(shown) = &v.diff else {
            return;
        };
        if !state.is_current(state.epoch, &shown.model) {
            return;
        }
        let (a, b) = selection.bounds();
        let mut out = String::new();
        let mut first = true;
        for slot in a.slot..=b.slot {
            let Some(row) = state
                .doc
                .row(slot, selection.lane)
                .and_then(|i| shown.model.rows().get(i))
            else {
                continue;
            };
            let text = line_content(
                row.kind,
                row.old.is_some() || row.new.is_some(),
                shown.model.text_of(row),
            );
            if let Some(range) = selection.range(slot, text) {
                if !first {
                    out.push('\n');
                }
                first = false;
                out.push_str(&text[range]);
            }
        }
        if !out.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(out));
        }
    }
}
