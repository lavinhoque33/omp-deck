use super::{
    Deck, NativeAction,
    chrome::*,
    search::{Changed, Search},
};
use crate::chrome::ink as rgb;
use deck_service::session_actions::{self, ActionCtx, Availability, Kind};
use desktop::{LoadState, ModelRow, PickerAction};
use gpui::{prelude::*, *};
use std::{cell::Cell, rc::Rc, time::Duration};

mod failed_run;
mod limits;
mod models;
mod runs;
mod shortcuts;
mod tips;
pub(super) use runs::RunsMenu;
use shortcuts::Shortcut;
pub(super) use shortcuts::command_overlay;
pub(super) use tips::{Insights, Side, offset_tip};
use tips::{StatusTip, dock_tip};

fn dock_glyph(glyph: &'static str, color: u32) -> Div {
    icon(glyph)
        .flex_shrink_0()
        .text_size(rems(1.))
        .text_color(rgb(color))
}

fn dock_chip(id: impl Into<ElementId>, glyph: &'static str, color: u32) -> Stateful<Div> {
    readout(id, color).child(dock_glyph(glyph, color))
}

fn readout(id: impl Into<ElementId>, color: u32) -> Stateful<Div> {
    let tone = rgb(color);
    row()
        .id(id)
        .relative()
        .cursor_pointer()
        .h(rems(1.86))
        .flex_shrink_0()
        .min_w_0()
        .max_w_full()
        .pl(px(9.))
        .pr(px(6.))
        .gap(px(4.))
        .rounded(px(4.))
        .text_color(rgb(INK))
        .bg(linear_gradient(
            90.,
            linear_color_stop(tone.alpha(0.23), 0.),
            linear_color_stop(tone.alpha(0.04), 1.),
        ))
        .hover(lift)
        .active(move |s| s.bg(tone.alpha(0.28)))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .rounded_l(px(4.))
                .w(px(3.))
                .bg(tone),
        )
}

fn dock_text(text: impl Into<SharedString>) -> Div {
    div().min_w_0().truncate().child(text.into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DockMenu {
    Compact,
    Shake,
    More,
}

#[derive(Clone, Copy)]
enum DockPick {
    Command(&'static str),
    Shell,
    Menu(DockMenu),
    Palette,
}

struct DockAction {
    title: &'static str,
    glyph: &'static str,
    kind: Option<Kind>,
    pick: DockPick,
    hint: &'static str,
}

impl DockAction {
    const fn command(
        title: &'static str,
        glyph: &'static str,
        kind: Kind,
        id: &'static str,
        hint: &'static str,
    ) -> Self {
        Self {
            title,
            glyph,
            kind: Some(kind),
            pick: DockPick::Command(id),
            hint,
        }
    }

    fn disabled(&self, ctx: &ActionCtx) -> Option<&'static str> {
        match self
            .kind
            .map(|kind| session_actions::availability(kind, ctx))
        {
            Some(Availability::Disabled(why)) => Some(why),
            _ => None,
        }
    }
}

const TREE: DockAction = DockAction::command(
    "Tree",
    "\u{e408}",
    Kind::Tree,
    "session.tree",
    "Browse the session's branches (Ctrl+Shift+B).",
);
const COMPACT: &str = "\u{e43c}";
const SHAKE: &str = "\u{e223}";
const PALETTE: DockAction = DockAction {
    title: "Command palette",
    glyph: "\u{e0b6}",
    kind: None,
    pick: DockPick::Palette,
    hint: "Find any action (Ctrl+Shift+K).",
};
const DOCK_ACTIONS: &[DockAction] = &[
    DockAction::command(
        "Stop",
        "\u{e167}",
        Kind::Stop,
        "session.stop_turn",
        "Stop the current turn (Esc). Before the first output, omp may return the prompt to the composer.",
    ),
    DockAction::command(
        "Retry",
        "\u{e148}",
        Kind::Retry,
        "session.retry",
        "Retry the failed turn.",
    ),
    DockAction::command(
        "Plan mode",
        "\u{e110}",
        Kind::PlanMode,
        "session.plan",
        "Toggle plan mode.",
    ),
    DockAction::command(
        "Handoff",
        "\u{e5c0}",
        Kind::Handoff,
        "session.handoff_focus",
        "Hand off to a fresh context, with an optional focus.",
    ),
    DockAction {
        title: "Compact",
        glyph: COMPACT,
        kind: Some(Kind::Compact),
        pick: DockPick::Menu(DockMenu::Compact),
        hint: "Choose how to compact the context.",
    },
    DockAction {
        title: "Shake",
        glyph: SHAKE,
        kind: Some(Kind::Shake),
        pick: DockPick::Menu(DockMenu::Shake),
        hint: "Choose what heavy content to remove from the context.",
    },
    DockAction::command(
        "Fork",
        "\u{e28d}",
        Kind::Fork,
        "session.fork",
        "Fork into a new tab.",
    ),
    TREE,
    DockAction {
        title: "Changes",
        glyph: "\u{e317}",
        kind: None,
        pick: DockPick::Command("view.changes"),
        hint: "Review changes in this project (Ctrl+Shift+G).",
    },
    DockAction {
        title: "Browser",
        glyph: "\u{e0e8}",
        kind: None,
        pick: DockPick::Command("view.browser"),
        hint: "Watch and use the page the agent has open (Ctrl+Shift+O).",
    },
    DockAction {
        title: "Files",
        glyph: "\u{e0cb}",
        kind: None,
        pick: DockPick::Command("view.files"),
        hint: "Read and search this project's files (Ctrl+Shift+F).",
    },
    DockAction {
        title: "Shell",
        glyph: "\u{e181}",
        kind: None,
        pick: DockPick::Shell,
        hint: "Work in a shell of your own in this folder (Ctrl+Shift+J).",
    },
    DockAction {
        title: "More",
        glyph: "\u{e0b6}",
        kind: None,
        pick: DockPick::Menu(DockMenu::More),
        hint: "Rename, copy, export, or open the command palette.",
    },
];

impl DockMenu {
    fn actions(self) -> &'static [DockAction] {
        const COMPACTION: &[DockAction] = &[
            DockAction::command(
                "Compact",
                COMPACT,
                Kind::Compact,
                "session.compact",
                "Summarize the context.",
            ),
            DockAction::command(
                "Compact (soft)",
                COMPACT,
                Kind::Compact,
                "session.compact_soft",
                "Compact with omp's soft mode.",
            ),
            DockAction::command(
                "Snapcompact",
                COMPACT,
                Kind::Compact,
                "session.compact_snap",
                "Compact using a snapshot.",
            ),
            DockAction::command(
                "Compact with focus…",
                "\u{e1f9}",
                Kind::Compact,
                "session.compact_focus",
                "Specify what the compaction should preserve.",
            ),
        ];
        const SHAKING: &[DockAction] = &[
            DockAction::command(
                "Shake tool results + large blocks",
                SHAKE,
                Kind::Shake,
                "session.shake",
                "Elide tool results and other large blocks.",
            ),
            DockAction::command(
                "Shake images",
                SHAKE,
                Kind::Shake,
                "session.shake_images",
                "Remove images from the context.",
            ),
            DockAction::command(
                "Shake thinking",
                SHAKE,
                Kind::Shake,
                "session.shake_thinking",
                "Remove thinking blocks from the context.",
            ),
        ];
        const MORE: &[DockAction] = &[
            TREE,
            DockAction::command(
                "Rename…",
                "\u{e1f9}",
                Kind::Rename,
                "session.rename",
                "Choose a new session title.",
            ),
            DockAction::command(
                "Auto-name",
                "\u{e412}",
                Kind::AutoName,
                "session.autoname",
                "Generate a session title.",
            ),
            DockAction::command(
                "Copy last response",
                "\u{e09e}",
                Kind::CopyLast,
                "session.copy_last",
                "Copy the latest assistant reply.",
            ),
            DockAction::command(
                "Export as HTML",
                "\u{e0b2}",
                Kind::Export,
                "session.export",
                "Export this session to HTML.",
            ),
            DockAction {
                title: "Usage…",
                glyph: "\u{e1bf}",
                kind: None,
                pick: DockPick::Command("view.usage"),
                hint: "Open provider usage and accounts (Ctrl+Shift+U).",
            },
            PALETTE,
        ];
        match self {
            Self::Compact => COMPACTION,
            Self::Shake => SHAKING,
            Self::More => MORE,
        }
    }
}

struct DockPopup {
    menu: Option<(DockMenu, Point<Pixels>)>,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
}

impl DockPopup {
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        if let Some(previous) = self.previous.take()
            && self.focus.is_focused(window)
        {
            window.focus(&previous, cx);
        }
        cx.notify();
    }
}

