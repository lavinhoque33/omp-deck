//! Render only visible TSP rows. Snap shares message props with deck-term and is
//! refreshed under the mirror lock; shaping and image decoding happen outside it.
use super::{Deck, chrome::*};
use crate::chrome::ink as rgb;
use desktop::snap::{self, SNode, Snap};
use gpui::{prelude::*, *};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
};

mod cards;
pub(super) use cards::MONO_SIZE as OUTPUT_SIZE;
pub(crate) use cards::{media::image_size, spinner, tint};
mod diff;
pub(crate) mod directives;
pub(crate) mod explorer;
mod find_source;
mod interaction;
mod math;
mod menu;
pub(crate) mod prose;
pub(crate) mod rich_markdown;
mod rich_widgets;
mod side;
mod table;
pub(crate) use menu::{ChatMenu, action_glyph, action_label, offered_actions};
pub(crate) mod text;
use interaction::Selection;
pub(crate) use text::{
    ansi, ansi_source, diff_language, diff_rows, highlight_diff, markdown, spans,
};

pub(super) const DANGER: u32 = 0xff8f8f;
pub(super) const VIOLET: u32 = 0xb79cff;
pub(super) const SKY: u32 = 0x6cc8ff;
pub(super) const TASK_ROSE: u32 = 0xf8a9d4;
pub(super) const FILE_ACCENT: u32 = 0xadaede;

/// Lucide glyph and accent token of a tool, shared by every surface that shows tool calls.
pub(crate) fn tool_style(name: &str) -> (&'static str, u32) {
    match name.trim() {
        "read" | "cat" | "view" => ("\u{e0cc}", FILE_ACCENT),
        "write" | "create" => ("\u{e0c9}", FILE_ACCENT),
        "edit" | "ast_edit" | "patch" | "apply_patch" | "multiedit" => ("\u{e320}", MUTED),
        "bash" | "shell" | "eval" | "python" | "js" | "ssh" | "exec" | "notebook" | "debug" => {
            ("\u{e181}", MUTED)
        }
        "search" | "grep" | "find" | "glob" | "ast_grep" | "ls" | "lsp" | "tree" => {
            ("\u{e151}", MUTED)
        }
        "todo" | "todo_write" | "checklist" => ("\u{e1d0}", BLUE),
        "plan" | "exit_plan_mode" => ("\u{e1d0}", MUTED),
        "task" | "agent" | "subagent" => ("\u{e1bb}", TASK_ROSE),
        "web_search" | "fetch" | "browser" | "web" | "web_fetch" => ("\u{e0e8}", MUTED),
        "ask" | "question" => ("\u{e568}", GOLD),
        "irc" | "message" | "send_message" => ("\u{e40d}", GOLD),
        "wait" | "await" | "job" | "jobs" => ("\u{e296}", BLUE),
        "sleep" => ("\u{e296}", MUTED),
        "resolve" | "review" | "approve" => ("\u{e1ff}", MUTED),
        n if n.starts_with("todo") => ("\u{e1d0}", MUTED),
        n if n.starts_with("mcp") => ("\u{e129}", MUTED),
        _ => ("\u{e1b1}", MUTED),
    }
}

/// Structured tool output carries no `text` field. Use the same representation
/// for rendering and selection, even across virtualized rows.
pub(super) fn structured_text(n: &SNode) -> Option<String> {
    match n.kind.as_str() {
        "json" => {
            let value = n.get("value")?;
            if n.get("preview").is_none()
                && let Some(line) = text::inline_json(value, &mut [0; text::INLINE_JSON_BYTES])
            {
                return Some(line.to_owned());
            }
            serde_json::to_string_pretty(value).ok()
        }
        "table" => table::plain(n),
        "item" => {
            let mut out = String::new();
            for part in ["label", "value", "detail"] {
                let Some(value) = n.get(part) else { continue };
                let value = desktop::prop_value(value);
                if !value.is_empty() {
                    if !out.is_empty() {
                        out.push_str(if part == "detail" { "\n" } else { " · " });
                    }
                    out.push_str(&value);
                }
            }
            (!out.is_empty()).then_some(out)
        }
        _ => None,
    }
}

