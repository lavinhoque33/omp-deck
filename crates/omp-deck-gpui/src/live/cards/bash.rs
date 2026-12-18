//! Bash's numeric preview is a window on the whole body, not a quota for each child.
//! `children` leaves that window open and lets individual command/output previews fold instead.
use super::*;
use std::ops::Range;

const PITCH: f32 = 17.;
const GAP: f32 = 3.;
const CONTROL: f32 = 19.;
const PROMPT: f32 = 15.;

pub(super) fn is_bash(n: &SNode) -> bool {
    matches!(n.str("name"), Some("bash" | "shell" | "cmd")) || n.role() == "omp.tool.bash"
}

pub(in crate::live) fn bash_fold(n: &SNode) -> bool {
    is_bash(n) && preview_of(n.get("preview")) != Preview::None
}

fn line_block(n: &SNode) -> bool {
    matches!(
        n.kind.as_str(),
        "shell" | "code" | "pre" | "ansi" | "rows" | "text"
    )
}

// Transparent TSP run containers don't get a second box. Leave semantic widgets, nested
// tools, and interactive nodes to the ordinary renderer rather than flattening away actions.
fn body_lines<'a>(snap: &'a Snap, node: &'a SNode, out: &mut Vec<&'a SNode>) -> bool {
    snap.kids(node).filter(|n| !blank(snap, n)).all(|n| {
        if n.click().is_some() || collapsible(n) || menu::has_menu(n) {
            return false;
        }
        if line_block(n) && n.children.is_empty() {
            out.push(n);
            true
        } else {
            n.kind == "col"
                && n.text().is_empty()
                && n.arr("spans").is_empty()
                && body_lines(snap, n, out)
        }
    })
}

fn quota(preview: Preview) -> Option<Clamp> {
    match preview {
        Preview::Lines(n) => Some(Clamp::Head(n.max(1))),
        Preview::Tail(n) => Some(Clamp::Tail(n.max(1))),
        _ => None,
    }
}

// In omp's children preview the synthetic shell node repeats the tool's command.
// Classic shows only the result here. Keep the command when no output arrived.
fn result_preview(live: &Conversation, tool: &SNode) -> bool {
    is_bash(tool)
        && preview_of(tool.get("preview")) == Preview::Children
        && live.has_shell(tool)
        && live
            .snap
            .find(tool, &|child| {
                !child.hidden()
                    && matches!(child.kind.as_str(), "ansi" | "rows" | "pre" | "text")
                    && (!child.text().trim().is_empty()
                        || !child.arr("lines").is_empty()
                        || !child.arr("spans").is_empty())
                    && child.role() != "omp.run.foot"
            })
            .is_some()
}

pub(super) fn command(live: &Conversation, n: &SNode, p: &Pass) -> Option<AnyElement> {
    if let Some(tool) = live.tool_of(n)
        && live.collapsed(tool)
        && result_preview(live, tool)
    {
        return None;
    }
    child(live, n, p).or_else(|| live.command_block(n, p))
}

fn child_quota(n: &SNode) -> Option<Clamp> {
    line_block(n)
        .then(|| preview_clamp(Preview::Children, n))
        .flatten()
}

