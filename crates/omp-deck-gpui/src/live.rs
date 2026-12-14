//! Render only visible TSP rows. Snap shares message props with deck-term and is
//! refreshed under the mirror lock; shaping and image decoding happen outside it.
use super::{Deck, chrome::*};
use crate::chrome::ink as rgb;
use desktop::snap::{self, SNode, Snap};
use gpui::{prelude::*, *};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::Arc,
};

mod cards;
pub(crate) use cards::tint;
pub(crate) mod explorer;
mod find_source;
mod interaction;
mod menu;
pub(crate) use menu::{ChatMenu, action_glyph, action_label, offered_actions};
mod text;
use interaction::Selection;
pub(crate) use text::{ansi, ansi_source, diff_rows, markdown, spans};

pub(super) const DANGER: u32 = 0xff8f8f;
pub(super) const VIOLET: u32 = 0xb79cff;
pub(super) const SKY: u32 = 0x6cc8ff;
pub(super) const ROSE: u32 = 0xff9cc8;

/// Lucide glyph and accent token of a tool, shared by every surface that shows tool calls.
pub(crate) fn tool_style(name: &str) -> (&'static str, u32) {
    match name.trim() {
        "read" | "cat" | "view" => ("\u{e0cc}", BLUE),
        "write" | "create" => ("\u{e0c9}", TEAL),
        "edit" | "ast_edit" | "patch" | "apply_patch" | "multiedit" => ("\u{e320}", GOLD),
        "bash" | "shell" | "eval" | "python" | "js" | "ssh" | "exec" | "notebook" | "debug" => {
            ("\u{e181}", VIOLET)
        }
        "search" | "grep" | "find" | "glob" | "ast_grep" | "ls" | "lsp" | "tree" => {
            ("\u{e151}", SKY)
        }
        "todo" | "todo_write" | "checklist" | "plan" | "exit_plan_mode" => ("\u{e1d0}", TEAL),
        "task" | "agent" | "subagent" => ("\u{e1bb}", ROSE),
        "web_search" | "fetch" | "browser" | "web" | "web_fetch" => ("\u{e0e8}", SKY),
        "ask" | "question" => ("\u{e568}", GOLD),
        "irc" | "message" | "send_message" => ("\u{e40d}", GOLD),
        "wait" | "await" | "job" | "jobs" | "sleep" => ("\u{e296}", MUTED),
        "resolve" | "review" | "approve" => ("\u{e1ff}", TEAL),
        n if n.starts_with("todo") => ("\u{e1d0}", TEAL),
        n if n.starts_with("mcp") => ("\u{e129}", VIOLET),
        _ => ("\u{e1b1}", MUTED),
    }
}