/// A node with nothing to show: hidden, or a container whose children are all blank.
pub(super) fn blank(snap: &Snap, n: &SNode) -> bool {
    // The side card's own header already says "BTW".
    if n.hidden() || matches!(n.role(), "omp.run.foot" | "omp.btw.note.tag") {
        return true;
    }
    match n.kind.as_str() {
        "spacer" | "toast" => true,
        "col" | "row" | "card" | "status" => {
            n.text().is_empty()
                && n.arr("spans").is_empty()
                && n.click().is_none()
                && snap.kids(n).all(|c| blank(snap, c))
        }
        "text" | "md" => n.text().is_empty() && n.arr("spans").is_empty() && n.click().is_none(),
        "icon" => n.click().is_none() && n.str("name").is_none(),
        "image" => n.str("blob").is_none(),
        _ => false,
    }
}

// omp sends the task twice: a header preview and a Markdown assignment in the body.
// Other children (e.g. tool output) don't replace the task.
fn has_assignment(snap: &Snap, agent: &SNode) -> bool {
    snap.kids(agent)
        .any(|n| n.role() == "omp.task.assignment" && !blank(snap, n))
}

/// An omp-governed fold: a tool or agent, a thinking block, a section or anything that toggles.
pub(super) fn collapsible(n: &SNode) -> bool {
    n.flag("collapsible") || n.role_under("omp.thinking") || n.click() == Some("toggle")
}

struct ColdReader {
    epoch: u64,
    anchor: Option<(String, Pixels)>,
    closed_groups: Vec<String>,
}

type RemoteCaret = Rc<RefCell<Option<(String, String, Point<Pixels>)>>>;

#[derive(Default)]
pub(super) struct Conversation {
    pub(super) notices: Vec<desktop::ChatToast>,
    card_copy: Option<menu::CopyFlash>,
    pub(super) snap: Snap,
    rows: Vec<(String, u64)>,
    state: Option<ListState>,
    // GPUI evicts unreferenced shaped lines at frame end. Hold just the last
    // viewport per reader, never the event handlers or a second copy of the tree.
    layouts: RefCell<Vec<TextLayout>>,
    layout_bytes: std::cell::Cell<usize>,
    last_visible: Option<std::time::Instant>,
    // Retain reader choices and an anchor, not the document, after idle expiry.
    cold: Option<ColdReader>,
    /// (Reader's choice, last omp flag). Keep an acknowledged choice: an explicit
    /// collapse hides even a short preview, unlike the initial compact view.
    folds: HashMap<String, (bool, bool)>,
    /// Local "more lines" choices within a compact tool, independent of sibling blocks.
    expanded_blocks: HashSet<String>,
    /// Local presentation only. Keyed by stable TSP id, not the row's transient ordinal.
    rich_choices: RefCell<HashMap<String, rich_markdown::Choices>>,
    folded_recaps: HashSet<String>,
    /// Checklist phases flipped against their default, by `(checklist, phase)`.
    phases: HashSet<(String, usize)>,
    /// The model each assistant block started under, kept when the composer's model changes.
    bylines: RefCell<HashMap<String, String>>,
    images: RefCell<HashMap<String, crate::preview::BlobPicture>>,
    pub(super) page: Option<Snap>,
    pub(super) redirects: desktop::Latch,
    pub(super) hosted: crate::omp_screen::HostedState,
    pub(super) remote_focus: Option<FocusHandle>,
    pub(super) remote_caret: RemoteCaret,
    side_bounds: RefCell<HashMap<String, Bounds<Pixels>>>,
    side_active: bool,
    replaced_ask: RefCell<Option<String>>,
    pub(super) field_selection: Option<desktop::ComposerSel>,
    pub(super) preedit: String,
    pub(super) pickers: RefCell<HashMap<String, desktop::PickerItems>>,
    pub(super) choice_scroll: RefCell<HashMap<String, (ScrollHandle, Option<usize>)>>,
    pub(super) keys: deck_term::native::Keyboard,
    syntax: desktop::SyntaxCache,
    pub(super) zoom: Option<crate::image_viewer::Viewer>,
    selection: Option<Selection>,
    drag_origin: Option<Point<Pixels>>,
    selection_hits: interaction::Hits,
    bash_windows: RefCell<cards::BashWindows>,
    measured_output_family: std::cell::Cell<Option<&'static str>>,
    diff_modes: HashMap<String, diff::Mode>,
    wide_diff: Rc<std::cell::Cell<bool>>,
    hovered_cards: HashSet<String>,
    finder: RefCell<explorer::Finder>,
    tool_runs: explorer::ToolRuns,
    nested_tools: HashSet<String>,
    pub(super) dragging: bool,
}
impl Conversation {
    pub(super) fn deactivate(&mut self) {
        self.end_drag();
        self.selection_hits.borrow_mut().clear();
        self.bash_windows = Default::default();
        self.finder.get_mut().deactivate();
        self.hovered_cards.clear();
        self.zoom = None;
        self.preedit.clear();
        self.field_selection = None;
        self.remote_focus = None;
        self.remote_caret.borrow_mut().take();
        self.side_bounds.get_mut().clear();
        if let Some(id) = self.replaced_ask.get_mut().take() {
            self.remeasure(&id);
        }
        self.keys = Default::default();
        self.redirects = Default::default();
        self.hosted = Default::default();
        self.last_visible = Some(std::time::Instant::now());
    }

