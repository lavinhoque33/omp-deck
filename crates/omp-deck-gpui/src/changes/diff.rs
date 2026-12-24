use super::diff_document::{
    Document, Hit, Lane, Mark, Offsets, Selection, SplitRow, line_content, syntax_side,
    syntax_source, token_color, word_bytes,
};
use super::{
    recorded::{self, shown},
    *,
};
use desktop::{
    DiffKind, DiffLine, DiffModel, DiffModelRow, Quote, Quoted, ShownDiff, recorded::Recorded,
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    ops::{Range, RangeInclusive},
    path::Path,
    rc::Rc,
};

const LINE_HEIGHT: Pixels = px(22.);
const GLYPH: Pixels = px(7.4);

/// The line a row shows, without its marker.
fn content<'a>(model: &'a DiffModel, row: &DiffModelRow) -> &'a str {
    let numbered = row.old.is_some() || row.new.is_some();
    line_content(row.kind, numbered, model.text_of(row))
}

fn quoted_line<'a>(model: &'a DiffModel, row: &DiffModelRow, selected: bool) -> DiffLine<'a> {
    DiffLine {
        kind: match row.kind {
            RowKind::Add => DiffKind::Add,
            RowKind::Del => DiffKind::Del,
            // A combined diff's rows have no numbers to place them by.
            RowKind::Context if row.new.is_some() => DiffKind::Ctx,
            RowKind::NoNewline => DiffKind::NoEol,
            RowKind::Hunk => DiffKind::Hunk,
            RowKind::Context | RowKind::Meta => DiffKind::Meta,
        },
        old: row.old,
        new: row.new,
        text: content(model, row),
        selected,
    }
}

/// The rows of the shown diff a comment covers, on its side.
struct Rows {
    side: Side,
    rows: RangeInclusive<usize>,
}

impl Rows {
    fn covers(&self, side: Side, row: usize) -> bool {
        self.side == side && self.rows.contains(&row)
    }
}

/// Where the review sits in the shown diff.
#[derive(Default)]
struct Placed {
    /// The review and the draft this was worked out for; `None`: not yet for this diff.
    of: Option<(u64, Option<Loc>)>,
    comments: HashMap<u64, Rows>,
    draft: Option<Rows>,
}