fn bash_plain<'a>(live: &'a Conversation, n: &'a SNode) -> std::borrow::Cow<'a, str> {
    if n.kind == "shell" {
        live.command_text(n).unwrap_or_default().into()
    } else {
        full_text(n)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Fragment {
    bytes: Range<usize>,
    rows: usize,
}

#[derive(Default)]
pub(in crate::live) struct BashWindows {
    // A row can unmount during a drag. Remember its painted byte windows, not its text/layout.
    // Only selection needs an exact source and viewport match. The header uses the last
    // measured cut until paint, so a token doesn't flash a chevron and shift the title.
    windows: HashMap<String, CachedWindow>,
}

struct CachedWindow {
    stamp: u64,
    viewport: Pixels,
    bytes: Option<Range<usize>>,
    cut: bool,
}

impl BashWindows {
    /// Request a header refresh only when the measured disclosure changes.
    fn remember(&mut self, id: &str, value: CachedWindow) -> bool {
        if let Some(existing) = self.windows.get_mut(id) {
            let changed = existing.cut != value.cut;
            *existing = value;
            changed
        } else {
            if self.windows.len() >= 4096 {
                self.windows.clear();
            }
            let changed = value.cut;
            self.windows.insert(id.to_owned(), value);
            changed
        }
    }
}

/// The UTF-8 starting offsets of painted rows, from GPUI's real glyph wrap boundaries.
fn row_starts(block: &Block, width: Option<Pixels>, window: &mut Window) -> Vec<usize> {
    let text = &block.text;
    if let Some(width) = width.filter(|_| !block.nowrap) {
        let width = (width - px(if block.shell { PROMPT } else { 0. })).max(px(1.));
        let mut style = window.text_style();
        style.font_family = output_family().into();
        let mut runs = Vec::new();
        let mut offset = 0;
        for (range, highlight) in &block.spans {
            if range.start > offset {
                runs.push(style.to_run(range.start - offset));
            }
            let start = offset.max(range.start);
            if start < range.end {
                runs.push(
                    style
                        .clone()
                        .highlight(*highlight)
                        .to_run(range.end - start),
                );
                offset = range.end;
            }
        }
        if offset < text.len() {
            runs.push(style.to_run(text.len() - offset));
        }
        if let Ok(lines) =
            window
                .text_system()
                .shape_text(text.clone(), px(MONO_SIZE), &runs, Some(width), None)
        {
            let mut starts = Vec::with_capacity(lines.len());
            let mut start = 0;
            for line in lines {
                starts.push(start);
                let from = starts.len();
                for boundary in &line.wrap_boundaries {
                    let glyph =
                        &line.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix];
                    starts.push(start + glyph.index);
                }
                // Glyph order can differ from source order (bidi text).
                starts[from..].sort_unstable();
                start += line.len() + 1;
            }
            starts.dedup();
            return starts;
        }
    }
    logical_starts(text).collect()
}

fn logical_starts(text: &str) -> impl Iterator<Item = usize> + '_ {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .filter(|_| !text.is_empty())
}

fn fragment(text: &str, starts: &[usize], rows: Range<usize>) -> Option<Fragment> {
    if rows.is_empty() {
        return None;
    }
    let start = starts[rows.start];
    let end = starts.get(rows.end).copied().unwrap_or(text.len());
    // At a hard newline, don't add a phantom blank row to the displayed fragment.
    let end = end
        - usize::from(
            rows.end < starts.len() && end > start && text.as_bytes().get(end - 1) == Some(&b'\n'),
        );
    Some(Fragment {
        bytes: start..end,
        rows: rows.len(),
    })
}

fn kept(total: usize, clamp: Clamp) -> Range<usize> {
    match clamp {
        Clamp::Head(rows) => 0..rows.min(total),
        Clamp::Tail(rows) => total.saturating_sub(rows)..total,
    }
}

fn intersect(range: &Range<usize>, offset: usize, len: usize) -> Range<usize> {
    range.start.saturating_sub(offset).min(len)..range.end.saturating_sub(offset).min(len)
}

struct Block {
    id: String,
    shell: bool,
    nowrap: bool,
    tone: Option<Rgba>,
    text: SharedString,
    spans: Highlights,
    links: Links,
}

impl Block {
    fn new(live: &Conversation, n: &SNode, p: &Pass) -> Option<Self> {
        let shell = n.kind == "shell";
        let shown = if shell {
            Shown {
                text: live.command_text(n)?.to_owned(),
                spans: Vec::new(),
                links: Vec::new(),
                hidden: 0,
            }
        } else {
            live.shown_with_clamp(n, Some((p.deck, p.cx)), None)
        };
        if shown.text.is_empty() {
            return None;
        }
        Some(Self {
            id: n.id.clone(),
            shell,
            nowrap: n.get("wrap") == Some(&Value::Bool(false)),
            tone: match n.tone() {
                Some("danger" | "error") => Some(rgb(DANGER)),
                Some("success") => Some(rgb(TEAL)),
                Some("warning") => Some(rgb(GOLD)),
                Some("muted" | "dim") => Some(rgb(MUTED)),
                _ => None,
            },
            text: shown.text.into(),
            spans: shown.spans,
            links: shown.links,
        })
    }