    pub(super) fn trim_if_idle(
        &mut self,
        now: std::time::Instant,
        ttl: std::time::Duration,
    ) -> Option<std::time::Duration> {
        let age = now.duration_since(self.last_visible?);
        if age < ttl {
            return Some(ttl - age);
        }
        let anchor = self
            .state
            .as_ref()
            .filter(|s| !s.is_following_tail())
            .and_then(|s| {
                let pos = s.logical_scroll_top();
                self.rows
                    .get(pos.item_ix)
                    .map(|(id, _)| (id.clone(), pos.offset_in_item))
            });
        *self = Self {
            cold: self.snap.stamp.map(|(_, epoch)| ColdReader {
                epoch,
                anchor,
                closed_groups: self
                    .tool_runs
                    .closed_starts()
                    .filter_map(|i| self.rows.get(i).map(|(id, _)| id.clone()))
                    .collect(),
            }),
            folds: std::mem::take(&mut self.folds),
            expanded_blocks: std::mem::take(&mut self.expanded_blocks),
            rich_choices: std::mem::take(&mut self.rich_choices),
            folded_recaps: std::mem::take(&mut self.folded_recaps),
            phases: std::mem::take(&mut self.phases),
            nested_tools: std::mem::take(&mut self.nested_tools),
            selection: self.selection.take(),
            diff_modes: std::mem::take(&mut self.diff_modes),
            ..Default::default()
        };
        None
    }

    pub(super) fn ready(&self) -> bool {
        self.snap.region("main").is_some()
    }
    pub(super) fn interactive(&self) -> bool {
        self.interactive_with(None)
    }

    /// The Markdown the conversation ends with, as `(node, revision, text)`; `None` when the user
    /// spoke last or the last reply does not close with text.
    pub(super) fn closing_reply(&self) -> Option<(&str, u64, &str)> {
        let (reply, stamp) = self.rows.iter().rev().find_map(|(id, stamp)| {
            let n = self.snap.get(id)?;
            matches!(n.role(), "omp.user" | "omp.assistant").then_some((n, *stamp))
        })?;
        if reply.role() != "omp.assistant" {
            return None;
        }
        let last = self
            .snap
            .kids(reply)
            // omp's own notes and the turn's totals follow the answer.
            .filter(|n| {
                !(blank(&self.snap, n) || n.role_under("omp.marker") || n.role_under("omp.turn"))
            })
            .last()?;
        (last.kind == "md" && !last.role_under("omp.thinking"))
            .then(|| (last.id.as_str(), stamp, last.text()))
    }

