//! Capture session identity at menu open, never a mutable scan or tab index.
use crate::{
    Deck,
    chrome::{self, *},
    projects::Entry,
};
use deck_core::config::SessionView;
use desktop::{Side, SidebarAction as A, TransferKind};
use gpui::{prelude::*, *};
use std::{cell::Cell, rc::Rc};

pub(super) enum Menu {
    Sidebar(SidebarMenu),
    Orch(crate::fleet::orch::menu::Actions),
    Chat(crate::live::ChatMenu),
}

pub(super) struct SidebarMenu {
    popup: Popup,
    title: String,
    items: Vec<(&'static str, A)>,
    tab: Option<(u64, deck_service::controller::SessionTarget)>,
}
impl Deck {
    fn sidebar_popup(
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Popup {
        let previous = window.focused(cx);
        window.prevent_default();
        Popup::open(position, previous, window, cx, |d, _, _, cx| {
            if matches!(d.menu, Some(Menu::Sidebar(_))) {
                d.menu = None;
                cx.notify();
            }
        })
    }

    pub(super) fn project_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.nav.groups.get(self.nav.scope) else {
            return;
        };
        let p = &project.path;
        let (alternate, view) = match self.desktop.preferences().session_view {
            SessionView::Chat => ("New terminal session", SessionView::Terminal),
            SessionView::Terminal => ("New chat session", SessionView::Chat),
        };
        self.menu = Some(Menu::Sidebar(SidebarMenu {
            popup: Self::sidebar_popup(position, window, cx),
            title: project.name.clone(),
            tab: None,
            items: vec![
                ("New session", A::New(p.clone())),
                (alternate, A::NewView(p.clone(), view)),
                ("New session in worktree…", A::NewWorktree(p.clone())),
                ("Manage sessions…", A::ManageSessions(Some(p.clone()))),
                ("Focus this folder", A::SetScope(Some(p.clone()))),
                ("All projects", A::SetScope(None)),
                ("Open another folder…", A::BrowseScope),
                ("Open project folder", A::OpenFolder(p.clone())),
                (
                    "Copy path",
                    A::CopyText {
                        text: p.display().to_string(),
                        what: "Project path",
                    },
                ),
                ("Back up project…", A::BackupProject(p.clone())),
                ("Restore project…", A::RestoreProject(p.clone())),
            ],
        }));
        cx.notify();
    }
    pub(super) fn tab_menu(
        &mut self,
        uid: u64,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.iter().position(|t| t.uid == uid) else {
            return;
        };
        let tab = &self.tabs[index];
        let popup = Self::sidebar_popup(position, window, cx);
        if let Some((_, entry)) = tab.path.as_deref().and_then(|path| self.nav.lookup(path)) {
            self.menu = Some(self.session_menu(entry, popup, Some(index)));
        } else {
            let mut items = vec![("Close tab", A::CloseTab(index))];
            if self.desktop.can_split_tab(uid) {
                items.extend([
                    (
                        "Open in split right",
                        A::SplitTab {
                            index,
                            side: Side::Right,
                        },
                    ),
                    (
                        "Open in split down",
                        A::SplitTab {
                            index,
                            side: Side::Down,
                        },
                    ),
                ]);
                if let Some(change) = self.view_change(tab) {
                    items.push(change);
                }
            }
            items.push(("Open project folder", A::OpenFolder(tab.cwd.clone())));
            if !tab.exited {
                items.push(("Kill session process", A::KillTab(index)));
            }
            self.menu = Some(Menu::Sidebar(SidebarMenu {
                popup,
                title: tab.label.clone(),
                items,
                tab: Some((uid, tab.target.clone())),
            }));
        }
        cx.notify();
    }

    pub(super) fn detached_menu(
        &mut self,
        name: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = Some(Menu::Sidebar(SidebarMenu {
            popup: Self::sidebar_popup(position, window, cx),
            title: name.into(),
            tab: None,
            items: vec![
                (
                    "Attach session",
                    A::AttachRunning {
                        name: name.into(),
                        title: name.into(),
                    },
                ),
                (
                    "Stop session process…",
                    A::StopRunning {
                        name: name.into(),
                        label: name.into(),
                    },
                ),
            ],
        }));
        cx.notify();
    }

