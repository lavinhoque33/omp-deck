//! The session manager hub (Ctrl+Shift+S), drawn natively: the Sessions table with its projects,
//! filters, details and bulk actions; the Running view with live memory and kill; and the Resume
//! picker over omp, Claude Code and Codex. Every model, rule, gate and request is the
//! desktop's own ([`desktop::Desktop::inventory`] and friends, the legacy hub's code); this module
//! owns the view-local widgets (search boxes, scrolling, focus, menus) and the keys.

mod dialogs;
mod library;
mod resume;
mod running;
mod sessions;

use std::path::PathBuf;

use crate::{
    Deck,
    chrome::ink as rgb,
    chrome::*,
    search::{Changed, Search},
};
use desktop::TransferKind;
use desktop::inventory::{
    Badge, HubMode, HubView, Pick, RowKey, SessionsAction, Source, human_size,
};
use gpui::{prelude::*, *};
use library::{Layout, LibraryMenu, Preview, Resize};

/// Lucide glyphs of the hub.
pub(super) mod ic {
    pub const ARROW_DOWN: &str = "\u{e042}";
    pub const ARROW_UP: &str = "\u{e04a}";
    pub const BOOKMARK: &str = "\u{e060}";
    pub const CHECK: &str = "\u{e06c}";
    pub const CHEVRON_DOWN: &str = "\u{e06d}";
    pub const CHEVRON_LEFT: &str = "\u{e06e}";
    pub const CHEVRON_RIGHT: &str = "\u{e06f}";
    pub const CIRCLE_STOP: &str = "\u{e083}";
    pub const COPY: &str = "\u{e09e}";
    pub const CORNER_DOWN_RIGHT: &str = "\u{e0a2}";
    pub const CPU: &str = "\u{e0a9}";
    pub const EXTERNAL_LINK: &str = "\u{e0b9}";
    pub const FOLDER: &str = "\u{e0d7}";
    pub const FOLDER_INPUT: &str = "\u{e334}";
    pub const FOLDER_OPEN: &str = "\u{e247}";
    pub const FOLDER_OUTPUT: &str = "\u{e337}";
    pub const FOLDER_X: &str = "\u{e33e}";
    pub const HARD_DRIVE: &str = "\u{e0ed}";
    pub const HISTORY: &str = "\u{e1f5}";
    pub const INFO: &str = "\u{e0f9}";
    pub const MINUS: &str = "\u{e11c}";
    pub const PENCIL: &str = "\u{e1f9}";
    pub const PLAY: &str = "\u{e13c}";
    pub const REFRESH: &str = "\u{e145}";
    pub const TRASH: &str = "\u{e18e}";
    pub const X: &str = "\u{e1b2}";
}

pub(super) const DANGER: u32 = 0xff8f8f;
pub(super) const OK: u32 = 0x7ee0a8;
const FIELD: u32 = 0x0b1523;
pub(super) const RAISED: u32 = 0x1a2b42;
pub(super) const HOVER_BG: u32 = 0x16263a;
pub(super) const HOT: u32 = 0x5282b8;
const PANE: u32 = 0x0f1a2a;
pub(super) const ROW_H: f32 = 34.;
pub(super) const HEAD_H: f32 = 30.;
pub(super) const FOOT_H: f32 = 46.;
const DETAIL_DRAWER_AT: f32 = 970.;

/// "Copy to…" / "Move to…" menu that is open.
pub(super) struct Menu {
    pub kind: TransferKind,
    pub paths: Vec<PathBuf>,
    /// In the footer (opens leftwards) rather than in the details pane.
    pub footer: bool,
}