    pub(super) fn interactive_with(&self, replaced: Option<&str>) -> bool {
        self.hosted_page().is_some()
            || ["main", "dock", "layer"].into_iter().any(|region| {
                self.snap.region(region).is_some_and(|root| {
                    let is_ask = |n: &SNode| {
                        (matches!(
                            n.role(),
                            "omp.ask.card"
                                | "omp.editor.ask"
                                | "omp.editor.ask.hidden"
                                | "omp.editor.ask.approval"
                                | "omp.dock.dialog"
                        ) || (region == "dock" && n.role() == "omp.composer.chip"))
                            && Some(n.id.as_str()) != replaced
                            && !self.hosted.hides_branch(&self.snap, n)
                    };
                    if region == "main" {
                        self.snap.kids(root).any(is_ask)
                    } else {
                        self.snap.find(root, &is_ask).is_some()
                    }
                })
            })
            || desktop::chat_events::viewing(&self.snap).is_some()
            || self.side_active
            || self
                .snap
                .composer()
                .is_some_and(|c| !c.text().is_empty() || !self.snap.holds_keys(&c.id))
            || self.snap.region("layer").is_some_and(|n| {
                self.snap.kids(n).any(|c| {
                    Some(c.id.as_str()) != replaced
                        && !self.hosted.hides(c)
                        && !c.hidden()
                        && !matches!(c.kind.as_str(), "toast" | "spacer")
                })
            })
    }
    /// Whether `n` is folded now: the reader's flip, else omp's flag. A todo list opens by default.
    pub(super) fn collapsed(&self, n: &SNode) -> bool {
        match self.folds.get(&n.id) {
            Some((collapsed, _)) => *collapsed,
            None => {
                n.flag("collapsed")
                    && (n.kind != "tool"
                        || cards::bash_fold(n)
                        || text::eval_tool(n)
                        || (!self.snap.kids(n).any(|c| c.kind == "checklist")
                            && self.hides_more(n, text::preview_of(n.get("preview")))))
            }
        }
    }
    /// Folds or unfolds `n` locally; omp hears about it through the toggle event.
    pub(super) fn fold(&mut self, id: &str, collapsed: bool) {
        let Some(base) = self.snap.get(id).map(|n| n.flag("collapsed")) else {
            return;
        };
        self.folds.insert(id.to_owned(), (collapsed, base));
        self.remeasure(id);
    }
    pub(super) fn flip_phase(&mut self, id: &str, index: usize) {
        let key = (id.to_owned(), index);
        if !self.phases.remove(&key) {
            self.phases.insert(key);
        }
        self.remeasure(id);
    }
    /// Re-measures the transcript row holding `id`: a local fold changes its height without
    /// changing what omp described.
    pub(super) fn remeasure(&self, id: &str) {
        let Some(state) = &self.state else { return };
        let Some(main) = self.snap.region("main") else {
            return;
        };
        let mut cur = self.snap.get(id);
        while let Some(n) = cur {
            let parent = self.snap.parent_of(&n.id);
            if parent.is_some_and(|p| p.id == main.id) {
                if let Some(i) = self.rows.iter().position(|(r, _)| *r == n.id)
                    && i < state.item_count()
                {
                    state.remeasure_items(i..i + 1);
                }
                return;
            }
            cur = parent;
        }
    }
    /// Blob ids belong to the document, shared between chat and fullscreen.
    /// Check allocation identity too: a replacement document can reuse ids.
    pub(crate) fn surface_image(
        &self,
        snap: &Snap,
        id: &str,
    ) -> Option<crate::preview::BlobPicture> {
        let blob = snap.blob(id)?;
        let mut cache = self.images.borrow_mut();
        if let Some(picture) = cache.get(id)
            && picture.matches(&blob.bytes, blob.mime.as_deref())
        {
            return Some(picture.clone());
        }
        let picture = crate::preview::BlobPicture::new(blob.bytes.clone(), blob.mime.clone());
        cache.insert(id.to_owned(), picture.clone());
        Some(picture)
    }