    pub(super) fn view_change(&self, tab: &desktop::NativeTab) -> Option<(&'static str, A)> {
        let (title, view) = if tab.terminal {
            ("Switch to chat…", SessionView::Chat)
        } else {
            ("Switch to terminal…", SessionView::Terminal)
        };
        self.desktop
            .can_switch_tab(tab.uid, view)
            .then_some((title, A::SwitchView { uid: tab.uid, view }))
    }
    pub(super) fn entry_menu(
        &mut self,
        entry: &Entry,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = self
            .tabs
            .iter()
            .position(|t| t.path.as_ref() == Some(&entry.session.path));
        self.menu =
            Some(self.session_menu(entry, Self::sidebar_popup(position, window, cx), index));
        cx.notify();
    }
    fn session_menu(&self, e: &Entry, popup: Popup, index: Option<usize>) -> Menu {
        let s = &e.session;
        let tab = index.map(|i| &self.tabs[i]);
        let mut items = vec![
            (
                if tab.is_some() {
                    "Focus tab"
                } else {
                    "Open session"
                },
                A::Open(s.clone()),
            ),
            (
                if e.bookmarked {
                    "Remove bookmark"
                } else {
                    "Bookmark"
                },
                A::Bookmark {
                    id: s.id.clone(),
                    pinned: !e.bookmarked,
                },
            ),
        ];
        if let Some(i) = index {
            items.insert(1, ("Close tab", A::CloseTab(i)));
            if let Some(change) = self.view_change(&self.tabs[i]) {
                items.push(change);
            }
        } else if !e.running {
            items.push((
                "Open in terminal",
                A::OpenView(s.clone(), SessionView::Terminal),
            ));
            items.push(("Open in chat", A::OpenView(s.clone(), SessionView::Chat)));
        }
        items.extend([
            (
                "Open in split right",
                A::SplitOpen {
                    entry: s.clone(),
                    side: Side::Right,
                },
            ),
            (
                "Open in split down",
                A::SplitOpen {
                    entry: s.clone(),
                    side: Side::Down,
                },
            ),
            ("Session tree…", A::Tree(s.clone())),
            (
                "Copy to project…",
                A::Transfer {
                    entry: s.clone(),
                    kind: TransferKind::Copy,
                    dest: None,
                },
            ),
            (
                "Move to project…",
                A::Transfer {
                    entry: s.clone(),
                    kind: TransferKind::Move,
                    dest: None,
                },
            ),
            (
                "Copy resume command",
                A::CopyText {
                    text: desktop::resume_command(&s.path),
                    what: "Resume command",
                },
            ),
            (
                "Copy session ID",
                A::CopyText {
                    text: s.id.clone(),
                    what: "Session ID",
                },
            ),
            (
                "Copy session path",
                A::CopyText {
                    text: s.path.display().to_string(),
                    what: "Session path",
                },
            ),
            ("Open project folder", A::OpenFolder(s.cwd.clone())),
        ]);
        if let Some(parent) = s.path.parent() {
            items.push(("Show session folder", A::OpenFolder(parent.to_owned())));
        }
        self.desktop
            .worktree_menu(s, tab.is_some_and(|t| !t.exited), &mut items);
        if tab.map_or(e.running, |t| !t.exited) {
            items.extend([
                ("Restart session…", A::Restart(s.clone())),
                ("Stop session process…", A::Stop(s.clone())),
            ]);
        }
        items.push(("Delete session…", A::Delete(s.clone())));
        Menu::Sidebar(SidebarMenu {
            popup,
            title: s.label().into(),
            items,
            tab: tab.map(|t| (t.uid, t.target.clone())),
        })
    }
    pub(super) fn context_menu(&self, m: &Menu, window: &Window, cx: &Context<Self>) -> Div {
        match m {
            Menu::Sidebar(m) => self.sidebar_context_menu(m, window, cx),
            Menu::Orch(m) => m.render(window, cx),
            Menu::Chat(m) => div().child(self.chat_context_menu(m, window, cx)),
        }
    }

