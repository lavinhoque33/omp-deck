//! Project browsing is independent of the selected reader until the user selects a tab.
mod dock;
mod rail;
use super::{
    Deck,
    chrome::*,
    projects::{Entry, Project},
    search::{Changed, Search},
};
use crate::chrome::ink as rgb;
use gpui::{prelude::*, *};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Section {
    Bookmarks,
    Running,
    Recent,
}
impl Section {
    fn of(e: &Entry) -> Self {
        if e.bookmarked {
            Self::Bookmarks
        } else if e.running {
            Self::Running
        } else {
            Self::Recent
        }
    }
    fn title(self) -> &'static str {
        match self {
            Self::Bookmarks => "Bookmarked",
            Self::Running => "Running",
            Self::Recent => "Recent",
        }
    }
}
#[derive(Clone, Copy)]
enum Line {
    Header(Section, usize),
    Session(usize),
}
#[derive(Default)]
struct Position {
    folded: HashSet<Section>,
    scroll: UniformListScrollHandle,
}
const MIN_WIDTH: f32 = 252.;
const MAX_WIDTH: f32 = 600.;

/// A divider drag in progress. The width follows the pointer live and is
/// persisted once, when the button is released.
#[derive(Clone, Copy)]
struct SidebarDrag {
    start: Pixels,
    from: Pixels,
    live: Pixels,
}

fn clamp_width(width: Pixels, viewport: Pixels) -> Pixels {
    let min = px(MIN_WIDTH);
    width.clamp(min, (viewport * 0.5).min(px(MAX_WIDTH)).max(min))
}