/// Structured tool output carries no `text` field. Use the same representation
/// for rendering and selection, even across virtualized rows.
pub(super) fn structured_text(n: &SNode) -> Option<String> {
    match n.kind.as_str() {
        "json" => serde_json::to_string_pretty(n.get("value")?).ok(),
        "table" if !n.arr("cols").is_empty() => {
            let mut out = String::new();
            for row in std::iter::once(None).chain(n.arr("rows").iter().map(Some)) {
                if row.is_some() {
                    out.push('\n');
                }
                for (i, column) in n.arr("cols").iter().enumerate() {
                    if i != 0 {
                        out.push('\t');
                    }
                    let value = match row {
                        None => column.get("head"),
                        Some(r) => column
                            .get("id")
                            .and_then(|id| id.as_str())
                            .and_then(|id| r.get("cells")?.get(id)),
                    };
                    if let Some(v) = value {
                        out.push_str(&desktop::prop_value(v));
                    }
                }
            }
            Some(out)
        }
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
    if n.hidden() || n.role() == "omp.run.foot" {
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

/// An omp-governed fold: a tool or agent, a thinking block, a section or anything that toggles.
pub(super) fn collapsible(n: &SNode) -> bool {
    n.flag("collapsible") || n.role_under("omp.thinking") || n.click() == Some("toggle")
}

struct CachedImage {
    source: std::sync::Weak<[u8]>,
    image: Arc<Image>,
}

#[derive(Default)]
pub(super) struct Conversation {
    pub(super) notices: Vec<desktop::ChatToast>,
    pub(super) snap: Snap,
    rows: Vec<(String, u64)>,
    state: Option<ListState>,
    // GPUI evicts unreferenced shaped lines at frame end. Hold just the last
    // viewport per reader, never the event handlers or a second copy of the tree.
    layouts: RefCell<Vec<TextLayout>>,
    layout_bytes: std::cell::Cell<usize>,
    last_visible: Option<std::time::Instant>,
    // Retain reader choices and an anchor, not the document, after idle expiry.
    cold: Option<(u64, Option<(String, Pixels)>)>,
    /// (Reader's choice, last omp flag). Keep an acknowledged choice: an explicit
    /// collapse hides even a short preview, unlike the initial compact view.
    folds: HashMap<String, (bool, bool)>,
    /// Checklist phases flipped against their default, by `(checklist, phase)`.
    phases: HashSet<(String, usize)>,
    /// The model each assistant block started under, kept when the composer's model changes.
    bylines: RefCell<HashMap<String, String>>,
    images: RefCell<HashMap<String, CachedImage>>,
    pub(super) page: Option<Snap>,
    pub(super) redirects: desktop::Latch,
    pub(super) remote_focus: Option<FocusHandle>,
    pub(super) field_selection: Option<desktop::ComposerSel>,
    pub(super) preedit: String,
    pub(super) pickers: RefCell<HashMap<String, desktop::PickerItems>>,
    pub(super) choice_scroll: RefCell<HashMap<String, (ScrollHandle, Option<usize>)>>,
    pub(super) completion: Option<(SharedString, std::time::Instant)>,
    pub(super) keys: deck_term::native::Keyboard,
    syntax: desktop::SyntaxCache,
    pub(super) zoom: Option<Arc<Image>>,
    selection: Option<Selection>,
    hovered_cards: HashSet<String>,
    finder: RefCell<explorer::Finder>,
    tool_runs: explorer::ToolRuns,
    nested_tools: HashSet<String>,
    pub(super) dragging: bool,
}
impl Conversation {
    pub(super) fn deactivate(&mut self) {
        self.end_drag();
        self.finder.get_mut().deactivate();
        self.hovered_cards.clear();
        self.zoom = None;
        self.preedit.clear();
        self.field_selection = None;
        self.completion = None;
        self.remote_focus = None;
        self.keys = Default::default();
        self.redirects = Default::default();
        self.last_visible = Some(std::time::Instant::now());
    }

    pub(super) fn trim_if_idle(&mut self, now: std::time::Instant, ttl: std::time::Duration) {
        if self
            .last_visible
            .is_none_or(|at| now.duration_since(at) < ttl)
        {
            return;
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
            cold: self.snap.stamp.map(|(_, epoch)| (epoch, anchor)),
            folds: std::mem::take(&mut self.folds),
            phases: std::mem::take(&mut self.phases),
            ..Default::default()
        };
    }

    pub(super) fn ready(&self) -> bool {
        self.snap.region("main").is_some()
    }
    pub(super) fn interactive(&self) -> bool {
        self.page.is_some()
            || self.snap.ask_pending()
            || desktop::chat_events::viewing(&self.snap).is_some()
            || self
                .snap
                .composer()
                .is_some_and(|c| !c.text().is_empty() || !self.snap.holds_keys(&c.id))
            || self.snap.region("layer").is_some_and(|n| {
                self.snap
                    .kids(n)
                    .any(|c| !c.hidden() && !matches!(c.kind.as_str(), "toast" | "spacer"))
            })
    }
    /// Whether `n` is folded now: the reader's flip, else omp's flag. A todo list opens by default.
    pub(super) fn collapsed(&self, n: &SNode) -> bool {
        match self.folds.get(&n.id) {
            Some((collapsed, _)) => *collapsed,
            None => {
                n.flag("collapsed")
                    && (n.kind != "tool"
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
    pub(crate) fn surface_image(&self, snap: &Snap, id: &str) -> Option<Arc<Image>> {
        let bytes = &snap.blob(id)?.bytes;
        let mut cache = self.images.borrow_mut();
        if let Some(cached) = cache.get(id)
            && std::ptr::eq(cached.source.as_ptr(), Arc::as_ptr(bytes))
        {
            return Some(cached.image.clone());
        }
        let format = if bytes.starts_with(b"RIFF") {
            ImageFormat::Webp
        } else if bytes.starts_with(&[255, 216]) {
            ImageFormat::Jpeg
        } else {
            ImageFormat::Png
        };
        let image = Arc::new(Image::from_bytes(format, bytes.to_vec()));
        cache.insert(
            id.to_owned(),
            CachedImage {
                source: Arc::downgrade(bytes),
                image: image.clone(),
            },
        );
        Some(image)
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
        if reset != self.snap.resets {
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
            return;
        };
        let state = self.state.get_or_insert_with(|| {
            let list = ListState::new(0, ListAlignment::Bottom, px(240.));
            list.set_follow_mode(FollowMode::Tail);
            list
        });
        let resume = self.cold.take().filter(|(epoch, _)| {
            self.snap
                .stamp
                .is_some_and(|(_, current)| current == *epoch)
        });
        if reset != self.snap.resets {
            self.rows.clear();
            self.finder.get_mut().replace();
            self.tool_runs = Default::default();
            self.nested_tools.clear();
            if resume.is_none() {
                self.folds.clear();
                self.phases.clear();
            }
            self.bylines.get_mut().clear();
            self.selection = None;
            self.zoom = None;
            self.syntax = Default::default();
            self.images.get_mut().clear();
            state.reset(0);
        }
        let mut count = 0;
        let mut stable = self.rows.len();
        for n in self.snap.kids(main).filter(|n| !blank(&self.snap, n)) {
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
        if let Some((_, Some((anchor, offset_in_item)))) = resume
            && let Some(item_ix) = self.rows.iter().position(|(id, _)| *id == anchor)
        {
            state.scroll_to(ListOffset {
                item_ix,
                offset_in_item,
            });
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
        self.nested_tools.retain(|id| snap.get(id).is_some());
    }
    pub(super) fn view(&self, other: Option<u64>, cx: &Context<Deck>) -> Div {
        self.view_inner(other, None, cx)
    }

    pub(super) fn view_active(&self, uid: u64, cx: &Context<Deck>) -> Div {
        self.view_inner(None, Some(uid), cx)
    }

    fn view_inner(&self, other: Option<u64>, active: Option<u64>, cx: &Context<Deck>) -> Div {
        self.layouts.borrow_mut().clear();
        self.layout_bytes.set(0);
        let Some(state) = &self.state else {
            return column().flex_1();
        };
        let weak = cx.weak_entity();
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
            let body = |live: &Conversation| live.row(n, i, &deck, cx);
            if let Some((range, closed)) = live.tool_runs.group(i) {
                if i != range.start && closed {
                    return div().h(px(0.)).into_any();
                }
                if i == range.start {
                    let id = n.id.clone();
                    let reset = live.snap.resets;
                    let uid = active;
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
        column()
            .flex_1()
            .min_h_0()
            .children(
                active
                    .filter(|_| !self.snap.ask_pending())
                    .map(|uid| self.explorer_view(uid, cx)),
            )
            .child(items)
            .when(other.is_none(), |d| {
                let state = state.clone();
                d.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |d, e: &MouseDownEvent, window, cx| {
                        if state.viewport_bounds().contains(&e.position)
                            && let Some(uid) = d.desktop.active()
                        {
                            window.prevent_default();
                            d.open_transcript_menu(uid, e.position, window, cx);
                        }
                    }),
                )
            })
            .when(other.is_none() && !state.is_following_tail(), |d| {
                d.child(button("jump-end").child("Latest ↓").on_click(cx.listener(
                    |d, _, _, cx| {
                        if let Some(state) = &d.live.state {
                            state.scroll_to_end();
                            cx.notify();
                        }
                    },
                )))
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