    pub(super) fn sync(&mut self, handle: &deck_term::TspHandle) {
        self.last_visible = Some(std::time::Instant::now());
        if self.snap.is_current(handle.revision(), handle.epoch()) {
            return;
        }
        let reset = self.snap.resets;
        handle.with_stamp(|doc, rev, epoch| {
            if self.snap.stamp.is_none_or(|(_, old)| old != epoch) {
                self.notices.clear();
            }
            let now = std::time::Instant::now();
            let last = self.notices.last().map_or(0, |t| t.seq);
            desktop::merge_toasts(
                &mut self.notices,
                doc.toasts(now)
                    .filter(|t| t.seq > last && !t.text.trim().is_empty())
                    .map(desktop::toast_of),
                now,
            );
            if snap::page_surface(doc).is_some() {
                self.page
                    .get_or_insert_with(|| Snap::following(snap::Follow::Page))
                    .sync(doc, rev, epoch);
            } else {
                self.page = None;
            }
            self.snap.sync(doc, rev, epoch);
        });
        let doc = self.page.as_ref().unwrap_or(&self.snap);
        self.hosted.sync_doc(doc);
        self.side_bounds.get_mut().retain(|id, _| {
            self.snap
                .get(id)
                .is_some_and(|n| !n.hidden() && side::outside(n).is_some())
        });
        if reset != self.snap.resets {
            self.hosted = Default::default();
            self.card_copy = None;
            self.bash_windows = Default::default();
            self.remote_caret.borrow_mut().take();
            self.pickers.get_mut().clear();
            self.choice_scroll.get_mut().clear();
        }
        self.choice_scroll
            .get_mut()
            .retain(|id, _| doc.get(id).is_some());
        self.pickers
            .get_mut()
            .retain(|id, _| doc.get(id).is_some_and(|n| n.kind == "picker"));
        if self
            .field_selection
            .as_ref()
            .is_some_and(|v| doc.get(&v.node).is_none_or(|n| !v.is_for(&n.id, n.text())))
        {
            self.field_selection = None;
        }
        if !self.interactive() {
            self.preedit.clear();
            self.field_selection = None;
        }
        self.images.get_mut().retain(|id, _| {
            self.snap.blob(id).is_some()
                || self
                    .page
                    .as_ref()
                    .is_some_and(|page| page.blob(id).is_some())
        });
        let Some(main) = self.snap.region("main") else {
            if !self.rows.is_empty() {
                self.finder.get_mut().replace();
                self.tool_runs = Default::default();
                self.nested_tools.clear();
            }
            self.rows.clear();
            self.state = None;
            self.side_active = false;
            return;
        };
        let state = self.state.get_or_insert_with(|| {
            let list = ListState::new(0, ListAlignment::Bottom, px(240.));
            list.set_follow_mode(FollowMode::Tail);
            list
        });
        let resume = self.cold.take().filter(|cold| {
            self.snap
                .stamp
                .is_some_and(|(_, epoch)| epoch == cold.epoch)
        });
        if reset != self.snap.resets {
            self.rows.clear();
            self.finder.get_mut().replace();
            self.tool_runs = Default::default();
            self.side_bounds.get_mut().clear();
            if resume.is_none() {
                self.folds.clear();
                self.expanded_blocks.clear();
                self.rich_choices.get_mut().clear();
                self.folded_recaps.clear();
                self.phases.clear();
                self.nested_tools.clear();
                self.selection = None;
                self.diff_modes.clear();
            }
            self.bylines.get_mut().clear();
            self.zoom = None;
            self.syntax = Default::default();
            self.images.get_mut().clear();
            state.reset(0);
        }
        let mut count = 0;
        let mut stable = self.rows.len();
        self.side_active = false;
        for n in self.snap.kids(main).filter(|n| !blank(&self.snap, n)) {
            self.side_active |= side::outside(n).is_some()
                || matches!(n.role(), "omp.tan.note.active" | "omp.btw.note.active");
            if let Some((id, stamp)) = self.rows.get_mut(count)
                && *id == n.id
            {
                if *stamp != n.sub {
                    *stamp = n.sub;
                    self.finder.get_mut().invalidate(count..count + 1);
                    state.remeasure_items(count..count + 1);
                }
            } else {
                stable = stable.min(count);
                self.rows.truncate(count);
                self.rows.push((n.id.clone(), n.sub));
            }
            count += 1;
        }
        self.rows.truncate(count);
        let old = state.item_count();
        stable = stable.min(count);
        if stable != old || stable != count {
            state.splice(stable..old, count - stable);
            self.finder.get_mut().reshaped(stable, count);
            let changed_group = self.tool_runs.rebuild(count, stable, |i| {
                let tool = self
                    .snap
                    .get(&self.rows[i].0)
                    .is_some_and(find_source::is_tool);
                (tool, tool)
            });
            if let Some(from) = changed_group.filter(|&from| from < stable) {
                state.remeasure_items(from..stable);
            }
        }
        if let Some(cold) = resume {
            if !cold.closed_groups.is_empty() {
                let closed: HashSet<_> = cold.closed_groups.iter().map(String::as_str).collect();
                for (i, (id, _)) in self.rows.iter().enumerate() {
                    if closed.contains(id.as_str()) {
                        self.tool_runs.restore_closed(i);
                    }
                }
            }
            if let Some((anchor, offset_in_item)) = cold.anchor
                && let Some(item_ix) = self.rows.iter().position(|(id, _)| *id == anchor)
            {
                state.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item,
                });
            }
        }
        let snap = &self.snap;
        self.folds.retain(|id, (choice, base)| {
            let Some(n) = snap.get(id) else { return false };
            let flag = n.flag("collapsed");
            if flag != *base && flag != *choice {
                return false;
            }
            *base = flag;
            true
        });
        self.phases.retain(|(id, _)| snap.get(id).is_some());
        self.diff_modes.retain(|id, _| snap.get(id).is_some());
        self.expanded_blocks.retain(|id| snap.get(id).is_some());
        self.rich_choices.get_mut().retain(|id, _| {
            snap.get(id).is_some()
                || self
                    .page
                    .as_ref()
                    .is_some_and(|page| page.get(id).is_some())
        });
        self.folded_recaps.retain(|id| snap.get(id).is_some());
        self.nested_tools.retain(|id| snap.get(id).is_some());
    }
    pub(super) fn view(&self, other: Option<u64>, cx: &Context<Deck>) -> Div {
        self.view_inner(other, None, cx)
    }

    pub(super) fn view_active(&self, uid: u64, replaced: Option<&str>, cx: &Context<Deck>) -> Div {
        {
            let mut current = self.replaced_ask.borrow_mut();
            if current.as_deref() != replaced {
                if let Some(id) = current.as_deref() {
                    self.remeasure(id);
                }
                if let Some(id) = replaced {
                    self.remeasure(id);
                }
                *current = replaced.map(str::to_owned);
            }
        }
        self.view_inner(None, Some(uid), cx)
    }

    fn view_inner(&self, other: Option<u64>, active: Option<u64>, cx: &Context<Deck>) -> Div {
        self.layouts.borrow_mut().clear();
        self.layout_bytes.set(0);
        self.selection_hits.borrow_mut().clear();
        let Some(state) = &self.state else {
            return column().flex_1();
        };
        // A new face changes row heights and the byte ranges in folded Bash
        // previews even when the document revision and pane width are unchanged.
        let family = output_family();
        if self
            .measured_output_family
            .replace(Some(family))
            .is_some_and(|old| old != family)
        {
            *self.bash_windows.borrow_mut() = Default::default();
            state.remeasure_items(0..state.item_count());
        }
        let weak = cx.weak_entity();
        let uid = active.or(other);
        let items = list(state.clone(), move |i, _, cx| {
            let Some(deck) = weak.upgrade() else {
                return div().into_any();
            };
            let d = deck.read(cx);
            let live = match other {
                None => &d.live,
                Some(id) if d.desktop.active() == Some(id) => &d.live,
                Some(id) => {
                    let Some(v) = d.panes.others.get(&id) else {
                        return div().into_any();
                    };
                    v
                }
            };
            let Some(n) = live.rows.get(i).and_then(|(id, _)| live.snap.get(id)) else {
                return div().into_any();
            };
            if live.replaced_ask.borrow().as_deref() == Some(n.id.as_str()) {
                return div().h(px(0.)).into_any();
            }
            let body = |live: &Conversation| live.row(n, i, uid, &deck, cx);
            if let Some((range, closed)) = live.tool_runs.group(i) {
                if i != range.start && closed {
                    return div().h(px(0.)).into_any();
                }
                if i == range.start {
                    let id = n.id.clone();
                    let reset = live.snap.resets;
                    let control = explorer::tool_group(
                        ("live-tool-run", i),
                        range.len(),
                        closed,
                        weak.clone(),
                        move |d, cx| {
                            if uid.is_some()
                                && d.desktop.active() == uid
                                && d.live.snap.resets == reset
                                && d.live.rows.get(i).is_some_and(|(row, _)| *row == id)
                                && let Some(list) = &d.live.state
                                && d.live.tool_runs.toggle(i, list)
                            {
                                cx.notify();
                            }
                        },
                    );
                    return crate::workspace::chat_row(
                        column()
                            .gap_1()
                            .py_1()
                            .child(control)
                            .when(!closed, |r| r.child(body(live))),
                    )
                    .into_any();
                }
            }
            crate::workspace::chat_row(body(live)).into_any()
        })
        .flex_1()
        .min_h_0();
        let wide_diff = self.wide_diff.clone();
        column()
            .relative()
            .flex_1()
            .child(
                canvas(
                    move |bounds, w, _| {
                        // Keep the two code gutters plus roughly 52 monospace columns per side.
                        let available = (bounds.size.width - w.rem_size() * 1.5)
                            .min(crate::workspace::CHAT_WIDTH);
                        wide_diff.set(available >= px(790.));
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .min_h_0()
            .children(
                active
                    .filter(|_| !self.snap.ask_pending())
                    .map(|uid| self.explorer_view(uid, cx)),
            )
            .child(crate::scrollbar::conversation(
                ("chat-scroll", uid.unwrap_or_default()),
                state,
                items,
            ))
            .when_some(uid, |d, uid| {
                let finish = move |d: &mut Deck,
                                   e: &MouseUpEvent,
                                   _: &mut Window,
                                   cx: &mut Context<Deck>| {
                    if d.desktop.active() == Some(uid) {
                        let changed = d.live.track_selection(e.position);
                        d.live.end_drag();
                        if changed {
                            cx.notify();
                        }
                    }
                };
                d.on_mouse_up(MouseButton::Left, cx.listener(finish))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(finish))
            })
            .when_some(uid, |d, uid| {
                let state = state.clone();
                d.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |d, e: &MouseDownEvent, _, cx| {
                        if state.viewport_bounds().contains(&e.position) {
                            d.side_click(uid, e.position, cx);
                        }
                    }),
                )
            })
            .when_some(uid, |d, uid| {
                let state = state.clone();
                d.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |d, e: &MouseDownEvent, window, cx| {
                        if state.viewport_bounds().contains(&e.position)
                            && d.desktop.active() == Some(uid)
                        {
                            window.prevent_default();
                            d.open_transcript_menu(uid, e.position, window, cx);
                        }
                    }),
                )
            })
            .when(other.is_none() && !state.is_following_tail(), |d| {
                d.child(
                    button("jump-end")
                        .absolute()
                        .self_center()
                        .bottom(px(10.))
                        .occlude()
                        .rounded_full()
                        .bg(rgb(PANEL))
                        .border_color(rgb(0x527fab))
                        .shadow_lg()
                        .gap(px(6.))
                        .px_3()
                        .py(px(6.))
                        .text_size(rems(0.86))
                        .text_color(rgb(INK))
                        .font_weight(FontWeight::MEDIUM)
                        .child(icon("\u{e042}").text_size(rems(0.94)).text_color(rgb(BLUE)))
                        .child("Jump to latest")
                        .on_click(cx.listener(|d, _, _, cx| {
                            if let Some(state) = &d.live.state {
                                state.set_follow_mode(FollowMode::Tail);
                                cx.notify();
                            }
                        })),
                )
            })
    }
    /// The model chip of omp's composer, the byline of the answers started under it.
    fn model_name(&self) -> Option<String> {
        let dock = self.snap.region("dock")?;
        let chip = self.snap.by_role(dock, "omp.composer.model")?;
        let name = self.snap.find(chip, &|c| c.kind == "text")?;
        let s = desktop::node_plain(name);
        let s = s.trim();
        (!s.is_empty()).then(|| s.to_owned())
    }
}