/// View-local state of the hub: widgets, scroll positions, the open menu.
#[derive(Default)]
pub(super) struct Inventory {
    /// The `opened` counter of the hub the state below belongs to.
    opened: Option<u64>,
    panel: Option<FocusHandle>,
    pub filter: Option<Entity<Search>>,
    pub resume_filter: Option<Entity<Search>>,
    pub rename: Option<Entity<Search>>,
    pub dest: Option<Entity<Search>>,
    /// A press landed in a search box: the panel must not take the focus.
    input_click: bool,
    rename_up: bool,
    dest_up: bool,
    pub menu: Option<Menu>,
    /// The resume pick last scrolled to.
    pick: Option<Pick>,
    pub table: UniformListScrollHandle,
    pub cards: UniformListScrollHandle,
    pub table_x: ScrollHandle,
    pub running: UniformListScrollHandle,
    pub list: UniformListScrollHandle,
    layout: Layout,
    library_menu: Option<LibraryMenu>,
    resize: Option<Resize>,
    preview: Option<Preview>,
    preview_task: Option<Task<()>>,
    preview_scroll: ScrollHandle,
}

impl Inventory {
    fn dismiss_menus(&mut self) -> bool {
        let transfer = self.menu.take().is_some();
        self.library_menu.take().is_some() || transfer
    }
}

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .max_w(px(360.))
            .rounded_md()
            .bg(rgb(FIELD))
            .border_1()
            .border_color(rgb(LINE))
            .text_size(px(12.))
            .text_color(rgb(INK))
            .child(self.0.clone())
    }
}

/// A hover hint for `.tooltip(..)`.
pub(super) fn tip(text: &str) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static + use<> {
    let text = SharedString::from(text.to_owned());
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}

/// A filter or choice chip; page switches use `chrome::page_tab`.
pub(super) fn chip(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(28.))
        .px_3()
        .flex_shrink_0()
        .rounded_lg()
        .border_1()
        .cursor_pointer()
        .text_size(px(12.5))
        .hover(|s| crate::chrome::lift(s).text_color(rgb(INK)))
        .when(on, chosen)
        .when(!on, |c| {
            c.bg(crate::chrome::button_face(PANEL))
                .border_color(rgb(CONTROL_LINE))
                .text_color(rgb(MUTED))
        })
        .child(text.into())
}

/// A bordered button with a glyph and a label; `danger` is the destructive kind. Disabled ones
/// are dimmed and carry no click handler (the caller adds it when `enabled`).
pub(super) fn action_button(
    id: impl Into<ElementId>,
    glyph: &'static str,
    text: &str,
    enabled: bool,
    danger: bool,
) -> Stateful<Div> {
    let ink = if danger { DANGER } else { INK };
    row()
        .id(id)
        .h(px(32.))
        .px_3()
        .flex_shrink_0()
        .rounded_lg()
        .border_1()
        .border_color(rgb(if danger {
            0x6e3a44
        } else {
            crate::chrome::CONTROL_LINE
        }))
        .bg(rgb(RAISED))
        .when(!danger, |b| b.bg(crate::chrome::button_face(RAISED)))
        .shadow_sm()
        .text_size(px(13.))
        .text_color(rgb(ink))
        .child(icon(glyph).text_size(px(15.)))
        .child(text.to_owned())
        .when(enabled && danger, |b| {
            crate::chrome::toned(b.cursor_pointer(), DANGER)
        })
        .when(enabled && !danger, |b| {
            b.cursor_pointer()
                .hover(|s| crate::chrome::lift(s).bg(rgb(SELECT)))
        })
        .when(!enabled, |b| b.opacity(0.4))
}

/// Compact action for a filter or toolbar.
pub(super) fn link(id: impl Into<ElementId>, text: &str) -> Stateful<Div> {
    crate::chrome::raised_button(id)
        .text_size(px(12.5))
        .py(px(2.))
        .child(text.to_owned())
}

/// A bordered pane.
pub(super) fn pane() -> Div {
    column()
        .bg(rgb(PANE))
        .border_1()
        .border_color(rgb(LINE))
        .rounded_lg()
        .p(px(8.))
        .overflow_hidden()
}