    fn sidebar_context_menu(&self, m: &SidebarMenu, window: &Window, cx: &Context<Self>) -> Div {
        let items = m
            .items
            .iter()
            .enumerate()
            .map(|(i, (title, action))| {
                let glyph = match action {
                    A::CloseTab(_) => "close",
                    A::Bookmark { .. } => "bookmark",
                    A::OpenFolder(_) | A::BrowseScope => "folder-open",
                    A::OpenView(_, SessionView::Terminal)
                    | A::NewView(_, SessionView::Terminal)
                    | A::SwitchView {
                        view: SessionView::Terminal,
                        ..
                    } => "terminal",
                    A::OpenView(..) | A::NewView(..) | A::SwitchView { .. } => "chat",
                    A::New(_) => "plus",
                    A::Tree(_) | A::NewWorktree(_) => "branch",
                    A::ManageSessions(_) => "list",
                    A::SetScope(_) => "target",
                    A::Transfer {
                        kind: TransferKind::Copy,
                        ..
                    }
                    | A::CopyText { .. } => "copy",
                    A::Transfer { .. } => "arrow-right",
                    A::Restart(_) => "refresh",
                    A::Delete(_) | A::RemoveWorktree(_) => "trash",
                    A::Stop(_) | A::StopRunning { .. } | A::KillTab(_) => "circle-stop",
                    A::Open(_) | A::AttachRunning { .. } => "play",
                    A::SplitTab {
                        side: Side::Right, ..
                    }
                    | A::SplitOpen {
                        side: Side::Right, ..
                    } => "right",
                    A::SplitTab { .. } | A::SplitOpen { .. } => "down",
                    A::BackupProject(_) => "upload",
                    A::RestoreProject(_) => "download",
                    _ => "branch",
                };
                let mut item = Item::new(i, *title, glyph);
                item.disabled_reason = match action {
                    A::BackupProject(_) | A::RestoreProject(_) => {
                        self.desktop.project_backup_blocked()
                    }
                    A::NewWorktree(_) if !self.desktop.can_start_worktree() => {
                        Some("Worktrees require omp and a connected gateway.")
                    }
                    _ => None,
                };
                item.enabled = item.disabled_reason.is_none();
                item.danger = matches!(
                    action,
                    A::Delete(_)
                        | A::RemoveWorktree(_)
                        | A::Stop(_)
                        | A::StopRunning { .. }
                        | A::KillTab(_)
                );
                item.separator = matches!(
                    action,
                    A::Tree(_)
                        | A::ManageSessions(_)
                        | A::Restart(_)
                        | A::BackupProject(_)
                        | A::StopRunning { .. }
                        | A::KillTab(_)
                );
                item
            })
            .collect();
        div().child(
            m.popup
                .render(m.title.clone(), items, window, cx, Self::pick_sidebar),
        )
    }

    fn pick_sidebar(&mut self, pick: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Menu::Sidebar(menu)) = self.menu.take() else {
            return;
        };
        menu.popup.restore_focus(window, cx);
        cx.notify();
        let Some((_, mut action)) = pick.and_then(|i| menu.items.into_iter().nth(i)) else {
            return;
        };
        // Tab indices can move or be reused while the popup is open.
        if let Some((uid, target)) = menu.tab {
            let Some(i) = self
                .tabs
                .iter()
                .position(|t| t.uid == uid && t.target == target)
            else {
                return;
            };
            match &mut action {
                A::CloseTab(index) | A::KillTab(index) | A::SplitTab { index, .. } => *index = i,
                A::Open(_) => return self.select(Some(i), cx),
                _ => {}
            }
        }
        self.desktop.sidebar_action(action);
        self.request_focus = true;
    }
}

/// The focused popup, not the underlying editor or a workspace shortcut, owns menu keystrokes.
struct PopupFocus(WeakFocusHandle);
impl Global for PopupFocus {}