    fn slice(&self, bytes: &Range<usize>) -> Shown {
        let inner = |r: &Range<usize>| {
            let start = r.start.max(bytes.start);
            let end = r.end.min(bytes.end);
            (start < end).then(|| start - bytes.start..end - bytes.start)
        };
        Shown {
            text: self.text[bytes.clone()].to_owned(),
            spans: self
                .spans
                .iter()
                .filter_map(|(r, style)| Some((inner(r)?, *style)))
                .collect(),
            links: self
                .links
                .iter()
                .filter_map(|(r, link)| Some((inner(r)?, link.clone())))
                .collect(),
            hidden: 0,
        }
    }
}

type Measured = Rc<RefCell<Option<(Option<Pixels>, Plan)>>>;

struct Plan {
    parts: Vec<Option<Fragment>>,
    hidden: usize,
}

impl Plan {
    fn height(&self) -> Pixels {
        let mut h = px(0.);
        let mut count: usize = 0;
        for part in self.parts.iter().flatten() {
            h += px(PITCH) * part.rows;
            count += 1;
        }
        h += px(GAP) * count.saturating_sub(1);
        if self.hidden != 0 {
            h += px(CONTROL);
        }
        h
    }
}

fn plan(blocks: &[Block], clamp: Clamp, width: Option<Pixels>, window: &mut Window) -> Plan {
    let starts = blocks
        .iter()
        .map(|block| row_starts(block, width, window))
        .collect::<Vec<_>>();
    let total = starts.iter().map(Vec::len).sum();
    let keep = kept(total, clamp);
    let mut offset = 0;
    let parts = blocks
        .iter()
        .zip(starts)
        .map(|(block, starts)| {
            let rows = intersect(&keep, offset, starts.len());
            offset += starts.len();
            fragment(&block.text, &starts, rows)
        })
        .collect();
    Plan {
        parts,
        hidden: total - keep.len(),
    }
}

struct Body {
    deck: Entity<Deck>,
    uid: Option<u64>,
    reset: u64,
    owner: String,
    ord: u32,
    subtree: u64,
    local: bool,
    in_action: bool,
    clamp: Clamp,
    blocks: Rc<[Block]>,
}

struct Painted {
    body: AnyElement,
    plan: Plan,
    stamp: u64,
}

impl Body {
    fn live<'a>(&self, cx: &'a App) -> Option<&'a Conversation> {
        let d = self.deck.read(cx);
        let live = match self.uid {
            Some(uid) if d.desktop.active() != Some(uid) => d.panes.others.get(&uid)?,
            _ => &d.live,
        };
        (live.snap.resets == self.reset).then_some(live)
    }
}

