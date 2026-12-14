use super::{
    text::{Preview, Shown, edit_tool, preview_of},
    *,
};
use desktop::chat_events::{self, Click};
use std::ops::Range;

// Ordinals change during streaming. Persist ids, and resolve document order against this pass.
struct Mark {
    node: String,
    index: usize,
}
pub(super) struct Selection(Mark, Mark);
impl Selection {
    fn bounds(&self, snap: &Snap) -> Option<[(u32, usize); 2]> {
        let mut ends = [
            (snap.get(&self.0.node)?.ord, self.0.index),
            (snap.get(&self.1.node)?.ord, self.1.index),
        ];
        ends.sort_unstable();
        Some(ends)
    }
    fn range(&self, snap: &Snap, node: &SNode, text: &str) -> Option<Range<usize>> {
        let [(a, x), (b, y)] = self.bounds(snap)?;
        if !(a..=b).contains(&node.ord) {
            return None;
        }
        let left = if a == node.ord {
            text.floor_char_boundary(x)
        } else {
            0
        };
        let right = if b == node.ord {
            text.floor_char_boundary(y)
        } else {
            text.len()
        };
        (left < right).then_some(left..right)
    }
}
impl Conversation {
    pub(crate) fn drag_selection(&mut self, w: &Window) {
        if !self.dragging {
            return;
        }
        let Some(state) = &self.state else { return };
        let bounds = state.viewport_bounds();
        let y = w.mouse_position().y;
        let down = y >= bounds.bottom();
        if !down && y >= bounds.top() {
            return;
        }
        let old = state.logical_scroll_top();
        // The bottom-aligned tail anchor can point *past* the last item.
        // Scroll from the viewport offset, not that end-of-document marker.
        let offset = state.scroll_px_offset_for_scrollbar();
        state
            .set_offset_from_scrollbar(point(px(0.), offset.y + px(if down { -24. } else { 24. })));
        let top = state.logical_scroll_top();
        if old != top {
            w.request_animation_frame();
        }
        let mut ix = top.item_ix.min(self.rows.len().saturating_sub(1));
        if down {
            while ix + 1 < self.rows.len()
                && state
                    .bounds_for_item(ix + 1)
                    .is_some_and(|b| b.top() < bounds.bottom())
            {
                ix += 1;
            }
        }
        let Some(n) = self.rows.get(ix).and_then(|(id, _)| self.snap.get(id)) else {
            return;
        };
        let mut stack = vec![n];
        while let Some(node) = stack.pop() {
            if !self.visible(node) {
                continue;
            }
            let structured = matches!(node.kind.as_str(), "diff" | "json" | "item");
            if structured || !node.text().is_empty() || !node.arr("spans").is_empty() {
                let len = (structured || down).then(|| self.shown(node, None).text.len());
                if len != Some(0) {
                    let index = if down { len.unwrap_or(0) } else { 0 };
                    if let Some(sel) = &mut self.selection {
                        sel.1 = Mark {
                            node: node.id.clone(),
                            index,
                        };
                    }
                    return;
                }
            }
            let from = stack.len();
            stack.extend(self.snap.kids(node));
            if !down {
                stack[from..].reverse();
            }
        }
    }
    pub(crate) fn clear_selection(&mut self) -> bool {
        self.selection.take().is_some()
    }
    pub(crate) fn end_drag(&mut self) {
        self.dragging = false;
    }
    /// Whether the text of `n` is on screen: not hidden, not chrome the chat draws itself, and
    /// not inside a fold that is closed.
    fn visible(&self, n: &SNode) -> bool {
        let Some(main) = self.snap.region("main") else {
            return false;
        };
        let mut node = n;
        loop {
            if node.hidden()
                || self.replaced_ask.borrow().as_deref() == Some(node.id.as_str())
                || matches!(
                    node.kind.as_str(),
                    "button"
                        | "spacer"
                        | "icon"
                        | "shell"
                        | "badge"
                        | "elapsed"
                        | "editor"
                        | "input"
                )
                || node.role() == "omp.run.foot"
                || node.role() == "omp.turn.usage"
                || node.role_under("omp.user.tools")
            {
                return false;
            }
            let Some(parent) = self.snap.parent_of(&node.id) else {
                return false;
            };
            if parent.id == main.id {
                return true;
            }
            if self.hides(parent, node) {
                return false;
            }
            node = parent;
        }
    }
    pub(super) fn tool_body_hidden(&self, n: &SNode) -> bool {
        if !n.flag("collapsible") {
            return false;
        }
        let preview = preview_of(n.get("preview"));
        if self.folds.get(&n.id).is_some_and(|v| v.0) {
            // A long edit goes back to its compact diff after expanding, not a blank card.
            return !(edit_tool(n) && preview != Preview::None && self.hides_more(n, preview));
        }
        preview == Preview::None && self.collapsed(n)
    }
    /// Whether the fold `a` keeps `child` out of sight.
    pub(super) fn hides(&self, a: &SNode, child: &SNode) -> bool {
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
    pub(super) fn has_selection(&self) -> bool {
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
                    index: 0,
                },
                Mark {
                    node: last.id.clone(),
                    index: usize::MAX,
                },
            ));
        }
    }

    pub(crate) fn copy(&self, cx: &mut App) -> bool {
        let Some(sel) = &self.selection else {
            return false;
        };
        let Some([(a, _), (b, _)]) = sel.bounds(&self.snap) else {
            return false;
        };
        let mut out = String::new();
        for ord in a..=b {
            let Some(n) = self.snap.id_at(ord).and_then(|id| self.snap.get(id)) else {
                continue;
            };
            if !self.visible(n) {
                continue;
            }
            let text = self.shown(n, None).text;
            if let Some(range) = sel.range(&self.snap, n, &text) {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(&text[range]);
            }
        }
        if out.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(out));
        true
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
        if let Some(r) = self
            .selection
            .as_ref()
            .and_then(|s| s.range(&self.snap, n, text))
        {
            spans = combine_highlights(
                spans,
                [(
                    r,
                    HighlightStyle {
                        background_color: Some(rgba(0x539cff70).into()),
                        ..Default::default()
                    },
                )],
            )
            .collect();
        }
        (spans, part.and_then(|at| finder.pending(at)))
    }

    pub(super) fn semantic_markdown(&self, n: &SNode, line: Div, p: &cards::Pass) -> Div {
        let mut markdown = rich_markdown::Markdown::new(n.text());
        let (spans, pending) = self.decorate(n, &markdown.text, markdown.spans);
        markdown.spans = spans;
        line.child(markdown.render(n.ord, |line, text, spans, links, range| {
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
                range.start,
                pending,
                p,
            )
            .0
        }))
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
        self.select_fragment(n, line, shown, 0, pending, p)
    }

    fn select_fragment(
        &self,
        n: &SNode,
        line: Div,
        shown: Shown,
        offset: usize,
        pending: Option<(u64, explorer::Place)>,
        p: &cards::Pass,
    ) -> (Div, TextLayout) {
        let Shown {
            text, spans, links, ..
        } = shown;
        let len = text.len();
        let styled = StyledText::new(text).with_highlights(spans);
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
        let first_hit = layout.clone();
        let hit = layout.clone();
        let click = layout.clone();
        let first = deck.clone();
        let last = deck.clone();
        let open = deck.clone();
        let start = n.id.clone();
        let end = n.id.clone();
        let line = line
            .cursor(CursorStyle::IBeam)
            .child(styled)
            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                let pos = first_hit
                    .index_for_position(ev.position)
                    .unwrap_or_else(|i| i)
                    + offset;
                first.update(cx, |d, cx| {
                    if d.desktop.active() != Some(uid) || d.was_modal || d.questions.open {
                        return;
                    }
                    d.workspace_focus.focus(window, cx);
                    window.prevent_default();
                    d.live.dragging = true;
                    let mark = |index| Mark {
                        node: start.clone(),
                        index,
                    };
                    if ev.modifiers.shift
                        && let Some(s) = &mut d.live.selection
                    {
                        s.1 = mark(pos);
                    } else if ev.click_count >= 2 {
                        d.live.selection = Some(Selection(mark(offset), mark(offset + len)));
                    } else {
                        d.live.selection = Some(Selection(mark(pos), mark(pos)));
                    }
                    cx.notify();
                });
            })
            .on_mouse_move(move |ev, _, cx| {
                if ev.pressed_button != Some(MouseButton::Left) {
                    return;
                }
                let index = hit.index_for_position(ev.position).unwrap_or_else(|i| i) + offset;
                last.update(cx, |d, cx| {
                    if d.desktop.active() == Some(uid)
                        && d.live.dragging
                        && let Some(s) = &mut d.live.selection
                        && (s.1.index != index || s.1.node != end)
                    {
                        s.1 = Mark {
                            node: end.clone(),
                            index,
                        };
                        cx.notify();
                    }
                });
            });
        let line = if links.is_empty() {
            line
        } else {
            // A press that selected nothing is a click: open the link under it.
            let node = n.id.clone();
            line.on_mouse_up(MouseButton::Left, move |ev, _, cx| {
                let Ok(pos) = click.index_for_position(ev.position) else {
                    return;
                };
                let Some((_, url)) = links.iter().find(|(r, _)| r.contains(&pos)) else {
                    return;
                };
                if !rich_markdown::web_link(url) {
                    return;
                }
                let d = open.read(cx);
                let plain = d.desktop.active() == Some(uid)
                    && !d.was_modal
                    && d.live.selection.as_ref().is_some_and(|s| {
                        s.0.node == node && s.1.node == node && s.0.index == s.1.index
                    });
                if plain {
                    cx.open_url(url);
                }
            })
        };
        let line = explorer::reveal_layout(line, None, pending, layout.clone(), deck.downgrade());
        (line, layout)
    }
}
impl Deck {
    /// Folds or unfolds the node `id` and tells omp, like the egui chat does.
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
                    && (url.starts_with("https://") || url.starts_with("http://"))
                {
                    cx.open_url(url);
                }
            }
            Click::Zoom => {
                self.live.zoom = n
                    .str("blob")
                    .and_then(|id| self.live.surface_image(&self.live.snap, id))
            }
            Click::Send(event) => self.desktop.chat_event(uid, event),
        }
        cx.notify();
    }
}
