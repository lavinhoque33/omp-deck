//! The session tree ("trails") window, drawn natively. The tree, the filter and search results,
//! the selection rules, the gates of Go here / Fork / Re-answer / labels, the branch-summary
//! question and what each action does all come from [`desktop::Desktop`] and the policy modules
//! it re-exports ([`desktop::trails`]); this module owns the widgets, the graph painting, the
//! keyboard map and the focus.

mod dialogs;
mod graph;
mod preview;

use std::{rc::Rc, sync::Arc};

use deck_core::tree::SessionTree;
use desktop::trails::{
    Filter, Move, PreviewAnswer, PreviewJob, SummaryChoice, TrailsInput, TrailsState, TreeAction,
    TreeInput, Want, fmt_count, label_ok,
};
use gpui::{prelude::*, *};

use super::{
    Composer, Deck,
    search::{Changed, Search},
    transcript::{History, Mark},
};
use crate::chrome::{
    BLUE, GOLD, INK, LINE, MUTED, PANEL, SELECT, TEAL, button, column, heading, icon, ink as rgb,
    label, row,
};

const MAX_W: f32 = 1496.;
const SIDE_BY_SIDE: f32 = 940.;
const DIVIDER: f32 = 12.;
const WIDE_SHARE: f32 = 0.52;
const STACK_SHARE: f32 = 0.57;

#[derive(Clone, Copy)]
struct Resize {
    wide: bool,
    start: Pixels,
    share: f32,
    span: f32,
}

/// Tree window state of the deck: `Some` after the first frame of an open tree.
#[derive(Default)]
pub(super) struct Trails {
    open: Option<Open>,
}

/// A right-click menu on a row.
struct RowMenu {
    entry: String,
    position: Point<Pixels>,
}

struct Open {
    /// Which opening of the tree this state belongs to.
    epoch: u64,
    state: TrailsState,
    /// The input of the last frame: key handlers decide on what the user saw.
    input: Option<Rc<TrailsInput>>,
    tree: Option<Arc<SessionTree>>,
    search: Entity<Search>,
    label: Option<Entity<Composer>>,
    custom: Option<Entity<Composer>>,
    /// The list's scroll position, and the scroll request waiting for it to be measured.
    scroll: ScrollHandle,
    want: Want,
    history: History,
    preview_focus: FocusHandle,
    preview_visible: bool,
    split_bounds: ScrollHandle,
    wide_share: f32,
    stack_share: f32,
    resize: Option<Resize>,
    /// The panel's own focus: the keys the window handles (letters, arrows) apply while it has
    /// the focus, the search box and the editors take their own typing.
    focus: FocusHandle,
    /// The focus of the search box and of the open editor, captured when they were focused.
    search_focus: Option<FocusHandle>,
    editor_focus: Option<FocusHandle>,
    /// The panel takes the focus back in the next frame.
    refocus: bool,
    menu: Option<RowMenu>,
    /// Which entry is supplying the preview's source.
    shown: Option<String>,
}

impl Open {
    fn new(epoch: u64, cx: &mut Context<Deck>) -> Open {
        let search = cx.new(|cx| Search::new("Search prompts, replies, labels…  ( / )", cx));
        cx.subscribe(&search, |d, search, _: &Changed, cx| {
            let query = search.read(cx).value().to_owned();
            if let Some(open) = d.trails.open.as_mut() {
                open.state.set_search(&query);
            }
            cx.notify();
        })
        .detach();
        Open {
            epoch,
            state: TrailsState::default(),
            input: None,
            tree: None,
            search,
            label: None,
            custom: None,
            scroll: ScrollHandle::new(),
            want: Want::None,
            history: History::default(),
            preview_focus: cx.focus_handle(),
            preview_visible: true,
            split_bounds: ScrollHandle::new(),
            wide_share: WIDE_SHARE,
            stack_share: STACK_SHARE,
            resize: None,
            focus: cx.focus_handle(),
            search_focus: None,
            editor_focus: None,
            refocus: true,
            menu: None,
            shown: None,
        }
    }

    /// The search box or an editor has the keyboard.
    fn typing(&self, window: &Window, cx: &App) -> bool {
        window.focused(cx).is_some_and(|h| {
            self.search_focus.as_ref() == Some(&h) || self.editor_focus.as_ref() == Some(&h)
        })
    }

    fn searching(&self, window: &Window, cx: &App) -> bool {
        window
            .focused(cx)
            .is_some_and(|h| self.search_focus.as_ref() == Some(&h))
    }
}