impl Element for Body {
    type RequestLayoutState = Measured;
    type PrepaintState = Option<Painted>;

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let blocks = self.blocks.clone();
        let computed = Self::RequestLayoutState::default();
        let last = computed.clone();
        let clamp = self.clamp;
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.min_size.width = px(0.).into();
        let id = window.request_measured_layout(style, move |known, available, window, _| {
            let width = known.width.or(match available.width {
                AvailableSpace::Definite(w) => Some(w),
                _ => None,
            });
            let mut last = last.borrow_mut();
            if last.as_ref().is_none_or(|(previous, _)| *previous != width) {
                *last = Some((width, plan(&blocks, clamp, width, window)));
            }
            let (_, plan) = last.as_ref().unwrap();
            size(
                width.unwrap_or(px(0.)),
                known.height.unwrap_or(plan.height()),
            )
        });
        (id, computed)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        computed: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let (_, plan) = computed
            .borrow_mut()
            .take()
            .filter(|(width, _)| *width == Some(bounds.size.width))
            .unwrap_or_else(|| {
                (
                    Some(bounds.size.width),
                    plan(&self.blocks, self.clamp, Some(bounds.size.width), window),
                )
            });
        let live = self.live(cx)?;
        let owner = live
            .snap
            .get(&self.owner)
            .filter(|n| n.sub == self.subtree)?;
        let tool = if self.local {
            live.tool_of(owner)?
        } else {
            owner
        };
        let stamp = tool.sub;
        let p = Pass {
            deck: &self.deck,
            cx,
            uid: self.uid,
            in_action: self.in_action,
        };
        let tail = matches!(self.clamp, Clamp::Tail(_));
        let button = (plan.hidden != 0).then(|| {
            let direction = if tail { "earlier" } else { "more" };
            let suffix = if plan.hidden == 1 { "" } else { "s" };
            let button = block_control(self.ord)
                .h(px(CONTROL))
                .line_height(px(16.))
                .py_0()
                .px_1()
                .child(format!("{} {direction} line{suffix}", plan.hidden));
            if self.local && owner.kind != "shell" {
                button
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(local_control(&p, &live.snap, owner, |d, _, id, cx| {
                        d.live.clear_selection();
                        toggle_expanded(d, id, cx);
                    }))
            } else {
                button.on_navigate(toggler(&p, &tool.id))
            }
        });
        let mut children = column().w_full().gap(px(GAP));
        for (block, part) in self.blocks.iter().zip(&plan.parts) {
            let Some(part) = part else { continue };
            let n = live.snap.get(&block.id)?;
            let mut line = div()
                .flex_1()
                .min_w_0()
                .font_family(output_family())
                .text_size(px(MONO_SIZE))
                .line_height(px(PITCH));
            if let Some(tone) = block.tone {
                line = line.text_color(tone);
            }
            let shown = block.slice(&part.bytes);
            let (line, _) = live.select_bash_window(n, line, shown, part.bytes.start, &p);
            let line = if block.nowrap {
                div()
                    .id(("bash-preview-scroll", n.ord as usize))
                    .flex_1()
                    .min_w_0()
                    .map(crate::scrollbar::horizontal)
                    .child(line.whitespace_nowrap())
                    .into_any_element()
            } else {
                line.whitespace_normal().into_any_element()
            };
            children = children.child(
                row()
                    .items_start()
                    .w_full()
                    .h(px(PITCH) * part.rows)
                    .overflow_hidden()
                    .when(block.shell, |r| {
                        r.child(
                            div()
                                .flex_none()
                                .w(px(PROMPT))
                                .text_color(tint(TEAL))
                                .child("$"),
                        )
                    })
                    .child(line),
            );
        }
        let mut body = column()
            .w_full()
            .h(bounds.size.height)
            .overflow_hidden()
            .map(|col| {
                if tail {
                    col.children(button).child(children)
                } else {
                    col.child(children).children(button)
                }
            })
            .into_any_element();
        body.prepaint_as_root(
            bounds.origin,
            size(
                AvailableSpace::Definite(bounds.size.width),
                AvailableSpace::MinContent,
            ),
            window,
            cx,
        );
        Some(Painted { body, plan, stamp })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        painted: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(Painted { body, plan, stamp }) = painted {
            // ListState is mutably borrowed by List::prepaint while it lays out items.
            // Only read its finalized width here, after that borrow has ended.
            let mut refresh = false;
            if let Some(live) = self.live(cx) {
                let viewport = live
                    .state
                    .as_ref()
                    .map_or(px(0.), |state| state.viewport_bounds().size.width);
                let mut cache = live.bash_windows.borrow_mut();
                for (block, part) in self.blocks.iter().zip(&plan.parts) {
                    refresh |= cache.remember(
                        &block.id,
                        CachedWindow {
                            stamp: *stamp,
                            viewport,
                            bytes: part.as_ref().map(|part| part.bytes.clone()),
                            cut: plan.hidden != 0,
                        },
                    );
                }
            }
            body.paint(window, cx);
            if refresh {
                let deck = self.deck.downgrade();
                cx.defer(move |cx| {
                    let _ = deck.update(cx, |_, cx| cx.notify());
                });
            }
        }
    }
}

