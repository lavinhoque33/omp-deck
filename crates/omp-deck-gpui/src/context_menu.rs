//! Capture session identity at menu open, never a mutable scan or tab index.
use crate::{
    Deck,
    chrome::{self, *},
    projects::{Entry, Project},
};
use deck_core::config::SessionView;
use desktop::{Side, SidebarAction as A, TransferKind};
use gpui::{prelude::*, *};
use std::{
    cell::{Cell, OnceCell},
    path::Path,
    rc::Rc,
};

pub(super) enum Menu {
    Sidebar(SidebarMenu),
    Tabs(Popup),
    Shells(Popup),
    Orch(crate::fleet::orch::menu::Actions),
    Chat(crate::live::ChatMenu),
    Activity(crate::fleet::ActivityMenu),
    Runs(crate::controls::RunsMenu),
}

pub(super) type TabIdentity = (u64, deck_service::controller::SessionTarget);

pub(super) struct SidebarMenu {
    popup: Popup,
    title: String,
    items: Vec<(&'static str, A)>,
    tab: Option<TabIdentity>,
}

pub(super) fn backup_actions(path: &Path) -> [(&'static str, A); 2] {
    [
        ("Back up project…", A::BackupProject(path.to_owned())),
        ("Restore project…", A::RestoreProject(path.to_owned())),
    ]
}

fn other_view(view: SessionView) -> SessionView {
    match view {
        SessionView::Chat => SessionView::Terminal,
        SessionView::Terminal => SessionView::Chat,
    }
}

fn sidebar_glyph(action: &A) -> &'static str {
    match action {
        A::CloseTab(_) | A::CancelFinish(_) => "close",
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
        A::CopyLink(_) => "link",
        A::Transfer { .. } | A::ContinueInMain(_) => "arrow-right",
        A::Restart(_) | A::SwitchMainBack(_) => "refresh",
        A::Delete(_) | A::RemoveWorktree(_) => "trash",
        A::Stop(_) | A::StopRunning { .. } | A::KillTab(_) => "circle-stop",
        A::Open(_) | A::AttachRunning { .. } | A::FinishWorktree(_) => "play",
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
    }
}
impl Deck {
    fn sidebar_popup(
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Popup {
        let previous = window.focused(cx);
        window.prevent_default();
        Popup::open(position, previous, window, cx, |d, _, w, cx| {
            if matches!(d.menu, Some(Menu::Sidebar(_))) {
                d.menu = None;
                d.nav.sidebar_menu_closed(w);
                cx.notify();
            }
        })
    }

    pub(super) fn alternate_project_view(&self, path: &Path) -> (&'static str, A) {
        let view = other_view(self.desktop.preferences().session_view);
        let title = match view {
            SessionView::Chat => "New chat session",
            SessionView::Terminal => "New terminal session",
        };
        (title, A::NewView(path.to_owned(), view))
    }

    pub(super) fn project_menu(
        &mut self,
        project: &Project,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = &project.path;
        let mut items = vec![
            ("New session", A::New(p.clone())),
            self.alternate_project_view(p),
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
        ];
        items.extend(backup_actions(p));
        self.menu = Some(Menu::Sidebar(SidebarMenu {
            popup: Self::sidebar_popup(position, window, cx),
            title: project.name.clone(),
            tab: None,
            items,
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
            }
            items.extend(self.view_change(tab));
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
        (!tab.exited && tab.path.is_some()).then_some((title, A::SwitchView { uid: tab.uid, view }))
    }

    pub(super) fn entry_view_change(
        &self,
        entry: &Entry,
        tab: Option<&desktop::NativeTab>,
    ) -> Option<(&'static str, A)> {
        if let Some(tab) = tab {
            return self.view_change(tab);
        }
        if entry.running {
            return None;
        }
        let view = other_view(self.desktop.preferences().session_view);
        let title = match view {
            SessionView::Chat => "Open in chat",
            SessionView::Terminal => "Open in terminal",
        };
        Some((title, A::OpenView(entry.session.clone(), view)))
    }

    pub(super) fn sidebar_shortcut(
        &self,
        id: impl Into<ElementId>,
        (title, action): (&'static str, A),
        tab: Option<TabIdentity>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let blocked = self.desktop.sidebar_blocked(&action);
        let tone = match action {
            A::RemoveWorktree(_) | A::StopRunning { .. } => 0xff8e9e,
            A::CancelFinish(_) | A::SwitchMainBack(_) => GOLD,
            A::BackupProject(_) | A::FinishWorktree(_) => TEAL,
            _ => BLUE,
        };
        (if tone == 0xff8e9e {
            danger_button(id)
        } else {
            button(id)
                .bg(chrome::ink(0x1a304a))
                .border_color(chrome::ink(LINE))
                .shadow_sm()
        })
        .p(px(2.))
        .flex_none()
        .child(icon(desktop::chat_glyph(sidebar_glyph(&action))).text_size(rems(0.86)))
        .text_color(chrome::ink(tone))
        .tooltip(crate::inventory::tip(blocked.unwrap_or(title)))
        .when(blocked.is_some(), |b| b.opacity(0.56).cursor_not_allowed())
        .on_click(cx.listener(move |d, _, _, cx| {
            cx.stop_propagation();
            if blocked.is_some()
                || tab.as_ref().is_some_and(|(uid, target)| {
                    !d.tabs.iter().any(|t| t.uid == *uid && t.target == *target)
                })
            {
                return;
            }
            if d.desktop.sidebar_blocked(&action).is_none() {
                d.desktop.sidebar_action(action.clone());
                cx.notify();
            }
        }))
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
        let s = &*e.session;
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
        }
        items.extend(self.entry_view_change(e, tab));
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
            ("Copy session link", A::CopyLink(s.id.clone())),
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
        items.extend(backup_actions(&s.cwd));
        self.desktop.worktree_menu(
            s,
            e.tree.as_deref(),
            tab.is_some_and(|t| !t.exited),
            &mut items,
        );
        if tab.map_or(e.running, |t| !t.exited) {
            items.push(("Restart session…", A::Restart(s.clone())));
            let stop = A::Stop(s.clone());
            if let Some(index) = index.filter(|_| self.desktop.sidebar_blocked(&stop).is_some()) {
                items.push(("Kill session process", A::KillTab(index)));
            } else {
                items.push(("Stop session process…", stop));
            }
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
            Menu::Tabs(popup) => {
                let items = self
                    .tabs
                    .iter()
                    .enumerate()
                    .map(|(i, tab)| {
                        let glyph = if self.active == Some(i) {
                            "check"
                        } else if tab.terminal {
                            "terminal"
                        } else {
                            "chat"
                        };
                        Item::new(tab.uid, format!("{}. {}", i + 1, tab.label), glyph)
                    })
                    .collect();
                div().child(popup.render("Open tabs", items, window, cx, Self::pick_tab))
            }
            Menu::Shells(popup) => div().child(self.shell_list(popup, window, cx)),
            Menu::Orch(m) => m.render(window, cx),
            Menu::Chat(m) => div().child(self.chat_context_menu(m, window, cx)),
            Menu::Activity(m) => m.render(window, cx),
            Menu::Runs(m) => m.render(window, cx),
        }
    }

    pub(super) fn open_tab_list(&mut self, e: &ClickEvent, w: &mut Window, cx: &mut Context<Self>) {
        let popup = Popup::open(e.position(), w.focused(cx), w, cx, |d, _, _, cx| {
            if matches!(d.menu, Some(Menu::Tabs(_))) {
                d.menu = None;
                cx.notify();
            }
        });
        self.menu = Some(Menu::Tabs(popup));
        cx.notify();
    }

    fn pick_tab(&mut self, uid: Option<u64>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Menu::Tabs(popup)) = self.menu.take() else {
            return;
        };
        popup.restore_focus(w, cx);
        if let Some(uid) = uid
            && let Some(i) = self.tabs.iter().position(|tab| tab.uid == uid)
        {
            self.select(Some(i), cx);
        }
        cx.notify();
    }

    fn sidebar_context_menu(&self, m: &SidebarMenu, window: &Window, cx: &Context<Self>) -> Div {
        let items = m
            .items
            .iter()
            .enumerate()
            .map(|(i, (title, action))| {
                let mut item = Item::new(i, *title, sidebar_glyph(action));
                if let Some(reason) = self.desktop.sidebar_blocked(action) {
                    item = item.disabled(reason);
                }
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
        self.nav.sidebar_menu_closed(window);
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

pub(super) fn focus_popup(focus: &FocusHandle, window: &mut Window, cx: &mut App) {
    cx.set_global(PopupFocus(focus.downgrade()));
    focus.focus(window, cx);
    // A popup opened on press keeps the focus the pressed button would take next.
    window.prevent_default();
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
    selection: Rc<Cell<Selection>>,
    scroll: ScrollHandle,
    submenu_scroll: OnceCell<ScrollHandle>,
    width: Pixels,
    _blur: Subscription,
}

pub(super) struct Item<A> {
    pub action: A,
    pub label: SharedString,
    pub glyph: &'static str,
    pub keys: Option<SharedString>,
    pub enabled: bool,
    disabled_reason: Option<SharedString>,
    pub danger: bool,
    pub separator: bool,
    section: Option<&'static str>,
}

pub(super) enum Row<A> {
    Item(Item<A>),
    Inline {
        label: SharedString,
        glyph: &'static str,
        controls: Vec<Item<A>>,
    },
    Submenu {
        title: &'static str,
        glyph: &'static str,
        items: Vec<Item<A>>,
    },
}

impl<A> From<Item<A>> for Row<A> {
    fn from(item: Item<A>) -> Self {
        Self::Item(item)
    }
}

#[derive(Clone, Copy)]
enum Selection {
    Main(Option<usize>),
    Child {
        parent: usize,
        selected: Option<usize>,
    },
}

impl Selection {
    fn selected(self, child: bool) -> Option<usize> {
        match (self, child) {
            (Self::Main(selected), false) => selected,
            (Self::Child { parent, .. }, false) => Some(parent),
            (Self::Child { selected, .. }, true) => selected,
            (Self::Main(_), true) => None,
        }
    }

    fn back(self) -> Self {
        match self {
            Self::Child { parent, .. } => Self::Main(Some(parent)),
            main => main,
        }
    }
}

enum Control {
    Main,
    Inline,
    Child,
}

enum Pick<A> {
    Action(A),
    Submenu,
}

struct Choice<A> {
    row: usize,
    keys: Option<SharedString>,
    pick: Option<Pick<A>>,
}

type Run<T, A> = fn(&mut T, Option<A>, &mut Window, &mut Context<T>);

struct Pane<A> {
    list: crate::scrollbar::Area,
    choices: Vec<Choice<A>>,
    submenu: Option<(usize, &'static str, Vec<Item<A>>)>,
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
            section: None,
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

    pub(super) fn disabled(mut self, reason: impl Into<SharedString>) -> Self {
        self.enabled = false;
        self.disabled_reason = Some(reason.into());
        self
    }

    pub(super) fn separate(mut self) -> Self {
        self.separator = true;
        self
    }

    pub(super) fn section(mut self, name: &'static str) -> Self {
        self.section = Some(name);
        self.separator = true;
        self
    }
}

fn entry(row: impl Into<ElementId>, active: bool) -> Stateful<Div> {
    chrome::row()
        .id(row)
        .h(px(28.))
        .flex_shrink_0()
        .px_2()
        .rounded_md()
        .border_1()
        .border_color(transparent_black())
        .when(active, |r| {
            r.border_color(chrome::ink(BLUE)).bg(chrome::ink(SELECT))
        })
}

fn shortcut_matches(hint: &str, event: &KeyDownEvent) -> bool {
    let Some(hint) = hint.strip_prefix("Ctrl+") else {
        return false;
    };
    let shift = hint.strip_prefix("Shift+");
    let hint = shift.unwrap_or(hint);
    let key = &event.keystroke;
    let mods = key.modifiers;
    // XKB can report the shifted character rather than Shift and the base key.
    let folded = shift.is_some()
        && matches!(
            (hint, key.key.as_str()),
            ("=", "+") | ("-", "_") | ("0", ")")
        );
    mods.control
        && !mods.alt
        && !mods.platform
        && !mods.function
        && !event.prefer_character_input
        && (folded || (mods.shift == shift.is_some() && hint.eq_ignore_ascii_case(&key.key)))
}

fn divider() -> Div {
    div().h(px(1.)).my(px(2.)).bg(chrome::ink(LINE))
}

impl Popup {
    pub(super) fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    pub(super) fn submenu_open(&self) -> bool {
        matches!(self.selection.get(), Selection::Child { .. })
    }

    pub(super) fn open<T: 'static>(
        position: Point<Pixels>,
        return_to: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<T>,
        blur: impl FnMut(&mut T, FocusOutEvent, &mut Window, &mut Context<T>) + 'static,
    ) -> Self {
        let focus = cx.focus_handle();
        let subscription = cx.on_focus_out(&focus, window, blur);
        focus_popup(&focus, window, cx);
        Self {
            position,
            focus,
            return_to,
            selection: Rc::new(Cell::new(Selection::Main(None))),
            scroll: ScrollHandle::new(),
            submenu_scroll: OnceCell::new(),
            width: px(232.),
            _blur: subscription,
        }
    }

    /// Room for longer labels, such as commit subjects.
    pub(super) fn wide(mut self) -> Self {
        self.width = px(400.);
        self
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
        run: Run<T, A>,
    ) -> AnyElement {
        self.render_rows(title, items.into_iter().map(Row::Item), window, cx, run)
    }

    fn pane<T: 'static, A: Clone + 'static>(
        &self,
        rows: impl IntoIterator<Item = Row<A>>,
        scroll: &ScrollHandle,
        list_height: Pixels,
        child: bool,
        cx: &Context<T>,
        run: Run<T, A>,
    ) -> Pane<A> {
        let state = self.selection.get();
        let selected = state.selected(child);
        let mut list = column()
            .id("native-context-items")
            .role(Role::Menu)
            .map(crate::scrollbar::vertical)
            .track_scroll(scroll)
            .max_h(list_height)
            .gap(px(1.));
        let rows = rows.into_iter();
        let mut choices = Vec::with_capacity(rows.size_hint().0);
        let mut submenu = None;
        for (i, row) in rows.enumerate() {
            let body = match row {
                Row::Item(item) => {
                    let section = item.section;
                    let separate = item.separator && i != 0;
                    let kind = if child { Control::Child } else { Control::Main };
                    let control = self.control(item, i, kind, cx, run, &mut choices);
                    if separate || section.is_some() {
                        column()
                            .flex_shrink_0()
                            .children(separate.then(divider))
                            .children(section.map(|name| {
                                heading(name).px_2().py_1().text_color(chrome::ink(BLUE))
                            }))
                            .child(control)
                            .into_any_element()
                    } else {
                        control.into_any_element()
                    }
                }
                Row::Inline {
                    label,
                    glyph,
                    controls,
                } => {
                    let mut line = chrome::row()
                        .h(px(28.))
                        .flex_shrink_0()
                        .gap_1()
                        .px_2()
                        .child(
                            icon(desktop::chat_glyph(glyph))
                                .text_size(px(14.))
                                .flex_none(),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(label));
                    for item in controls {
                        line = line.child(self.control(
                            item,
                            i,
                            Control::Inline,
                            cx,
                            run,
                            &mut choices,
                        ));
                    }
                    line.into_any_element()
                }
                Row::Submenu {
                    title,
                    glyph,
                    items,
                } => {
                    let index = choices.len();
                    let expanded =
                        matches!(state, Selection::Child { parent, .. } if parent == index);
                    if expanded {
                        submenu = Some((i, title, items));
                    }
                    choices.push(Choice {
                        row: i,
                        keys: None,
                        pick: Some(Pick::Submenu),
                    });
                    let selection = self.selection.clone();
                    let submenu_scroll = self.submenu_scroll.get_or_init(ScrollHandle::new).clone();
                    // Hover and click can both fire for one pointer approach.
                    // Never toggle an already open submenu or reset its scroll.
                    let open = move |cx: &mut Context<T>| {
                        if !matches!(selection.get(), Selection::Child { parent, .. } if parent == index)
                        {
                            submenu_scroll.set_offset(Point::default());
                            selection.set(Selection::Child {
                                parent: index,
                                selected: None,
                            });
                            cx.notify();
                        }
                    };
                    let hover = open.clone();
                    entry(("native-context-submenu", i), selected == Some(index))
                        .role(Role::MenuItem)
                        .aria_label(title)
                        .aria_expanded(expanded)
                        .cursor_pointer()
                        .hover(lift)
                        .child(
                            icon(desktop::chat_glyph(glyph))
                                .text_size(px(14.))
                                .flex_none(),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(title))
                        .child(
                            icon(desktop::chat_glyph("chevron-right"))
                                .text_size(px(14.))
                                .flex_none(),
                        )
                        .on_hover(cx.listener(move |_, inside: &bool, _, cx| {
                            if *inside {
                                hover(cx);
                            }
                        }))
                        .on_click(cx.listener(move |_, _, _, cx| open(cx)))
                        .into_any_element()
                }
            };
            list = list.child(body);
        }
        Pane {
            list,
            choices,
            submenu,
        }
    }

    fn control<T: 'static, A: Clone + 'static>(
        &self,
        item: Item<A>,
        row: usize,
        kind: Control,
        cx: &Context<T>,
        run: Run<T, A>,
        choices: &mut Vec<Choice<A>>,
    ) -> Stateful<Div> {
        let index = choices.len();
        let inline = matches!(kind, Control::Inline);
        let active = item.enabled
            && self
                .selection
                .get()
                .selected(matches!(kind, Control::Child))
                == Some(index);
        let ink = if !item.enabled {
            MUTED
        } else if item.danger {
            0xff8f8f
        } else {
            INK
        };
        let id = if inline {
            ("native-context-inline", index)
        } else {
            ("native-context-item", row)
        };
        let control = entry(id, active)
            // Keep the flyout open across the gap to its items. Dismiss it
            // only when the pointer enters another parent-menu action.
            .when(
                !matches!(kind, Control::Child) && self.submenu_open(),
                |r| {
                    let selection = self.selection.clone();
                    r.on_hover(cx.listener(move |_, inside: &bool, _, cx| {
                        if *inside && matches!(selection.get(), Selection::Child { .. }) {
                            selection.set(Selection::Main(None));
                            cx.notify();
                        }
                    }))
                },
            )
            .role(if inline { Role::Button } else { Role::MenuItem })
            .aria_label(item.label.clone())
            .text_color(chrome::ink(ink))
            .child(icon(item.glyph).text_size(px(14.)).flex_none())
            .when(inline, |r| {
                let title = item.keys.as_ref().map_or_else(
                    || item.label.to_string(),
                    |keys| format!("{} ({keys})", item.label),
                );
                r.size(px(26.))
                    .px_0()
                    .justify_center()
                    .border_color(chrome::ink(if active { BLUE } else { CONTROL_LINE }))
                    .when(!active, |r| r.bg(button_face(PANEL)))
                    .tooltip(crate::inventory::tip(&title))
            })
            .when(!inline, |r| {
                r.child(div().flex_1().min_w_0().truncate().child(item.label))
                    .children(
                        item.keys
                            .clone()
                            .map(|keys| label(keys).text_size(px(10.)).flex_none()),
                    )
            });
        if item.enabled {
            let action = item.action.clone();
            choices.push(Choice {
                row,
                keys: item.keys,
                pick: Some(Pick::Action(item.action)),
            });
            let selection = self.selection.clone();
            control.cursor_pointer().hover(lift).on_click(cx.listener(
                move |owner, _, window, cx| {
                    if inline {
                        selection.set(Selection::Main(Some(index)));
                    }
                    run(owner, Some(action.clone()), window, cx);
                },
            ))
        } else {
            choices.push(Choice {
                row,
                keys: None,
                pick: None,
            });
            control
                .cursor_not_allowed()
                .opacity(0.56)
                .when_some(item.disabled_reason, |e, why| {
                    e.tooltip(crate::inventory::tip(&why))
                })
        }
    }

    pub(super) fn render_rows<T: 'static, A: Clone + 'static>(
        &self,
        title: impl Into<SharedString>,
        rows: impl IntoIterator<Item = Row<A>>,
        window: &Window,
        cx: &Context<T>,
        run: Run<T, A>,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let inset = px(8.) + window.client_inset().unwrap_or_default();
        let available_width = (viewport.width - inset * 2.).max(px(0.));
        let list_height = (viewport.height - inset * 2. - px(42.)).max(px(0.));
        let main_width = self.width.min(available_width);
        let child_width = px(260.).min(available_width);
        let main_x = self
            .position
            .x
            .max(inset)
            .min(inset + available_width - main_width);
        let gap = px(4.);
        // Open beside the trigger when there is room; on narrow windows, reuse
        // the same surface, with a Back button and the parent's scroll position kept.
        let child_x = if main_x + main_width + gap + child_width <= inset + available_width {
            Some(main_x + main_width + gap)
        } else if main_x - gap - child_width >= inset {
            Some(main_x - gap - child_width)
        } else {
            None
        };
        let main = self.pane(rows, &self.scroll, list_height, false, cx, run);
        let child_scroll = self.submenu_scroll.get();
        let mut child_choices = Vec::new();
        let child = main
            .submenu
            .zip(child_scroll)
            .map(|((row, title, items), scroll)| {
                let pane = self.pane(
                    items.into_iter().map(Row::Item),
                    scroll,
                    list_height,
                    true,
                    cx,
                    run,
                );
                child_choices = pane.choices;
                let position = child_x.map_or(self.position, |x| {
                    let visible = self.scroll.bounds();
                    let y = self
                        .scroll
                        .bounds_for_item(row)
                        .map_or(self.position.y, |bounds| {
                            (bounds.top() + self.scroll.offset().y)
                                .max(visible.top())
                                .min(visible.bottom())
                        });
                    point(x, y)
                });
                let selection = self.selection.clone();
                let back = button("back-to-menu")
                    .size(px(24.))
                    .p_0()
                    .justify_center()
                    .role(Role::Button)
                    .aria_label("Back to Tools")
                    .tooltip(crate::inventory::tip("Back to Tools (Esc)"))
                    .child(icon(desktop::chat_glyph("left")).text_size(px(14.)))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        selection.set(selection.get().back());
                        cx.notify();
                    }));
                deferred(
                    anchored()
                        .position(position)
                        .snap_to_window_with_margin(px(8.))
                        .child(menu_panel(
                            "native-context-child",
                            title,
                            child_width,
                            Some(back),
                            pane.list,
                        )),
                )
                .with_priority(5)
            });
        let show_main = child.is_none() || child_x.is_some();
        let outside = div()
            .w(viewport.width)
            .h(viewport.height)
            .occlude()
            .on_any_mouse_down(cx.listener(move |owner, _, window, cx| {
                run(owner, None, window, cx);
                cx.stop_propagation();
            }));
        let selection = self.selection.clone();
        let scroll = self.scroll.clone();
        let child_scroll = child_scroll.cloned();
        let choices = main.choices;
        div()
            .absolute()
            .id("native-context-popup")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(move |owner, e: &KeyDownEvent, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
                let state = selection.get();
                let child = matches!(state, Selection::Child { .. });
                let items = if child { &child_choices } else { &choices };
                let enabled = |i: usize| items[i].pick.is_some();
                let current = state.selected(child).filter(|&i| i < items.len());
                let same_row = |i: usize| current.is_some_and(|j| items[i].row == items[j].row);
                let len = items.len();
                let end = current.unwrap_or(len);
                let start = current.map_or(0, |i| i + 1);
                let prev = || {
                    (0..end)
                        .rev()
                        .chain((end..len).rev())
                        .filter(|&i| enabled(i))
                };
                let next = || (start..len).chain(0..start).filter(|&i| enabled(i));
                let key = &e.keystroke;
                let shortcut = items.iter().position(|item| {
                    item.keys
                        .as_deref()
                        .is_some_and(|hint| shortcut_matches(hint, e))
                });
                let pressed = key.key.as_str();
                if pressed == "escape" || (child && pressed == "left") {
                    if child {
                        selection.set(state.back());
                        cx.notify();
                    } else {
                        run(owner, None, window, cx);
                    }
                    return;
                }
                let activate = shortcut.or_else(|| match pressed {
                    // If a highlighted action just became disabled, do not run a different one.
                    "enter" | "space" => current.or_else(|| (0..len).find(|&i| enabled(i))),
                    "right" => current.filter(|&i| matches!(items[i].pick, Some(Pick::Submenu))),
                    _ => None,
                });
                if let Some(i) = activate {
                    if !e.is_held {
                        match &items[i].pick {
                            Some(Pick::Action(action)) => {
                                run(owner, Some(action.clone()), window, cx)
                            }
                            Some(Pick::Submenu) => {
                                if let Some(scroll) = &child_scroll {
                                    scroll.set_offset(Point::default());
                                }
                                selection.set(Selection::Child {
                                    parent: i,
                                    selected: None,
                                });
                                cx.notify();
                            }
                            None => {}
                        }
                    }
                    return;
                }
                let pick = match pressed {
                    "down" => next().find(|&i| !same_row(i)),
                    "up" => prev().find(|&i| !same_row(i)),
                    "right" => next().find(|&i| i >= start && same_row(i)),
                    "left" => prev().find(|&i| i < end && same_row(i)),
                    "tab" if key.modifiers.shift => prev().next(),
                    "tab" => next().next(),
                    "home" => (0..len).find(|&i| enabled(i)),
                    "end" => (0..len).rev().find(|&i| enabled(i)),
                    _ => None,
                };
                if let Some(i) = pick {
                    match state {
                        Selection::Main(_) => {
                            selection.set(Selection::Main(Some(i)));
                            scroll.scroll_to_item(items[i].row);
                        }
                        Selection::Child { parent, .. } => {
                            selection.set(Selection::Child {
                                parent,
                                selected: Some(i),
                            });
                            if let Some(scroll) = &child_scroll {
                                scroll.scroll_to_item(items[i].row);
                            }
                        }
                    }
                    cx.notify();
                }
            }))
            .child(deferred(anchored().position(Point::default()).child(outside)).with_priority(3))
            .when(show_main, |d| {
                d.child(
                    deferred(
                        anchored()
                            .position(self.position)
                            .snap_to_window_with_margin(px(8.))
                            .child(menu_panel(
                                "native-context-main",
                                title,
                                main_width,
                                None,
                                main.list,
                            )),
                    )
                    .with_priority(4),
                )
            })
            .children(child)
            .into_any_element()
    }
}

fn menu_panel(
    id: &'static str,
    title: impl Into<SharedString>,
    width: Pixels,
    back: Option<Stateful<Div>>,
    list: crate::scrollbar::Area,
) -> Stateful<Div> {
    panel()
        .id(id)
        .occlude()
        .on_any_mouse_down(|_, window, _| window.prevent_default())
        .w(width)
        .p(px(4.))
        .shadow_lg()
        .text_size(px(12.))
        .child(
            row()
                .h(px(28.))
                .flex_none()
                .gap_1()
                .px_2()
                .mb(px(4.))
                .border_b_1()
                .border_color(chrome::ink(LINE))
                .children(back)
                .child(heading(title).min_w_0().text_color(chrome::ink(BLUE))),
        )
        .child(list)
}