pub(super) struct Diff {
    pub(super) list: ListState,
    pub(super) folded_threads: HashSet<u64>,
    pub(super) thread_rows: BTreeMap<usize, Vec<u64>>,
    pub(super) editor_row: Option<usize>,
    pub(super) reveal_draft: bool,
    editor_focus: Option<FocusHandle>,
    placed: Placed,
    model: Option<usize>,
    file: Option<FileKey>,
    epoch: u64,
    doc: Document,
    split: bool,
    /// One of every shown file.
    syntax: Vec<desktop::SyntaxCache>,
    syntax_generation: u64,
    selection: Option<Selection>,
    /// The selection bar's name for a selection in the document of an epoch.
    named: RefCell<Option<(u64, Selection, Option<SharedString>)>>,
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
            placed: Placed::default(),
            reveal_draft: false,
            model: None,
            file: None,
            epoch: 0,
            doc: Document::default(),
            split: false,
            syntax: Default::default(),
            syntax_generation: 0,
            selection: None,
            named: Default::default(),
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
    /// True when a selection was being made: its bar can show now.
    pub(super) fn end_drag(&mut self) -> bool {
        self.seeking = false;
        std::mem::take(&mut self.dragging)
    }
    /// Whatever is shown next is another document, although the place in it is kept.
    pub(super) fn forget(&mut self) {
        self.model = None;
    }
    /// The row at the top of the view.
    pub(super) fn top_row(&self) -> usize {
        let top = self.list.logical_scroll_top().item_ix;
        [Lane::After, Lane::Before]
            .into_iter()
            .find_map(|lane| {
                self.doc
                    .row(top, if self.split { lane } else { Lane::Unified })
            })
            .unwrap_or_default()
    }
    pub(super) fn show_row(&mut self, row: usize) {
        self.list.scroll_to(ListOffset {
            item_ix: self.doc.slot(row, self.split),
            offset_in_item: px(0.),
        });
    }
    /// The rows that name files are taller than lines.
    fn measure_files(&self, recorded: Option<&Recorded>) {
        for file in recorded.into_iter().flat_map(|r| &r.files) {
            let slot = self.doc.slot(file.rows.start, self.split);
            self.list.remeasure_items(slot..slot + 1);
        }
    }
    pub(super) fn reset_document(&mut self) {
        self.model = None;
        self.file = None;
        self.syntax = Default::default();
        self.doc = Document::default();
        self.placed = Placed::default();
        self.reset_layout();
        self.folded_threads.clear();
    }
    /// Scrolls to comment `id` and unfolds it; false when the shown diff does not have its lines.
    pub(super) fn show_comment(&mut self, id: u64) -> bool {
        let Some(rows) = self.placed.comments.get(&id) else {
            return false;
        };
        let slot = self.doc.slot(*rows.rows.end(), self.split);
        if let Some(first) = self.thread_rows.get(&slot).and_then(|ids| ids.first()) {
            self.folded_threads.remove(first);
        }
        self.list.scroll_to(ListOffset {
            item_ix: slot.saturating_sub(2),
            offset_in_item: px(0.),
        });
        true
    }
    pub(super) fn draft_placed(&self) -> bool {
        self.placed.draft.is_some()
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

/// The action at the end of a hunk's header row.
fn hunk_button(
    verb: &'static str,
    row: usize,
    epoch: u64,
    deck: &WeakEntity<Deck>,
) -> Stateful<Div> {
    crate::chrome::raised_button(("move-hunk", row))
        .map(crate::chrome::compact)
        .flex_none()
        .mr(px(6.))
        .child(format!("{verb} hunk"))
        .tooltip(crate::inventory::tip(if verb == "Stage" {
            "Stage only this part of the file"
        } else {
            "Take only this part out of the next commit"
        }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(listen(deck, move |d, _, _, cx| {
            let Some((shown, None)) = shown(&d.review.recorded, &d.desktop) else {
                return;
            };
            if d.review.diff.is_current(epoch, &shown.model) {
                let picked = shown.model.picked(shown.model.hunk(row));
                d.desktop.changes_action(Act::MoveLines(picked));
                cx.notify();
            }
        }))
}

impl Deck {
    /// Brings the shown diff's rows, the comments on them and the draft up to date.
    pub(super) fn sync_diff(&mut self) {
        let state = &mut self.review.diff;
        let Some((shown, recorded)) = shown(&self.review.recorded, &self.desktop) else {
            if state.model.is_some() {
                state.reset_document();
            }
            return;
        };
        let new_model = &shown.model as *const _ as usize;
        let model = &shown.model;
        if Some(new_model) != state.model {
            let previous = state.list.logical_scroll_top();
            let same_file = state.file.as_ref() == Some(&shown.key);
            state.model = Some(new_model);
            state.syntax_generation = state.syntax_generation.wrapping_add(1);
            state.doc = Document::new(
                model.rows().len(),
                model.display_columns().1,
                recorded
                    .into_iter()
                    .flat_map(|r| r.files.iter().map(|f| f.rows.start)),
                model
                    .rows()
                    .iter()
                    .map(|r| (r.kind, r.old, r.new, model.text_of(r))),
            );
            state.placed = Placed::default();
            state.reset_layout();
            state.measure_files(recorded);
            let files = recorded.map_or(1, |r| r.files.len());
            if same_file {
                state.list.scroll_to(previous);
            } else {
                state.folded_threads.clear();
                state.syntax.clear();
            }
            state.syntax.resize_with(files, Default::default);
            state.file = Some(shown.key.clone());
        }
        // Comments belong to git's changes.
        let Some(v) = self.desktop.changes().filter(|_| recorded.is_none()) else {
            return;
        };
        let place = |loc: &Loc| {
            Some(Rows {
                side: loc.span.side,
                rows: model.locate(&loc.span, loc.place)?,
            })
        };
        let here = |loc: &&Loc| loc.path == shown.key.path && v.compare.shows(&loc.about);
        let draft = v
            .root
            .as_ref()
            .and_then(|root| self.review.drafts.get(root));
        // A comment being edited stays where the comment is now.
        let draft_loc = draft
            .and_then(|d| match d.id {
                Some(id) => v.comment(id)?.loc.as_ref(),
                None => d.loc.as_ref(),
            })
            .filter(here);
        if state.placed.of.as_ref().is_none_or(|(review, draft)| {
            *review != v.review_revision || draft.as_ref() != draft_loc
        }) {
            state.placed = Placed {
                of: Some((v.review_revision, draft_loc.cloned())),
                comments: v
                    .review
                    .iter()
                    .filter_map(|c| Some((c.id, place(c.loc.as_ref().filter(here)?)?)))
                    .collect(),
                draft: draft_loc.and_then(place),
            };
        }
        let slot = |rows: &Rows| state.doc.slot(*rows.rows.end(), state.split);
        let mut threads = BTreeMap::<_, Vec<_>>::new();
        for c in &v.review {
            if let Some(rows) = state.placed.comments.get(&c.id) {
                threads.entry(slot(rows)).or_default().push(c.id);
            }
        }
        let editor = state
            .placed
            .draft
            .as_ref()
            .zip(draft)
            .map(|(rows, d)| (slot(rows), d.focus.clone()));
        state.attach_threads(threads, editor);
    }

    /// Highlighted lines of one side of `file`.
    fn diff_syntax(
        &self,
        shown: &ShownDiff,
        recorded: Option<&Recorded>,
        file: usize,
        side: usize,
    ) -> Option<desktop::Hl> {
        if shown.binary {
            return None;
        }
        let state = &self.review.diff;
        let model = &shown.model;
        let (path, rows) = match recorded {
            Some(r) => (&r.files.get(file)?.path, r.files[file].rows.clone()),
            None => (&shown.key.path, 0..model.rows().len()),
        };
        self.desktop.syntax(
            state.syntax.get(file)?,
            ["diff-before", "diff-after"][side],
            state.syntax_generation,
            || {
                syntax_source(
                    path,
                    model.rows()[rows].iter().map(|r| {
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
            },
        )
    }

    /// The line of the shown file, as it is now, at the top of its diff.
    pub(super) fn line_in_view(&self) -> Option<u32> {
        let (shown, _) = shown(&None, &self.desktop)?;
        let rows = shown.model.rows().get(self.review.diff.top_row()..)?;
        rows.iter().find_map(|row| row.new)
    }

    pub(super) fn file_diff(&mut self, compact: bool, width: Pixels, cx: &Context<Self>) -> Div {
        let Some((shown, recorded)) = shown(&self.review.recorded, &self.desktop) else {
            let Some(v) = self.desktop.changes() else {
                return div();
            };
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
        let model = &shown.model;
        state.width = width;
        state.offset = state.offset.min(state.max_offset());
        let split = state.split;
        let hint = match (compact, recorded.is_some()) {
            (_, true) => format!(
                "Drag to select lines · {} adds them to your message · Ctrl+C copies",
                crate::selection_bar::KEYS
            ),
            (true, _) => "Gutter: comment · Shift: extend".to_owned(),
            (false, _) => {
                "Click gutter to comment · Shift+click extends · Drag code to select · Ctrl+C copies"
                    .to_owned()
            }
        };
        let mut header = row()
            .flex_wrap()
            .gap_1()
            .px_2()
            .py_1()
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(LINE))
            .when(recorded.is_none(), |r| {
                r.child(
                    crate::chrome::info_badge(format!("+{}", shown.added)).text_color(rgb(TEAL)),
                )
                .child(
                    crate::chrome::info_badge(format!("−{}", shown.removed)).text_color(rgb(RED)),
                )
            })
            .when(shown.binary, |r| r.child(label("Binary file")))
            .when(shown.truncated, |r| r.child(pill("Truncated diff", GOLD)))
            .child(div().flex_1());
        for (name, mode) in [("Unified", false), ("Side by side", true)] {
            header = header.child(
                crate::chrome::choice(name, split == mode)
                    .flex_none()
                    .py_0()
                    .px_2()
                    .child(name)
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.review.diff.change_layout(mode);
                        cx.notify();
                    })),
            );
        }
        let mut editor = card_surface().flex_1().child(header);
        if !shown.binary && !model.rows().is_empty() {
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
        let rows = crate::scrollbar::scrollable(
            "diff-scroll",
            &state.list,
            list(state.list.clone(), move |slot, _, app| {
                let Some(deck_entity) = deck.upgrade() else {
                    return div().into_any_element();
                };
                deck_entity
                    .read(app)
                    .diff_row(slot, epoch, &deck)
                    .into_any_element()
            })
            .w_full()
            .min_h_0()
            .flex_1(),
        );
        let bar = self.diff_selection_bar(cx).map(|bar| {
            column()
                .absolute()
                .left(px(10.))
                .right(px(10.))
                .bottom(px(10.))
                .items_center()
                .child(bar)
        });
        editor = editor.child(
            column()
                .relative()
                .flex_1()
                .min_h_0()
                .child(rows)
                .children(bar),
        );
        let state = &self.review.diff;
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

    fn diff_row(&self, slot: usize, epoch: u64, deck: &WeakEntity<Deck>) -> Div {
        let Some((shown, recorded)) = shown(&self.review.recorded, &self.desktop) else {
            return div();
        };
        let state = &self.review.diff;
        if !state.is_current(epoch, &shown.model) {
            return div();
        }
        let model = &shown.model;
        let moves = (self.desktop.changes())
            .filter(|_| recorded.is_none())
            .and_then(|v| v.moves_lines());
        let head = recorded
            .zip(state.doc.row(
                slot,
                if state.split {
                    Lane::After
                } else {
                    Lane::Unified
                },
            ))
            .and_then(|(r, i)| Some((r, i, r.head(i)?)));
        if let Some((recorded, i, head)) = head {
            let height = if matches!(head, recorded::Head::File(_)) {
                recorded::FILE_ROW
            } else {
                LINE_HEIGHT
            };
            let marked = state.selection.is_some_and(|s| {
                let (a, b) = s.bounds();
                a.slot < slot && slot < b.slot
            });
            return div().child(
                div()
                    .id(("diff-line", slot))
                    .h(height)
                    .w_full()
                    .min_w_0()
                    .font_family("JetBrains Mono")
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .when(marked, |d| d.bg(selection_fill()))
                    .child(self.recorded_head(recorded, i, head, deck)),
            );
        }
        let cell = |i: usize, lane: Lane, wide: bool| {
            let r = &model.rows()[i];
            let text = content(model, r);
            let file = recorded.map_or(0, |r| r.file_at(i));
            let source = self.diff_syntax(shown, recorded, file, syntax_side(lane, r.kind));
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
                    spans = selected_spans(spans, a..b);
                }
            }
            let styled = StyledText::new(display).with_highlights(spans);
            let hit = Rc::new(Hit::new(styled.layout().clone(), offsets));
            let commentable = model
                .commentable(i)
                .filter(|_| recorded.is_none())
                .filter(|(s, _)| wide || (*s == Side::Old) == (lane == Lane::Before));
            let comment_key = commentable.map(|(s, n)| (s, n, i, epoch));
            let marked = commentable
                .zip(state.placed.draft.as_ref())
                .is_some_and(|((side, _), rows)| rows.covers(side, i));
            let has_thread = commentable
                .is_some_and(|(side, _)| state.placed.comments.values().any(|c| c.covers(side, i)));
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
                        .bg(selection_fill()),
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
                    .hover(|s| s.bg(crate::chrome::hover_wash()).text_color(rgb(BLUE)))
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
                .child(code)
                .children(
                    moves
                        .filter(|_| r.kind == RowKind::Hunk)
                        .map(|verb| hunk_button(verb, i, epoch, deck)),
                );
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
                .when(recorded.is_none(), |r| {
                    r.children(self.inline_review(slot, deck))
                }),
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
        let Some((shown, _)) = shown(&self.review.recorded, &self.desktop) else {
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
        let text = content(&shown.model, r);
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
                    word_bytes(visible, at.byte)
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
        let hidden =
            !self.recorded_on_screen() && self.desktop.changes().is_none_or(|v| v.show_checkpoints);
        let state = &mut self.review.diff;
        state.autoscroll = false;
        if !state.dragging || hidden {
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

    /// The selected rows of the shown diff in order: `(row, its content, the part selected)`.
    fn selected_diff(&self) -> impl Iterator<Item = (usize, &str, Range<usize>)> {
        let state = &self.review.diff;
        let shown = shown(&self.review.recorded, &self.desktop)
            .map(|(shown, _)| shown)
            .filter(|shown| state.is_current(state.epoch, &shown.model));
        let selection = state.selection.zip(shown);
        selection.into_iter().flat_map(move |(selection, shown)| {
            let (a, b) = selection.bounds();
            (a.slot..=b.slot).filter_map(move |slot| {
                let i = state.doc.row(slot, selection.lane)?;
                let text = content(&shown.model, shown.model.rows().get(i)?);
                Some((i, text, selection.range(slot, text)?))
            })
        })
    }

    /// Stages the changed lines of the selection, or unstages them. Side by side, a selected line
    /// stands for the one across from it too.
    pub(crate) fn move_selected_lines(&mut self, cx: &mut Context<Self>) {
        let state = &self.review.diff;
        let Some((shown, None)) = shown(&self.review.recorded, &self.desktop) else {
            return;
        };
        let mut rows: Vec<usize> = Vec::new();
        for (i, text, range) in self.selected_diff() {
            if range.is_empty() && !text.is_empty() {
                continue;
            }
            match state
                .doc
                .pair(state.doc.slot(i, true))
                .filter(|_| state.split)
            {
                Some(SplitRow::Pair(a, b)) => rows.extend([a, b].into_iter().flatten()),
                _ => rows.push(i),
            }
        }
        rows.sort_unstable();
        let picked = shown.model.picked(rows.into_iter());
        self.desktop.changes_action(Act::MoveLines(picked));
        cx.notify();
    }

    pub(crate) fn copy_diff_selection(&self, cx: &mut Context<Self>) {
        let mut out = String::new();
        for (i, (_, text, range)) in self.selected_diff().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(&text[range]);
        }
        if !out.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(out));
        }
    }

    /// The selected lines as part of the next message, the file named relative to `cwd`.
    pub(crate) fn quote_diff(&self, cwd: &Path) -> Option<Quoted> {
        let selected: HashSet<usize> = self
            .selected_diff()
            // An empty line is selected although nothing of it can be.
            .filter(|(_, text, range)| !range.is_empty() || text.is_empty())
            .map(|(i, ..)| i)
            .collect();
        let (shown, _) = shown(&self.review.recorded, &self.desktop)?;
        let model = &shown.model;
        let line = |i: usize| quoted_line(model, &model.rows()[i], selected.contains(&i));
        let mut quote = Quote::new(cwd);
        if let Some(open) = self.review.recorded.as_ref().filter(|o| o.on_screen()) {
            for (path, by, rows) in open.patches() {
                if !rows.clone().any(|i| selected.contains(&i)) {
                    continue;
                }
                let note = |side| match side {
                    Side::Old => format!(" (removed; recorded by {by})"),
                    Side::New => format!(" (recorded by {by}; may have changed since)"),
                };
                quote.noted_diff(Some(&path.to_string_lossy()), note, rows.map(line));
            }
        } else {
            let v = self.desktop.changes()?;
            quote.diff(
                Some(&v.root.as_ref()?.join(&shown.key.path).to_string_lossy()),
                &v.about()?,
                (0..model.rows().len()).map(line),
            );
        }
        quote.finish()
    }

    /// The bar of the diff's selection, once it is made.
    fn diff_selection_bar(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let state = &self.review.diff;
        let selection = state
            .selection
            .filter(|selection| !state.dragging && selection.anchor != selection.head)?;
        let mut named = state.named.borrow_mut();
        if named
            .as_ref()
            .is_none_or(|(epoch, of, _)| *epoch != state.epoch || *of != selection)
        {
            let cwd = &self
                .tabs
                .iter()
                .find(|tab| Some(tab.uid) == self.desktop.active())?
                .cwd;
            let place = self.quote_diff(cwd).and_then(|quoted| quoted.place);
            *named = Some((state.epoch, selection, place.map(SharedString::from)));
        }
        let place = named.as_ref().and_then(|(.., place)| place.clone());
        Some(self.selection_bar(crate::selection_bar::Source::Diff, place, cx))
    }
}