fn render<'a>(
    live: &Conversation,
    nodes: impl IntoIterator<Item = &'a SNode>,
    owner: &SNode,
    p: &Pass,
    clamp: Clamp,
    local: bool,
) -> Option<AnyElement> {
    let blocks: Rc<[_]> = nodes
        .into_iter()
        .filter_map(|n| Block::new(live, n, p))
        .collect();
    (!blocks.is_empty()).then(|| {
        Body {
            deck: p.deck.clone(),
            uid: p.uid,
            reset: live.snap.resets,
            owner: owner.id.clone(),
            ord: owner.ord,
            subtree: owner.sub,
            local,
            in_action: p.in_action,
            clamp,
            blocks,
        }
        .into_any_element()
    })
}

pub(super) fn body(live: &Conversation, tool: &SNode, p: &Pass) -> Option<AnyElement> {
    let clamp = quota(preview_of(tool.get("preview")))?;
    let mut nodes = Vec::new();
    body_lines(&live.snap, tool, &mut nodes).then_some(())?;
    render(live, nodes, tool, p, clamp, false)
}

pub(super) fn child(live: &Conversation, n: &SNode, p: &Pass) -> Option<AnyElement> {
    let tool = live.tool_of(n)?;
    if !is_bash(tool)
        || !tool.flag("collapsible")
        || !live.collapsed(tool)
        || preview_of(tool.get("preview")) != Preview::Children
        || live.expanded_blocks.contains(&n.id)
    {
        return None;
    }
    render(live, [n], n, p, child_quota(n)?, true)
}

/// Folded previews measure wrapping during layout. Expanded ones have no preview to
/// measure, so keep the control available to return to the folded view.
pub(super) fn can_fold(live: &Conversation, tool: &SNode, preview: Preview) -> bool {
    if result_preview(live, tool) {
        return true;
    }
    let cache = live.bash_windows.borrow();
    let cut = |n: &SNode| cache.windows.get(&n.id).is_some_and(|window| window.cut);
    if let Some(clamp) = quota(preview) {
        let mut nodes = Vec::new();
        if !body_lines(&live.snap, tool, &mut nodes) {
            return false;
        }
        if live.collapsed(tool) {
            return nodes.into_iter().any(cut);
        }
        let mut rows = 0;
        for n in nodes {
            let count = match n.kind.as_str() {
                "shell" => live.command_text(n).map_or(0, line_count),
                "ansi" | "rows" if !n.arr("lines").is_empty() => n.arr("lines").len(),
                "text" if !n.arr("spans").is_empty() => line_count(&desktop::node_plain(n)),
                _ => line_count(n.text()),
            };
            if count != 0 && n.get("wrap") != Some(&Value::Bool(false)) {
                return true;
            }
            rows += count;
        }
        return kept(rows, clamp).len() < rows;
    }
    preview == Preview::Children
        && live
            .snap
            .find(tool, &|n| {
                child_quota(n).is_some()
                    && (live.expanded_blocks.contains(&n.id) || !live.collapsed(tool) || cut(n))
            })
            .is_some()
}

