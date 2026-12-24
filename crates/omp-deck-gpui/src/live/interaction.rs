use super::{
    diff::DiffColumn,
    text::{Preview, Shown, preview_of},
    *,
};
use desktop::chat_events::{self, Click};
use std::{borrow::Cow, collections::BTreeSet, ops::Range, rc::Weak};

// Ordinals change during streaming. Persist ids, and resolve document order against this pass.
#[derive(PartialEq, Eq)]
struct Mark {
    node: String,
    piece: usize,
    index: usize,
}

pub(super) type Ends = [(u32, usize, usize); 2];

pub(super) struct Selection(Mark, Mark);
impl Selection {
    pub(super) fn bounds(&self, snap: &Snap) -> Option<Ends> {
        let key = |mark: &Mark| Some((snap.get(&mark.node)?.ord, mark.piece, mark.index));
        let mut ends = [key(&self.0)?, key(&self.1)?];
        ends.sort_unstable();
        Some(ends)
    }
}

/// Selected text of one node, in the form the node shows it.
pub(super) enum Piece<'a> {
    Text {
        text: &'a str,
        range: Range<usize>,
        form: Form,
    },
    /// Both columns of a side-by-side diff, with what is selected in each.
    Split(&'a [DiffColumn; 2], [Option<Range<usize>>; 2]),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
    /// The node's own text, or the lines of it that a preview shows.
    Lines,
    /// All of a Bash block's text, of which its preview shows a part.
    Bash,
    /// Markdown as it reads once drawn.
    Prose,
}

fn selected(
    [(a, ap, x), (b, bp, y)]: Ends,
    node: u32,
    piece: usize,
    offset: usize,
    text: &str,
) -> Option<Range<usize>> {
    let at = (node, piece);
    if !((a, ap)..=(b, bp)).contains(&at) {
        return None;
    }
    let start = if at == (a, ap) {
        text.floor_char_boundary(x.saturating_sub(offset))
    } else {
        0
    };
    let end = if at == (b, bp) {
        text.floor_char_boundary(y.saturating_sub(offset))
    } else {
        text.len()
    };
    (start < end).then_some(start..end)
}

pub(super) type Hits = Rc<RefCell<Vec<Hit>>>;

/// Last painted, clipped text fragments. Their layout is the one already used
/// to paint; no off-screen layouts or extra strings are kept for hit testing.
pub(super) struct Hit {
    node: SharedString,
    layout: Weak<TextLayout>,
    piece: usize,
    offset: usize,
    bounds: Bounds<Pixels>,
}

pub(super) fn click_range(text: &str, pos: usize, count: usize) -> Range<usize> {
    let pos = text.floor_char_boundary(pos);
    if count >= 3 {
        let start = text[..pos].rfind('\n').map_or(0, |i| i + 1);
        let end = text[pos..].find('\n').map_or(text.len(), |i| pos + i);
        return start..end;
    }
    if count == 2 && !text.is_empty() {
        let at = if pos == text.len() {
            text[..pos].char_indices().next_back().map_or(0, |(i, _)| i)
        } else {
            pos
        };
        let class = |c: char| (c.is_alphanumeric() || c == '_', c.is_whitespace());
        let kind = text[at..].chars().next().map(class);
        let start = text[..at]
            .char_indices()
            .rev()
            .find(|&(_, c)| Some(class(c)) != kind)
            .map_or(0, |(i, c)| i + c.len_utf8());
        let end = text[at..]
            .char_indices()
            .find(|&(_, c)| Some(class(c)) != kind)
            .map_or(text.len(), |(i, _)| at + i);
        return start..end;
    }
    pos..pos
}
impl Conversation {
    pub(crate) fn drag_selection(&mut self, w: &Window) {
        let position = w.mouse_position();
        self.track_selection(position);
        if !self.dragging || self.drag_origin.is_some() {
            return;
        }
        let Some(state) = &self.state else { return };
        let bounds = state.viewport_bounds();
        if bounds.size.height <= px(36.) {
            return;
        }
        let delta = (bounds.top() + px(18.) - position.y).max(px(0.))
            - (position.y - (bounds.bottom() - px(18.))).max(px(0.));
        if delta == px(0.) {
            return;
        }
        let before = state.scroll_px_offset_for_scrollbar().y;
        let next = (before + (delta * 0.45).max(px(-48.)).min(px(48.)))
            .max(-state.max_offset_for_scrollbar().y)
            .min(px(0.));
        if next != before {
            state.set_offset_from_scrollbar(point(px(0.), next));
            state.pause_following_tail();
            w.request_animation_frame();
        }
    }

