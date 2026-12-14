//! The session tree ("trails") window, drawn natively. The tree, the filter and search results,
//! the selection rules, the gates of Go here / Fork / Re-answer / labels, the branch-summary
//! question and what each action does all come from [`desktop::Desktop`] and the policy modules
//! it re-exports ([`desktop::trails`]); this module owns the widgets, the graph painting, the
//! keyboard map and the focus.

mod dialogs;
mod graph;
mod preview;

use std::{collections::HashSet, rc::Rc, sync::Arc};

use deck_core::tree::SessionTree;
use desktop::trails::{
    Filter, Move, PreviewAnswer, PreviewJob, SummaryChoice, TrailsInput, TrailsState, TreeAction,
    TreeInput, Want, fmt_count, label_ok,
};
use gpui::{prelude::*, *};

use super::{
    Composer, Deck,
    search::{Changed, Search},
};
use crate::chrome::{
    BLUE, GOLD, INK, LINE, MUTED, PANEL, SELECT, TEAL, button, column, heading, icon, ink as rgb,
    label, row,
};

/// Widest and narrowest the window gets, like the legacy tree window.
const MIN_W: f32 = 680.;
const MAX_W: f32 = 1500.;
/// Below this width the preview pane gives way to the list.
const SPLIT_W: f32 = 920.;

/// Tree window state of the deck: `Some` after the first frame of an open tree.
#[derive(Default)]
pub(super) struct Trails {
    open: Option<Open>,
}