impl Conversation {
    /// Byte range in the complete visible text of a folded Bash fragment; `Some(None)` means
    /// the entire child is outside the body's window. Offscreen, reuse its last measurement or
    /// use hard lines before that child has been laid out for the first time.
    pub(in crate::live) fn bash_selection_window(&self, n: &SNode) -> Option<Option<Range<usize>>> {
        let tool = self.tool_of(n)?;
        if !line_block(n) || !is_bash(tool) || !tool.flag("collapsible") || !self.collapsed(tool) {
            return None;
        }
        let preview = preview_of(tool.get("preview"));
        let (nodes, clamp) = if preview == Preview::Children {
            if n.kind == "shell" && result_preview(self, tool) {
                return Some(None);
            }
            if self.expanded_blocks.contains(&n.id) {
                return None;
            }
            (vec![n], child_quota(n)?)
        } else {
            let clamp = quota(preview)?;
            let mut nodes = Vec::new();
            if !body_lines(&self.snap, tool, &mut nodes)
                || !nodes.iter().any(|child| child.id == n.id)
            {
                return None;
            }
            (nodes, clamp)
        };
        let viewport = self
            .state
            .as_ref()
            .map_or(px(0.), |state| state.viewport_bounds().size.width);
        if let Some(window) = self.bash_windows.borrow().windows.get(&n.id)
            && window.stamp == tool.sub
            && window.viewport == viewport
        {
            return Some(window.bytes.clone());
        }
        let text = bash_plain(self, n);
        let text = &text[..text.trim_end_matches(['\r', '\n']).len()];
        let starts = logical_starts(text).collect::<Vec<_>>();
        let mut total = 0;
        let mut offset = 0;
        for child in nodes {
            if child.id == n.id {
                offset = total;
                total += starts.len();
            } else {
                total += line_count(&bash_plain(self, child));
            }
        }
        let rows = intersect(&kept(total, clamp), offset, starts.len());
        Some(fragment(text, &starts, rows).map(|part| part.bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn streaming_tokens_do_not_toggle_the_header_between_measurements() {
        use serde_json::json;

        for preview in [json!("children"), json!({"lines": 6})] {
            let live = super::super::tests::conversation(json!([
                ["add","bash","main",null,{"id":"bash","k":"tool","p":{
                    "name":"bash","status":"pending","command":"sed -n","preview":preview,
                    "collapsible":true,"collapsed":true
                },"c":[{"id":"cmd","k":"shell","p":{"preview":{"lines":6}}}]}]
            ]));
            let tool = live.snap.get("bash").unwrap();
            let disclosure = || can_fold(&live, tool, preview_of(tool.get("preview")));
            let paint = |stamp, cut| {
                live.bash_windows.borrow_mut().remember(
                    "cmd",
                    CachedWindow {
                        stamp,
                        viewport: px(0.),
                        bytes: Some(0..3),
                        cut,
                    },
                )
            };
            let previous = tool.sub.wrapping_sub(1);
            assert!(!disclosure());
            assert!(!paint(previous, false));
            assert!(!disclosure());
            assert_eq!(
                live.bash_selection_window(live.snap.get("cmd").unwrap()),
                Some(Some(0..6))
            );
            assert!(paint(previous, true));
            assert!(disclosure());
            assert!(!paint(tool.sub, true));
            assert!(disclosure());
            assert!(paint(tool.sub, false));
            assert!(!disclosure());
        }
    }
    #[test]
    fn shared_preview_cuts_at_wrapped_and_hard_boundaries() {
        // Two painted command rows (one hard line), then three output rows. The classic
        // row budget counts both children; a kept output tail must not replay the command.
        let command = "printf 'αβγδ'";
        let output = "first\nsecond\nlast";
        let cmd_starts = [0, "printf 'αβ".len()];
        let out_starts = [0, 6, 13];
        let head = kept(5, Clamp::Head(3));
        assert_eq!(
            fragment(command, &cmd_starts, intersect(&head, 0, 2))
                .unwrap()
                .bytes,
            0..command.len()
        );
        let first = fragment(output, &out_starts, intersect(&head, 2, 3)).unwrap();
        assert_eq!(&output[first.bytes], "first");
        let tail = kept(5, Clamp::Tail(2));
        assert!(fragment(command, &cmd_starts, intersect(&tail, 0, 2)).is_none());
        let last = fragment(output, &out_starts, intersect(&tail, 2, 3)).unwrap();
        assert_eq!(&output[last.bytes], "second\nlast");
        let one = fragment(command, &cmd_starts, kept(2, Clamp::Head(1))).unwrap();
        assert_eq!(&command[one.bytes], "printf 'αβ");
    }
}