    pub(super) fn track_selection(&mut self, mut point: Point<Pixels>) {
        if !self.dragging {
            return;
        }
        if let Some(origin) = self.drag_origin {
            if (point.x - origin.x).abs() < px(3.) && (point.y - origin.y).abs() < px(3.) {
                return;
            }
            self.drag_origin = None;
            if let Some(state) = &self.state {
                state.pause_following_tail();
            }
        }
        let Some(sel) = &mut self.selection else {
            return;
        };
        let Some(state) = &self.state else {
            return;
        };
        let bounds = state.viewport_bounds();
        point.y = point.y.max(bounds.top()).min(bounds.bottom());
        let dist = |p: Pixels, from: Pixels, to: Pixels| (from - p).max(p - to).max(px(0.));
        let hits = self.selection_hits.borrow();
        let mut closest = None;
        for hit in hits
            .iter()
            .filter(|hit| hit.layout.strong_count() != 0 && self.snap.get(&hit.node).is_some())
        {
            let dy = dist(point.y, hit.bounds.top(), hit.bounds.bottom());
            let dx = dist(point.x, hit.bounds.left(), hit.bounds.right());
            // When extending above/below a split row, prefer the pane the drag
            // began in. Inside rows the pointer can cross the divider normally.
            let lane = dy > px(0.) && sel.0.node == hit.node.as_ref() && sel.0.piece != hit.piece;
            let key = (dy, lane, dx);
            if closest.is_none_or(|(best, _)| key < best) {
                closest = Some((key, hit));
            }
        }
        let Some((_, hit)) = closest else {
            return;
        };
        let Some(layout) = hit.layout.upgrade() else {
            return;
        };
        let index = hit.offset + layout.index_for_position(point).unwrap_or_else(|i| i);
        if sel.1.node == hit.node.as_ref() && sel.1.piece == hit.piece && sel.1.index == index {
            return;
        }
        sel.1.node.clear();
        sel.1.node.push_str(hit.node.as_ref());
        sel.1.piece = hit.piece;
        sel.1.index = index;
    }
    pub(crate) fn clear_selection(&mut self) -> bool {
        self.end_drag();
        self.selection.take().is_some()
    }
    /// True when a selection was being made: its bar can show now.
    pub(crate) fn end_drag(&mut self) -> bool {
        self.drag_origin = None;
        std::mem::take(&mut self.dragging)
    }
    /// Whether the text of `n` is on screen: not hidden, not chrome the chat draws itself, and
    /// not inside a fold that is closed.
    fn visible_row(&self, n: &SNode) -> Option<usize> {
        if self.compact_json(n) && !self.expanded_blocks.contains(&n.id) {
            return None;
        }
        let main = self.snap.region("main")?;
        let mut node = n;
        loop {
            if node.hidden()
                || self.replaced_ask.borrow().as_deref() == Some(node.id.as_str())
                || matches!(
                    node.kind.as_str(),
                    "button"
                        | "spacer"
                        | "icon"
                        | "toast"
                        | "spinner"
                        | "meter"
                        | "chart"
                        | "checklist"
                        | "rule"
                        | "progress"
                        | "kv"
                        | "badge"
                        | "elapsed"
                        | "editor"
                        | "image"
                        | "input"
                )
                || node.role() == "omp.run.foot"
                || node.role() == "omp.turn.usage"
                || node.role_under("omp.user.tools")
                || node.role_under("omp.welcome")
                || (node.kind == "item" && node.click().is_some())
            {
                return None;
            }
            let parent = self.snap.parent_of(&node.id)?;
            if parent.id == main.id {
                let row = self.place_of(node, 0)?.row;
                return self.work.shown(row).body.then_some(row);
            }
            if self.hides(parent, node)
                || (find_source::is_tool(node)
                    && (parent.kind == "tool" || parent.role() == "omp.assistant")
                    && self
                        .nested_run_start(node)
                        .is_some_and(|id| self.nested_tools.contains(id)))
            {
                return None;
            }
            node = parent;
        }
    }
    pub(super) fn tool_body_hidden(&self, n: &SNode) -> bool {
        if !n.flag("collapsible") {
            return false;
        }
        let preview = preview_of(n.get("preview"));
        if cards::bash_fold(n) || text::eval_tool(n) && preview == Preview::Children {
            return false;
        }
        if self.folds.get(&n.id).is_some_and(|v| v.0) {
            // Folding a long result restores the same window it had on arrival.
            return preview == Preview::None || !self.hides_more(n, preview);
        }
        preview == Preview::None && self.collapsed(n)
    }
    /// Whether the fold `a` keeps `child` out of sight.
    pub(super) fn hides(&self, a: &SNode, child: &SNode) -> bool {
        if a.role() == "omp.recap" {
            return self.folded_recaps.contains(&a.id);
        }
        if a.kind == "tool" {
            return self.tool_body_hidden(a);
        }
        collapsible(a) && self.collapsed(a) && !self.is_head(a, child)
    }
    /// The head of a fold stays visible when it is closed.
    pub(super) fn is_head(&self, a: &SNode, child: &SNode) -> bool {
        a.str("head") == Some(child.id.as_str())
            || (a.role_under("omp.thinking")
                && a.get("head").is_none()
                && self.snap.kids(a).next().is_some_and(|k| k.id == child.id))
    }
    /// Whether the reader is busy inside a run of rows: text selected there, or a card opened.
    pub(super) fn reader_rows(&self) -> impl Fn(&Range<usize>) -> bool + use<> {
        let row = |id: &str| Some(self.place_of(self.snap.get(id)?, 0)?.row);
        let selected = self
            .selection
            .as_ref()
            .and_then(|s| s.bounds(&self.snap))
            .filter(|[a, b]| a != b)
            .and_then(|[a, b]| Some((row(self.snap.id_at(a.0)?)?, row(self.snap.id_at(b.0)?)?)));
        let opened: BTreeSet<usize> = self
            .folds
            .iter()
            .filter(|(_, (closed, _))| !closed)
            .map(|(id, _)| id)
            .chain(&self.expanded_blocks)
            .filter_map(|id| row(id))
            .collect();
        move |run| {
            selected.is_some_and(|(a, b)| a < run.end && run.start <= b)
                || opened.range(run.clone()).next().is_some()
        }
    }

    pub(crate) fn has_selection(&self) -> bool {
        self.selection
            .as_ref()
            .and_then(|selection| selection.bounds(&self.snap))
            .is_some_and(|[a, b]| a != b)
    }

    /// Bound the document, not the viewport. Copy and painting still filter hidden nodes and
    /// closed folds, so the same range works for text on either side of the virtualized list.
    pub(super) fn selection_extent(&self) -> Option<(&SNode, &SNode)> {
        let first = self
            .rows
            .iter()
            .filter_map(|(id, _)| self.snap.get(id))
            .find(|n| {
                !n.role_under("omp.welcome") && self.snap.by_role(n, "omp.welcome").is_none()
            })?;
        let mut last = self.rows.last().and_then(|(id, _)| self.snap.get(id))?;
        while let Some(descendant) = last.children.last().and_then(|id| self.snap.get(id)) {
            last = descendant;
        }
        Some((first, last))
    }

    pub(super) fn select_all(&mut self) {
        if let Some((first, last)) = self.selection_extent() {
            self.selection = Some(Selection(
                Mark {
                    node: first.id.clone(),
                    piece: 0,
                    index: 0,
                },
                Mark {
                    node: last.id.clone(),
                    piece: usize::MAX,
                    index: usize::MAX,
                },
            ));
        }
    }