impl Deck {
    pub(super) fn release_trails(&mut self, cx: &mut Context<Self>) {
        if let Some(mut open) = self.trails.open.take() {
            open.history.dispose(cx);
        }
    }

    /// Dismisses the window; the session's tab gets the keyboard back.
    pub(super) fn trails_close(&mut self, cx: &mut Context<Self>) {
        self.release_trails(cx);
        self.request_focus = true;
        self.desktop.trails_apply(TreeAction::Close);
        cx.notify();
    }

    /// Runs what the window asked for: the clipboard here, everything else on the desktop.
    fn trails_run(&mut self, actions: Vec<TreeAction>, cx: &mut Context<Self>) {
        for action in actions {
            match action {
                TreeAction::Close => {
                    self.trails_close(cx);
                    return;
                }
                TreeAction::Copy { text, what } => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.desktop
                        .trails_apply(TreeAction::Notice(format!("Copied {what}")));
                }
                other => self.desktop.trails_apply(other),
            }
        }
        if !self.desktop.trails_open() {
            self.release_trails(cx);
            self.request_focus = true;
        }
        cx.notify();
    }

    /// `f` on the view state and the borrowed input of the last frame.
    fn trails_with<R>(
        &mut self,
        f: impl FnOnce(&mut TrailsState, &TreeInput<'_>) -> R,
    ) -> Option<R> {
        let open = self.trails.open.as_mut()?;
        let input = open.input.clone()?;
        Some(f(&mut open.state, &input.view()))
    }

    fn trails_selected(&mut self) -> Option<usize> {
        self.trails_with(|s, v| v.tree.and_then(|t| s.selected_row(t)))
            .flatten()
    }

    fn trails_go(&mut self, r: usize, shift: bool, cx: &mut Context<Self>) {
        let actions = self
            .trails_with(|s, v| s.go(v, r, shift))
            .unwrap_or_default();
        self.trails_run(actions, cx);
    }

    fn trails_fork(&mut self, r: usize, cx: &mut Context<Self>) {
        let actions = self.trails_with(|s, v| s.fork(v, r)).unwrap_or_default();
        self.trails_run(actions, cx);
    }

    fn trails_reanswer(&mut self, r: usize, cx: &mut Context<Self>) {
        let actions = self
            .trails_with(|s, v| s.reanswer(v, r))
            .unwrap_or_default();
        self.trails_run(actions, cx);
    }

    fn trails_copy(&mut self, r: usize, cx: &mut Context<Self>) {
        let action = self.trails_with(|s, v| s.copy(v, r)).flatten();
        self.trails_run(action.into_iter().collect(), cx);
    }

    /// Copies the entry id of row `r`.
    fn trails_copy_id(&mut self, r: usize, cx: &mut Context<Self>) {
        let id = self
            .trails_with(|s, v| {
                let tree = v.tree?;
                let node = s.layout()?.rows.get(r)?.node;
                Some(tree.nodes[node].id.clone())
            })
            .flatten();
        let action = id.map(|text| TreeAction::Copy {
            text,
            what: "entry id",
        });
        self.trails_run(action.into_iter().collect(), cx);
    }

    fn trails_select(&mut self, r: usize, cx: &mut Context<Self>) {
        if let Some(open) = self.trails.open.as_mut()
            && let Some(tree) = open.tree.clone()
        {
            open.state.click(&tree, r);
            open.menu = None;
            cx.notify();
        }
    }

    fn trails_close_menu(&mut self) {
        if let Some(open) = self.trails.open.as_mut() {
            open.menu = None;
        }
    }

    fn trails_menu(&mut self, r: usize, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(open) = self.trails.open.as_mut() else {
            return;
        };
        let Some(tree) = open.tree.as_deref() else {
            return;
        };
        let Some(row) = open.state.layout().and_then(|layout| layout.rows.get(r)) else {
            return;
        };
        let entry = tree.nodes[row.node].id.clone();
        open.state.click(tree, r);
        open.menu = Some(RowMenu { entry, position });
        cx.notify();
    }

    fn trails_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        if let Some(open) = self.trails.open.as_mut() {
            open.state.set_filter(filter);
            open.menu = None;
            cx.notify();
        }
    }

    fn trails_to_leaf(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.trails.open.as_mut()
            && let Some(tree) = open.tree.clone()
        {
            open.state.to_leaf(&tree);
            cx.notify();
        }
    }

    fn trails_at(&mut self, key: (u64, u64)) -> Option<&mut Open> {
        self.trails
            .open
            .as_mut()
            .filter(|o| o.preview_visible && (o.epoch, o.history.revision) == key)
    }

    pub(crate) fn trails_reader(&self, key: (u64, u64)) -> Option<&History> {
        self.trails
            .open
            .as_ref()
            .filter(|o| o.preview_visible && (o.epoch, o.history.revision) == key)
            .map(|o| &o.history)
    }

    pub(crate) fn trails_toggle_item(
        &mut self,
        key: (u64, u64),
        item: usize,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self.trails_at(key)
            && open.history.toggle(item)
        {
            cx.notify();
        }
    }

    pub(crate) fn trails_reader_select(
        &mut self,
        key: (u64, u64),
        at: Mark,
        len: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self.trails_at(key) {
            open.preview_focus.focus(window, cx);
            open.history.select(at, len, event);
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(crate) fn trails_reader_extend(
        &mut self,
        key: (u64, u64),
        at: Mark,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self.trails_at(key)
            && open.history.extend(at)
        {
            cx.notify();
        }
    }

    pub(crate) fn trails_reader_plain_click(&self, key: (u64, u64), at: Mark) -> bool {
        self.trails_reader(key).is_some_and(|r| r.plain_click(at))
    }

    fn trails_reader_copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.trails.open.as_ref().and_then(|o| o.history.copy()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.desktop
                .trails_apply(TreeAction::Notice("Copied selection".into()));
            cx.notify();
        }
    }

    fn trails_reader_clear_drag(&mut self) {
        if let Some(open) = self.trails.open.as_mut() {
            open.history.selection.dragging = false;
        }
    }

    fn trails_reader_drag_scroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.trails.open.as_mut() else {
            return;
        };
        if open.history.scroll_selection(window.mouse_position().y) {
            cx.notify();
        }
        if open.history.selection.autoscroll {
            cx.on_next_frame(window, Self::trails_reader_drag_scroll);
        }
    }

    fn trails_preview_toggle(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(open) = self.trails.open.as_mut() {
            open.preview_visible = !open.preview_visible;
            open.history.selection.clear();
            open.resize = None;
            if !open.preview_visible && open.preview_focus.is_focused(window) {
                open.refocus = true;
            }
            cx.notify();
        }
    }

    fn trails_resize(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(open) = self.trails.open.as_mut() else {
            return;
        };
        let Some(drag) = open.resize else { return };
        let axis = if drag.wide { position.x } else { position.y };
        let share = drag.share - f32::from(axis - drag.start) / drag.span;
        if drag.wide {
            open.wide_share = share.clamp(0.38, 0.65);
        } else {
            open.stack_share = share.clamp(0.44, 0.69);
        }
        cx.notify();
    }

    /// Focuses the search box, remembering its focus id.
    fn trails_focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.trails.open.as_mut() {
            open.search.update(cx, |s, cx| s.focus(window, cx));
            open.search_focus = window.focused(cx);
            open.menu = None;
        }
    }

    /// Opens the label field on row `r`.
    fn trails_label(&mut self, r: usize, window: &mut Window, cx: &mut Context<Self>) {
        let actions = self
            .trails_with(|s, v| s.label_begin(v, r))
            .unwrap_or_default();
        let original = self.trails.open.as_ref().and_then(|o| {
            o.state
                .label_edit()
                .map(|(_, original)| original.to_owned())
        });
        if let Some(original) = original {
            let editor = cx.new(|cx| Composer::field(&original, cx));
            cx.observe(&editor, |d, editor, cx| d.trails_label_changed(&editor, cx))
                .detach();
            editor.update(cx, |c, cx| c.focus(window, cx));
            if let Some(open) = self.trails.open.as_mut() {
                open.editor_focus = window.focused(cx);
                open.menu = None;
                open.label = Some(editor);
            }
        }
        self.trails_run(actions, cx);
    }

    /// Enter in the label field arrives as a line break in its text: that saves.
    fn trails_label_changed(&mut self, editor: &Entity<Composer>, cx: &mut Context<Self>) {
        if editor.read(cx).value().contains('\n') {
            self.trails_label_apply(cx);
        }
    }

    fn trails_label_save(&mut self, text: &str, cx: &mut Context<Self>) {
        let actions = self
            .trails_with(|s, v| s.label_finish(v, text))
            .unwrap_or_default();
        if let Some(open) = self.trails.open.as_mut() {
            // A refused save (the gate closed meanwhile) ends the edit too: the reason is
            // shown and Edit label asks again.
            open.state.label_cancel();
            open.label = None;
            open.editor_focus = None;
            open.refocus = true;
        }
        self.trails_run(actions, cx);
    }

    fn trails_label_cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.trails.open.as_mut() {
            open.state.label_cancel();
            open.label = None;
            open.editor_focus = None;
            open.refocus = true;
        }
        cx.notify();
    }

    fn trails_summary_choose(
        &mut self,
        choice: SummaryChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.trails.open.as_mut() else {
            return;
        };
        open.state.summary_choose(choice);
        if choice == SummaryChoice::Custom {
            let editor = open
                .custom
                .get_or_insert_with(|| cx.new(|cx| Composer::field("", cx)))
                .clone();
            editor.update(cx, |c, cx| c.focus(window, cx));
            open.editor_focus = window.focused(cx);
        } else {
            open.editor_focus = None;
            open.refocus = true;
        }
        cx.notify();
    }

    fn trails_summary_step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let next = self
            .trails
            .open
            .as_ref()
            .and_then(|o| o.state.summary_choice())
            .map(|c| c.step(delta));
        if let Some(choice) = next {
            self.trails_summary_choose(choice, window, cx);
        }
    }

    fn trails_summary_confirm(&mut self, cx: &mut Context<Self>) {
        let instructions = self
            .trails
            .open
            .as_ref()
            .and_then(|o| o.custom.as_ref())
            .map(|c| c.read(cx).value().to_owned())
            .unwrap_or_default();
        let actions = self
            .trails
            .open
            .as_mut()
            .map(|o| o.state.summary_confirm(&instructions))
            .unwrap_or_default();
        self.trails_summary_close();
        self.trails_run(actions, cx);
    }

    fn trails_summary_cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.trails.open.as_mut() {
            open.state.summary_cancel();
        }
        self.trails_summary_close();
        cx.notify();
    }

    fn trails_summary_close(&mut self) {
        if let Some(open) = self.trails.open.as_mut() {
            open.custom = None;
            open.editor_focus = None;
            open.refocus = true;
        }
    }

    /// A worker's answer for an entry of the tree opened as `epoch`.
    fn trails_preview_landed(&mut self, epoch: u64, answer: PreviewAnswer, cx: &mut Context<Self>) {
        let Some(open) = self.trails.open.as_mut().filter(|o| o.epoch == epoch) else {
            return;
        };
        if let Some(tree) = open.tree.clone() {
            open.state.preview_landed(answer, &tree);
            cx.notify();
        }
    }

    fn trails_spawn(&mut self, job: PreviewJob, epoch: u64, cx: &mut Context<Self>) {
        let answer = cx.background_executor().spawn(async move { job.run() });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            this.update(cx, |d, cx| d.trails_preview_landed(epoch, answer, cx))
                .ok();
        })
        .detach();
    }

    /// Every key while the window is up (the parent hands them all here, before anything else).
    /// Typing in the search box and the editors is left to them; the window's chords work from
    /// anywhere, its letter keys while nothing is being typed.
    pub(super) fn trails_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &event.keystroke;
        let m = k.modifiers;
        let key = k.key.as_str();
        let Some(open) = self.trails.open.as_mut() else {
            if key == "escape" {
                self.trails_close(cx);
                cx.stop_propagation();
            }
            return;
        };
        if m.control && m.shift && !m.alt && key == "b" {
            self.trails_close(cx);
            cx.stop_propagation();
            return;
        }
        // The label field: Esc cancels, everything else is typing (Enter saves, see
        // `trails_label_changed`).
        if open.state.label_edit().is_some() {
            if key == "escape" {
                self.trails_label_cancel(cx);
                cx.stop_propagation();
            }
            return;
        }
        // Plain Enter stays available for multiline instructions. Ctrl/⌘+Enter commits
        // directly from the custom field; Tab returns to the choices without changing them.
        if open.state.summary_choice().is_some() {
            let editing = open.typing(window, cx);
            match key {
                "escape" => self.trails_summary_cancel(cx),
                "enter" if editing && (m.control || m.platform) && !m.alt && !m.shift => {
                    self.trails_summary_confirm(cx)
                }
                "tab" if editing => {
                    open.refocus = true;
                    cx.notify();
                }
                _ if editing => return,
                "up" => self.trails_summary_step(-1, window, cx),
                "down" => self.trails_summary_step(1, window, cx),
                "enter" => self.trails_summary_confirm(cx),
                _ => {}
            }
            cx.stop_propagation();
            return;
        }
        if key == "escape"
            && let Some(drag) = open.resize.take()
        {
            if drag.wide {
                open.wide_share = drag.share;
            } else {
                open.stack_share = drag.share;
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if open.menu.is_some() {
            open.menu = None;
            cx.notify();
            if key == "escape" {
                cx.stop_propagation();
                return;
            }
        }
        let Some(input) = open.input.clone() else {
            return;
        };
        let typing = open.typing(window, cx);
        let searching = open.searching(window, cx);
        let reading = open.preview_visible && open.preview_focus.is_focused(window);
        let plain = !m.control && !m.alt && !m.platform && !m.shift;
        let only_shift = !m.control && !m.alt && !m.platform && m.shift;

        if key == "escape" {
            if input.summarizing {
                // omp re-shows the tree: cancel the summary but stay in the window.
                self.trails_run(vec![TreeAction::CancelSummary], cx);
            } else if typing || reading {
                // Esc leaves the editor/reading pane before closing the workspace.
                open.refocus = true;
                cx.notify();
            } else {
                self.trails_close(cx);
            }
            cx.stop_propagation();
            return;
        }

        // Chords: they work from the search box too.
        let filter = (m.alt && !m.control && !m.shift && !m.platform)
            .then_some(match key {
                "c" => Some(Filter::Conversation),
                "d" => Some(Filter::Default),
                "t" => Some(Filter::NoTools),
                "u" => Some(Filter::UserOnly),
                "l" => Some(Filter::Labeled),
                "a" => Some(Filter::All),
                _ => None,
            })
            .flatten();
        if let Some(filter) = filter {
            self.trails_filter(filter, cx);
            cx.stop_propagation();
            return;
        }
        if m.control && !m.alt && !m.platform && key == "o" {
            if let Some(open) = self.trails.open.as_mut() {
                open.state.cycle_filter(if m.shift { -1 } else { 1 });
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        if (m.control && !m.alt && !m.shift && !m.platform && key == "f")
            || (plain && key == "/" && !typing)
        {
            self.trails_focus_search(window, cx);
            cx.stop_propagation();
            return;
        }
        if key == "tab" && (plain || only_shift) && open.preview_visible {
            if reading || only_shift {
                open.focus.focus(window, cx);
            } else {
                open.preview_focus.focus(window, cx);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if reading {
            let clipboard = (m.control || m.platform) && !m.alt && !m.shift;
            match key {
                "a" if clipboard => {
                    if open.history.select_all() {
                        cx.notify();
                    }
                }
                "c" if clipboard => self.trails_reader_copy(cx),
                _ if plain && open.history.scroll_key(key) => cx.notify(),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        let mv = match (key, plain, m.alt && !m.control && !m.shift && !m.platform) {
            ("up", true, _) => Some(Move::Step(-1)),
            ("down", true, _) => Some(Move::Step(1)),
            ("pageup", true, _) => Some(Move::Page(-1)),
            ("pagedown", true, _) => Some(Move::Page(1)),
            ("up", _, true) => Some(Move::Turn { forward: false }),
            ("down", _, true) => Some(Move::Turn { forward: true }),
            ("left", true, _) if !searching => Some(Move::Page(-1)),
            ("right", true, _) if !searching => Some(Move::Page(1)),
            ("home", true, _) if !searching => Some(Move::Home),
            ("end", true, _) if !searching => Some(Move::End),
            ("[", true, _) if !searching => Some(Move::Branch { forward: false }),
            ("]", true, _) if !searching => Some(Move::Branch { forward: true }),
            _ => None,
        };
        if let Some(mv) = mv {
            if let Some(open) = self.trails.open.as_mut() {
                open.state.go_move(&input.view(), mv);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if key == "enter" && (plain || only_shift) {
            if let Some(r) = self.trails_selected() {
                self.trails_go(r, only_shift, cx);
            }
            cx.stop_propagation();
            return;
        }
        if searching {
            return;
        }
        // Letter commands: only while the graph has the keyboard.
        if m.control && !m.alt && !m.shift && !m.platform && key == "c" && !typing {
            self.trails_close(cx);
            cx.stop_propagation();
            return;
        }
        if plain && key == "f" {
            if let Some(r) = self.trails_selected() {
                self.trails_fork(r, cx);
            }
            cx.stop_propagation();
            return;
        }
        let search_empty = self
            .trails
            .open
            .as_ref()
            .is_none_or(|o| label_ok(false, o.state.search()));
        if (plain || only_shift) && key == "l" && search_empty {
            if let Some(r) = self.trails_selected() {
                self.trails_label(r, window, cx);
            }
            cx.stop_propagation();
        }
    }

    /// The window: a dimmed backdrop that closes it, and the tree on it.
    pub(super) fn trails_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let Some(input) = self.desktop.trails_input() else {
            return div();
        };
        let input = Rc::new(input);
        if self
            .trails
            .open
            .as_ref()
            .is_some_and(|o| o.epoch != input.epoch)
        {
            self.release_trails(cx);
        }
        let open = self
            .trails
            .open
            .get_or_insert_with(|| Open::new(input.epoch, cx));
        open.input = Some(input.clone());
        open.tree = input.tree.clone();
        open.state.sync(&input);
        let job = if open.preview_visible {
            open.state.preview_job(&input)
        } else {
            None
        };
        if open.preview_visible {
            preview::sync(open, &input);
        }
        let epoch = open.epoch;

        // The panel owns the keyboard unless the search box or an editor is being typed in.
        if open.refocus {
            open.refocus = false;
            if open.search_focus.is_none() {
                open.search.update(cx, |s, cx| s.focus(window, cx));
                open.search_focus = window.focused(cx);
            }
            open.focus.focus(window, cx);
        } else if !open.typing(window, cx)
            && !open.focus.is_focused(window)
            && !open.preview_focus.is_focused(window)
        {
            open.focus.focus(window, cx);
        }

        let viewport = window.viewport_size();
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        let width = (vw - 28.).min(MAX_W);
        let height = (vh - 32.).clamp(0., 1070.);
        let wide = width >= SIDE_BY_SIDE;
        let measured = f32::from(open.scroll.bounds().size.height);
        let list_height = if measured > 0. {
            measured
        } else {
            (height - 185.).max(0.)
        };
        open.state
            .set_page(((list_height / graph::SLOT_AVG) as usize).max(1));
        graph::settle(open);
        if open.want != Want::None && open.state.layout().is_some_and(|l| !l.rows.is_empty()) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }

        if let Some(job) = job {
            self.trails_spawn(job, epoch, cx);
        }
        let Some(open) = self.trails.open.as_ref() else {
            return div();
        };
        let view = input.view();

        let body = div()
            .id("history-workspace")
            .track_scroll(&open.split_bounds)
            .relative()
            .flex()
            .when(!wide, |b| b.flex_col())
            .flex_1()
            .min_h_0()
            .items_stretch()
            .overflow_hidden()
            .p_2()
            .bg(rgb(0x09111d))
            .child(graph::list(open, &input, &view, cx))
            .when(open.preview_visible, |b| {
                b.child(divider(open, wide, cx)).child(
                    preview::pane(open, &input, &view, window, cx)
                        .when(wide, |p| p.w(relative(open.wide_share)))
                        .when(!wide, |p| p.h(relative(open.stack_share))),
                )
            })
            .when_some(open.resize, |b, drag| b.child(drag_capture(drag, cx)));
        let focus = open.focus.clone();
        let card = column()
            .relative()
            .w(px(width.max(0.)))
            .h(px(height))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(0x527fab))
            .rounded_xl()
            .overflow_hidden()
            .shadow_lg()
            .child(header(open, &input, cx))
            .child(toolbar(open, cx))
            .when_some(input.busy, |c, busy| {
                c.child(busy_strip(busy, input.summarizing, cx))
            })
            .child(body)
            .child(footer(wide))
            .when_some(
                graph::menu(
                    open,
                    &input,
                    &view,
                    viewport,
                    size(px(width), px(height)),
                    cx,
                ),
                |c, menu| c.child(menu),
            )
            .when_some(dialogs::overlay(open, cx), |c, dialog| c.child(dialog))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                // A click on nothing in particular puts the keyboard on the panel; the search
                // box and the editors keep the focus they just took.
                if !window.default_prevented() {
                    focus.focus(window, cx);
                }
                cx.stop_propagation();
            });
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x030813bb))
            .flex()
            .items_center()
            .justify_center()
            .track_focus(&open.focus)
            .on_mouse_move(cx.listener(|d, e: &MouseMoveEvent, w, cx| {
                if e.pressed_button != Some(MouseButton::Left) {
                    d.trails_reader_clear_drag();
                } else if d.trails.open.as_ref().is_some_and(|o| {
                    o.history.selection.dragging && !o.history.selection.autoscroll
                }) {
                    d.trails_reader_drag_scroll(w, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|d, _, _, _| d.trails_reader_clear_drag()),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|d, _, _, _| d.trails_reader_clear_drag()),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| d.trails_close(cx)),
            )
            .child(card)
    }
}

fn divider(open: &Open, wide: bool, cx: &Context<Deck>) -> Stateful<Div> {
    let cursor = if wide {
        CursorStyle::ResizeLeftRight
    } else {
        CursorStyle::ResizeUpDown
    };
    let active = open.resize.is_some();
    let rule = div()
        .absolute()
        .bg(rgb(LINE))
        .when(wide, |d| d.h_full().w(px(1.)))
        .when(!wide, |d| d.w_full().h(px(1.)));
    let handle = div()
        .rounded_full()
        .bg(rgb(if active { BLUE } else { 0x527fab }))
        .group_hover("history-divider", |s| s.bg(rgb(BLUE)))
        .when(wide, |d| d.h(px(32.)).w(px(4.)))
        .when(!wide, |d| d.w(px(32.)).h(px(4.)));
    div()
        .id("history-divider")
        .group("history-divider")
        .relative()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .when(wide, |d| d.w(px(DIVIDER)))
        .when(!wide, |d| d.h(px(DIVIDER)))
        .cursor(cursor)
        .tooltip(crate::inventory::tip(
            "Drag to resize the graph and preview. Double-click to reset.",
        ))
        .child(rule)
        .child(handle)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |d, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let Some(open) = d.trails.open.as_mut() else {
                    return;
                };
                let share = if wide {
                    &mut open.wide_share
                } else {
                    &mut open.stack_share
                };
                if e.click_count >= 2 {
                    *share = if wide { WIDE_SHARE } else { STACK_SHARE };
                    open.resize = None;
                } else {
                    let bounds = open.split_bounds.bounds();
                    let span = if wide {
                        bounds.size.width
                    } else {
                        bounds.size.height
                    };
                    open.resize = Some(Resize {
                        wide,
                        start: if wide { e.position.x } else { e.position.y },
                        share: *share,
                        span: f32::from(span).max(1.),
                    });
                    open.history.selection.dragging = false;
                }
                cx.notify();
            }),
        )
}