pub(super) fn popup_focused(window: &Window, cx: &App) -> bool {
    cx.try_global::<PopupFocus>()
        .and_then(|state| state.0.upgrade())
        .is_some_and(|focus| focus.is_focused(window))
}

pub(super) fn keyboard_open(key: &Keystroke) -> bool {
    !key.modifiers.control
        && !key.modifiers.alt
        && !key.modifiers.platform
        && (key.key == "menu" || key.key == "f10" && key.modifiers.shift)
}

pub(super) struct Popup {
    position: Point<Pixels>,
    focus: FocusHandle,
    return_to: Option<FocusHandle>,
    selection: Rc<Cell<Option<usize>>>,
    scroll: ScrollHandle,
    _blur: Subscription,
}

pub(super) struct Item<A> {
    pub action: A,
    pub label: SharedString,
    pub glyph: &'static str,
    pub keys: Option<SharedString>,
    pub enabled: bool,
    disabled_reason: Option<&'static str>,
    pub danger: bool,
    pub separator: bool,
}

impl<A> Item<A> {
    pub(super) fn new(action: A, label: impl Into<SharedString>, glyph: &'static str) -> Self {
        Self {
            action,
            label: label.into(),
            glyph: if glyph == "clipboard" {
                "\u{e086}"
            } else {
                desktop::chat_glyph(glyph)
            },
            keys: None,
            enabled: true,
            disabled_reason: None,
            danger: false,
            separator: false,
        }
    }

    pub(super) fn keys(mut self, keys: &'static str) -> Self {
        self.keys = Some(keys.into());
        self
    }

    pub(super) fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub(super) fn separate(mut self) -> Self {
        self.separator = true;
        self
    }
}