#[cfg(test)]
mod idle {
    use super::Conversation;
    use std::time::{Duration, Instant};

    #[test]
    fn a_reply_ends_with_its_text_whatever_omp_notes_below_it() {
        use serde_json::json;

        let note = json!({"id":"n","k":"row","p":{"role":"omp.marker.request"},"c":[
            {"id":"nt","k":"text","p":{"text":"first token after 1m10s"}}
        ]});
        let totals = json!({"id":"u","k":"row","p":{"role":"omp.turn.usage"},"c":[
            {"id":"ut","k":"text","p":{"text":"12s"}}
        ]});
        let text = json!({"id":"t","k":"md","p":{"text":"Which one?"}});
        let tool = json!({"id":"r","k":"tool","p":{"name":"bash"}});
        let closing = |parts: serde_json::Value, last: &str| {
            let mut c = Conversation {
                snap: crate::workspace::tests::editor_fixture(
                    json!({}),
                    json!([
                        ["add","a","main",null,{"id":"a","k":"col","p":{"role":"omp.assistant"},"c":parts}],
                        ["add","b","main",null,{"id":"b","k":"col","p":{"role":last}}]
                    ]),
                ),
                ..Default::default()
            };
            c.rows = vec![("a".into(), 1), ("b".into(), 2)];
            c.closing_reply()
                .map(|(id, _, text)| (id.to_owned(), text.to_owned()))
        };
        let answer = Some(("t".to_owned(), "Which one?".to_owned()));
        let settled = json!([text, note, totals]);
        assert_eq!(closing(settled.clone(), "omp.notice"), answer);
        assert_eq!(closing(settled, "omp.user"), None);
        assert_eq!(closing(json!([text, tool, totals]), "omp.notice"), None);
    }

    #[test]
    fn pressure_shortens_the_original_deadline_without_losing_fold_choices() {
        let seen = Instant::now();
        let mut reader = Conversation {
            last_visible: Some(seen),
            ..Default::default()
        };
        reader.snap.stamp = Some((5, 17));
        reader.rows.push(("tool".into(), 3));
        reader.folds.insert("tool".into(), (true, false));
        reader.nested_tools.insert("item".into());
        let now = seen + Duration::from_secs(40);
        assert_eq!(
            reader.trim_if_idle(now, Duration::from_secs(120)),
            Some(Duration::from_secs(80))
        );
        assert!(!reader.rows.is_empty());
        assert!(reader.trim_if_idle(now, Duration::from_secs(30)).is_none());
        assert!(reader.rows.is_empty() && reader.snap.stamp.is_none());
        assert_eq!(reader.cold.as_ref().unwrap().epoch, 17);
        assert_eq!(reader.folds["tool"], (true, false));
        assert!(reader.nested_tools.contains("item"));
        assert!(reader.trim_if_idle(now, Duration::ZERO).is_none());
        assert_eq!(reader.cold.as_ref().unwrap().epoch, 17);
    }
}