/// A right-click menu on a row.
struct RowMenu {
    row: usize,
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
    reading: ScrollHandle,
    /// The panel's own focus: the keys the window handles (letters, arrows) apply while it has
    /// the focus, the search box and the editors take their own typing.
    focus: FocusHandle,
    /// The focus of the search box and of the open editor, captured when they were focused.
    search_focus: Option<FocusHandle>,
    editor_focus: Option<FocusHandle>,
    /// The panel takes the focus back in the next frame.
    refocus: bool,
    menu: Option<RowMenu>,
    /// The preview's expanded tool / thinking cards of the entry in `shown`.
    expanded: HashSet<usize>,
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
            reading: ScrollHandle::new(),
            focus: cx.focus_handle(),
            search_focus: None,
            editor_focus: None,
            refocus: true,
            menu: None,
            expanded: HashSet::new(),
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
    /// Dismisses the window; the session's tab gets the keyboard back.
    pub(super) fn trails_close(&mut self, cx: &mut Context<Self>) {
        self.trails.open = None;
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

    fn trails_menu(&mut self, r: usize, cx: &mut Context<Self>) {
        self.trails_select(r, cx);
        if let Some(open) = self.trails.open.as_mut() {
            open.menu = Some(RowMenu { row: r });
            cx.notify();
        }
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

    fn trails_toggle_item(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(open) = self.trails.open.as_mut()
            && !open.expanded.remove(&i)
        {
            open.expanded.insert(i);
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
        // The summary question owns the keys while it is open.
        if open.state.summary_choice().is_some() {
            let editing = open.typing(window, cx);
            match key {
                "escape" => self.trails_summary_cancel(cx),
                "tab" if editing => {
                    open.refocus = true;
                    cx.notify();
                }
                _ if editing => return,
                "up" => self.trails_summary_step(-1, window, cx),
                "down" => self.trails_summary_step(1, window, cx),
                "enter" if open.state.summary_choice() == Some(SummaryChoice::Custom) => {
                    self.trails_summary_choose(SummaryChoice::Custom, window, cx)
                }
                "enter" => self.trails_summary_confirm(cx),
                _ => {}
            }
            cx.stop_propagation();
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
        let plain = !m.control && !m.alt && !m.platform && !m.shift;
        let only_shift = !m.control && !m.alt && !m.platform && m.shift;

        if key == "escape" {
            if input.summarizing {
                // omp re-shows the tree: cancel the summary but stay in the window.
                self.trails_run(vec![TreeAction::CancelSummary], cx);
            } else if typing {
                // Esc in the box leaves it; the next one closes the window.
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
        if m.control && !m.alt && !m.shift && !m.platform && key == "f" {
            self.trails_focus_search(window, cx);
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
        // Letter commands: only while nothing is being typed.
        if plain && key == "/" {
            self.trails_focus_search(window, cx);
            cx.stop_propagation();
            return;
        }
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
            self.trails.open = None;
        }
        let open = self
            .trails
            .open
            .get_or_insert_with(|| Open::new(input.epoch, cx));
        open.input = Some(input.clone());
        open.tree = input.tree.clone();
        open.state.sync(&input);
        let job = open.state.preview_job(&input);
        let epoch = open.epoch;

        // The panel owns the keyboard unless the search box or an editor is being typed in.
        if open.refocus {
            open.refocus = false;
            if open.search_focus.is_none() {
                open.search.update(cx, |s, cx| s.focus(window, cx));
                open.search_focus = window.focused(cx);
            }
            open.focus.focus(window, cx);
        } else if !open.typing(window, cx) && !open.focus.is_focused(window) {
            open.focus.focus(window, cx);
        }

        // The entry the preview shows changed: its cards start collapsed, at the top.
        let selected_id = {
            let view = input.view();
            view.tree.and_then(|tree| {
                open.state.selected_row(tree).and_then(|r| {
                    open.state
                        .layout()
                        .map(|l| tree.nodes[l.rows[r].node].id.clone())
                })
            })
        };
        if open.shown != selected_id {
            open.shown = selected_id;
            open.expanded.clear();
            open.reading.set_offset(point(px(0.), px(0.)));
        }

        let viewport = window.viewport_size();
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        let width = (vw * 0.78).clamp(MIN_W, MAX_W).min((vw - 48.).max(560.));
        let height = (vh * 0.84).clamp(440., 1050.).min((vh - 48.).max(360.));
        let wide = width >= SPLIT_W;
        open.state.set_page(
            (((height - 190.) / graph::SLOT_AVG) as usize)
                .saturating_sub(1)
                .max(1),
        );
        graph::settle(open);

        if let Some(job) = job {
            self.trails_spawn(job, epoch, cx);
        }
        let Some(open) = self.trails.open.as_ref() else {
            return div();
        };
        let view = input.view();

        let body = row()
            .flex_1()
            .min_h_0()
            .gap_0()
            .items_stretch()
            .overflow_hidden()
            .child(graph::list(open, &input, &view, cx))
            .when(wide, |b| {
                b.child(
                    preview::pane(open, &input, &view, (width * 0.42).clamp(340., 640.), cx)
                        .border_l_1()
                        .border_color(rgb(LINE)),
                )
            });
        let focus = open.focus.clone();
        let card = column()
            .relative()
            .w(px(width))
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
            .child(footer())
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
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| d.trails_close(cx)),
            )
            .child(card)
    }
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
        .child(heading("Session tree"))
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
            h.child(badge("● live".to_owned(), TEAL))
        })
        .child(
            button("trails-close")
                .px_1()
                .child(icon("\u{e1b2}").text_size(px(15.)))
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
                            .child("Current")
                            .on_click(cx.listener(|d, _, _, cx| d.trails_to_leaf(cx))),
                    )
                }),
        )
        .child(
            row()
                .child(div().flex_1().min_w(px(200.)).child(open.search.clone()))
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
                    .child("Cancel")
                    .on_click(
                        cx.listener(|d, _, _, cx| {
                            d.trails_run(vec![TreeAction::CancelSummary], cx)
                        }),
                    ),
            )
        })
}

/// The keyboard map, as omp's tree has it.
fn footer() -> Div {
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
        .child(hint("Enter", "go here"))
        .child(hint("Shift+Enter", "summarize & go"))
        .child(hint("F", "fork"))
        .child(hint("L", "label"))
        .child(hint("/", "search"))
        .child(hint("Alt+C D T U L A", "filter"))
        .child(hint("Ctrl+O", "cycle"))
        .child(hint("Esc", "close"))
}