impl Popup {
    pub(super) fn open<T: 'static>(
        position: Point<Pixels>,
        return_to: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<T>,
        blur: impl FnMut(&mut T, FocusOutEvent, &mut Window, &mut Context<T>) + 'static,
    ) -> Self {
        let focus = cx.focus_handle();
        let subscription = cx.on_focus_out(&focus, window, blur);
        cx.set_global(PopupFocus(focus.downgrade()));
        focus.focus(window, cx);
        Self {
            position,
            focus,
            return_to,
            selection: Rc::default(),
            scroll: ScrollHandle::new(),
            _blur: subscription,
        }
    }

    pub(super) fn restore_focus(&self, window: &mut Window, cx: &mut App) {
        if self.focus.is_focused(window)
            && let Some(focus) = &self.return_to
        {
            focus.focus(window, cx);
        }
    }

    pub(super) fn render<T: 'static, A: Clone + 'static>(
        &self,
        title: impl Into<SharedString>,
        items: Vec<Item<A>>,
        window: &Window,
        cx: &Context<T>,
        run: fn(&mut T, Option<A>, &mut Window, &mut Context<T>),
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let list_height = (viewport.height - px(62.)).max(px(28.));
        let scroll = self.scroll.clone();
        let mut list = column()
            .id("native-context-items")
            .track_scroll(&scroll)
            .overflow_y_scroll()
            .max_h(list_height)
            .gap(px(1.));
        let selected = self.selection.get();
        for (i, item) in items.iter().enumerate() {
            let action = item.action.clone();
            let active = item.enabled && selected == Some(i);
            let ink = if !item.enabled {
                MUTED
            } else if item.danger {
                0xff8f8f
            } else {
                INK
            };
            let entry = row()
                .id(("native-context-item", i))
                .h(px(28.))
                .flex_shrink_0()
                .px_2()
                .rounded_md()
                .border_1()
                .border_color(transparent_black())
                .text_color(chrome::ink(ink))
                .when(active, |r| {
                    r.border_color(chrome::ink(BLUE)).bg(chrome::ink(SELECT))
                })
                .child(icon(item.glyph).text_size(px(14.)).flex_none())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(item.label.clone()),
                )
                .children(
                    item.keys
                        .clone()
                        .map(|keys| label(keys).text_size(px(10.)).flex_none()),
                )
                .when(item.enabled, |entry| {
                    entry
                        .cursor_pointer()
                        .hover(|s| lift(s).bg(chrome::ink(SELECT)))
                        .on_click(cx.listener(move |owner, _, window, cx| {
                            run(owner, Some(action.clone()), window, cx);
                        }))
                })
                .when(!item.enabled, |entry| {
                    entry
                        .cursor_not_allowed()
                        .opacity(0.56)
                        .when_some(item.disabled_reason, |e, why| {
                            e.tooltip(crate::inventory::tip(why))
                        })
                });
            list = if i != 0 && item.separator {
                list.child(
                    column()
                        .flex_shrink_0()
                        .child(div().h(px(1.)).my(px(2.)).bg(chrome::ink(LINE)))
                        .child(entry),
                )
            } else {
                list.child(entry)
            };
        }

        let outside = div()
            .w(viewport.width)
            .h(viewport.height)
            .occlude()
            .on_any_mouse_down(cx.listener(move |owner, _, window, cx| {
                run(owner, None, window, cx);
                cx.stop_propagation();
            }));
        let selection = self.selection.clone();
        let menu = panel()
            .id("native-context-popup")
            .occlude()
            .track_focus(&self.focus)
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .w(px(232.).min((viewport.width - px(16.)).max(px(0.))))
            .p_1()
            .shadow_lg()
            .text_size(px(12.))
            .on_key_down(cx.listener(move |owner, e: &KeyDownEvent, window, cx| {
                let current = selection
                    .get()
                    .filter(|&i| items.get(i).is_some_and(|a| a.enabled));
                let prev = || {
                    let end = current.unwrap_or(items.len());
                    (0..end)
                        .rev()
                        .chain((end..items.len()).rev())
                        .find(|&i| items[i].enabled)
                };
                let next = || {
                    let start = current.map_or(0, |i| i + 1);
                    (start..items.len())
                        .chain(0..start)
                        .find(|&i| items[i].enabled)
                };
                let key = &e.keystroke;
                let shortcut = key.modifiers.control
                    && !key.modifiers.alt
                    && !key.modifiers.platform
                    && !key.modifiers.shift;
                let matching = shortcut
                    .then(|| {
                        items.iter().find(|item| {
                            item.enabled
                                && item
                                    .keys
                                    .as_deref()
                                    .and_then(|hint| hint.strip_prefix("Ctrl+"))
                                    .is_some_and(|hint| hint.eq_ignore_ascii_case(&key.key))
                        })
                    })
                    .flatten();
                if let Some(item) = matching {
                    run(owner, Some(item.action.clone()), window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                let pick = match key.key.as_str() {
                    "escape" => {
                        run(owner, None, window, cx);
                        None
                    }
                    "enter" | "space" => {
                        if let Some(i) = current.or_else(next) {
                            run(owner, Some(items[i].action.clone()), window, cx);
                        }
                        None
                    }
                    "down" => next(),
                    "up" => prev(),
                    "tab" if e.keystroke.modifiers.shift => prev(),
                    "tab" => next(),
                    "home" => items.iter().position(|a| a.enabled),
                    "end" => items.iter().rposition(|a| a.enabled),
                    _ => None,
                };
                if let Some(i) = pick {
                    selection.set(Some(i));
                    scroll.scroll_to_item(i);
                    cx.notify();
                }
                window.prevent_default();
                cx.stop_propagation();
            }))
            .child(
                heading(title)
                    .truncate()
                    .px_2()
                    .py_1()
                    .mb_1()
                    .border_b_1()
                    .border_color(chrome::ink(LINE))
                    .text_color(chrome::ink(BLUE)),
            )
            .child(list);
        div()
            .absolute()
            .child(
                deferred(anchored().position(point(px(0.), px(0.))).child(outside))
                    .with_priority(3),
            )
            .child(
                deferred(
                    anchored()
                        .position(self.position)
                        .snap_to_window_with_margin(px(8.))
                        .child(menu),
                )
                .with_priority(4),
            )
            .into_any_element()
    }
}