fn action_hint(
    action: &DockAction,
    disabled: Option<&'static str>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static + use<> {
    let DockAction { title, hint, .. } = *action;
    move |_, cx| {
        let body = disabled.map_or_else(|| hint.into(), |why| format!("{hint}\n{why}"));
        cx.new(|_| StatusTip(title, body)).into()
    }
}

fn action_button(action: &DockAction, disabled: Option<&'static str>) -> Stateful<Div> {
    let tone = match action.kind {
        Some(Kind::Stop) => 0xff8f8f,
        Some(Kind::Retry) => GOLD,
        _ => BLUE,
    };
    row()
        .id(action.title)
        .gap_1()
        .h(px(29.))
        .rounded_md()
        .border_1()
        .border_color(rgb(CONTROL_LINE))
        .bg(button_face(0x192a3f))
        .shadow(vec![
            BoxShadow::new(px(0.), px(1.), rgb(INK).alpha(0.09).into()).inset(),
            BoxShadow::new(px(0.), px(2.), gpui::black().alpha(0.22)).blur_radius(px(3.)),
        ])
        .text_size(rems(12. / 14.))
        .text_color(rgb(INK))
        .child(dock_glyph(action.glyph, tone))
        .w(px(105.))
        .flex_grow(1.)
        .px_2()
        .child(div().min_w_0().flex_1().truncate().child(action.title))
        .when(matches!(action.pick, DockPick::Menu(_)), |b| {
            b.child(
                icon("\u{e06d}")
                    .text_size(rems(11. / 14.))
                    .text_color(rgb(MUTED)),
            )
        })
        .when(disabled.is_some(), |b| {
            b.when(tone == 0xff8f8f, danger_face)
                .cursor_not_allowed()
                .opacity(0.48)
        })
        .when(disabled.is_none() && tone != BLUE, |b| {
            toned(b.cursor_pointer(), tone)
        })
        .when(disabled.is_none() && tone == BLUE, |b| {
            raised(b)
                .cursor_pointer()
                .hover(lift)
                .active(|s| s.bg(rgb(0x0b1523)).border_color(rgb(BLUE)))
        })
}

/// Hover waits briefly before opening and lingers before closing, so a pointer crossing the
/// composer toolbar or the gap to the menu never flickers it.
const HOVER_OPEN: Duration = Duration::from_millis(90);
const HOVER_CLOSE: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy)]
enum Over {
    Button,
    Panel,
    Flyout,
}

/// The composer's upward Actions menu: opened by hover, pinned by click or keyboard.
struct ActionsMenu {
    open: bool,
    /// Click or keyboard opened: stays until Escape, an outside click or a pick.
    pinned: bool,
    over_button: bool,
    over_panel: bool,
    over_flyout: bool,
    selected: usize,
    expanded: Option<DockMenu>,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    scroll: ScrollHandle,
    /// The trigger's bounds, recorded each paint, so the menu sits on its top edge.
    anchor: Rc<Cell<Bounds<Pixels>>>,
    timer: Option<Task<()>>,
}