fn drag_capture(drag: Resize, cx: &Context<Deck>) -> impl IntoElement {
    let view = cx.weak_entity();
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            window.set_window_cursor_style(if drag.wide {
                CursorStyle::ResizeLeftRight
            } else {
                CursorStyle::ResizeUpDown
            });
            let moved = view.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    let _ = moved.update(cx, |d, cx| {
                        if e.pressed_button == Some(MouseButton::Left) {
                            d.trails_resize(e.position, cx);
                            cx.stop_propagation();
                        } else if let Some(open) = d.trails.open.as_mut() {
                            open.resize = None;
                            cx.notify();
                        }
                    });
                }
            });
            let released = view.clone();
            window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                    let _ = released.update(cx, |d, cx| {
                        d.trails_resize(e.position, cx);
                        if let Some(open) = d.trails.open.as_mut() {
                            open.resize = None;
                            cx.notify();
                        }
                    });
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

/// Title, stats and the live badge.
fn header(open: &Open, input: &TrailsInput, cx: &Context<Deck>) -> Div {
    let stats = open.state.layout().map(|l| l.stats);
    row()
        .flex_shrink_0()
        .px_4()
        .py_3()
        .gap_3()
        .border_b_1()
        .border_color(rgb(LINE))
        .child(icon("\u{e408}").text_color(rgb(BLUE)))
        .child(heading("Session history").flex_shrink_0())
        .child(
            label(input.head.title.clone())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(MUTED)),
        )
        .when_some(stats, |h, s| {
            h.child(badge(format!("{} entries", fmt_count(s.entries)), MUTED))
                .child(badge(format!("{} branches", fmt_count(s.tips)), BLUE))
        })
        .when(input.live_leaf.is_some(), |h| {
            h.child(badge("● Live".to_owned(), TEAL))
        })
        .child(
            button("trails-close")
                .flex_shrink_0()
                .child(icon("\u{e1b2}").text_size(px(15.)))
                .child("Close")
                .on_click(cx.listener(|d, _, _, cx| d.trails_close(cx))),
        )
}