pub(super) fn age_label(secs: u64) -> String {
    match secs {
        0..60 => "now".into(),
        60..3600 => format!("{}m", secs / 60),
        3600..86400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

#[derive(Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Compact,
    Hover,
    Picker,
}
struct Identity {
    initials: SharedString,
    color: u32,
    duplicate: bool,
}
impl Identity {
    fn new(p: &Project, duplicate: bool) -> Self {
        let mut letters = p.name.chars().filter(|c| c.is_alphanumeric());
        let mut name = String::new();
        if let Some(first) = letters.next() {
            name.extend(first.to_uppercase());
        }
        if let Some(second) = letters
            .clone()
            .find(|c| c.is_uppercase())
            .or_else(|| letters.next())
        {
            name.extend(second.to_uppercase());
        }
        if name.is_empty() {
            name.push('/');
        }
        let palette = [BLUE, TEAL, 0xc1a7ff, 0xffb885, 0xf8a9d4, 0xb6dc86, 0x8dddeb];
        let hash = p
            .path
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .fold(0u32, |n, &b| n.wrapping_mul(31).wrapping_add(b as u32));
        Self {
            initials: name.into(),
            duplicate,
            color: palette[hash as usize % palette.len()],
        }
    }
}
pub(super) struct Navigation {
    pub groups: Arc<Vec<Project>>,
    identities: Vec<Identity>,
    // Sorted offsets into the same snapshot, without copying session paths.
    by_path: Vec<(usize, usize)>,
    pub(super) scope: usize,
    folder: Option<PathBuf>,
    positions: HashMap<PathBuf, Position>,
    project_search: Entity<Search>,
    filter: Entity<Search>,
    rail: UniformListScrollHandle,
    rail_indices: Vec<usize>,
    dock_drag: Option<(Pixels, Pixels)>,
    sidebar_drag: Option<SidebarDrag>,
    hovered_session: Option<PathBuf>,
    pub tabs: ScrollHandle,
    mode: Mode,
    hidden: bool,
    pub reveal: bool,
    lines: Vec<Line>,
    dirty: bool,
}
impl Navigation {
    pub fn new(cx: &mut Context<Deck>) -> Self {
        let project_search = cx.new(|cx| Search::new("Find a project", cx));
        let filter = cx.new(|cx| Search::new("Filter sessions", cx));
        cx.subscribe(&filter, |d, _, _: &Changed, cx| {
            d.nav.dirty = true;
            cx.notify();
        })
        .detach();
        cx.subscribe(&project_search, |_, _, _: &Changed, cx| cx.notify())
            .detach();
        Self {
            groups: Arc::default(),
            identities: vec![],
            by_path: Vec::new(),
            scope: 0,
            folder: None,
            positions: HashMap::new(),
            project_search,
            filter,
            rail: UniformListScrollHandle::new(),
            rail_indices: Vec::new(),
            dock_drag: None,
            sidebar_drag: None,
            hovered_session: None,
            tabs: ScrollHandle::new(),
            mode: Mode::Compact,
            hidden: false,
            reveal: false,
            lines: vec![],
            dirty: true,
        }
    }
    pub fn set_groups(&mut self, groups: Arc<Vec<Project>>) {
        self.scope = self
            .groups
            .get(self.scope)
            .and_then(|old| groups.iter().position(|p| p.path == old.path))
            .unwrap_or(0);
        let mut names = HashMap::new();
        for group in groups.iter() {
            *names.entry(&group.name).or_insert(0) += 1;
        }
        self.identities = groups
            .iter()
            .map(|p| Identity::new(p, names[&p.name] > 1))
            .collect();
        self.by_path.clear();
        for (p, group) in groups.iter().enumerate() {
            self.by_path
                .extend((0..group.sessions.len()).map(|i| (p, i)));
        }
        self.by_path
            .sort_unstable_by_key(|&(p, i)| &groups[p].sessions[i].session.path);
        self.rail_indices.clear();
        self.groups = groups;
        self.dirty = true;
    }
    fn offset(&self, path: &Path) -> Option<(usize, usize)> {
        let index = self
            .by_path
            .binary_search_by(|&(p, i)| self.groups[p].sessions[i].session.path.as_path().cmp(path))
            .ok()?;
        Some(self.by_path[index])
    }
    pub fn lookup(&self, path: &Path) -> Option<(usize, &Entry)> {
        let (p, i) = self.offset(path)?;
        Some((p, &self.groups[p].sessions[i]))
    }
    pub fn badge(&self, p: usize) -> Div {
        let id = &self.identities[p];
        div()
            .font_family("JetBrains Mono")
            .text_size(px(12.))
            .text_color(rgb(id.color))
            .child(id.initials.clone())
    }
    pub fn dismiss(&mut self) {
        self.mode = Mode::Compact;
    }
    fn browse(&mut self, p: usize, cx: &mut Context<Deck>) {
        self.dismiss();
        self.dirty |= self.scope != p || !self.filter.read(cx).value().is_empty();
        self.scope = p;
        self.reveal_project();
        self.filter.update(cx, |s, cx| s.clear(cx));
        self.project_search.update(cx, |s, cx| s.clear(cx));
        cx.notify();
    }
    fn reveal_project(&self) {
        if let Ok(index) = self.rail_indices.binary_search(&self.scope) {
            self.rail.scroll_to_item(index, ScrollStrategy::Nearest);
        }
    }
    pub fn follow(&mut self, path: &Path, cx: &mut Context<Deck>) {
        if let Some((p, e)) = self.lookup(path) {
            let section = Section::of(e);
            self.browse(p, cx);
            self.dirty |= self
                .positions
                .entry(self.groups[p].path.clone())
                .or_default()
                .folded
                .remove(&section);
            self.reveal = true;
        }
    }
    fn rebuild(&mut self, query: &str) {
        self.dirty = false;
        self.lines.clear();
        let group = &self.groups[self.scope];
        let state = self.positions.entry(group.path.clone()).or_default();
        let query = query.to_lowercase();
        for section in [Section::Bookmarks, Section::Running, Section::Recent] {
            let start = self.lines.len();
            let mut count = 0;
            let open = !query.is_empty() || !state.folded.contains(&section);
            for (i, e) in group.sessions.iter().enumerate() {
                if Section::of(e) != section {
                    continue;
                }
                if !query.is_empty()
                    && !e.session.label().to_lowercase().contains(&query)
                    && !e.session.id.to_lowercase().starts_with(&query)
                    && !e
                        .session
                        .cwd
                        .to_string_lossy()
                        .to_lowercase()
                        .contains(&query)
                {
                    continue;
                }
                if count == 0 {
                    self.lines.push(Line::Header(section, 0));
                }
                count += 1;
                if open {
                    self.lines.push(Line::Session(i));
                }
            }
            if count != 0 {
                self.lines[start] = Line::Header(section, count);
            }
        }
    }
}

fn total(p: &Project) -> String {
    match p.sessions.len() {
        1 => "1 session".into(),
        n => format!("{n} sessions"),
    }
}

impl Deck {
    fn indicator(&self, entry: &Entry) -> Div {
        // The open tab knows about each turn before the next backend poll.
        // For detached sessions use the live holder, never a guessed mux name.
        let path = &entry.session.path;
        let tab = self.tabs.iter().find(|t| t.path.as_ref() == Some(path));
        let (busy, attention) = tab.map_or_else(
            || {
                (
                    entry.activity.is_busy(),
                    entry.activity == deck_service::statusfmt::Activity::Attention,
                )
            },
            |t| (!t.exited && t.busy, !t.exited && (t.attention || t.bell)),
        );
        if busy {
            busy_ring()
        } else if attention {
            icon("\u{e077}").text_color(rgb(GOLD))
        } else if tab.map_or(entry.running, |t| !t.exited) {
            div().size(px(8.)).mx(px(3.)).rounded_full().bg(rgb(TEAL))
        } else if entry.bookmarked {
            icon("\u{e060}").text_color(rgb(BLUE))
        } else {
            icon("\u{e40d}")
        }
    }

    fn session_button(&self, p: usize, i: usize, cx: &Context<Self>) -> Stateful<Div> {
        let groups = self.nav.groups.clone();
        let e = &groups[p].sessions[i];
        let selected = self
            .active
            .is_some_and(|a| self.tabs[a].path.as_ref() == Some(&e.session.path));
        let age = e.session.modified.elapsed().unwrap_or_default().as_secs();
        let id = ("entry", i);
        let context = groups.clone();
        let pin = groups.clone();
        let hover = groups.clone();
        let tracked = groups.clone();
        let mut actions = Vec::new();
        if self.nav.hovered_session.as_ref() == Some(&e.session.path) {
            let open = self
                .tabs
                .iter()
                .any(|t| !t.exited && t.path.as_ref() == Some(&e.session.path));
            self.desktop.worktree_menu(&e.session, open, &mut actions);
        }
        let status = self.desktop.worktree_status(&e.session);
        button(id)
            .on_hover(cx.listener(move |d, inside: &bool, _, cx| {
                let path = &tracked[p].sessions[i].session.path;
                if *inside {
                    d.nav.hovered_session = Some(path.clone());
                } else if d.nav.hovered_session.as_ref() == Some(path) {
                    d.nav.hovered_session = None;
                }
                cx.notify();
            }))
            .group("session-actions")
            .min_w_0()
            .h(px(29.))
            .flex_shrink_0()
            .text_size(rems(12. / 14.))
            .when(selected, |b| {
                b.bg(rgb(SELECT))
                    .border_color(rgb(0x527fab))
                    .text_color(rgb(INK))
            })
            .child(self.indicator(e).text_size(px(14.)))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .child(session_title(e.session.label())),
            )
            .when(e.bookmarked && e.running, |b| {
                b.child(icon("\u{e060}").text_size(px(12.)).text_color(rgb(BLUE)))
            })
            .when_some(
                self.desktop.progress_badge(Some(&e.session.path), None),
                |b, progress| b.child(dock::progress(progress)),
            )
            .when_some(status.as_ref().or(e.branch.as_ref()), |b, branch| {
                b.child(
                    label(branch.clone())
                        .max_w(px(if status.is_some() { 100. } else { 68. }))
                        .truncate()
                        .text_color(rgb(if status.is_some() { GOLD } else { TEAL })),
                )
            })
            .when(actions.is_empty(), |b| {
                b.child(label(age_label(age)).text_size(px(11.)))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |d, e: &MouseDownEvent, w, cx| {
                    d.entry_menu(&context[p].sessions[i], e.position, w, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener({
                    let snapshot = groups.clone();
                    move |d, _, _, cx| {
                        if let Some(tab) = d.tabs.iter().position(|t| {
                            t.path.as_ref() == Some(&snapshot[p].sessions[i].session.path)
                        }) {
                            d.close(tab, cx);
                        }
                    }
                }),
            )
            .when(!actions.is_empty(), |b| {
                let mut keys = row().flex_none().gap_1();
                for (index, (tip, action)) in actions.into_iter().enumerate() {
                    use desktop::SidebarAction as A;
                    let (glyph, color) = match action {
                        A::FinishWorktree(_) => ("\u{e0e4}", TEAL),
                        A::CancelFinish(_) => ("\u{e1b2}", GOLD),
                        A::RemoveWorktree(_) => ("\u{e18e}", 0xff8e9e),
                        A::ContinueInMain(_) => ("\u{e0d7}", BLUE),
                        A::SwitchMainBack(_) => ("\u{e24a}", GOLD),
                        _ => ("\u{e0e2}", BLUE),
                    };
                    keys = keys.child(
                        button(("tree-shortcut", index))
                            .p_1()
                            .border_color(rgb(LINE))
                            .child(icon(glyph).text_size(px(13.)).text_color(rgb(color)))
                            .tooltip(crate::inventory::tip(tip))
                            .on_click(cx.listener(move |d, _, _, cx| {
                                cx.stop_propagation();
                                d.desktop.sidebar_action(action.clone());
                                cx.notify();
                            })),
                    );
                }
                b.child(keys)
            })
            .child(
                button(("pin-session", i))
                    .px_1()
                    .py_0()
                    .invisible()
                    .group_hover("session-actions", |s| s.visible())
                    .tooltip(crate::inventory::tip(if e.bookmarked {
                        "Remove bookmark"
                    } else {
                        "Bookmark"
                    }))
                    .child(
                        icon(if e.bookmarked { "\u{e1b2}" } else { "\u{e060}" }).text_size(px(13.)),
                    )
                    .on_click(cx.listener(move |d, _, _, cx| {
                        cx.stop_propagation();
                        let entry = &pin[p].sessions[i];
                        d.desktop.sidebar_action(desktop::SidebarAction::Bookmark {
                            id: entry.session.id.clone(),
                            pinned: !entry.bookmarked,
                        });
                        cx.notify();
                    })),
            )
            .child(
                button(("session-menu", i))
                    .px_1()
                    .py_0()
                    .invisible()
                    .group_hover("session-actions", |s| s.visible())
                    .child(icon("\u{e0b6}").text_size(px(13.)))
                    .on_navigate(cx.listener(move |d, point, w, cx| {
                        cx.stop_propagation();
                        d.entry_menu(&hover[p].sessions[i], *point, w, cx);
                    })),
            )
            .on_click(cx.listener(move |d, _, _, cx| d.open(&groups[p].sessions[i].session, cx)))
    }
    fn sidebar_line(&self, index: usize, cx: &Context<Self>) -> Div {
        let n = &self.nav;
        let container = column().w_full().h(px(31.)).justify_center();
        match n.lines[index] {
            Line::Session(i) => container
                .bg(rgb(0x0e1929))
                .pl(px(14.))
                .pr(px(3.))
                .when(
                    !matches!(n.lines.get(index + 1), Some(Line::Session(_))),
                    |r| r.rounded_b_lg(),
                )
                .child(self.session_button(n.scope, i, cx)),
            Line::Header(section, count) => {
                let collapsed = n.positions[&n.groups[n.scope].path]
                    .folded
                    .contains(&section)
                    && n.filter.read(cx).value().is_empty();
                container.child(
                    section_header(section.title())
                        .h(px(28.))
                        .child(
                            icon(if collapsed { "\u{e06f}" } else { "\u{e06d}" })
                                .text_size(px(12.)),
                        )
                        .child(heading(section.title()).flex_1().text_size(px(12.)))
                        .child(label(count.to_string()))
                        .on_navigate(cx.listener(move |d, _, _, cx| {
                            let n = &mut d.nav;
                            let state = n
                                .positions
                                .entry(n.groups[n.scope].path.clone())
                                .or_default();
                            if collapsed {
                                state.folded.remove(&section);
                            } else {
                                state.folded.insert(section);
                            }
                            n.filter.update(cx, |s, cx| s.clear(cx));
                            n.dirty = true;
                            cx.notify();
                        })),
                )
            }
        }
    }
    /// The persisted width, or the live drag width, fitted to the window.
    pub(super) fn sidebar_extent(&self, viewport: Pixels) -> Pixels {
        let width = self.nav.sidebar_drag.map_or_else(
            || {
                let saved = self.desktop.preferences().sidebar_width;
                px(if saved.is_finite() {
                    saved
                } else {
                    deck_core::config::AppConfig::default().sidebar_width
                })
            },
            |drag| drag.live,
        );
        clamp_width(width, viewport)
    }

    pub(super) fn sidebar_dragging(&self) -> bool {
        self.nav.sidebar_drag.is_some()
    }

    pub(crate) fn drag_sidebar(&mut self, x: Pixels, viewport: Pixels) -> bool {
        let Some(drag) = self.nav.sidebar_drag.as_mut() else {
            return false;
        };
        let live = clamp_width(drag.from + x - drag.start, viewport);
        std::mem::replace(&mut drag.live, live) != live
    }

    /// Persist the dragged width (once) and leave drag mode.
    pub(crate) fn end_sidebar_drag(&mut self) -> bool {
        let Some(drag) = self.nav.sidebar_drag.take() else {
            return false;
        };
        let width: f32 = drag.live.into();
        if (width - self.desktop.preferences().sidebar_width).abs() >= 1. {
            self.desktop.set_sidebar_width(width);
        }
        true
    }

    /// The sidebar panel plus a draggable divider that sits in the gutter to
    /// its right. Double-click restores the default width.
    pub(super) fn project_sidebar(
        &mut self,
        width: Pixels,
        height: Pixels,
        gutter: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let panel = self.sidebar_panel(width, height, cx);
        let dragging = self.nav.sidebar_drag.is_some();
        div()
            .relative()
            .flex()
            .flex_shrink_0()
            .min_h_0()
            .w(width)
            .child(panel)
            .child(
                row()
                    .id("sidebar-grip")
                    .group("sidebar-grip")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(-gutter)
                    .w(gutter + px(4.))
                    .pl(px(4.))
                    .justify_center()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .child(
                        div()
                            .w(px(3.))
                            .h_full()
                            .rounded_full()
                            .bg(if dragging {
                                rgb(BLUE)
                            } else {
                                rgb(BLUE).alpha(0.)
                            })
                            .group_hover("sidebar-grip", |s| s.bg(rgb(BLUE).alpha(0.75))),
                    )
                    .when(!dragging, |g| {
                        g.tooltip(crate::inventory::tip(
                            "Drag to resize · Double-click to reset",
                        ))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |d, e: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if e.click_count == 2 {
                                d.nav.sidebar_drag = None;
                                d.desktop.set_sidebar_width(
                                    deck_core::config::AppConfig::default().sidebar_width,
                                );
                            } else {
                                d.nav.sidebar_drag = Some(SidebarDrag {
                                    start: e.position.x,
                                    from: width,
                                    live: width,
                                });
                            }
                            cx.notify();
                        }),
                    ),
            )
    }

    fn sidebar_panel(&mut self, width: Pixels, height: Pixels, cx: &mut Context<Self>) -> Div {
        let dock = self.running_dock(height, cx);
        let mut shell = panel().w(width).flex_shrink_0();
        let n = &mut self.nav;
        let folder = self.desktop.folder();
        if n.folder.as_deref() != folder {
            n.folder = folder.map(Path::to_path_buf);
            n.rail_indices.clear();
            n.dismiss();
            n.dirty = true;
        }
        if n.rail_indices.is_empty() {
            n.rail_indices.extend(
                n.groups
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| self.desktop.in_scope(&p.path))
                    .map(|(i, _)| i),
            );
            if n.reveal {
                n.reveal_project();
            }
        }
        if let Some(folder) = folder {
            let dir = folder.to_owned();
            shell = shell.child(
                row()
                    .flex_shrink_0()
                    .p_2()
                    .child(label(folder.display().to_string()).truncate().flex_1())
                    .child(button("new-in-folder").child("+").on_click(cx.listener(
                        move |d, _, _, cx| {
                            d.desktop.new_session(dir.clone());
                            cx.notify();
                        },
                    )))
                    .child(
                        button("reset-scope")
                            .child("All projects")
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.desktop
                                    .sidebar_action(desktop::SidebarAction::SetScope(None));
                                cx.notify();
                            })),
                    ),
            );
            if n.groups
                .get(n.scope)
                .is_none_or(|p| !self.desktop.in_scope(&p.path))
            {
                let Some(i) = n.groups.iter().position(|g| self.desktop.in_scope(&g.path)) else {
                    return shell
                        .child(label("No sessions in this folder").p_3())
                        .child(div().flex_1())
                        .child(dock);
                };
                n.browse(i, cx);
            }
        }
        if n.groups.is_empty() {
            let status = self.sessions.error().unwrap_or_else(|| {
                if self.sessions.latest().is_none() {
                    "Reading sessions…"
                } else if self.sessions.root_exists() {
                    "No saved conversations"
                } else {
                    "Sessions folder not found"
                }
                .to_owned()
            });
            return shell
                .child(label(status).p_3())
                .child(
                    button("refresh")
                        .child(icon("\u{e145}"))
                        .child("Refresh")
                        .on_click(cx.listener(|d, _, _, _| {
                            d.desktop.refresh_sessions();
                            d.sessions.refresh_now();
                        })),
                )
                .child(div().flex_1())
                .child(dock);
        }
        if n.dirty {
            let filter = n.filter.clone();
            n.rebuild(filter.read(cx).value());
        }
        let p = &n.groups[n.scope];
        let scroll = &n.positions[&p.path].scroll;
        if std::mem::take(&mut n.reveal)
            && let Some(tab) = self.active
            && let Some(line) = n.lines.iter().position(|line| match *line {
                Line::Session(i) => {
                    Some(&p.sessions[i].session.path) == self.tabs[tab].path.as_ref()
                }
                Line::Header(..) => false,
            })
        {
            scroll.scroll_to_item(line, ScrollStrategy::Center);
        }
        let mut threads = column().flex_1().p_2().gap_2().child(
            button("scope")
                .bg(rgb(0x1a304a))
                .border_color(rgb(0x405f80))
                .flex_shrink_0()
                .py_2()
                .child(n.badge(n.scope))
                .child(
                    column()
                        .flex_1()
                        .child(
                            heading(p.name.clone())
                                .text_color(rgb(INK))
                                .text_size(rems(1.)),
                        )
                        .child(
                            label(format!("{} · {} running", total(p), p.running))
                                .text_size(px(11.)),
                        ),
                )
                .child(
                    button("project-options")
                        .px_1()
                        .child(icon("\u{e0b6}"))
                        .on_navigate(cx.listener(|d, point, w, cx| {
                            cx.stop_propagation();
                            d.project_menu(*point, w, cx);
                        })),
                )
                .child(icon("\u{e211}"))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|d, e: &MouseDownEvent, w, cx| d.project_menu(e.position, w, cx)),
                )
                .on_navigate(cx.listener(|d, _, window, cx| d.show_picker(window, cx))),
        );
        if let Some(a) = self.active
            && let Some((owner, _)) = self.tabs[a].path.as_deref().and_then(|path| n.lookup(path))
            && owner != n.scope
        {
            threads = threads.child(
                button("return")
                    .child(icon("\u{e048}"))
                    .child(
                        label(format!("Back to {}", n.groups[owner].name))
                            .truncate()
                            .text_color(rgb(BLUE)),
                    )
                    .on_click(cx.listener(move |d, _, _, cx| d.select(Some(a), cx))),
            );
        }
        threads = threads.child(
            row()
                .gap_1()
                .flex_shrink_0()
                .child(div().min_w_0().flex_1().child(n.filter.clone()))
                .when(self.desktop.can_start_worktree(), |r| {
                    r.child(
                        button("new-tree")
                            .px_1()
                            .child(icon("\u{e0e2}"))
                            .tooltip(crate::inventory::tip("New session in worktree…"))
                            .on_click(cx.listener(|d, _, _, cx| {
                                if let Some(p) = d.nav.groups.get(d.nav.scope) {
                                    d.desktop
                                        .sidebar_action(desktop::SidebarAction::NewWorktree(
                                            p.path.clone(),
                                        ));
                                    cx.notify();
                                }
                            })),
                    )
                })
                .child(
                    button("new-session")
                        .px_1()
                        .child(icon("\u{e13d}"))
                        .on_click(cx.listener(|d, _, _, cx| {
                            if let Some(project) = d.nav.groups.get(d.nav.scope) {
                                d.desktop.new_session(project.path.clone());
                                d.request_focus = true;
                                cx.notify();
                            }
                        })),
                )
                .child(
                    button("refresh")
                        .px_1()
                        .child(icon("\u{e145}"))
                        .on_click(cx.listener(|d, _, _, _| {
                            d.desktop.refresh_sessions();
                            d.sessions.refresh_now();
                        })),
                ),
        );
        if n.lines.is_empty() {
            threads = threads.child(label("No matching sessions").p_2());
        }
        threads = threads.child(
            uniform_list(
                "project-sessions",
                n.lines.len(),
                cx.processor(|d, range: std::ops::Range<usize>, _, cx| {
                    range.map(|i| d.sidebar_line(i, cx)).collect()
                }),
            )
            .track_scroll(scroll)
            .flex_1(),
        );
        let body = div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .when(!n.hidden, |b| b.child(div().w(px(48.)).flex_shrink_0()))
            .child(threads)
            .when(!n.hidden || n.mode == Mode::Picker, |b| {
                b.child(self.project_rail(cx))
            });
        shell
            .child(body)
            .when_some(self.sessions.error(), |s, error| {
                s.child(label(error).text_color(rgb(GOLD)).p_2())
            })
            .child(dock)
    }
}