impl ActionsMenu {
    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            open: false,
            pinned: false,
            over_button: false,
            over_panel: false,
            over_flyout: false,
            selected: 0,
            expanded: None,
            focus: cx.focus_handle(),
            previous: None,
            scroll: ScrollHandle::new(),
            anchor: Rc::default(),
            timer: None,
        }
    }

    fn reset(&mut self) {
        self.open = false;
        self.pinned = false;
        self.over_button = false;
        self.over_panel = false;
        self.over_flyout = false;
        self.selected = 0;
        self.expanded = None;
        self.timer = None;
    }

    fn hover(&mut self, over: Over, inside: bool, cx: &mut Context<Self>) {
        match over {
            Over::Button => self.over_button = inside,
            Over::Panel => self.over_panel = inside,
            Over::Flyout => self.over_flyout = inside,
        }
        let want = self.pinned || self.over_button || self.over_panel || self.over_flyout;
        if want == self.open {
            self.timer = None;
            return;
        }
        let delay = if want { HOVER_OPEN } else { HOVER_CLOSE };
        self.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |menu, cx| {
                if let Some(task) = menu.timer.take() {
                    task.detach();
                }
                let want = menu.pinned || menu.over_button || menu.over_panel || menu.over_flyout;
                if want != menu.open {
                    if want {
                        menu.open = true;
                    } else {
                        menu.reset();
                    }
                    cx.notify();
                }
            });
        }));
    }

    fn pin(&mut self, previous: Option<FocusHandle>, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        self.pinned = true;
        self.timer = None;
        self.previous = previous;
        crate::context_menu::focus_popup(&self.focus, window, cx);
        cx.notify();
    }

    fn toggle(
        &mut self,
        previous: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pinned {
            self.close(window, cx);
        } else {
            self.pin(previous, window, cx);
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.previous.take();
        let focused = self.focus.is_focused(window);
        self.reset();
        if focused && let Some(previous) = previous {
            window.focus(&previous, cx);
        }
        cx.notify();
    }

    fn expand(&mut self, menu: Option<DockMenu>, selected: usize) {
        self.expanded = menu;
        self.selected = selected;
        self.over_flyout = false;
    }

    fn step(&mut self, key: &str, items: &[Item], count: usize, parent: Option<usize>) {
        if count == 0 {
            return;
        }
        let at = self.selected.min(items.len() - 1);
        let row = if at < count { at } else { parent.unwrap_or(0) };
        match key {
            "left" if at >= count => self.selected = (at + 1).min(items.len() - 1),
            "left" => {
                if let DockPick::Menu(group) = items[row].action.pick
                    && items[row].disabled.is_none()
                {
                    self.expand(Some(group), count);
                }
            }
            "right" if at > count => self.selected = at - 1,
            "right" | "escape" => self.expand(None, row),
            _ => {
                let next = match key {
                    "up" => (row + count - 1) % count,
                    "down" => (row + 1) % count,
                    "home" => 0,
                    _ => count - 1,
                };
                self.expand(None, next);
                self.scroll.scroll_to_item(next);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Item {
    action: &'static DockAction,
    disabled: Option<&'static str>,
}

/// Main actions have stable indices. Flyout items follow them, nearest first.
fn items(context: &ActionCtx, expanded: Option<DockMenu>) -> (Vec<Item>, usize, Option<usize>) {
    let mut items =
        Vec::with_capacity(DOCK_ACTIONS.len() + expanded.map_or(0, |m| m.actions().len()));
    let mut parent = None;
    for action in DOCK_ACTIONS {
        if action
            .kind
            .is_some_and(|kind| !session_actions::visible(kind, context))
        {
            continue;
        }
        let disabled = action.disabled(context);
        if let DockPick::Menu(group) = action.pick
            && expanded == Some(group)
            && disabled.is_none()
        {
            parent = Some(items.len());
        }
        items.push(Item { action, disabled });
    }
    let count = items.len();
    if let (Some(_), Some(group)) = (parent, expanded) {
        for action in group.actions() {
            if !matches!(action.kind, Some(Kind::Tree)) {
                items.push(Item {
                    action,
                    disabled: action.disabled(context),
                });
            }
        }
    }
    (items, count, parent)
}

fn run(deck: &mut Deck, pick: DockPick, cx: &mut Context<Deck>) {
    match pick {
        DockPick::Command(id) => {
            deck.desktop.run_command_id(id);
            deck.request_focus = true;
            cx.notify();
        }
        DockPick::Shell => deck.press_shell(cx),
        DockPick::Palette => deck.command(NativeAction::Palette, cx),
        DockPick::Menu(_) => {}
    }
}

#[derive(IntoElement)]
pub(super) struct DockActions {
    deck: WeakEntity<Deck>,
    uid: Option<u64>,
    context: Option<ActionCtx>,
    named: bool,
    modal: bool,
    /// The quick menu's trigger focus handle and the composer's, for keyboard access.
    keys: Option<(FocusHandle, FocusHandle)>,
}

impl DockActions {
    /// Makes the quick menu's trigger reachable and operable from the keyboard:
    /// `trigger` receives focus from the composer, `back` is what Escape returns to.
    pub(super) fn keyboard(mut self, trigger: FocusHandle, back: FocusHandle) -> Self {
        self.keys = Some((trigger, back));
        self
    }

    /// Whether the quick menu has anything to show for the active tab.
    pub(super) fn available(&self) -> bool {
        !self.named && self.uid.is_some() && self.context.is_some()
    }

    fn pick(
        &self,
        state: &Entity<DockPopup>,
        pick: DockPick,
    ) -> impl Fn(&Point<Pixels>, &mut Window, &mut App) + 'static + use<> {
        let deck = self.deck.clone();
        let uid = self.uid;
        let state = state.clone();
        move |event, window, cx| {
            let _ = deck.update(cx, |d, cx| {
                if d.desktop.active() != uid {
                    return;
                }
                if let DockPick::Menu(menu) = pick {
                    state.update(cx, |popup, cx| {
                        popup.previous = window.focused(cx);
                        popup.menu = Some((menu, *event + point(px(0.), px(16.))));
                        crate::context_menu::focus_popup(&popup.focus, window, cx);
                        cx.notify();
                    });
                } else {
                    if state.read(cx).menu.is_some() {
                        state.update(cx, |popup, cx| popup.close(window, cx));
                    }
                    run(d, pick, cx);
                }
            });
        }
    }

    /// The details panel's full strip of actions, each with its menu opening below it.
    fn strip(self, window: &mut Window, cx: &mut App) -> AnyElement {
        let mut strip = row().max_w_full().flex_wrap().gap(px(5.)).flex_shrink_0();
        let Some((uid, context)) = self.uid.zip(self.context) else {
            return strip.into_any_element();
        };
        let key = "details-actions";
        // Separate the menu focus handle and discard an open menu beneath a modal.
        let popup_key = if self.modal { "blocked-details" } else { key };
        let state = window.use_keyed_state((popup_key, uid), cx, |_, cx| DockPopup {
            menu: None,
            focus: cx.focus_handle(),
            previous: None,
        });
        let menu = state.read(cx).menu;
        for action in DOCK_ACTIONS {
            if action
                .kind
                .is_some_and(|kind| !session_actions::visible(kind, &context))
            {
                continue;
            }
            let disabled = action.disabled(&context);
            let chip = action_button(action, disabled).when(menu.is_none() && !self.modal, |b| {
                b.hoverable_tooltip(action_hint(action, disabled))
            });
            strip = strip.child(chip.when(!self.modal && disabled.is_none(), |chip| {
                let pick = self.pick(&state, action.pick);
                if matches!(action.pick, DockPick::Menu(_)) {
                    chip.on_navigate(pick)
                } else {
                    chip.on_click(move |e, w, cx| pick(&e.position(), w, cx))
                }
            }));
        }
        if !self.modal
            && let Some((menu, position)) = menu
        {
            let focus = state.read(cx).focus.clone();
            let outside = state.clone();
            let viewport = window.viewport_size();
            let backdrop = div()
                .w(viewport.width)
                .h(viewport.height)
                .occlude()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    outside.update(cx, |popup, cx| popup.close(window, cx));
                    cx.stop_propagation();
                });
            let escape = state.clone();
            let mut list = panel()
                .occlude()
                .track_focus(&focus)
                .p_1()
                .gap(px(1.))
                .shadow_lg()
                .text_size(rems(12. / 14.))
                .on_key_down(move |event, window, cx| {
                    if event.keystroke.key == "escape" {
                        escape.update(cx, |popup, cx| popup.close(window, cx));
                    }
                    cx.stop_propagation();
                });
            let title = match menu {
                DockMenu::Compact => "Compact context",
                DockMenu::Shake => "Shake context",
                DockMenu::More => "Session actions",
            };
            list = list.child(
                heading(title)
                    .px_2()
                    .py_1()
                    .text_color(rgb(BLUE))
                    .border_b_1()
                    .border_color(rgb(LINE)),
            );
            for (i, action) in menu.actions().iter().enumerate() {
                let disabled = action.disabled(&context);
                let item = raised_button(("dock-menu-action", i))
                    .h(rems(1.86))
                    .py_0()
                    .gap_1()
                    .child(dock_glyph(action.glyph, BLUE))
                    .child(action.title)
                    .hoverable_tooltip(action_hint(action, disabled));
                list = list.child(if disabled.is_some() {
                    item.cursor_not_allowed().opacity(0.48)
                } else {
                    let pick = self.pick(&state, action.pick);
                    item.on_click(move |e, w, cx| pick(&e.position(), w, cx))
                });
            }
            strip = strip
                .child(
                    deferred(anchored().position(point(px(0.), px(0.))).child(backdrop))
                        .with_priority(1),
                )
                .child(
                    deferred(
                        anchored()
                            .anchor(Anchor::TopRight)
                            .position(position)
                            .snap_to_window_with_margin(px(6.))
                            .child(list),
                    )
                    .with_priority(2),
                );
        }
        strip.id(key).w_full().into_any_element()
    }

    /// The vertical action rail stays fixed while a submenu extends left from its row.
    fn quick(self, window: &mut Window, cx: &mut App) -> AnyElement {
        let Some((uid, context)) = self.uid.zip(self.context) else {
            return div().into_any_element();
        };
        let state =
            window.use_keyed_state(("composer-actions", uid), cx, |_, cx| ActionsMenu::new(cx));
        if self.modal && state.read(cx).open {
            state.update(cx, |menu, _| menu.reset());
        }
        let (open, pinned, selected, expanded) = {
            let menu = state.read(cx);
            (menu.open, menu.pinned, menu.selected, menu.expanded)
        };
        let anchor = state.read(cx).anchor.clone();
        let keys = self.keys.clone();

        let mut trigger = button("composer-actions")
            .size(px(36.))
            .justify_center()
            .p_0()
            .flex_shrink_0()
            .bg(button_face(PANEL))
            .border_color(rgb(CONTROL_LINE))
            .child(dock_glyph("\u{e1b4}", BLUE).text_size(rems(18. / 14.)))
            .when(!open, |b| {
                offset_tip(
                    b,
                    Side::Left(px(0.)),
                    crate::inventory::tip("Session actions"),
                )
            });
        if self.modal {
            trigger = trigger.cursor_not_allowed().opacity(0.48);
        } else {
            trigger = trigger
                .when(open, chosen)
                .on_hover({
                    let state = state.clone();
                    move |inside, _, cx| {
                        state.update(cx, |menu, cx| menu.hover(Over::Button, *inside, cx));
                    }
                })
                .on_click({
                    let state = state.clone();
                    let keys = keys.clone();
                    move |event, window, cx| {
                        let previous = match (&keys, event) {
                            (Some((trigger, _)), ClickEvent::Keyboard(_)) => Some(trigger.clone()),
                            (Some((_, back)), _) => Some(back.clone()),
                            (None, _) => window.focused(cx),
                        };
                        state.update(cx, |menu, cx| menu.toggle(previous, window, cx));
                    }
                });
            if let Some((handle, back)) = keys {
                let state = state.clone();
                let from = handle.clone();
                trigger = trigger
                    .track_focus(&handle)
                    .focus(|s| lift(s).text_color(rgb(INK)))
                    .on_key_down(move |event, window, cx| {
                        match event.keystroke.key.as_str() {
                            "escape" | "tab" => back.focus(window, cx),
                            "up" | "down" => {
                                let from = from.clone();
                                state.update(cx, |menu, cx| menu.pin(Some(from), window, cx));
                            }
                            _ => return,
                        }
                        cx.stop_propagation();
                    });
            }
        }
        let mut host = div()
            .relative()
            .flex_shrink_0()
            .child(
                canvas(move |bounds, _, _| anchor.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(trigger);
        if !open || self.modal {
            return host.into_any_element();
        }

        let (rows, count, parent) = items(&context, expanded);
        let selected = selected.min(rows.len().saturating_sub(1));
        let viewport = window.viewport_size();
        let (focus, scroll, bounds) = {
            let menu = state.read(cx);
            (menu.focus.clone(), menu.scroll.clone(), menu.anchor.get())
        };
        let infos: Rc<[Item]> = rows.into();
        let deck = self.deck.clone();

        let activate = {
            let state = state.clone();
            move |i: usize, item: Item, window: &mut Window, cx: &mut App| {
                if item.disabled.is_some() {
                    return;
                }
                if let DockPick::Menu(menu) = item.action.pick {
                    state.update(cx, |popup, cx| {
                        popup.expand((popup.expanded != Some(menu)).then_some(menu), i);
                        cx.notify();
                    });
                    return;
                }
                state.update(cx, |popup, cx| popup.close(window, cx));
                let pick = item.action.pick;
                let _ = deck.update(cx, |d, cx| {
                    if d.desktop.active() == Some(uid) {
                        run(d, pick, cx);
                    }
                });
            }
        };

        let mut list = div()
            .id("composer-actions-list")
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(3.))
            .max_h((bounds.top() - px(16.)).max(px(64.)))
            .map(crate::scrollbar::vertical)
            .track_scroll(&scroll);
        // Reserve the open flyout too when moving to another rail icon.
        let flyout_width = if parent.is_some() {
            px(15. + 32. * (infos.len() - count) as f32)
        } else {
            px(0.)
        };
        let chip = |i: usize| {
            let item = infos[i];
            let Item { action, disabled } = item;
            let nested = i >= count;
            let tone = if matches!(action.kind, Some(Kind::Stop | Kind::Retry)) {
                GOLD
            } else {
                BLUE
            };
            let menu = match action.pick {
                DockPick::Menu(menu) => Some(menu),
                _ => None,
            };
            let hover = state.clone();
            let activate = activate.clone();
            let glyph = match action.pick {
                DockPick::Command("session.compact_soft") => "\u{e43e}",
                DockPick::Command("session.compact_snap") => "\u{e1f5}",
                DockPick::Command("session.shake_images") => "\u{e0f6}",
                DockPick::Command("session.shake_thinking") => "\u{e3c6}",
                DockPick::Palette => "\u{e284}",
                _ => action.glyph,
            };
            let chip = row()
                // Drop the parent's pending tooltip when the flyout replaces it.
                .id((
                    if parent == Some(i) {
                        "open-action"
                    } else {
                        "composer-action"
                    },
                    i,
                ))
                .relative()
                .size(px(30.))
                .flex_shrink_0()
                .justify_center()
                .rounded_md()
                .border_1()
                .border_color(transparent_black())
                .when(parent == Some(i), crate::chrome::chosen_row)
                .when(selected == i && pinned, |r| r.border_color(rgb(BLUE)))
                .when(disabled.is_none(), |r| r.hover(lift))
                .child(
                    dock_glyph(glyph, if nested { INK } else { tone }).text_size(rems(16. / 14.)),
                )
                .when_some(menu, |r, group| {
                    r.child(
                        div()
                            .absolute()
                            .bottom(px(2.))
                            .right(px(2.))
                            .size(px(4.))
                            .rounded_full()
                            .bg(rgb(if expanded == Some(group) { TEAL } else { MUTED })),
                    )
                });
            chip.when(parent != Some(i), |chip| {
                let side = if nested {
                    Side::AboveSubaction
                } else {
                    Side::Left(flyout_width)
                };
                offset_tip(chip, side, action_hint(action, disabled))
            })
            .when(disabled.is_some(), |r| r.cursor_not_allowed().opacity(0.48))
            .when(disabled.is_none(), |r| r.cursor_pointer())
            .on_hover(move |inside, _, cx| {
                if *inside {
                    hover.update(cx, |popup, cx| {
                        if popup.selected != i {
                            popup.selected = i;
                            cx.notify();
                        }
                    });
                }
            })
            .on_click(move |_, window, cx| activate(i, item, window, cx))
        };
        for i in 0..count {
            let mut entry = div().relative().size(px(30.)).flex_none().child(chip(i));
            if parent == Some(i) {
                let hover = state.clone();
                // Anchor to the scrolled row. The transparent bridge covers the gap;
                // defer to escape the vertical rail's scroll clip.
                let flyout = div()
                    .id("composer-submenu")
                    .absolute()
                    .right(px(34.))
                    .top(px(-4.))
                    .pr(px(5.))
                    .occlude()
                    .on_hover(move |inside, _, cx| {
                        hover.update(cx, |popup, cx| popup.hover(Over::Flyout, *inside, cx));
                    })
                    .child(
                        row()
                            .flex_row_reverse()
                            .gap(px(2.))
                            .p(px(3.))
                            .rounded_lg()
                            .border_1()
                            .border_color(rgb(CONTROL_LINE))
                            .bg(rgb(PANEL))
                            .shadow_lg()
                            .children((count..infos.len()).map(&chip)),
                    );
                entry = entry.child(deferred(flyout).with_priority(3));
            }
            list = list.child(entry);
        }

        let keys_state = state.clone();
        let keys_infos = infos.clone();
        let keys_activate = activate.clone();
        // Only the outer hover region occludes: blocking it from inside
        // would dismiss a hover-opened menu as the pointer enters a row.
        let menu = panel()
            .track_focus(&focus)
            .w(px(38.))
            .border_color(rgb(CONTROL_LINE))
            .shadow_lg()
            .on_key_down(move |event, window, cx| {
                let k = &event.keystroke;
                if k.modifiers.control || k.modifiers.alt || k.modifiers.platform {
                    return;
                }
                match k.key.as_str() {
                    "tab" | "escape" if k.key == "tab" || parent.is_none() => {
                        keys_state.update(cx, |popup, cx| popup.close(window, cx));
                    }
                    key @ ("up" | "down" | "home" | "end" | "left" | "right" | "escape") => {
                        keys_state.update(cx, |popup, cx| {
                            popup.step(key, &keys_infos, count, parent);
                            cx.notify();
                        });
                    }
                    "enter" | "space" => {
                        let at = keys_state.read(cx).selected;
                        let last = keys_infos.len().saturating_sub(1);
                        if let Some(item) = keys_infos.get(at.min(last)).copied() {
                            keys_activate(at.min(last), item, window, cx);
                        }
                    }
                    _ => return,
                }
                cx.stop_propagation();
            })
            .child(list);

        // The bottom padding keeps the pointer inside the hover region between trigger and menu.
        let hover = state.clone();
        let menu = div()
            .id("composer-actions-menu")
            .occlude()
            .pb(px(5.))
            .on_hover(move |inside, _, cx| {
                hover.update(cx, |popup, cx| popup.hover(Over::Panel, *inside, cx));
            })
            .child(menu);
        if pinned {
            let outside = state.clone();
            let backdrop = div()
                .w(viewport.width)
                .h(viewport.height)
                .occlude()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    outside.update(cx, |popup, cx| popup.close(window, cx));
                    cx.stop_propagation();
                });
            host = host.child(
                deferred(anchored().position(point(px(0.), px(0.))).child(backdrop))
                    .with_priority(1),
            );
        }
        host.child(
            deferred(
                anchored()
                    .anchor(Anchor::BottomRight)
                    .attach(bounds, Anchor::TopRight)
                    .snap_to_window_with_margin(px(6.))
                    .child(menu),
            )
            .with_priority(2),
        )
        .into_any_element()
    }
}