    /// The node all of the selection is in.
    pub(super) fn selected_node(&self) -> Option<&SNode> {
        let [(a, _, _), (b, _, _)] = self.selection.as_ref()?.bounds(&self.snap)?;
        (a == b)
            .then(|| self.snap.get(self.snap.id_at(a)?))
            .flatten()
    }

    /// The selected text on screen in reading order: `(node, row, piece)`.
    pub(super) fn selected_pieces(&self, mut emit: impl FnMut(&SNode, usize, Piece<'_>)) {
        let Some(ends @ [(a, _, _), (b, _, _)]) = self
            .selection
            .as_ref()
            .and_then(|selection| selection.bounds(&self.snap))
            .filter(|[a, b]| a != b)
        else {
            return;
        };
        for ord in a..=b {
            let Some(n) = self.snap.id_at(ord).and_then(|id| self.snap.get(id)) else {
                continue;
            };
            let Some(row) = self.visible_row(n) else {
                continue;
            };
            let mut text_piece = |text: &str, range: Range<usize>, form| {
                emit(n, row, Piece::Text { text, range, form });
            };
            if let Some(window) = self.bash_selection_window(n) {
                if let Some(window) = window {
                    let text = if n.kind == "shell" {
                        self.command_text(n).unwrap_or_default().into()
                    } else {
                        text::full_text(n)
                    };
                    if let Some(visible) = text.get(window.clone())
                        && let Some(range) = selected(ends, ord, 0, window.start, visible)
                    {
                        let range = window.start + range.start..window.start + range.end;
                        text_piece(&text, range, Form::Bash);
                    }
                }
                continue;
            }
            if let Some(prose) = self.prose(n) {
                if self.prose_uses_raw(n, &prose) {
                    let (window, _, _) = text::window(&prose.source, self.clamp_of(n));
                    let visible = &prose.source[window];
                    if let Some(range) = selected(ends, ord, 0, 0, visible) {
                        text_piece(visible, range, Form::Lines);
                    }
                } else {
                    let doc = prose.project(&[]);
                    if let Some(mut visible) = selected(ends, ord, 0, 0, &doc.text) {
                        for hidden in doc.hidden_ranges(&self.markdown_choices(&n.id)) {
                            if hidden.end <= visible.start || hidden.start >= visible.end {
                                continue;
                            }
                            if hidden.start > visible.start {
                                text_piece(&doc.text, visible.start..hidden.start, Form::Prose);
                            }
                            visible.start = hidden.end.min(visible.end);
                        }
                        text_piece(&doc.text, visible, Form::Prose);
                    }
                }
                continue;
            }
            if n.kind == "diff" && self.split_diff(n) {
                let columns = self.diff_columns(n);
                let ranges =
                    [0, 1].map(|piece| selected(ends, ord, piece, 0, &columns[piece].shown.text));
                emit(n, row, Piece::Split(&columns, ranges));
            } else {
                let text = if n.kind == "shell" {
                    self.command_text(n)
                        .map_or(Cow::Borrowed(""), Cow::Borrowed)
                } else if !text::line_kind(&n.kind) || self.clamp_of(n).is_none() {
                    text::full_text(n)
                } else {
                    Cow::Owned(self.shown(n, None).text)
                };
                if let Some(range) = selected(ends, ord, 0, 0, &text) {
                    text_piece(&text, range, Form::Lines);
                }
            }
        }
    }

    fn selection_text(&self) -> Option<String> {
        let mut out = String::new();
        let mut previous_row = None;
        self.selected_pieces(|_, row, piece| {
            let mut append = |text: &str| {
                if text.is_empty() {
                    return;
                }
                if let Some(previous) = previous_row {
                    let trailing = if out.ends_with("\n\n") {
                        2
                    } else {
                        usize::from(out.ends_with('\n'))
                    };
                    let needed: usize = if previous == row { 1 } else { 2 };
                    for _ in trailing..needed {
                        out.push('\n');
                    }
                }
                out.push_str(text);
                previous_row = Some(row);
            };
            match piece {
                Piece::Text { text, range, .. } => append(&text[range]),
                Piece::Split(columns, ranges) => {
                    for (column, range) in columns.iter().zip(ranges) {
                        if let Some(range) = range {
                            column.copy(range, &mut append);
                        }
                    }
                }
            }
        });
        (!out.is_empty()).then_some(out)
    }

    pub(crate) fn copy(&self, cx: &mut App) -> bool {
        let Some(text) = self.selection_text() else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    pub(super) fn selection_highlight(
        &self,
        n: &SNode,
        (piece, offset): (usize, usize),
        text: &str,
        spans: text::Highlights,
    ) -> text::Highlights {
        let Some(range) = self
            .selection
            .as_ref()
            .and_then(|s| s.bounds(&self.snap))
            .and_then(|ends| selected(ends, n.ord, piece, offset, text))
        else {
            return spans;
        };
        selected_spans(spans, range)
    }
    /// The text of `n` as a line that selects, copies and opens its links, and the number of
    /// lines a folded preview left out.
    pub(super) fn selectable(&self, n: &SNode, line: Div, p: &cards::Pass) -> (Div, usize) {
        let shown = self.shown(n, Some((p.deck, p.cx)));
        let hidden = shown.hidden;
        (self.select_shown(n, line, shown, p).0, hidden)
    }

    fn decorate(
        &self,
        n: &SNode,
        text: &str,
        mut spans: text::Highlights,
    ) -> (text::Highlights, Option<(u64, explorer::Place)>) {
        let finder = self.finder.borrow();
        let part = finder.painting().then(|| self.place_of(n, 0)).flatten();
        if let Some(at) = part {
            let clipped = self.clamp_of(n).is_some().then_some(text);
            spans = combine_highlights(spans, finder.highlights(at, text.len(), clipped)).collect();
        }
        (
            self.selection_highlight(n, (0, 0), text, spans),
            part.and_then(|at| finder.pending(at)),
        )
    }

    pub(crate) fn markdown_choices(&self, id: &str) -> rich_markdown::Choices {
        let mut choices = self.rich_choices.borrow_mut();
        if let Some(c) = choices.get(id) {
            return c.clone();
        }
        let entry = rich_markdown::Choices::default();
        choices.insert(id.to_owned(), entry.clone());
        entry
    }

    pub(super) fn semantic_markdown(
        &self,
        n: &SNode,
        prose: &prose::Prose<'_>,
        line: Div,
        p: &cards::Pass,
    ) -> Div {
        let mut markdown = prose.project(n.arr("links"));
        markdown.highlight_fences(&self.syntax, n, p);
        let (spans, pending) = self.decorate(n, &markdown.text, markdown.spans);
        markdown.spans = spans;
        let assistant = self
            .snap
            .parent_of(&n.id)
            .is_some_and(|parent| parent.role() == "omp.assistant");
        let inset = px(if assistant { 8. } else { 0. });
        let paint = |line, text, spans, links, range: Range<usize>| {
            let pending =
                pending
                    .filter(|(_, at)| range.contains(&at.start))
                    .map(|(stamp, mut at)| {
                        at.start -= range.start;
                        (stamp, at)
                    });
            self.select_fragment(
                n,
                line,
                Shown {
                    text,
                    spans,
                    links,
                    hidden: 0,
                },
                (0, range.start),
                pending,
                p,
            )
        };
        if markdown.blocks.is_empty() {
            let len = markdown.text.len();
            return line.child(
                paint(
                    div().min_w_0().whitespace_normal().px(inset),
                    markdown.text,
                    markdown.spans,
                    markdown.links,
                    0..len,
                )
                .0,
            );
        }
        if !markdown
            .blocks
            .iter()
            .any(rich_markdown::Block::interactive)
        {
            return line.child(markdown.render_inset(
                rich_markdown::Controls::plain(n.ord),
                inset,
                paint,
            ));
        }
        let choices = self.markdown_choices(&n.id);
        let controls = rich_markdown::Controls::new(
            n.ord,
            &choices,
            pending.map(|(_, at)| at.start),
            self.change_prose_view(n, p),
        );
        let root = if n.kind == "md" && self.tool_of(n).is_none() {
            p.uid
                .and_then(|uid| p.deck.read(p.cx).tabs.iter().find(|tab| tab.uid == uid))
                .map(|tab| tab.cwd.as_path())
                .filter(|root| root.is_absolute() && root.parent().is_some())
        } else {
            None
        };
        line.child(markdown.render_inset(controls.project_root(root), inset, paint))
    }

    pub(super) fn change_prose_view(
        &self,
        n: &SNode,
        p: &cards::Pass,
    ) -> impl Fn(usize, usize, &mut App) + use<> {
        let deck = p.deck.downgrade();
        let (uid, resets, id) = (p.uid, self.snap.resets, n.id.clone());
        move |key, value, cx| {
            let _ = deck.update(cx, |d, cx| {
                if uid.is_some()
                    && d.desktop.active() == uid
                    && d.live.snap.resets == resets
                    && d.live.snap.get(&id).is_some()
                {
                    d.live.markdown_choices(&id).set(key, value);
                    d.live.clear_selection();
                    d.live.remeasure(&id);
                    cx.notify();
                }
            });
        }
    }

    pub(super) fn command_text<'a>(&'a self, n: &SNode) -> Option<&'a str> {
        Some(self.tool_of(n)?.str("command")?.trim_end())
    }