/// A muted small-caps caption.
pub(super) fn caption(text: &str) -> Div {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(MUTED))
        .child(text.to_uppercase())
}

/// Centered message with an optional second line.
pub(super) fn empty(glyph: &'static str, title: &str, hint: &str) -> Div {
    column()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .child(icon(glyph).text_size(px(30.)).text_color(rgb(BLUE)))
        .child(heading(title.to_owned()))
        .when(!hint.is_empty(), |d| {
            d.child(label(hint.to_owned()).max_w(px(420.)).text_center())
        })
}

pub(super) fn badge_color(b: &Badge) -> u32 {
    match b {
        Badge::Running => OK,
        Badge::InTab | Badge::Bookmarked => BLUE,
        Badge::Busy | Badge::Aborted => GOLD,
        Badge::Error | Badge::FolderMissing => DANGER,
        Badge::Fork(_) | Badge::Stub => MUTED,
    }
}

/// A small coloured pill.
pub(super) fn pill(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .flex_shrink_0()
        .px(px(6.))
        .h(px(18.))
        .flex()
        .items_center()
        .rounded_md()
        .border_1()
        .border_color(rgb(color))
        .text_size(px(11.))
        .text_color(rgb(color))
        .child(text.into())
}

/// A checkbox glyph box: `0` empty, `1` partly, `2` checked.
pub(super) fn checkbox(state: u8) -> Div {
    div()
        .size(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .border_1()
        .border_color(rgb(if state == 0 { MUTED } else { CHOSEN_LINE }))
        .when(state > 0, chosen)
        .text_color(rgb(BLUE))
        .child(
            icon(if state == 1 { ic::MINUS } else { ic::CHECK })
                .text_size(px(12.))
                .when(state == 0, |i| i.invisible()),
        )
}

/// The key of omp's row shortcuts (Ctrl+R, Alt+K, Alt+Shift+K, Ctrl+D), if `k` is one.
fn row_key(k: &Keystroke) -> Option<RowKey> {
    let m = &k.modifiers;
    match k.key.as_str() {
        "k" if m.alt && m.shift && !m.control => Some(RowKey::RemoveBookmark),
        "k" if m.alt && !m.control => Some(RowKey::Bookmark),
        "r" if m.control && !m.platform && !m.alt => Some(RowKey::Rename),
        "d" if m.control && !m.platform && !m.alt => Some(RowKey::Delete),
        _ => None,
    }
}

impl Deck {
    /// The hub as an overlay over the whole window.
    pub(super) fn inventory_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.inventory_prepare(window, cx);
        let this: &Deck = self;
        this.inventory_overlay(window, cx)
    }

    /// Per frame, before drawing: the lists' order and cells, the search boxes, focus, scrolling.
    fn inventory_prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.desktop.inventory_frame();
        if self.inventory.filter.is_none() {
            let filter = cx.new(|cx| Search::new("Filter by title, prompt, folder or id…", cx));
            cx.subscribe(&filter, |d, search, _: &Changed, cx| {
                let text = search.read(cx).value().to_owned();
                d.inventory_edit(cx, |e| {
                    if e.model.filter.text != text {
                        e.model.filter.text = text;
                        e.model.mark_view_dirty();
                    }
                });
            })
            .detach();
            let resume = cx.new(|cx| Search::new("Filter by title, prompt, folder or id…", cx));
            cx.subscribe(&resume, |d, search, _: &Changed, cx| {
                let text = search.read(cx).value().to_owned();
                d.inventory_edit(cx, |e| e.resume.filter = text);
            })
            .detach();
            let rename = cx.new(|cx| Search::new("New title", cx));
            let dest = cx.new(|cx| Search::new("Destination folder, e.g. ~/dev/app", cx));
            cx.subscribe(&dest, |d, search, _: &Changed, cx| {
                let text = search.read(cx).value().to_owned();
                d.desktop.inventory_dest_text(text);
                cx.notify();
            })
            .detach();
            self.inventory.filter = Some(filter);
            self.inventory.resume_filter = Some(resume);
            self.inventory.rename = Some(rename);
            self.inventory.dest = Some(dest);
        }
        let panel = self
            .inventory
            .panel
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let Some(view) = self.desktop.inventory() else {
            return;
        };
        let opened = view.opened;
        let rename_text = view.rename.as_ref().map(|r| r.text.to_owned());
        let dest_open = view.dest.is_some();
        let mode = view.mode;
        let pick = view.resume.pick.clone();
        let focus_resume = view.resume.focus_filter;
        let preview_row = if mode == HubMode::Sessions {
            view.model
                .detail
                .as_deref()
                .and_then(|path| view.model.row_by_path(path))
        } else {
            None
        };
        let refresh_preview = self.inventory.opened != Some(opened)
            || match (preview_row, self.inventory.preview.as_ref()) {
                (Some(row), Some(p)) => !p.matches(row.path(), row.entry.modified),
                (None, None) => false,
                _ => true,
            };
        let preview_key =
            refresh_preview.then(|| preview_row.map(|r| (r.entry.path.clone(), r.entry.modified)));
        let rename_open = rename_text.is_some();
        let pick_pos = (mode == HubMode::Resume)
            .then(|| self.desktop.inventory_pick_pos())
            .flatten();

        if self.inventory.opened != Some(opened) {
            self.inventory.opened = Some(opened);
            self.inventory.layout = Layout::read(self.desktop.library_layout());
            self.inventory.menu = None;
            self.inventory.library_menu = None;
            self.inventory.resize = None;
            self.inventory.preview = None;
            self.inventory.preview_task = None;
            self.inventory.pick = None;
            self.inventory.table = UniformListScrollHandle::default();
            self.inventory.cards = UniformListScrollHandle::default();
            self.inventory.table_x = ScrollHandle::new();
            self.inventory.running = UniformListScrollHandle::default();
            self.inventory.list = UniformListScrollHandle::default();
            for s in [&self.inventory.filter, &self.inventory.resume_filter]
                .into_iter()
                .flatten()
            {
                s.update(cx, |s, cx| s.clear(cx));
            }
            window.focus(&panel, cx);
        }
        if let Some(key) = preview_key {
            self.sync_library_preview(key, cx);
        }
        // The rename dialog: prefilled and focused once when it opens.
        if rename_open != self.inventory.rename_up {
            self.inventory.rename_up = rename_open;
            if let (Some(text), Some(entity)) = (rename_text, self.inventory.rename.clone()) {
                set_text(&entity, &text, window, cx);
                focus_search(&entity, window, cx);
            } else {
                window.focus(&panel, cx);
            }
        }
        if dest_open != self.inventory.dest_up {
            self.inventory.dest_up = dest_open;
            if let Some(entity) = self.inventory.dest.clone() {
                if dest_open {
                    entity.update(cx, |s, cx| s.clear(cx));
                    focus_search(&entity, window, cx);
                } else {
                    window.focus(&panel, cx);
                }
            }
        }
        if let Some(text) = self.desktop.inventory_dest_picked()
            && let Some(entity) = self.inventory.dest.clone()
        {
            set_text(&entity, &text, window, cx);
        }
        if focus_resume {
            self.inventory_edit(cx, |e| e.resume.focus_filter = false);
            if let Some(entity) = &self.inventory.resume_filter {
                focus_search(entity, window, cx);
            }
        }
        if mode == HubMode::Resume && pick != self.inventory.pick {
            if let Some(pos) = pick_pos {
                self.inventory
                    .list
                    .scroll_to_item(pos, ScrollStrategy::Nearest);
            }
            self.inventory.pick = pick;
        }
    }

    /// Runs `f` on the hub's view-local state and redraws.
    pub(super) fn inventory_edit(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(desktop::inventory::HubEdit<'_>),
    ) {
        if let Some(edit) = self.desktop.inventory_edit() {
            f(edit);
        }
        cx.notify();
    }

    /// Runs one action of the hub. Opening a session is the deck's own (its tab and the sidebar
    /// follow); everything else is the legacy hub's handler.
    pub(super) fn inventory_do(&mut self, action: SessionsAction, cx: &mut Context<Self>) {
        match &action {
            SessionsAction::Open(path) => {
                if let Some(entry) = self.desktop.inventory_entry(path) {
                    self.sync_library_preview(None, cx);
                    self.desktop.inventory_close();
                    self.open(&entry, cx);
                    return;
                }
            }
            SessionsAction::CopyText { text, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            }
            _ => {}
        }
        self.desktop.inventory_action(action);
        if !self.desktop.inventory_open() {
            self.inventory.preview = None;
            self.inventory.preview_task = None;
            self.request_focus = true;
        }
        cx.notify();
    }

    pub(super) fn inventory_close(&mut self, cx: &mut Context<Self>) {
        self.finish_library_resize(cx);
        self.inventory.preview = None;
        self.inventory.preview_task = None;
        self.desktop.inventory_close();
        self.request_focus = true;
        cx.notify();
    }

    /// Takes keyboard focus away from a search box (back to the hub's panel).
    fn inventory_blur(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.inventory.panel.clone() {
            window.focus(&panel, cx);
        }
    }

    /// A search box whose presses must not take the focus away from it.
    pub(super) fn input_slot(
        &self,
        search: &Entity<Search>,
        w: Option<f32>,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .when_some(w, |d, w| d.w(px(w)))
            .when(w.is_none(), |d| d.flex_1().min_w_0())
            .flex_shrink_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|d, _, _, _| d.inventory.input_click = true),
            )
            .child(search.clone())
    }

    fn inventory_overlay(&self, window: &Window, cx: &Context<Self>) -> Div {
        let Some(view) = self.desktop.inventory() else {
            return div();
        };
        let size = window.viewport_size();
        let (vw, vh) = (f32::from(size.width), f32::from(size.height));
        let w = library_width(vw);
        let h = (vh * 0.9).clamp(520., 980.).min(vh - 24.);
        let content_w = w - 38.;
        let body = match view.mode {
            HubMode::Sessions => self.sessions_mode(&view, content_w, cx),
            HubMode::Running => self.running_mode(&view, content_w, cx),
            HubMode::Resume => self.resume_mode(&view, cx),
        };
        let rename = view.rename.as_ref().map(|r| self.rename_dialog(r, cx));
        let dest = view.dest.as_ref().map(|d| self.dest_dialog(d, cx));
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x030813bb))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| d.inventory_close(cx)),
            )
            .child(
                panel()
                    .relative()
                    .shadow_lg()
                    .w(px(w))
                    .h(px(h))
                    .px(px(18.))
                    .py(px(14.))
                    .gap(px(8.))
                    .when_some(self.inventory.panel.as_ref(), |d, p| d.track_focus(p))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|d, _, window, cx| {
                            cx.stop_propagation();
                            if !std::mem::take(&mut d.inventory.input_click) {
                                d.inventory_blur(window, cx);
                            }
                            if d.inventory.dismiss_menus() {
                                cx.notify();
                            }
                        }),
                    )
                    .child(self.inventory_header(&view, content_w, cx))
                    .child(body)
                    .children(rename)
                    .children(dest),
            )
            .when(self.inventory.resize.is_some(), |d| {
                d.child(self.library_drag_surface(cx))
            })
    }

    fn inventory_header(&self, view: &HubView<'_>, content_w: f32, cx: &Context<Self>) -> Div {
        let mode = view.mode;
        let run = view.run;
        let running = if run.loaded() {
            format!("Running {}", run.rows().len())
        } else {
            "Running".to_owned()
        };
        let summary = (mode == HubMode::Sessions && content_w >= 790.).then(|| {
            let t = view.model.scope_totals();
            let mut text = format!("{} sessions · {} on disk", t.count, human_size(t.bytes));
            if view.model.filter.is_active() || view.model.filter.bookmarked {
                text.push_str(&format!(" · {} shown", view.model.visible().len()));
            }
            label(text).min_w_0().truncate()
        });
        row()
            .h(px(36.))
            .flex_shrink_0()
            .pb_2()
            .border_b_1()
            .border_color(rgb(LINE))
            .gap_3()
            .child(
                div()
                    .size(px(30.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_lg()
                    .bg(rgb(SELECT))
                    .text_color(rgb(BLUE))
                    .child(icon(ic::HARD_DRIVE).text_size(px(17.))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(INK))
                    .child("Session Library"),
            )
            .child(
                row()
                    .id("inv-modes")
                    .role(Role::TabList)
                    .gap_1()
                    .child(
                        page_tab("inv-mode-sessions", mode == HubMode::Sessions, "Sessions")
                            .tooltip(tip("Every saved omp session"))
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.inventory_do(SessionsAction::SetMode(HubMode::Sessions), cx)
                            })),
                    )
                    .child(
                        page_tab("inv-mode-running", mode == HubMode::Running, running)
                            .tooltip(tip(
                                "Live omp sessions with the memory they use — kill them here",
                            ))
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.inventory_do(SessionsAction::SetMode(HubMode::Running), cx)
                            })),
                    )
                    .child(
                        page_tab("inv-mode-resume", mode == HubMode::Resume, "Resume…")
                            .tooltip(tip(
                                "Pick a session to resume — omp's /resume, with Claude Code and Codex",
                            ))
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.inventory_do(SessionsAction::SetMode(HubMode::Resume), cx)
                            })),
                    ),
            )
            .child(div().flex_1().min_w_0().children(summary))
            .child(if view.input.scanning {
                div()
                    .id("inv-scanning")
                    .flex_shrink_0()
                    .text_color(rgb(BLUE))
                    .tooltip(tip("Scanning sessions…"))
                    .child(icon(ic::REFRESH).text_size(px(17.)))
                    .into_any_element()
            } else {
                button("inv-refresh")
                    .size(px(30.))
                    .justify_center()
                    .tooltip(tip("Rescan the session store"))
                    .child(icon(ic::REFRESH).text_size(px(17.)))
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.inventory_do(SessionsAction::Refresh, cx)
                    }))
                    .into_any_element()
            })
            .child(
                button("inv-close")
                    .size(px(30.))
                    .justify_center()
                    .tooltip(tip("Close (Esc)"))
                    .child(icon(ic::X).text_size(px(17.)))
                    .on_click(cx.listener(|d, _, _, cx| d.inventory_close(cx))),
            )
    }

    /// Keys while the hub is open. Esc closes (or backs out of a dialog, a menu, a filter).
    pub(super) fn inventory_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &ev.keystroke;
        let m = k.modifiers;
        let Some(view) = self.desktop.inventory() else {
            return;
        };
        let mode = view.mode;
        let rename = view.rename.as_ref().map(|r| r.busy);
        let dest_valid = view
            .dest
            .as_ref()
            .map(|d| matches!(d.state, desktop::inventory::DestState::Valid(_)));
        let drawer_open = mode == HubMode::Sessions
            && view.model.detail.is_some()
            && library_width(f32::from(window.viewport_size().width)) - 38. < DETAIL_DRAWER_AT;
        let filter_empty = match mode {
            HubMode::Sessions => view.model.filter.text.is_empty(),
            HubMode::Resume => view.resume.filter.is_empty(),
            HubMode::Running => true,
        };
        let panel = self.inventory.panel.clone();
        let typing = panel
            .as_ref()
            .is_some_and(|p| !p.is_focused(window) && p.contains_focused(window, cx));
        let key = k.key.as_str();
        let mut handled = true;

        if let Some(busy) = rename {
            match key {
                "escape" => self.desktop.inventory_rename_cancel(),
                "enter" if !busy => {
                    let title = self
                        .inventory
                        .rename
                        .as_ref()
                        .map(|s| s.read(cx).value().trim().to_owned())
                        .unwrap_or_default();
                    if !title.is_empty() {
                        self.desktop.inventory_rename(title);
                    }
                }
                _ => handled = false,
            }
        } else if let Some(valid) = dest_valid {
            match key {
                "escape" => self.desktop.inventory_dest_cancel(),
                "enter" if valid => self.desktop.inventory_dest_confirm(),
                _ => handled = false,
            }
        } else if key == "escape" {
            if self.inventory.dismiss_menus() {
            } else if !filter_empty {
                let search = match mode {
                    HubMode::Resume => self.inventory.resume_filter.clone(),
                    _ => self.inventory.filter.clone(),
                };
                if let Some(s) = search {
                    s.update(cx, |s, cx| s.clear(cx));
                }
                self.inventory_blur(window, cx);
            } else if drawer_open {
                self.inventory_edit(cx, |e| e.model.detail = None);
            } else {
                self.inventory_close(cx);
            }
        } else if m.control && m.shift && key == "s" {
            self.inventory_close(cx);
        } else if mode == HubMode::Resume {
            let step = match key {
                "down" => 1,
                "up" => -1,
                "pagedown" => 8,
                "pageup" => -8,
                _ => 0,
            };
            let enter = key == "enter";
            let row = row_key(k);
            if step != 0 || enter || row.is_some() {
                self.desktop
                    .inventory_resume_keys(desktop::inventory::ResumeKeys {
                        escape: false,
                        step,
                        enter,
                        row,
                    });
            } else {
                handled = false;
            }
        } else if mode == HubMode::Sessions {
            if typing {
                if key == "enter" {
                    self.inventory_blur(window, cx);
                } else {
                    handled = false;
                }
            } else if key == "/" || (m.control && !m.platform && key == "f") {
                if let Some(s) = &self.inventory.filter {
                    focus_search(s, window, cx);
                }
            } else if key == "delete" {
                match self.desktop.inventory_delete_key() {
                    Some(a) => self.inventory_do(a, cx),
                    None => handled = false,
                }
            } else if let Some(a) = row_key(k).and_then(|rk| self.desktop.inventory_detail_key(rk))
            {
                self.inventory_do(a, cx);
            } else {
                handled = false;
            }
        } else {
            handled = false;
        }
        if handled {
            if !self.desktop.inventory_open() {
                self.request_focus = true;
            }
            cx.stop_propagation();
            cx.notify();
        }
    }
}