impl RenderOnce for DockActions {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.named {
            self.strip(window, cx)
        } else {
            self.quick(window, cx)
        }
    }
}

fn picker_option(id: impl Into<ElementId>, selected: bool) -> Stateful<Div> {
    crate::chrome::choice(id, selected)
        .h(rems(1.86))
        .gap(px(5.))
        .flex_shrink_0()
        .text_size(rems(12. / 14.))
        .when(selected, |b| b.font_weight(FontWeight::SEMIBOLD))
}

fn catalog_heading(
    line: Div,
    glyph: &'static str,
    title: impl Into<SharedString>,
    accent: u32,
) -> Div {
    line.px_2()
        .child(dock_glyph(glyph, accent))
        .child(
            label(title)
                .text_color(rgb(accent))
                .font_weight(FontWeight::SEMIBOLD),
        )
        .child(div().flex_1().h(px(1.)).bg(rgb(LINE)))
}

pub(super) struct Picker {
    pub search: Entity<Search>,
    pub provider_filter: Entity<Search>,
    provider_index: usize,
    provider_scroll: UniformListScrollHandle,
    cache: std::cell::RefCell<Option<models::CatalogRows>>,
    preview: Option<usize>,
    tasks: bool,
    highlighted: Option<usize>,
    scroll: UniformListScrollHandle,
    /// The limits editor, in place of the preview's facts.
    limits: Option<limits::LimitEdit>,
}
impl Deck {
    pub(super) fn shortcut(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::context_menu::popup_focused(window, cx) {
            return;
        }
        let k = &ev.keystroke;
        if self.desktop.confirmation().is_some() {
            if k.key == "escape" {
                self.answer_confirmation(false, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if let Some(viewer) = self.live.zoom.as_mut() {
            if k.key == "escape" {
                self.live.zoom = None;
                cx.notify();
            } else if viewer.key(k.key.as_str()) {
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        if let Some((field, _)) = self.markup(cx) {
            if field.update(cx, |c, cx| c.annotation_key(ev, window, cx)) {
                cx.stop_propagation();
            }
            return;
        }
        if self.desktop.login_open() {
            if k.key == "escape" {
                self.close_provider_login(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if self.questions.open {
            if k.key == "escape" {
                self.questions.open = false;
                self.request_focus = true;
                cx.notify();
                cx.stop_propagation();
            } else if matches!(
                shortcuts::workspace(ev),
                Some(Shortcut::Open(NativeAction::NextWaiting))
            ) {
                if !ev.is_held {
                    self.command(NativeAction::NextWaiting, cx);
                }
                cx.stop_propagation();
            }
            return;
        }
        if self.phone.open || self.desktop.mobile_form().is_some() {
            self.phone_key(ev, window, cx);
            return;
        }
        if self.desktop.action_prompt().is_some() {
            if k.key == "escape" {
                self.finish_action(false, cx);
                cx.stop_propagation();
            }
            return;
        }
        if self.updates.is_some() {
            self.updates_key(ev, window, cx);
            return;
        }
        if self.desktop.failed_run().is_some() {
            if k.key == "escape" {
                self.close_failed_run(cx);
                cx.stop_propagation();
            }
            return;
        }
        if self.desktop.backups_open() {
            if k.key == "enter"
                && let Some(path) = self.desktop.sync_path()
                && !path.checking
                && !path.text.trim().is_empty()
            {
                self.desktop
                    .sync_path_answer(desktop::backups::PathAnswer::Confirm(path.text.clone()));
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if k.key == "escape" {
                self.backups_escape(cx);
                cx.stop_propagation();
            }
            return;
        }
        if self.desktop.destination_open() {
            self.destination_key(k, window, cx);
            return;
        }
        if self.commands.is_some() {
            self.command_key(ev, window, cx);
            return;
        }
        if self.menu.is_some() {
            if k.key == "escape" {
                self.menu = None;
                self.request_focus = true;
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        if self.configuration_open() {
            self.configuration_key(ev, window, cx);
            return;
        }
        // Non-modal workspace panels can open the palette or switcher without
        // first discarding their state. The host rejects these during a wizard.
        if let Some(action) = command_overlay(ev)
            && self.picker.is_none()
        {
            if !ev.is_held {
                self.command(action, cx);
            }
            cx.stop_propagation();
            return;
        }
        let chord = shortcuts::workspace(ev);
        if self.desktop.usage_open() {
            if k.key == "escape" || matches!(chord, Some(Shortcut::Open(NativeAction::Usage))) {
                if !ev.is_held {
                    self.close_usage(cx);
                }
                cx.stop_propagation();
            }
            return;
        }
        if self.desktop.trails_open() {
            self.trails_key(ev, window, cx);
            return;
        }
        if self.desktop.inventory_open() {
            self.inventory_key(ev, window, cx);
            return;
        }
        if self.recorded_on_screen() && self.picker.is_none() {
            // What a shortcut opens takes the place of the review, or comes back from behind it.
            let behind = match chord {
                Some(Shortcut::Open(NativeAction::Changes)) => {
                    Some(self.desktop.changes().is_some())
                }
                Some(Shortcut::Open(NativeAction::Browser)) => {
                    Some(self.desktop.browser().is_some())
                }
                Some(Shortcut::Open(NativeAction::Files)) => Some(self.desktop.files().is_some()),
                _ => None,
            };
            if let Some(open) = behind {
                if !ev.is_held {
                    self.close_recorded(cx);
                }
                if open || ev.is_held {
                    cx.stop_propagation();
                    return;
                }
            }
            let agent = self.recorded_agent();
            if (agent
                && matches!(chord, Some(Shortcut::Quote))
                && (ev.is_held || self.quote_selection(None, window, cx)))
                || (chord.is_none()
                    && self.recorded_has_keys(window, cx)
                    && self.recorded_key(k, cx))
            {
                cx.stop_propagation();
                return;
            }
            // The transcript behind it does not see the keys.
            if agent && chord.is_none() {
                return;
            }
        }
        if matches!(chord, Some(Shortcut::Quote))
            && self.picker.is_none()
            && !self.desktop.detail_open()
            && self.desktop.dashboard().is_none()
            && (ev.is_held || self.quote_selection(None, window, cx))
        {
            cx.stop_propagation();
            return;
        }
        if self.desktop.changes().is_some()
            && self.picker.is_none()
            && !self.desktop.detail_open()
            && !self.recorded_on_screen()
        {
            if matches!(chord, Some(Shortcut::Open(NativeAction::Changes))) {
                if !ev.is_held {
                    self.close_changes(cx);
                }
                cx.stop_propagation();
                return;
            }
            if self.side.expanded || (chord.is_none() && self.review_has_keys(window, cx)) {
                self.review_key(k, ev.is_held, window, cx);
                return;
            }
        }
        if self.desktop.browser().is_some()
            && self.picker.is_none()
            && !self.desktop.detail_open()
            && !self.recorded_on_screen()
        {
            if matches!(chord, Some(Shortcut::Open(NativeAction::Browser))) {
                if !ev.is_held {
                    self.close_browser(cx);
                }
                cx.stop_propagation();
                return;
            }
            if self.side.expanded || (chord.is_none() && self.browser_has_keys(window, cx)) {
                self.browser_key(k, window, cx);
                return;
            }
        }
        if self.desktop.files().is_some()
            && self.picker.is_none()
            && !self.desktop.detail_open()
            && !self.recorded_on_screen()
        {
            if matches!(chord, Some(Shortcut::Open(NativeAction::Files)))
                && !self.shell.has_keys(window, cx)
            {
                if !ev.is_held {
                    self.press_files(window, cx);
                }
                cx.stop_propagation();
                return;
            }
            if self.side.expanded || (chord.is_none() && self.files_have_keys(window, cx)) {
                self.files_key(k, window, cx);
                return;
            }
        }
        if !self.shell.has_keys(window, cx) && self.explorer_key(k, window, cx) {
            cx.stop_propagation();
            return;
        }
        if self.explorer_field_focused(window, cx)
            && matches!(chord, None | Some(Shortcut::Open(NativeAction::Models)))
        {
            return;
        }
        if self.desktop.detail_open() {
            if self.detail_key(k, window, cx) {
                cx.stop_propagation();
            }
            return;
        }
        if self.picker.is_some() {
            self.model_key(ev, window, cx);
            return;
        }
        if self.desktop.dashboard().is_some() {
            if k.key == "escape" || matches!(chord, Some(Shortcut::Open(NativeAction::Agents))) {
                if !ev.is_held && (k.key != "escape" || !self.cancel_fleet_edit(cx)) {
                    self.close_fleet(cx);
                }
                cx.stop_propagation();
            }
            return;
        }
        if self.shell.has_keys(window, cx)
            && (self.shell_key(ev, window, cx)
                || matches!(chord, None | Some(Shortcut::Open(NativeAction::Models))))
        {
            return;
        }
        if self.hold_down(ev, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.transcript_menu_key(k, window, cx) {
            return;
        }
        if !ev.prefer_character_input
            && k.modifiers.control
            && !k.modifiers.alt
            && !k.modifiers.platform
            && !k.modifiers.function
            && k.key == "c"
            && !self.raw_fallback
            && self
                .live
                .remote_focus
                .as_ref()
                .is_none_or(|f| !f.is_focused(window))
            && self.active.is_some_and(|i| {
                !self.tabs[i].terminal
                    && self
                        .drafts
                        .get(&self.tabs[i].uid)
                        .is_none_or(|e| !e.read(cx).focused(window))
            })
            && self.live.copy(cx)
        {
            cx.stop_propagation();
            return;
        }
        use NativeAction::*;
        match chord {
            Some(Shortcut::CycleTab(step)) if !self.tabs.is_empty() => {
                let len = self.tabs.len();
                let i = self.active.unwrap_or_default();
                self.select(
                    Some(if step < 0 {
                        (i + len - 1) % len
                    } else {
                        (i + 1) % len
                    }),
                    cx,
                );
            }
            Some(Shortcut::MovePane(dir)) if self.desktop.panes().is_some() => {
                self.desktop.move_focus(dir);
                self.request_focus = true;
            }
            Some(Shortcut::ZoomPane) if self.desktop.panes().is_some() => {
                if !ev.is_held {
                    self.desktop.run_command_id("pane.zoom");
                    self.request_focus = true;
                }
            }
            Some(Shortcut::ResizeFont(step)) => self.desktop.resize_font(step),
            Some(Shortcut::Reopen) => {
                if !ev.is_held {
                    self.desktop.reopen();
                }
            }
            Some(Shortcut::Open(Tree | Changes | Browser | Files)) if self.active.is_none() => {
                return;
            }
            Some(Shortcut::Open(Models))
                if self.raw_fallback || self.active.is_none_or(|i| self.tabs[i].terminal) =>
            {
                return;
            }
            Some(Shortcut::Open(Palette | Switcher)) => return,
            Some(Shortcut::Open(action)) => {
                if !ev.is_held {
                    self.command(action, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
    pub(super) fn session_actions(
        &self,
        named: bool,
        blocked: bool,
        cx: &Context<Self>,
    ) -> DockActions {
        DockActions {
            deck: cx.weak_entity(),
            uid: self.desktop.active(),
            context: self.desktop.status_action_context(),
            named,
            modal: blocked || self.menu.is_some(),
            keys: None,
        }
    }
    pub(super) fn status_strip(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let b = self.desktop.bar();
        let git = b.git.as_ref();
        let quota = dock_tip(
            dock_chip("quota", "\u{e1bf}", TEAL)
                .h_auto()
                .min_h(px(26.))
                .flex_shrink_0()
                .child(
                    div()
                        .min_w_0()
                        .child(self.desktop.quota().unwrap_or_else(|| "Usage".into())),
                )
                .on_click(cx.listener(|d, _, _, cx| d.command(NativeAction::Usage, cx))),
            "Usage",
            cx,
            |d| {
                d.desktop
                    .quota()
                    .unwrap_or_else(|| "Open provider usage and accounts".into())
            },
        );
        let counts = self
            .active
            .and_then(|i| self.tabs[i].path.as_deref())
            .and_then(|path| self.desktop.inspector_agents(path))
            .map(|view| view.counts)
            .unwrap_or_default();
        let mut agents = dock_chip("agents", "\u{e125}", BLUE);
        if counts.total() == counts.parked {
            agents = if width >= px(510.) {
                agents.child("Agents")
            } else {
                agents.w(px(26.)).px_0().justify_center()
            };
        } else {
            let mut first = true;
            for (count, glyph, color) in [
                (counts.running, None, BLUE),
                (counts.done, Some("\u{e226}"), TEAL),
                (counts.failed, Some("\u{e077}"), 0xff8e9e),
                (counts.aborted + counts.interrupted, Some("\u{e083}"), GOLD),
            ] {
                if count == 0 {
                    continue;
                }
                if !first {
                    agents = agents.child(div().text_color(rgb(MUTED)).child("·"));
                }
                first = false;
                agents = agents
                    .child(glyph.map_or_else(busy_ring, |g| dock_glyph(g, color)))
                    .child(count.to_string());
            }
        }
        let agents = dock_tip(
            agents.on_click(cx.listener(|d, _, _, cx| d.command(NativeAction::Agents, cx))),
            "Agents",
            cx,
            |_| "Open the agents dashboard (Ctrl+Shift+A).".into(),
        );
        let mut details = row()
            .min_w(px(112.))
            .flex_1()
            .id("metrics-scroll")
            .map(crate::scrollbar::horizontal)
            .gap(px(5.))
            .children(self.composer_status(cx));
        let host = self
            .live
            .snap
            .region("dock")
            .and_then(|n| self.live.snap.find(n, &|c| c.role() == "omp.composer.bar"))
            .filter(|n| {
                n.get("hostChips").is_some() && self.active.is_some_and(|i| !self.tabs[i].terminal)
            });
        let offered = |id: &str| {
            host.is_none_or(|n| n.arr("hostChips").iter().any(|v| v.as_str() == Some(id)))
        };
        let git = git.filter(|_| offered("git"));
        if git.is_some() || offered("place") {
            details = details.child(dock_tip(
                dock_chip(
                    "git",
                    if git.is_some() {
                        "\u{e0e2}"
                    } else {
                        "\u{e0d7}"
                    },
                    if git.is_some_and(|g| g.dirty) {
                        GOLD
                    } else {
                        BLUE
                    },
                )
                .max_w(px(150.))
                .child(dock_text(git.map_or(&b.path_text, |g| &g.branch).clone()))
                .when_some(git, |chip, g| {
                    let mut changes = String::new();
                    for part in [&g.sync, &g.staged, &g.unstaged, &g.untracked] {
                        if !part.is_empty() {
                            if !changes.is_empty() {
                                changes.push(' ');
                            }
                            changes.push_str(part);
                        }
                    }
                    chip.when(!changes.is_empty(), |chip| {
                        chip.child(dock_text(changes).flex_shrink_0().text_color(rgb(MUTED)))
                    })
                })
                .on_click(cx.listener(|d, _, _, cx| d.command(NativeAction::Changes, cx))),
                if git.is_some() {
                    "Git changes"
                } else {
                    "Working directory"
                },
                cx,
                |d| {
                    let b = d.desktop.bar();
                    b.git.as_ref().map_or_else(
                        || b.path_full.clone(),
                        |g| {
                            let c = g.counts;
                            format!(
                                "{}\nAhead {} · Behind {}\nStaged {} · Unstaged {} · Untracked {}",
                                g.branch, c.ahead, c.behind, c.staged, c.unstaged, c.untracked
                            )
                        },
                    )
                },
            ));
        }
        details = details.children(self.runs_chip(cx));
        details = details.children(self.browser_chip().map(|(text, hint)| {
            dock_tip(
                dock_chip("browser", "\u{e0e8}", TEAL)
                    .max_w(px(170.))
                    .child(dock_text(text))
                    .on_click(cx.listener(|d, _, _, cx| d.command(NativeAction::Browser, cx))),
                "Agent's browser",
                cx,
                move |_| hint.clone(),
            )
        }));
        details = details.children(self.shell_chip().map(|(text, hint)| {
            dock_tip(
                dock_chip("shell", "\u{e181}", TEAL)
                    .max_w(px(170.))
                    .child(dock_text(text))
                    .on_click(cx.listener(|d, _, _, cx| d.press_shell(cx))),
                "Shell",
                cx,
                move |_| hint.clone(),
            )
        }));
        if let Some((label, url)) = b
            .git
            .as_ref()
            .and_then(|g| g.pr.as_ref())
            .filter(|_| offered("pull"))
        {
            let url = url.clone();
            details = details.child(
                offset_tip(
                    dock_chip("pull-request", "\u{e0e4}", TEAL).child(label.clone()),
                    Side::Above,
                    crate::inventory::tip(&url),
                )
                .on_click(cx.listener(move |d, _, _, _| d.desktop.open_terminal_link(&url))),
            );
        }
        if self.active.is_some_and(|i| self.tabs[i].terminal) && !b.model_name.is_empty() {
            details = details.child(
                dock_chip("terminal-model", "\u{e0a9}", BLUE)
                    .max_w(px(152.))
                    .child(dock_text(format!(
                        "{} · {}",
                        b.model_name,
                        b.level.as_deref().unwrap_or("Auto")
                    )))
                    .on_click(cx.listener(|d, _, _, cx| d.command(NativeAction::Models, cx))),
            );
        }
        if b.needs_login() {
            details = details.child(dock_tip(
                dock_chip("login", "\u{e10d}", GOLD)
                    .child(dock_text("Log in"))
                    .on_click(cx.listener(|d, _, _, cx| {
                        let bar = d.desktop.bar();
                        let problems = bar.login_problems();
                        let provider = bar
                            .model_selector
                            .as_deref()
                            .and_then(|s| s.split_once('/'))
                            .and_then(|(name, _)| problems.iter().find(|p| p.provider == name))
                            .or_else(|| problems.first())
                            .map(|p| p.provider.clone());
                        d.desktop.change_model(PickerAction::Login(provider));
                        cx.notify();
                    })),
                "Log in",
                cx,
                |_| "No provider is logged in. Click to add an account.".into(),
            ));
        }

        let metric = |id, kind, glyph, color, value: &str| {
            (!value.is_empty()).then(|| {
                dock_tip(
                    readout(id, color)
                        .on_click(cx.listener(move |d, _, _, cx| d.toggle_insights(kind, cx)))
                        .child(dock_glyph(glyph, color))
                        .child(dock_text(value.to_owned())),
                    kind,
                    cx,
                    |_| String::new(),
                )
            })
        };
        if !b.ctx_label.is_empty() {
            use deck_service::statusfmt::ContextLevel;
            let tone = match b.ctx_level {
                Some(ContextLevel::Critical) => 0xff8e9e,
                Some(ContextLevel::Warn | ContextLevel::High) => GOLD,
                _ => BLUE,
            };
            details = details.child(dock_tip(
                readout("context", tone)
                    .on_click(cx.listener(|d, _, _, cx| d.toggle_insights("Context", cx)))
                    .overflow_hidden()
                    .child(dock_glyph("\u{e06b}", tone))
                    .child(dock_text(b.ctx_label.clone()))
                    .when_some(b.ctx_frac, |chip, fraction| {
                        chip.child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .h(px(2.))
                                .w(relative(fraction))
                                .bg(rgb(tone)),
                        )
                    }),
                "Context",
                cx,
                |_| String::new(),
            ));
        }
        if !b.tokens_in.is_empty() || !b.tokens_out.is_empty() {
            let mut tokens = readout("tokens", TEAL);
            for (glyph, value) in [("\u{e04a}", &b.tokens_in), ("\u{e042}", &b.tokens_out)] {
                if !value.is_empty() {
                    tokens = tokens.child(
                        row()
                            .gap_1()
                            .min_w_0()
                            .child(dock_glyph(glyph, TEAL))
                            .child(dock_text(value.clone())),
                    );
                }
            }
            details = details.child(dock_tip(
                tokens.on_click(cx.listener(|d, _, _, cx| d.toggle_insights("Tokens", cx))),
                "Tokens",
                cx,
                |_| String::new(),
            ));
        }
        details = details.children(metric("cost", "Cost", "\u{e097}", GOLD, &b.cost));
        let tools = row()
            .child(quota)
            .flex_shrink_0()
            .max_w_full()
            .flex_wrap()
            .gap(px(5.))
            .children(metric(
                "progress",
                "Progress",
                "\u{e1d0}",
                BLUE,
                b.progress_label().unwrap_or_default(),
            ))
            .child(
                offset_tip(
                    dock_chip("insights", "\u{e06b}", BLUE)
                        .w(px(26.))
                        .px_0()
                        .justify_center(),
                    Side::Above,
                    crate::inventory::tip(
                        "Session insights · Context, cost, tokens, progress and usage",
                    ),
                )
                .on_click(cx.listener(|d, _, _, cx| {
                    d.toggle_insights(d.insights.open.unwrap_or("Context"), cx)
                })),
            )
            .child(agents);

        let status = column()
            .w_full()
            .flex_shrink_0()
            .border_1()
            .when(self.desktop.preferences().separated_panels, |p| {
                p.rounded_xl()
            })
            .border_color(rgb(0x405f80))
            .bg(rgb(PANEL))
            .child(
                row()
                    .id("session-status")
                    .min_h(px(38.))
                    .px(px(6.))
                    .py(px(4.))
                    .flex_wrap()
                    .justify_between()
                    .gap(px(5.))
                    .text_size(rems(12. / 14.))
                    .text_color(rgb(INK))
                    .child(details)
                    .child(tools),
            );
        column().flex_shrink_0().child(status)
    }
    pub(super) fn open_models(&mut self, cx: &mut Context<Self>) {
        let search = cx.new(|cx| Search::new("Find a model or @role", cx));
        let provider_filter = cx.new(|cx| Search::new("Providers", cx));
        cx.subscribe(&provider_filter, |d, _, _: &Changed, cx| {
            if let Some(p) = &mut d.picker {
                p.provider_index = 0;
                p.provider_scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
            cx.notify();
        })
        .detach();
        cx.subscribe(&search, |d, _, _: &Changed, cx| {
            if let Some(p) = &mut d.picker {
                p.reset_results();
            }
            cx.notify();
        })
        .detach();
        self.picker = Some(Picker {
            search,
            provider_filter,
            provider_index: 0,
            provider_scroll: Default::default(),
            cache: Default::default(),
            preview: None,
            tasks: false,
            highlighted: None,
            scroll: Default::default(),
            limits: None,
        });
        self.desktop.change_model(PickerAction::Refresh);
        cx.notify();
    }
    fn dismiss_models(&mut self, cx: &mut Context<Self>) {
        self.picker = None;
        self.request_focus = true;
        cx.notify();
    }
    fn choose_model(&mut self, tasks: bool, selector: String, cx: &mut Context<Self>) {
        if tasks {
            self.desktop
                .task_model((!selector.is_empty()).then_some(selector));
        } else {
            self.desktop.change_model(PickerAction::Switch {
                selector,
                level: None,
            });
        }
        self.dismiss_models(cx);
    }

    pub(super) fn model_picker(
        &self,
        p: &Picker,
        viewport: Size<Pixels>,
        cx: &Context<Self>,
    ) -> Div {
        let catalog = self.desktop.catalog();
        let rows = self.model_rows(p, cx);
        let empty = rows.is_empty();
        let tasks = p.tasks;
        let wide = viewport.width >= px(980.);
        let providers = self.provider_panel(p, wide, cx);
        let preview = self.model_preview(p, &rows, wide, cx);
        let bar = self.desktop.bar();
        let effort = if tasks {
            Vec::new()
        } else {
            bar.level_options(catalog)
        };
        let levels = (!effort.is_empty()).then(|| {
            row()
                .flex_wrap()
                .gap(px(5.))
                .child(
                    row()
                        .pr_1()
                        .gap_1()
                        .child(dock_glyph("\u{e3c6}", BLUE))
                        .child(label("Current effort")),
                )
                .children(effort.into_iter().enumerate().map(|(i, l)| {
                    picker_option(("level", i), bar.current_level() == Some(l.as_str()))
                        .tooltip(crate::inventory::tip(&format!(
                            "Set current effort · Ctrl+{}",
                            i + 1
                        )))
                        .child(l.clone())
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.desktop.change_model(PickerAction::Effort(l.clone()));
                            d.dismiss_models(cx);
                        }))
                }))
        });
        let targets = row()
            .id("model-targets")
            .role(Role::TabList)
            .flex_wrap()
            .gap(px(5.))
            .children(
                [
                    (false, "This session", "\u{e40d}"),
                    (true, "Task agents", "\u{e1bb}"),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (target, name, glyph))| {
                    page_tab(
                        ("model-target", i),
                        tasks == target,
                        row().gap_1().child(icon(glyph)).child(name),
                    )
                    .on_click(cx.listener(move |d, _, _, cx| {
                        if let Some(p) = &mut d.picker
                            && p.tasks != target
                        {
                            p.tasks = target;
                            p.reset_results();
                            cx.notify();
                        }
                    }))
                }),
            );
        let list = crate::scrollbar::uniform(
            "catalog-scroll",
            &p.scroll,
            uniform_list(
                "catalog",
                rows.len(),
                cx.processor(move |d, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|i| d.model_row(&rows[i], i, tasks, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&p.scroll)
            .w_full()
            .min_h_0()
            .flex_1(),
        );
        let content = panel()
            .shadow_lg()
            .border_color(rgb(0x405f80))
            .w(px(if wide { 1120. } else { 780. }))
            .max_w_full()
            .h(px(664.))
            .max_h_full()
            .child(
                row()
                    .flex_shrink_0()
                    .px_3()
                    .py_2()
                    .bg(rgb(SELECT))
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(
                        row()
                            .size(px(35.))
                            .flex_shrink_0()
                            .justify_center()
                            .rounded_lg()
                            .border_1()
                            .border_color(rgb(0x405f80))
                            .bg(rgb(PANEL))
                            .child(icon("\u{e0a9}").text_color(rgb(BLUE))),
                    )
                    .child(
                        column()
                            .flex_1()
                            .child(heading("Model Explorer").text_size(rems(16. / 14.)))
                            .child(label(if tasks {
                                self.desktop.task_model_blocked().map(str::to_owned).unwrap_or_else(|| {
                                    self.desktop.effective_task_model().map_or_else(
                                        || "Task agents inherit this session’s model".to_owned(),
                                        |s| format!("Task agents run on {s} · changes apply to this tab")
                                    )
                                })
                            } else {
                                format!("This session · {}",bar.model_selector.as_deref().unwrap_or("No model selected"))
                            }).truncate()),
                    )
                    .child(
                        crate::chrome::icon_button("close-models", "\u{e1b2}")
                            .on_click(cx.listener(|d, _, _, cx| d.dismiss_models(cx))),
                    ),
            )
            .child(
                column()
                    .flex_shrink_0()
                    .p_3()
                    .gap_2()
                    .child(
                        row().flex_wrap().justify_between().child(targets).child(
                            picker_option("login", false)
                                .child(dock_glyph("\u{e10d}", GOLD))
                                .child("Log in")
                                .on_click(cx.listener(|d, _, _, cx| {
                                    d.desktop.change_model(PickerAction::Login(None));
                                    d.dismiss_models(cx);
                                })),
                        ),
                    )
                    .child(p.search.clone())
                    .when_some(levels, |d, levels| d.child(levels)),
            );
        let results = column()
            .flex_1()
            .px_1()
            .py_1()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .when(catalog.is_loading(), |d| {
                d.child(
                    row()
                        .p_2()
                        .child(dock_glyph("\u{e145}", BLUE))
                        .child(label("Refreshing models…")),
                )
            })
            .when_some(
                if let LoadState::Failed(msg) = &catalog.state {
                    Some(msg)
                } else {
                    None
                },
                |d, msg| {
                    d.child(
                        row()
                            .p_2()
                            .child(dock_glyph("\u{e077}", GOLD))
                            .child(label(msg.clone()).min_w_0().text_color(rgb(GOLD))),
                    )
                },
            )
            .when(empty && !catalog.is_loading(), |d| {
                d.child(
                    row()
                        .p_2()
                        .child(dock_glyph("\u{e4ad}", MUTED))
                        .child(label("No matching models")),
                )
            })
            .child(list);
        let layout = row()
            .items_stretch()
            .flex_1()
            .min_h_0()
            .mx_3()
            .gap_2()
            .child(providers);
        let content = content.child(if wide {
            layout.child(results).child(preview)
        } else {
            layout.child(column().flex_1().gap_2().child(results).child(preview))
        })
            .child(row().flex_shrink_0().px_3().py_2().justify_between()
                .child(label("Tab · providers    ↑↓ · browse    Enter · select    Ctrl+D · favorite    Ctrl+L · limits    Ctrl+T · target").min_w_0().truncate())
                .child(label("Esc · close")));
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .justify_center()
            .items_center()
            .p_4()
            .bg(rgba(0x030813bb))
            .child(content)
    }
    fn model_row(&self, r: &ModelRow, i: usize, tasks: bool, cx: &Context<Self>) -> Div {
        use ModelRow::*;
        let cat = self.desktop.catalog();
        let line = row().w_full().h(px(44.)).py(px(2.)).gap_1();
        let (selector, name, detail, glyph, star, enabled) = match r {
            Header(name) => {
                return catalog_heading(
                    line,
                    "\u{e4ff}",
                    cat.provider_label(name).to_owned(),
                    BLUE,
                );
            }
            FavoritesHeader => return catalog_heading(line, "\u{e176}", "Favorites", GOLD),
            RolesHeader => return catalog_heading(line, "\u{e180}", cat.roles_title(), TEAL),
            Role(j) => {
                let role = &cat.roles()[*j];
                let selector = role.selector();
                (
                    selector.clone(),
                    selector,
                    role.model
                        .clone()
                        .unwrap_or_else(|| "Not configured".into()),
                    "\u{e180}",
                    None,
                    role.model.is_some(),
                )
            }
            ClearOverride => (
                String::new(),
                "Clear task model override".to_owned(),
                "Use the configured task-agent model".to_owned(),
                "\u{e148}",
                None,
                true,
            ),
            Model(j) | Favorite(j) => {
                let m = &cat.all()[*j];
                (
                    m.selector.clone(),
                    if m.name.is_empty() {
                        m.id.clone()
                    } else {
                        m.name.clone()
                    },
                    m.selector.clone(),
                    "\u{e0a9}",
                    Some(self.desktop.favorites().contains(&m.selector)),
                    true,
                )
            }
            UnavailableFavorite(j) => {
                let s = &self.desktop.favorites()[*j];
                (
                    s.clone(),
                    s.clone(),
                    "Not available now".to_owned(),
                    "\u{e0a9}",
                    Some(true),
                    false,
                )
            }
        };
        let session = self.desktop.bar().model_selector.as_deref();
        let effective = if tasks {
            self.desktop.effective_task_model().or(session)
        } else {
            session
        };
        let current = effective == Some(selector.as_str());
        let enabled = enabled && (!tasks || self.desktop.task_model_blocked().is_none());
        let capacity = cat.get(&selector).and_then(|m| m.context_window);
        let details = row()
            .min_w_0()
            .flex_1()
            .child(
                row()
                    .size(px(26.))
                    .flex_shrink_0()
                    .justify_center()
                    .rounded_md()
                    .bg(rgb(if current { PANEL } else { SELECT }))
                    .child(dock_glyph(glyph, if enabled { BLUE } else { MUTED })),
            )
            .child(
                column()
                    .flex_1()
                    .child(
                        heading(name)
                            .text_size(rems(13. / 14.))
                            .text_color(rgb(if enabled { INK } else { MUTED })),
                    )
                    .child(label(detail).truncate()),
            )
            .when_some(capacity, |d, w| {
                d.child(
                    label(deck_service::statusfmt::fmt_tokens(w))
                        .text_color(rgb(BLUE))
                        .flex_shrink_0(),
                )
            })
            .when(current, |details| {
                details.child(
                    row()
                        .flex_shrink_0()
                        .gap_1()
                        .px_1()
                        .rounded_md()
                        .bg(rgb(PANEL))
                        .child(dock_glyph("\u{e06c}", TEAL))
                        .child(
                            label(if tasks { "Effective" } else { "Current" })
                                .text_color(rgb(TEAL)),
                        ),
                )
            });
        let favorite = star.map(|on| {
            let key = selector.clone();
            let action = if on {
                "Remove from favorites"
            } else {
                "Add to favorites"
            };
            button(("star", i))
                .size(px(30.))
                .flex_shrink_0()
                .justify_center()
                .px_0()
                .border_color(rgb(CONTROL_LINE))
                .bg(button_face(PANEL))
                .when(on, chosen)
                .text_color(rgb(if on { GOLD } else { MUTED }))
                .child(
                    div()
                        .text_size(rems(17. / 14.))
                        .child(if on { "★" } else { "☆" }),
                )
                .hoverable_tooltip(move |_, cx| {
                    cx.new(|_| StatusTip("Favorites", action.into())).into()
                })
                .on_click(cx.listener(move |d, _, _, cx| {
                    d.desktop
                        .change_model(PickerAction::ToggleFavorite(key.clone()));
                    if let Some(p) = &mut d.picker {
                        p.reset_results();
                    }
                    cx.notify();
                }))
        });
        let limits = matches!(r, Model(_) | Favorite(_))
            .then(|| cat.get(&selector)?.limits.as_ref())
            .flatten()
            .map(|l| {
                let key = selector.clone();
                let own = limits::customized(l);
                button(("limits", i))
                    .size(px(30.))
                    .flex_shrink_0()
                    .justify_center()
                    .px_0()
                    .border_color(rgb(CONTROL_LINE))
                    .bg(button_face(PANEL))
                    .when(own, chosen)
                    .text_color(rgb(if own { BLUE } else { MUTED }))
                    .child(icon("\u{e29a}").text_size(px(14.)))
                    .hoverable_tooltip(move |_, cx| {
                        cx.new(|_| {
                            StatusTip("Limits", "Compaction point and context window".into())
                        })
                        .into()
                    })
                    .on_click(cx.listener(move |d, _, w, cx| {
                        d.open_limits(key.clone(), w, cx);
                    }))
            });
        line.on_mouse_move(cx.listener(move |d, _, _, cx| {
            if let Some(p) = &mut d.picker
                && p.limits.is_none()
                && p.preview != Some(i)
            {
                p.preview = Some(i);
                cx.notify();
            }
        }))
        .child(if enabled {
            button(("pick", i))
                .h_full()
                .min_w_0()
                .flex_1()
                .py_0()
                .border_color(rgb(CONTROL_LINE))
                .bg(button_face(PANEL))
                .when(current, crate::chrome::chosen_row)
                .when(
                    self.picker.as_ref().and_then(|p| p.highlighted) == Some(i),
                    lift,
                )
                .child(details)
                .on_click(
                    cx.listener(move |d, _, _, cx| d.choose_model(tasks, selector.clone(), cx)),
                )
                .into_any_element()
        } else {
            row()
                .h_full()
                .min_w_0()
                .flex_1()
                .px_2()
                .rounded_lg()
                .border_1()
                .border_color(rgb(LINE))
                .child(details)
                .into_any_element()
        })
        .children(limits)
        .children(favorite)
    }
}