    /// Keeps the same text layout for hit testing, selection and line decoration.
    pub(super) fn select_shown(
        &self,
        n: &SNode,
        line: Div,
        mut shown: Shown,
        p: &cards::Pass,
    ) -> (Div, TextLayout) {
        let (spans, pending) = self.decorate(n, &shown.text, shown.spans);
        shown.spans = spans;
        self.select_fragment(n, line, shown, (0, 0), pending, p)
    }

    /// Bash preview fragments keep offsets in the complete command or output, so a selection
    /// can't include hidden text and search still indexes (and can uncover) the full source.
    pub(super) fn select_bash_window(
        &self,
        n: &SNode,
        line: Div,
        mut shown: Shown,
        offset: usize,
        p: &cards::Pass,
    ) -> (Div, TextLayout) {
        let finder = self.finder.borrow();
        if finder.painting()
            && let Some(at) = self.place_of(n, 0)
        {
            shown.spans = combine_highlights(
                shown.spans,
                finder.highlights(at, shown.text.len(), Some(&shown.text)),
            )
            .collect();
        }
        drop(finder);
        shown.spans = self.selection_highlight(n, (0, offset), &shown.text, shown.spans);
        self.select_fragment(n, line, shown, (0, offset), None, p)
    }

    pub(super) fn select_fragment(
        &self,
        n: &SNode,
        line: Div,
        shown: Shown,
        (piece, offset): (usize, usize),
        pending: Option<(u64, explorer::Place)>,
        p: &cards::Pass,
    ) -> (Div, TextLayout) {
        let Shown {
            text, spans, links, ..
        } = shown;
        let text: SharedString = text.into();
        let len = text.len();
        let styled = StyledText::new(text.clone()).with_highlights(spans);
        let layout = styled.layout().clone();
        // A single visible tool can contain a whole file. Bound the amount
        // of source text whose glyphs stay hot until the next visit or sweep.
        let bytes = self.layout_bytes.get() + len;
        if bytes <= 32 * 1024 && len != 0 {
            self.layouts.borrow_mut().push(layout.clone());
            self.layout_bytes.set(bytes);
        }
        let Some(uid) = p.uid else {
            return (line.child(styled), layout);
        };
        let deck = p.deck;
        let first_hit = Rc::new(layout.clone());
        let click = layout.clone();
        let first = deck.clone();
        let open = deck.clone();
        let start: SharedString = n.id.clone().into();
        let hits = self.selection_hits.clone();
        let hit_layout = first_hit.clone();
        let hit_node = start.clone();
        let reset = self.snap.resets;
        let hitbox = canvas(
            |_, _, _| (),
            move |_, (), w, _| {
                let bounds = hit_layout.bounds().intersect(&w.content_mask().bounds);
                if len != 0 && bounds.size.height > px(0.) && bounds.size.width > px(0.) {
                    hits.borrow_mut().push(Hit {
                        node: hit_node,
                        layout: Rc::downgrade(&hit_layout),
                        piece,
                        offset,
                        bounds,
                    });
                }
            },
        )
        .absolute()
        .inset_0();
        // A child text cursor wins over its clickable tile's cursor in GPUI.
        let line = line
            .relative()
            .when(!p.in_action, |line| line.cursor(CursorStyle::IBeam))
            .child(styled)
            .child(hitbox)
            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                let pos = first_hit
                    .index_for_position(ev.position)
                    .unwrap_or_else(|i| i);
                first.update(cx, |d, cx| {
                    if d.desktop.active() != Some(uid)
                        || d.was_modal
                        || d.questions.open
                        || d.live.snap.resets != reset
                        || d.live
                            .snap
                            .get(start.as_ref())
                            .and_then(|n| d.live.visible_row(n))
                            .is_none()
                    {
                        return;
                    }
                    d.workspace_focus.focus(window, cx);
                    d.request_focus = false;
                    window.prevent_default();
                    let mark = |index| Mark {
                        node: start.to_string(),
                        piece,
                        index: index + offset,
                    };
                    if ev.modifiers.shift
                        && let Some(s) = &mut d.live.selection
                    {
                        s.1 = mark(pos);
                        d.live.dragging = true;
                        d.live.drag_origin = None;
                        if let Some(state) = &d.live.state {
                            state.pause_following_tail();
                        }
                    } else {
                        let range = click_range(&text, pos, ev.click_count);
                        d.live.selection = Some(Selection(mark(range.start), mark(range.end)));
                        d.live.dragging = ev.click_count == 1;
                        d.live.drag_origin = d.live.dragging.then_some(ev.position);
                    }
                    cx.notify();
                });
            });
        let line = if links.is_empty() {
            line
        } else {
            // A press that selected nothing is a click: open the link under it.
            let node = n.id.clone();
            let links = Rc::new(links);
            let line = rich_markdown::link_cursor(line, layout.clone(), links.clone());
            line.on_mouse_up(MouseButton::Left, move |ev, _, cx| {
                let Ok(pos) = click.index_for_position(ev.position) else {
                    return;
                };
                let Some((_, url)) = links.iter().find(|(r, _)| r.contains(&pos)) else {
                    return;
                };
                let d = open.read(cx);
                let sf = d.live.snap.sf.clone();
                let plain = d.desktop.active() == Some(uid)
                    && !d.was_modal
                    && d.live.drag_origin.is_some_and(|origin| {
                        (origin.x - ev.position.x).abs() < px(3.)
                            && (origin.y - ev.position.y).abs() < px(3.)
                    })
                    && d.live
                        .selection
                        .as_ref()
                        .is_some_and(|s| s.0.node == node && s.0 == s.1);
                if !plain {
                    return;
                }
                if rich_markdown::own_link(url) {
                    crate::links::open(url, cx);
                } else {
                    // An extension's own scheme: omp hands the click to it.
                    let event = chat_events::action_value(&sf, &node, "link", Some(url));
                    open.update(cx, |d, cx| {
                        d.desktop.chat_event(uid, event);
                        cx.notify();
                    });
                }
            })
        };
        let line = explorer::reveal_layout(line, None, pending, layout.clone(), deck.downgrade());
        (line, layout)
    }
}