fn library_width(viewport: f32) -> f32 {
    (viewport * 0.97).clamp(980., 1560.).min(viewport - 24.)
}

/// Gives `search` the keyboard focus.
fn focus_search(search: &Entity<Search>, window: &mut Window, cx: &mut Context<Deck>) {
    search.update(cx, |s, cx| s.focus(window, cx));
}

/// Replaces the whole text of `search`.
fn set_text(search: &Entity<Search>, text: &str, window: &mut Window, cx: &mut Context<Deck>) {
    search.update(cx, |s, cx| {
        let n = s.value().encode_utf16().count();
        s.replace_text_in_range(Some(0..n), text, window, cx);
    });
}

/// "Copy to…"/"Move to…" project menu and button of the hub, shared by the footer and the
/// details pane.
impl Deck {
    pub(super) fn transfer_button(
        &self,
        id: &'static str,
        kind: TransferKind,
        enabled: bool,
        paths: Vec<PathBuf>,
        footer: bool,
        cx: &Context<Self>,
    ) -> Div {
        let (glyph, text) = match kind {
            TransferKind::Copy => (ic::FOLDER_INPUT, "Copy to…"),
            TransferKind::Move => (ic::FOLDER_OUTPUT, "Move to…"),
        };
        let open = self
            .inventory
            .menu
            .as_ref()
            .is_some_and(|m| m.kind == kind && m.footer == footer);
        let mut button = action_button((id, usize::from(footer)), glyph, text, enabled, false);
        if enabled {
            button = button.on_mouse_down(
                MouseButton::Left,
                cx.listener(|d, _, w, cx| {
                    d.inventory_blur(w, cx);
                    if d.inventory.library_menu.take().is_some() {
                        cx.notify();
                    }
                    cx.stop_propagation();
                }),
            );
            button = button.on_click(cx.listener(move |d, _, _, cx| {
                let same = d
                    .inventory
                    .menu
                    .as_ref()
                    .is_some_and(|m| m.kind == kind && m.footer == footer);
                d.inventory.menu = (!same).then(|| Menu {
                    kind,
                    paths: paths.clone(),
                    footer,
                });
                cx.notify();
            }));
        }
        div()
            .relative()
            .flex_shrink_0()
            .child(button)
            .when(open, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .when(footer, |d| d.right_0())
                        .when(!footer, |d| d.left_0())
                        .child(deferred(
                            anchored()
                                .anchor(if footer {
                                    Anchor::BottomRight
                                } else {
                                    Anchor::BottomLeft
                                })
                                .offset(point(px(0.), px(-6.)))
                                .snap_to_window_with_margin(px(16.))
                                .child(self.transfer_menu(footer, cx)),
                        )),
                )
            })
    }

    fn transfer_menu(&self, footer: bool, cx: &Context<Self>) -> Div {
        let targets = self.desktop.inventory_targets();
        let mut list = column()
            .id(("inv-transfer-list", usize::from(footer)))
            .max_h(px(300.))
            .map(crate::scrollbar::vertical);
        if targets.is_empty() {
            list = list.child(label("No other projects").px_2().py_1());
        }
        for (i, (cwd, name)) in targets.into_iter().enumerate() {
            let tipped = cwd.display().to_string();
            list = list.child(
                button(("inv-transfer-to", i))
                    .h(px(30.))
                    .flex_shrink_0()
                    .child(icon(ic::FOLDER).text_size(px(14.)))
                    .child(div().truncate().child(name))
                    .tooltip(tip(&tipped))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |d, _, _, cx| {
                        if let Some(menu) = d.inventory.menu.take() {
                            d.inventory_do(
                                SessionsAction::Transfer {
                                    kind: menu.kind,
                                    paths: menu.paths,
                                    dest: Some(cwd.clone()),
                                },
                                cx,
                            );
                        }
                    })),
            );
        }
        column()
            .w(px(280.))
            .p_1()
            .gap_1()
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(HOT))
            .rounded_lg()
            .shadow_lg()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(list)
            .child(div().h(px(1.)).bg(rgb(LINE)))
            .child(
                crate::chrome::raised_button("inv-transfer-choose")
                    .h(px(30.))
                    .flex_shrink_0()
                    .child(icon(ic::FOLDER_OPEN).text_size(px(14.)))
                    .child("Choose folder…")
                    .on_click(cx.listener(move |d, _, _, cx| {
                        if let Some(menu) = d.inventory.menu.take() {
                            d.inventory_do(
                                SessionsAction::Transfer {
                                    kind: menu.kind,
                                    paths: menu.paths,
                                    dest: None,
                                },
                                cx,
                            );
                        }
                    })),
            )
    }
}

/// The resume list's source of an entry: used by sub-views for labels.
pub(super) fn source_tip(src: Source) -> &'static str {
    match src {
        Source::Omp => "Sessions saved by omp",
        Source::Foreign(_) => "Sessions of another coding agent — omp imports them",
    }
}