/// A small outlined fact: key figures of the header, tags of the preview.
fn badge(text: String, color: u32) -> Div {
    div()
        .flex_shrink_0()
        .px_2()
        .py(px(1.))
        .rounded_md()
        .border_1()
        .border_color(rgb(color))
        .text_size(px(11.))
        .text_color(rgb(color))
        .child(text)
}

/// Filter tabs, the search box and the match count.
fn toolbar(open: &Open, cx: &Context<Deck>) -> Div {
    let active = open.state.filter();
    let counts = open.state.match_count();
    let query = !open.state.search().trim().is_empty();
    let shown = open
        .state
        .layout()
        .map(|l| (l.stats.shown, l.stats.entries));
    let mut tabs = row().gap_1().flex_shrink_0();
    for (i, f) in Filter::ALL.into_iter().enumerate() {
        tabs = tabs.child(
            button(("trails-filter", i))
                .text_size(px(12.))
                .when(f == active, |b| {
                    b.bg(rgb(SELECT))
                        .border_color(rgb(BLUE))
                        .text_color(rgb(INK))
                })
                .child(f.title())
                .on_click(cx.listener(move |d, _, _, cx| d.trails_filter(f, cx))),
        );
    }
    let to_leaf = open.state.layout().is_some_and(|l| l.leaf_row.is_some());
    column()
        .flex_shrink_0()
        .gap_2()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(rgb(LINE))
        .child(
            row()
                .child(tabs)
                .child(div().flex_1())
                .child(label(active.hint()).truncate().text_size(px(11.)))
                .when(to_leaf, |r| {
                    r.child(
                        button("trails-current")
                            .flex_shrink_0()
                            .text_color(rgb(TEAL))
                            .child(icon("\u{e0ac}").text_size(px(13.)))
                            .child("Find current")
                            .on_click(cx.listener(|d, _, _, cx| d.trails_to_leaf(cx))),
                    )
                })
                .child(
                    button("trails-preview-toggle")
                        .flex_shrink_0()
                        .child(if open.preview_visible {
                            "Hide preview"
                        } else {
                            "Show preview"
                        })
                        .on_click(cx.listener(|d, _, w, cx| d.trails_preview_toggle(w, cx))),
                ),
        )
        .child(
            row()
                .child(div().flex_1().min_w(px(140.)).child(open.search.clone()))
                .child(match (counts, query) {
                    (Some((m, n)), _) => {
                        label(format!("{} of {} match", fmt_count(m), fmt_count(n)))
                            .flex_shrink_0()
                            .text_color(rgb(GOLD))
                    }
                    (None, true) => label("No matches").flex_shrink_0().text_color(rgb(MUTED)),
                    (None, false) => label(
                        shown
                            .map(|(s, e)| format!("{} of {} entries", fmt_count(s), fmt_count(e)))
                            .unwrap_or_default(),
                    )
                    .flex_shrink_0(),
                }),
        )
}