impl Deck {
    /// Folds or unfolds the node `id` and tells omp.
    pub(super) fn chat_toggle(&mut self, uid: Option<u64>, id: &str, cx: &mut Context<Self>) {
        let Some(uid) = uid.filter(|&uid| self.desktop.active() == Some(uid)) else {
            return;
        };
        let Some(n) = self.live.snap.get(id) else {
            return;
        };
        let collapsed = self.live.collapsed(n);
        let Click::Toggle(event) =
            chat_events::resolve_click(&self.live.snap, n, "toggle", collapsed)
        else {
            return;
        };
        self.live.fold(id, !collapsed);
        self.desktop.chat_event(uid, event);
        cx.notify();
    }
    pub(super) fn chat_click(
        &mut self,
        uid: Option<u64>,
        id: &str,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(uid) = uid.filter(|&uid| self.desktop.active() == Some(uid)) else {
            return;
        };
        let Some(n) = self.live.snap.get(id).filter(|n| n.gen_ == generation) else {
            return;
        };
        if n.flag("disabled") || n.hidden() {
            return;
        }
        let Some(name) = n.click() else { return };
        // fleet.open can unfold a task in the source conversation. These rows
        // are reader shortcuts, never focus commands, even while the registry loads.
        if matches!(n.role(), "omp.job.tile" | "omp.wait.agent")
            && let Some(id) = name.strip_prefix("fleet.open=")
        {
            if let Some(path) = self
                .tabs
                .iter()
                .find(|t| t.uid == uid)
                .and_then(|t| t.path.as_deref())
                && let Some(agent) = self.desktop.inspector_agents(path).and_then(|v| {
                    v.agents().iter().find(|a| a.id == id).or_else(|| {
                        v.agents().iter().find(|a| {
                            a.id.chars()
                                .map(|c| if c == '.' { '>' } else { c })
                                .eq(id.chars())
                        })
                    })
                })
            {
                let id = agent.id.clone();
                self.desktop.inspect_agent(
                    uid,
                    path,
                    &id,
                    Some(desktop::fleet::PopupTab::Transcript),
                );
                cx.notify();
            } else {
                self.command(desktop::NativeAction::Agents, cx);
            }
            return;
        }
        use desktop::NativeAction;
        match name {
            "status.model" => return self.command(NativeAction::Models, cx),
            "status.cost" => return self.command(NativeAction::Usage, cx),
            "agents.open" => return self.command(NativeAction::Agents, cx),
            _ => {}
        }
        let collapsed = self.live.collapsed(n);
        match chat_events::resolve_click(&self.live.snap, n, name, collapsed) {
            Click::Toggle(event) => {
                self.live.fold(id, !collapsed);
                self.desktop.chat_event(uid, event);
            }
            Click::Copy => cx.write_to_clipboard(ClipboardItem::new_string(desktop::node_plain(n))),
            Click::Open => {
                if let Some(url) = n.str("href").or_else(|| n.str("text"))
                    && crate::links::opens(url)
                {
                    crate::links::open(url, cx);
                }
            }
            Click::Zoom => {
                self.live.zoom = n
                    .str("blob")
                    .and_then(|id| self.live.surface_image(&self.live.snap, id))
                    .map(Into::into)
            }
            Click::Send(event) => {
                self.desktop.chat_event(uid, event);
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::{Conversation, Mark, Selection, click_range};
    use deck_tsp::{
        mirror::Mirror,
        stream::{Verb, encode_message},
    };
    use serde_json::json;
    use std::time::Instant;

    pub(in crate::live) fn reader(ops: serde_json::Value) -> Conversation {
        let now = Instant::now();
        let mut mirror = Mirror::new();
        mirror.feed(
            &encode_message(
                Verb::Open,
                &[],
                br#"{"id":"s","mode":"inline","role":"omp.session"}"#,
            ),
            now,
        );
        let mut frame =
            json!({"sf":"s","s":1,"ops":[["add","main","s",null,{"id":"main","k":"col"}]]});
        frame["ops"]
            .as_array_mut()
            .unwrap()
            .extend(ops.as_array().unwrap().iter().cloned());
        mirror.feed(
            &encode_message(Verb::Frame, &[], &serde_json::to_vec(&frame).unwrap()),
            now,
        );
        let mut reader = Conversation::default();
        let doc = mirror.document();
        reader.snap.sync(doc, doc.revision(), 0);
        let main = reader.snap.region("main").unwrap();
        reader
            .rows
            .extend(reader.snap.kids(main).map(|n| (n.id.clone(), n.sub)));
        reader
    }

    /// Selects the first `picked` in what node `id` shows (a column of a split diff).
    pub(in crate::live) fn select(live: &mut Conversation, id: &str, piece: usize, picked: &str) {
        let n = live.snap.get(id).unwrap();
        let text = if n.kind == "diff" && live.split_diff(n) {
            live.diff_columns(n)[piece].shown.text.clone()
        } else {
            live.shown(n, None).text
        };
        let at = text.find(picked).unwrap();
        let mark = |index| Mark {
            node: id.to_owned(),
            piece,
            index,
        };
        live.selection = Some(Selection(mark(at), mark(at + picked.len())));
    }

    #[test]
    fn restoring_empty_remote_editor_with_staged_content_keeps_controls_visible() {
        for role in [
            "omp.composer.chip",
            "omp.editor.ask.hidden",
            "omp.editor.ask.approval",
            "omp.composer.mode",
        ] {
            let live = reader(json!([
                ["add","dock","s",null,{"id":"dock","k":"col","c":[
                    {"id":"composer","k":"col","p":{"role":"omp.editor"},"c":[
                        {"id":"mode","k":"row","p":{"role":role}},
                        {"id":"field","k":"editor","p":{"sendable":true,"text":""}}
                    ]}
                ]}]
            ]));
            assert_eq!(live.interactive(), role != "omp.composer.mode", "{role}");
        }
    }

    #[test]
    fn refolding_a_shell_result_keeps_the_preview_and_selection() {
        for (preview, want) in [(json!({"tail":1}), "last"), (json!({"lines":1}), "first")] {
            let mut live = reader(json!([
                ["add","run","main",null,{"id":"run","k":"tool","p":{"name":"bash","collapsible":true,"preview":preview},"c":[
                    {"id":"out","k":"ansi","p":{"text":"first\nsecond\nlast"}}
                ]}]
            ]));
            live.select_all();
            assert_eq!(
                live.selection_text().as_deref(),
                Some("first\nsecond\nlast")
            );
            live.fold("run", true);
            assert_eq!(live.selection_text().as_deref(), Some(want));
        }
    }

    #[test]
    fn bash_body_shares_head_and_tail_budgets_across_its_children() {
        // A semantic equivalent of the omp Bash gallery's two-line command and output.
        let command = "git status --short\n  && git log --oneline -5";
        let output = " M src/tools/bash.ts\n9f8e7d6 Add lifecycle states\n7a8b9c0 Cap previews";
        for (preview, folded) in [
            (
                json!({"lines":3}),
                format!("{command}\n M src/tools/bash.ts"),
            ),
            (
                json!({"tail":2}),
                "9f8e7d6 Add lifecycle states\n7a8b9c0 Cap previews".to_owned(),
            ),
        ] {
            let mut live = reader(json!([
                ["add","bash","main",null,{"id":"bash","k":"tool","p":{
                    "name":"bash","collapsible":true,"collapsed":true,"preview":preview,"command":command
                },"c":[{"id":"run","k":"col","p":{"role":"omp.run"},"c":[
                    {"id":"cmd","k":"shell"},
                    {"id":"out","k":"ansi","p":{"role":"omp.tool.bash.output","text":output}}
                ]}]}]
            ]));
            live.select_all();
            assert_eq!(live.selection_text().as_deref(), Some(folded.as_str()));
            live.fold("bash", false);
            assert_eq!(live.selection_text(), Some(format!("{command}\n{output}")));
            live.fold("bash", true);
            assert_eq!(live.selection_text().as_deref(), Some(folded.as_str()));
        }
    }

    #[test]
    fn folded_bash_omits_synthetic_command_only_when_output_exists() {
        for (output, folded, expanded) in [
            ("", "echo first", "echo first"),
            ("first", "first", "echo first\nfirst"),
        ] {
            let mut live = reader(json!([
                ["add","bash","main",null,{"id":"bash","k":"tool","p":{
                    "name":"bash","command":"echo first","collapsible":true,"collapsed":true,"preview":"children"
                },"c":[{"id":"cmd","k":"shell","p":{"preview":{"lines":6}}},
                       {"id":"out","k":"ansi","p":{"text":output,"preview":{"tail":10}}}]}]
            ]));
            live.select_all();
            assert_eq!(live.selection_text().as_deref(), Some(folded));
            live.fold("bash", false);
            assert_eq!(live.selection_text().as_deref(), Some(expanded));
        }
    }

    #[test]
    fn bash_children_keep_independent_command_head_and_ansi_tail() {
        let mut live = reader(json!([
            ["add","bash","main",null,{"id":"bash","k":"tool","p":{
                "name":"bash","collapsible":true,"collapsed":true,"preview":"children"
            },"c":[{"id":"run","k":"col","p":{"role":"omp.run"},"c":[
                {"id":"cmd","k":"code","p":{"role":"omp.tool.bash.command","lang":"bash",
                    "text":"printf first\nprintf second\nprintf hidden","preview":{"lines":2}}},
                {"id":"out","k":"ansi","p":{"role":"omp.tool.bash.output",
                    "text":"\u{1b}[31mdiscard\nαβ\nlast\u{1b}[0m","preview":{"tail":2}}}
            ]}]}]
        ]));
        live.select_all();
        assert_eq!(
            live.selection_text().as_deref(),
            Some("printf first\nprintf second\nαβ\nlast")
        );
        // Hit offsets are in the original decoded bytes even when the selected tail starts
        // after earlier output; it must not copy the original prefix or split a UTF-8 glyph.
        live.selection = Some(Selection(
            mark("out", "discard\nα".len()),
            mark("out", "discard\nαβ".len()),
        ));
        assert_eq!(live.selection_text().as_deref(), Some("β"));
        live.fold("bash", false);
        live.select_all();
        assert_eq!(
            live.selection_text().as_deref(),
            Some("printf first\nprintf second\nprintf hidden\ndiscard\nαβ\nlast")
        );
    }

    fn mark(node: &str, index: usize) -> Mark {
        Mark {
            node: node.into(),
            piece: 0,
            index,
        }
    }

    #[test]
    fn backward_copy_crosses_unmounted_blocks_but_omits_closed_tools() {
        let mut live = reader(json!([
            ["add","first","main",null,{"id":"first","k":"md","p":{"text":"**αβ** start"}}],
            ["add","closed","main",null,{"id":"closed","k":"tool","p":{"name":"bash","collapsible":true,"collapsed":true},"c":[
                {"id":"invisible","k":"ansi","p":{"lines":["DO NOT COPY"]}}
            ]}],
            ["add","middle","main",null,{"id":"middle","k":"table","p":{"cols":[{"id":"a"},{"id":"b"}],"rows":[{"cells":{"a":"🧪","b":"value"}}]}}],
            ["add","last","main",null,{"id":"last","k":"md","p":{"text":"[last](https://example.com) paragraph"}}]
        ]));
        live.selection = Some(Selection(mark("last", 4), mark("first", "α".len())));
        assert_eq!(
            live.selection_text().as_deref(),
            Some("β start\n\na\tb\n🧪\tvalue\n\nlast")
        );
    }

    #[test]
    fn prose_preview_copy_tracks_roles_and_the_visible_source() {
        let source = "worker finished (completed) in /work.\n\n**Done** with `α`.";
        let mut live = reader(json!([
            ["add","irc","main",null,{"id":"irc","k":"card","p":{"role":"omp.irc.incoming"},"c":[
                {"id":"message","k":"text","p":{"text":"**Incoming**"}}
            ]}],
            ["add","write","main",null,{"id":"write","k":"tool","p":{"name":"write","title":"IRC Worker","target":"agent://Worker"},"c":[
                {"id":"sent","k":"text","p":{"text":"**Sent** to `Worker`"}}
            ]}],
            ["add","doc","main",null,{"id":"doc","k":"tool","p":{"name":"read","target":"notes.md"},"c":[
                {"id":"file","k":"text","p":{"text":"# Guide\n\n**First step**"}}
            ]}],
            ["add","summary","main",null,{"id":"summary","k":"tool","p":{"name":"summarize","status":"done"},"c":[
                {"id":"summary-body","k":"text","p":{"text":"**Summary text**"}}
            ]}],
            ["add","read","main",null,{"id":"read","k":"tool","p":{"name":"read","target":"notes.md:1-2"},"c":[
                {"id":"range","k":"md","p":{"text":"**literal range**"}}
            ]}],
            ["add","wait","main",null,{"id":"wait","k":"tool","p":{"name":"ompdeck_wait_session","status":"done","collapsible":true,"preview":{"lines":1}},"c":[
                {"id":"reply","k":"ansi","p":{"text":source}}
            ]}],
            ["add","bash","main",null,{"id":"bash","k":"tool","p":{"name":"bash"},"c":[
                {"id":"literal","k":"text","p":{"text":"**literal command output**"}}
            ]}]
        ]));
        live.select_all();
        let copied = live.selection_text().unwrap();
        assert!(copied.contains("Incoming\n"));
        assert!(!copied.contains("**Incoming**"));
        assert!(copied.contains("Sent to Worker"));
        assert!(copied.contains("First step") && !copied.contains("**First step**"));
        assert!(copied.contains("**literal range**"));
        assert!(copied.contains("Summary text") && !copied.contains("**Summary text**"));
        assert!(copied.contains("Done with α."));
        assert!(copied.contains("**literal command output**"));

        live.markdown_choices("reply")
            .set(super::prose::RAW_VIEW, 1);
        assert!(live.selection_text().unwrap().contains(source));
        live.fold("wait", true);
        let copied = live.selection_text().unwrap();
        assert!(copied.contains("worker finished (completed) in /work."));
        assert!(!copied.contains("with"));
    }

    #[test]
    fn copy_tracks_nested_tab_disclosures_and_idle_recaps() {
        let source = ":::tabs\n:::tab α\nfirst body\n:::\n:::tab β\n:::details More\nhidden β\n:::\n:::\n:::";
        let mut live = reader(json!([
            ["add","answer","main",null,{"id":"answer","k":"md","p":{"text":source}}],
            ["add","later","main",null,{"id":"later","k":"row","p":{"role":"omp.recap"},"c":[
                {"id":"summary","k":"text","p":{"text":"away summary"}}
            ]}]
        ]));
        live.select_all();
        let copied = live.selection_text().unwrap();
        assert!(copied.contains("first body") && copied.contains("away summary"));
        assert!(!copied.contains("hidden β") && !copied.contains(":::"));
        live.folded_recaps.insert("later".into());
        let doc = super::rich_markdown::Markdown::new(source);
        let choices = live.markdown_choices("answer");
        let target = doc.text.find("hidden β").unwrap();
        assert!(doc.reveal(&choices, target));
        assert!(!doc.reveal(&choices, target));
        let copied = live.selection_text().unwrap();
        assert!(copied.contains("hidden β"));
        assert!(!copied.contains("away summary") && !copied.contains("first body"));
    }

    #[test]
    fn edit_copy_uses_one_compact_budget_for_all_files_then_restores_full_diffs() {
        let mut live = reader(json!([
            ["add","edit","main",null,{"id":"edit","k":"tool","p":{
                "name":"edit","collapsible":true,"collapsed":true,"preview":{"lines":3}
            },"c":[
                {"id":"one","k":"diff","p":{"text":"-old\n+new"}},
                {"id":"two","k":"diff","p":{"hunks":[{"oldStart":12,"newStart":13,"lines":["-before","+after"]}]}}
            ]}]
        ]));
        live.select_all();
        assert_eq!(
            live.selection_text().as_deref(),
            Some("-old\n+new\n-before")
        );
        live.fold("edit", false);
        assert_eq!(
            live.selection_text().as_deref(),
            Some("-old\n+new\n-before\n+after")
        );
        live.fold("edit", true);
        assert_eq!(
            live.selection_text().as_deref(),
            Some("-old\n+new\n-before")
        );
    }

    #[test]
    fn eval_shows_input_head_and_followed_output_tail_independently() {
        let mut live = reader(json!([
            ["add","eval","main",null,{"id":"eval","k":"tool","p":{
                "name":"eval","collapsible":true,"collapsed":true,"preview":"children"
            },"c":[{"id":"run","k":"col","p":{"role":"omp.run"},"c":[
                {"id":"input","k":"code","p":{"preview":{"lines":2},"text":"first\nsecond\nthird"}},
                {"id":"output","k":"ansi","p":{"follow":true,"preview":{"lines":2},"text":"one\ntwo\nthree\nfour"}}
            ]}]}]
        ]));
        live.select_all();
        assert_eq!(
            live.selection_text().as_deref(),
            Some("first\nsecond\nthree\nfour")
        );
        live.expanded_blocks.insert("input".into());
        assert_eq!(
            live.selection_text().as_deref(),
            Some("first\nsecond\nthird\nthree\nfour")
        );
        live.expanded_blocks.clear();
        live.fold("eval", false);
        assert_eq!(
            live.selection_text().as_deref(),
            Some("first\nsecond\nthird\none\ntwo\nthree\nfour")
        );
        live.fold("eval", true);
        assert_eq!(
            live.selection_text().as_deref(),
            Some("first\nsecond\nthree\nfour")
        );
    }

    #[test]
    fn eval_json_between_prints_expands_without_unfolding_the_terminal() {
        let mut live = reader(json!([
            ["add","eval","main",null,{"id":"eval","k":"tool","p":{
                "name":"eval","collapsible":true,"collapsed":true,"preview":"children"
            },"c":[{"id":"run","k":"col","p":{"role":"omp.run"},"c":[
                {"id":"input","k":"code","p":{"preview":{"lines":6},"text":"print(data)"}},
                {"id":"small","k":"json","p":{"value":["austin","seattle"]}},
                {"id":"data","k":"json","p":{"value":["hidden value", "x".repeat(96)]}},
                {"id":"out","k":"ansi","p":{"follow":true,"preview":{"lines":1},"text":"early\nlate"}}
            ]}]}]
        ]));
        live.select_all();
        assert_eq!(
            live.selection_text().as_deref(),
            Some("print(data)\n[\"austin\",\"seattle\"]\nlate")
        );
        live.expanded_blocks.insert("data".into());
        let selected = live.selection_text().unwrap();
        assert!(selected.contains("hidden value") && !selected.contains("early"));
        live.expanded_blocks.clear();
        live.fold("eval", false);
        let selected = live.selection_text().unwrap();
        assert!(selected.contains("hidden value") && selected.contains("early\nlate"));
        live.fold("eval", true);
        assert_eq!(
            live.selection_text().as_deref(),
            Some("print(data)\n[\"austin\",\"seattle\"]\nlate")
        );
    }

    #[test]
    fn short_eval_keeps_its_output_and_has_no_empty_disclosure() {
        let mut live = reader(json!([
            ["add","eval","main",null,{"id":"eval","k":"tool","p":{
                "name":"eval","collapsible":true,"collapsed":true,"preview":"children"
            },"c":[{"id":"result","k":"ansi","p":{"preview":{"lines":2},"text":"one\ntwo"}}]}]
        ]));
        let tool = live.snap.get("eval").unwrap();
        assert!(!live.hides_more(tool, super::Preview::Children));
        live.fold("eval", true);
        live.select_all();
        assert_eq!(live.selection_text().as_deref(), Some("one\ntwo"));
    }

    #[test]
    fn multiple_clicks_select_a_unicode_word_or_a_logical_line() {
        let text = "prefix\nnaïve_tag 🧪 end\nsuffix";
        let byte = text.find('ï').unwrap();
        assert_eq!(&text[click_range(text, byte, 2)], "naïve_tag");
        assert_eq!(&text[click_range(text, byte, 3)], "naïve_tag 🧪 end");
    }
}