/// What the session is busy with; summarizing can be cancelled.
fn busy_strip(text: &'static str, summarizing: bool, cx: &Context<Deck>) -> Div {
    row()
        .flex_shrink_0()
        .px_4()
        .py_2()
        .bg(rgb(0x2a2414))
        .border_b_1()
        .border_color(rgb(GOLD))
        .child(icon("\u{e152}").text_size(px(14.)).text_color(rgb(GOLD)))
        .child(div().flex_1().text_color(rgb(GOLD)).child(text))
        .when(summarizing, |r| {
            r.child(
                button("trails-cancel-summary")
                    .text_color(rgb(GOLD))
                    .border_color(rgb(GOLD))
                    .child("Cancel summary")
                    .on_click(
                        cx.listener(|d, _, _, cx| {
                            d.trails_run(vec![TreeAction::CancelSummary], cx)
                        }),
                    ),
            )
        })
}

/// The keyboard map, as omp's tree has it.
fn footer(wide: bool) -> Div {
    let hint = |keys: &'static str, what: &'static str| {
        row()
            .gap_1()
            .child(
                div()
                    .px_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(LINE))
                    .text_color(rgb(INK))
                    .child(keys),
            )
            .child(what)
    };
    row()
        .flex_shrink_0()
        .px_4()
        .py_2()
        .gap_3()
        .flex_wrap()
        .border_t_1()
        .border_color(rgb(LINE))
        .text_size(px(11.))
        .text_color(rgb(MUTED))
        .child(hint("↑↓", "move"))
        .child(hint("Alt+↑↓", "messages"))
        .child(hint("[ ]", "branches"))
        .child(hint("Enter", "move session"))
        .child(hint("Shift+Enter", "summarize & move"))
        .child(hint("F", "fork"))
        .child(hint("L", "label"))
        .child(hint("/", "search"))
        .child(hint("Tab", "preview"))
        .when(wide, |f| {
            f.child(hint("Alt+C D T U L A", "filter"))
                .child(hint("Ctrl+O", "cycle filters"))
        })
        .child(hint("Esc", "close"))
}
