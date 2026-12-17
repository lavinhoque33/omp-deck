//! Project browsing is independent of the selected reader until the user selects a tab.
mod dock;
mod rail;
use super::{
    Deck,
    chrome::*,
    context_menu::{backup_actions, keyboard_open},
    projects::{Entry, Project},
    search::{Changed, Search},
};
use crate::{chrome::ink as rgb, inventory::tip};
use desktop::SidebarAction as A;
use gpui::{prelude::*, *};
use std::{
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    sync::Arc,
};

// GPUI remembers hover and pending clicks by element id. A list slot can change
// occupants while the pointer stays still (bookmark, open, pin or rescan).
fn row_key(path: &Path) -> u64 {
    let mut hash = DefaultHasher::new();
    path.hash(&mut hash);
    hash.finish()
}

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
    Section(Section, usize),
    Project(usize, usize),
    Session(usize, usize, Option<SearchHit>),
}

#[derive(Clone, Copy)]
enum Field {
    Title,
    Cwd,
    Id,
    Branch,
}

#[derive(Clone, Copy)]
struct SearchHit {
    field: Field,
    start: usize,
    end: usize,
}

impl SearchHit {
    fn find(e: &Entry, query: &str) -> Option<Self> {
        let hit = |field, text: &str| {
            let (start, end) = match_range(text, query, matches!(field, Field::Id))?;
            Some(Self { field, start, end })
        };
        hit(Field::Title, e.session.label())
            .or_else(|| hit(Field::Id, &e.session.id))
            .or_else(|| {
                e.branch
                    .as_deref()
                    .and_then(|branch| hit(Field::Branch, branch))
            })
            .or_else(|| hit(Field::Cwd, &e.session.cwd.to_string_lossy()))
    }

    fn excerpt(self, text: &str, styled: fn(&str) -> StyledText) -> StyledText {
        let from = text[..self.start]
            .char_indices()
            .rev()
            .nth(7)
            .map_or(0, |(i, _)| i);
        let (text, offset) = if from == 0 {
            (styled(text), 0)
        } else {
            (styled(&format!("…{}", &text[from..])), '…'.len_utf8())
        };
        text.with_highlights([(
            self.start - from + offset..self.end - from + offset,
            HighlightStyle {
                color: Some(rgb(GOLD).into()),
                underline: Some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(rgb(GOLD).into()),
                    wavy: false,
                }),
                ..Default::default()
            },
        )])
    }
}

/// Return offsets into the original string, not its lowercase expansion.
fn match_range(text: &str, query: &str, prefix: bool) -> Option<(usize, usize)> {
    if text.is_ascii() {
        let mut windows = text.as_bytes().windows(query.len());
        let equal = |bytes: &[u8]| bytes.eq_ignore_ascii_case(query.as_bytes());
        let start = if prefix {
            windows.next().is_some_and(equal).then_some(0)?
        } else {
            windows.position(equal)?
        };
        return Some((start, start + query.len()));
    }
    let folded = text.to_lowercase();
    let start = folded.find(query)?;
    if prefix && start != 0 {
        return None;
    }
    let end = start + query.len();
    let mut offset = 0;
    let mut first = None;
    for (i, ch) in text.char_indices() {
        offset += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        if offset > start {
            first.get_or_insert(i);
        }
        if offset >= end {
            return first.map(|from| (from, i + ch.len_utf8()));
        }
    }
    None
}
#[derive(Default)]
struct Position {
    folded: HashSet<Section>,
    scroll: UniformListScrollHandle,
}
const MIN_WIDTH: f32 = 252.;
const MAX_WIDTH: f32 = 600.;
/// Height of one line of the session list, in rems.
const LINE_H: f32 = 2.65;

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
    dock: UniformListScrollHandle,
    rail_indices: Vec<usize>,
    dock_drag: Option<(Pixels, Pixels)>,
    sidebar_drag: Option<SidebarDrag>,
    hovered_project: Option<PathBuf>,
    hovered_session: Option<PathBuf>,
    search_scroll: UniformListScrollHandle,
    search_folded: HashSet<PathBuf>,
    search_count: usize,
    search_projects: usize,
    mode: Mode,
    hidden: bool,
    pub reveal: bool,
    lines: Vec<Line>,
    dirty: bool,
}
impl Navigation {
    pub fn new(cx: &mut Context<Deck>) -> Self {
        let project_search = cx.new(|cx| Search::new("Find a project", cx));
        let filter = cx.new(|cx| Search::new("Search sessions", cx));
        cx.subscribe(&filter, |d, _, _: &Changed, cx| {
            let n = &mut d.nav;
            n.dirty = true;
            n.search_folded.clear();
            n.search_scroll.scroll_to_item(0, ScrollStrategy::Top);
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
            dock: UniformListScrollHandle::new(),
            rail_indices: Vec::new(),
            dock_drag: None,
            sidebar_drag: None,
            hovered_project: None,
            hovered_session: None,
            search_scroll: UniformListScrollHandle::new(),
            search_folded: HashSet::new(),
            search_count: 0,
            search_projects: 0,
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
        self.hovered_project = None;
    }

    pub(super) fn sidebar_menu_closed(&mut self, window: &Window) {
        // The popup occludes the rail, so there may be no second leave event.
        if self.mode == Mode::Hover
            && !self
                .rail
                .0
                .borrow()
                .base_handle
                .bounds()
                .contains(&window.mouse_position())
        {
            self.dismiss();
        }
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
    pub(super) fn follow_folder(&mut self, cwd: &Path, cx: &mut Context<Deck>) {
        if let Some(&i) = self
            .rail_indices
            .iter()
            .find(|&&i| self.groups[i].path == cwd)
            && i != self.scope
        {
            self.browse(i, cx);
        }
    }
    pub fn follow(&mut self, path: &Path, cx: &mut Context<Deck>) {
        if let Some((p, e)) = self.lookup(path) {
            let section = Section::of(e);
            self.dismiss();
            self.dirty |= self.scope != p;
            self.scope = p;
            self.reveal_project();
            self.dirty |= self
                .positions
                .entry(self.groups[p].path.clone())
                .or_default()
                .folded
                .remove(&section);
            self.dirty |= self.search_folded.remove(&self.groups[p].path);
            self.reveal = true;
            cx.notify();
        }
    }
    fn rebuild(&mut self, query: &str) {
        self.dirty = false;
        self.lines.clear();
        self.search_count = 0;
        self.search_projects = 0;
        let query = query.trim();
        if !query.is_empty() {
            let query = query.to_lowercase();
            for &p in &self.rail_indices {
                let header = self.lines.len();
                let mut count = 0;
                let open = !self.search_folded.contains(&self.groups[p].path);
                for (i, e) in self.groups[p].sessions.iter().enumerate() {
                    let Some(hit) = SearchHit::find(e, &query) else {
                        continue;
                    };
                    if count == 0 {
                        self.lines.push(Line::Project(p, 0));
                    }
                    count += 1;
                    if open {
                        self.lines.push(Line::Session(p, i, Some(hit)));
                    }
                }
                if count != 0 {
                    self.lines[header] = Line::Project(p, count);
                    self.search_count += count;
                    self.search_projects += 1;
                }
            }
            return;
        }
        let Some(group) = self.groups.get(self.scope) else {
            return;
        };
        if self.rail_indices.binary_search(&self.scope).is_err() {
            return;
        }
        let state = self.positions.entry(group.path.clone()).or_default();
        for section in [Section::Bookmarks, Section::Running, Section::Recent] {
            let start = self.lines.len();
            let mut count = 0;
            let open = !state.folded.contains(&section);
            for (i, e) in group.sessions.iter().enumerate() {
                if Section::of(e) != section {
                    continue;
                }
                if count == 0 {
                    self.lines.push(Line::Section(section, 0));
                }
                count += 1;
                if open {
                    self.lines.push(Line::Session(self.scope, i, None));
                }
            }
            if count != 0 {
                self.lines[start] = Line::Section(section, count);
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
    fn indicator(&self, entry: &Entry, tab: Option<&desktop::NativeTab>) -> Div {
        // The open tab knows about each turn before the next backend poll.
        // For detached sessions use the live holder, never a guessed mux name.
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

    fn session_button(
        &self,
        p: usize,
        i: usize,
        hit: Option<SearchHit>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let groups = &self.nav.groups;
        let e = &groups[p].sessions[i];
        let tab = self
            .tabs
            .iter()
            .find(|t| t.path.as_ref() == Some(&e.session.path));
        let selected = self
            .active
            .is_some_and(|a| self.tabs[a].path.as_ref() == Some(&e.session.path));
        let hovered = self.nav.hovered_session.as_ref() == Some(&e.session.path);
        let title = if let Some(
            hit @ SearchHit {
                field: Field::Title,
                ..
            },
        ) = hit
        {
            hit.excerpt(e.session.label(), session_title)
        } else {
            session_title(e.session.label())
        };
        let detail = if hovered {
            let mut actions = vec![(
                if e.bookmarked {
                    "Remove bookmark"
                } else {
                    "Bookmark"
                },
                A::Bookmark {
                    id: e.session.id.clone(),
                    pinned: !e.bookmarked,
                },
            )];
            actions.extend(self.entry_view_change(e, tab));
            actions.extend(backup_actions(&e.session.cwd));
            self.desktop.worktree_menu(
                &e.session,
                e.tree.as_deref(),
                tab.is_some_and(|t| !t.exited),
                &mut actions,
            );
            let identity = tab.map(|t| (t.uid, t.target.clone()));
            let context = groups.clone();
            // The keys are taller than the line they replace. Out of flow they keep the row's
            // height, so its outline stays inside the list slot.
            row().relative().child(label("\u{a0}")).child(
                row()
                    .absolute()
                    .right_0()
                    .bottom_0()
                    .gap(px(2.))
                    .children(actions.into_iter().enumerate().map(|(k, action)| {
                        self.sidebar_shortcut(("session-shortcut", k), action, identity.clone(), cx)
                    }))
                    .child(
                        button("session-menu")
                            .p(px(2.))
                            .flex_none()
                            .map(crate::chrome::raised)
                            .child(icon("\u{e0b6}").text_size(rems(0.86)))
                            .tooltip(tip("Session actions"))
                            .on_navigate(cx.listener(move |d, point, w, cx| {
                                cx.stop_propagation();
                                d.entry_menu(&context[p].sessions[i], *point, w, cx);
                            })),
                    ),
            )
        } else if let Some(
            hit @ SearchHit {
                field: Field::Cwd | Field::Id | Field::Branch,
                ..
            },
        ) = hit
        {
            let (key, text) = match hit.field {
                Field::Cwd => ("Folder", e.session.cwd.to_string_lossy()),
                Field::Id => ("ID", e.session.id.as_str().into()),
                Field::Branch => ("Branch", e.branch.as_deref().unwrap_or_default().into()),
                Field::Title => unreachable!(),
            };
            row().gap_1().child(label(key).flex_none()).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(0.78))
                    .child(hit.excerpt(&text, |text| StyledText::new(text.to_owned()))),
            )
        } else {
            let status = self.desktop.worktree_status(&e.session, e.tree.as_deref());
            let age = e.session.modified.elapsed().unwrap_or_default().as_secs();
            row()
                .pl(rems(1.15))
                .child(div().flex_1().min_w_0().truncate().children(
                    status.as_ref().or(e.branch.as_ref()).map(|branch| {
                        label(branch.clone())
                            .truncate()
                            .text_color(rgb(if status.is_some() { GOLD } else { TEAL }))
                    }),
                ))
                .child(label(age_label(age)).flex_none())
        };
        let context = groups.clone();
        let keyboard_context = groups.clone();
        let close = groups.clone();
        let tracked = groups.clone();
        let open = groups.clone();
        button(("entry", row_key(&e.session.path)))
            .tab_index(0)
            .focus_visible(lift)
            .on_key_down(cx.listener(move |d, e: &KeyDownEvent, w, cx| {
                if keyboard_open(&e.keystroke) {
                    d.entry_menu(&keyboard_context[p].sessions[i], w.mouse_position(), w, cx);
                    cx.stop_propagation();
                }
            }))
            .on_hover(cx.listener(move |d, inside: &bool, _, cx| {
                let path = &tracked[p].sessions[i].session.path;
                if *inside {
                    d.nav.hovered_session = Some(path.clone());
                } else if d.nav.hovered_session.as_ref() == Some(path) {
                    d.nav.hovered_session = None;
                }
                cx.notify();
            }))
            .flex_col()
            .items_stretch()
            .justify_center()
            .gap_0()
            .w_full()
            .min_w_0()
            .flex_1()
            .px_1()
            .py_0()
            .text_size(rems(12. / 14.))
            .when(selected, crate::chrome::chosen_row)
            .child(
                row()
                    .gap_1()
                    .child(self.indicator(e, tab).text_size(rems(0.93)).flex_none())
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .when(e.bookmarked && e.running, |b| {
                        b.child(icon("\u{e060}").text_size(rems(0.8)).text_color(rgb(BLUE)))
                    })
                    .when_some(
                        self.desktop.progress_badge(Some(&e.session.path), None),
                        |b, progress| b.child(dock::progress(progress)),
                    ),
            )
            .child(detail)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |d, e: &MouseDownEvent, w, cx| {
                    d.entry_menu(&context[p].sessions[i], e.position, w, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |d, _, _, cx| {
                    if let Some(tab) = d
                        .tabs
                        .iter()
                        .position(|t| t.path.as_ref() == Some(&close[p].sessions[i].session.path))
                    {
                        d.close(tab, cx);
                    }
                }),
            )
            .on_click(cx.listener(move |d, _, _, cx| d.open(&open[p].sessions[i].session, cx)))
    }

    fn sidebar_line(&self, index: usize, cx: &Context<Self>) -> Div {
        let n = &self.nav;
        // Session lines paint their own background, which would cover the glow under a hovered
        // row above. The next line repaints that part, clipped to itself.
        let lit = index
            .checked_sub(1)
            .and_then(|above| n.lines.get(above))
            .is_some_and(|line| match *line {
                Line::Session(p, i, _) => {
                    n.hovered_session.as_ref() == Some(&n.groups[p].sessions[i].session.path)
                }
                _ => false,
            });
        let glow = lit.then(|| {
            column()
                .absolute()
                .top(rems(-LINE_H))
                .left_0()
                .right_0()
                .h(rems(LINE_H))
                .py(px(1.))
                .pl_1()
                .pr(px(2.))
                .child(
                    div()
                        .w_full()
                        .flex_1()
                        .rounded_lg()
                        .shadow(crate::chrome::underglow()),
                )
        });
        let container = column()
            .w_full()
            .h(rems(LINE_H))
            .justify_center()
            .py(px(1.))
            .when(lit, |c| c.relative().overflow_hidden());
        match n.lines[index] {
            Line::Session(p, i, hit) => container
                .bg(rgb(0x0e1929))
                .border_l_1()
                .border_r_1()
                .border_color(rgb(LINE))
                .pl_1()
                .pr(px(2.))
                .when(
                    !matches!(n.lines.get(index + 1), Some(Line::Session(..))),
                    |r| r.rounded_b_lg().border_b_1(),
                )
                .children(glow)
                .child(self.session_button(p, i, hit, cx)),
            Line::Section(section, count) => {
                let collapsed = n.positions[&n.groups[n.scope].path]
                    .folded
                    .contains(&section);
                let project = n.groups.clone();
                let p = n.scope;
                container.children(glow).child(
                    section_header(section.title())
                        .child(
                            icon(if collapsed { "\u{e06f}" } else { "\u{e06d}" })
                                .text_size(rems(0.86)),
                        )
                        .child(heading(section.title()).flex_1().text_size(rems(0.9)))
                        .child(label(count.to_string()))
                        .on_navigate(cx.listener(move |d, _, _, cx| {
                            let n = &mut d.nav;
                            let state = n.positions.entry(project[p].path.clone()).or_default();
                            if collapsed {
                                state.folded.remove(&section);
                            } else {
                                state.folded.insert(section);
                            }
                            n.dirty = true;
                            cx.notify();
                        })),
                )
            }
            Line::Project(p, count) => {
                let collapsed = n.search_folded.contains(&n.groups[p].path);
                let groups = n.groups.clone();
                container.children(glow).child(
                    section_header(("search-project", p))
                        .gap_1()
                        .child(
                            icon(if collapsed { "\u{e06f}" } else { "\u{e06d}" })
                                .text_size(rems(0.86)),
                        )
                        .child(n.badge(p))
                        .child(
                            heading(n.groups[p].name.clone())
                                .flex_1()
                                .text_size(rems(0.9)),
                        )
                        .child(label(count.to_string()))
                        .child(self.project_menu_button(p, cx))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            let n = &mut d.nav;
                            let path = &groups[p].path;
                            if !n.search_folded.remove(path) {
                                n.search_folded.insert(path.clone());
                            }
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
                    .pl(gutter.min(px(4.)))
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

    fn project_menu_button(&self, p: usize, cx: &Context<Self>) -> Stateful<Div> {
        let groups = self.nav.groups.clone();
        button("project-options")
            .px_1()
            .py_0()
            .flex_none()
            .map(crate::chrome::raised)
            .child(icon("\u{e0b6}").text_size(rems(0.9)))
            .tooltip(tip("Project actions"))
            .on_click(cx.listener(move |d, e: &ClickEvent, w, cx| {
                cx.stop_propagation();
                d.project_menu(&groups[p], e.position(), w, cx);
            }))
    }

    fn project_shortcuts(&self, p: usize, backups: bool, cx: &Context<Self>) -> Div {
        let path = &self.nav.groups[p].path;
        row().w_full().justify_end().gap(px(2.)).children(
            [
                ("New session", A::New(path.clone())),
                self.alternate_project_view(path),
                ("New session in worktree…", A::NewWorktree(path.clone())),
            ]
            .into_iter()
            .chain(backups.then(|| backup_actions(path)).into_iter().flatten())
            .enumerate()
            .map(|(i, action)| {
                self.sidebar_shortcut(("project-shortcut", i), action, None, cx)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            }),
        )
    }

    fn active_project_crumb(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let tab = &self.tabs[self.active?];
        let owner = tab
            .path
            .as_deref()
            .and_then(|path| self.nav.lookup(path))
            .map(|(p, _)| p);
        if let Some(p) = owner
            && self.nav.rail_indices.binary_search(&p).is_ok()
        {
            if p == self.nav.scope {
                return None;
            }
            let groups = self.nav.groups.clone();
            let path = tab.path.as_ref()?.clone();
            return Some(
                row()
                    .flex_none()
                    .child(
                        button("return-to-active-project")
                            .w_full()
                            .gap_1()
                            .border_color(rgb(LINE))
                            .child(icon("\u{e048}").text_color(rgb(BLUE)))
                            .child(label("Active tab /").flex_none())
                            .child(
                                label(groups[p].name.clone())
                                    .truncate()
                                    .text_color(rgb(BLUE)),
                            )
                            .on_click(cx.listener(move |d, _, _, cx| {
                                if let Some((p, _)) = d.nav.lookup(&path)
                                    && d.desktop.in_scope(&d.nav.groups[p].path)
                                {
                                    d.nav.browse(p, cx);
                                    d.nav.follow(&path, cx);
                                }
                            })),
                    )
                    .into_any_element(),
            );
        }
        if self.desktop.in_scope(&tab.cwd) {
            return None;
        }
        let path = owner.map_or(tab.cwd.as_path(), |p| &self.nav.groups[p].path);
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        Some(
            row()
                .id("out-of-scope-tab")
                .flex_none()
                .gap_1()
                .rounded_md()
                .px_1()
                .py_1()
                .bg(rgb(PANEL))
                .border_1()
                .border_color(rgb(LINE))
                .tooltip(tip(&format!(
                    "Active tab outside this folder: {}",
                    path.display()
                )))
                .child(icon("\u{e247}").text_color(rgb(GOLD)).flex_none())
                .child(label("Outside scope /").text_color(rgb(GOLD)).flex_none())
                .child(label(name).truncate().min_w_0())
                .into_any_element(),
        )
    }

    fn sidebar_panel(&mut self, width: Pixels, height: Pixels, cx: &mut Context<Self>) -> Div {
        let dock = self.running_dock(height, cx);
        let mut shell = panel()
            .when(!self.desktop.preferences().separated_panels, |p| {
                p.rounded_none()
            })
            .w(width)
            .flex_shrink_0();
        let folder = self.desktop.folder();
        let n = &mut self.nav;
        if n.folder.as_deref() != folder {
            n.folder = folder.map(Path::to_path_buf);
            n.rail_indices.clear();
            n.search_folded.clear();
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
            if n.rail_indices.binary_search(&n.scope).is_err()
                && let Some(&first) = n.rail_indices.first()
            {
                n.scope = first;
                n.dirty = true;
            }
            if n.reveal {
                n.reveal_project();
            }
        }
        if let Some(folder) = folder {
            let dir = folder.to_owned();
            shell = shell.child(
                row()
                    .gap_1()
                    .flex_shrink_0()
                    .p_2()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(icon("\u{e247}").text_color(rgb(TEAL)).flex_none())
                    .child(
                        label(deck_core::sessions::abbreviate_home(folder))
                            .truncate()
                            .flex_1(),
                    )
                    .child(
                        button("new-in-folder")
                            .px_1()
                            .child(icon("\u{e13d}"))
                            .tooltip(tip("New session in this folder"))
                            .on_click(cx.listener(move |d, _, _, cx| {
                                d.desktop.new_session(dir.clone());
                                d.request_focus = true;
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::chrome::raised_button("reset-scope")
                            .px_1()
                            .text_size(rems(0.78))
                            .child("All projects")
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.desktop.sidebar_action(A::SetScope(None));
                                cx.notify();
                            })),
                    ),
            );
        }
        let filter = n.filter.clone();
        let query = filter.read(cx).value();
        let searching = !query.trim().is_empty();
        if n.dirty {
            n.rebuild(query);
        }
        let selected = n.rail_indices.binary_search(&n.scope).ok().map(|_| n.scope);
        let reveal = std::mem::take(&mut n.reveal);
        let n = &self.nav;
        let scroll = if searching {
            Some(&n.search_scroll)
        } else {
            selected
                .and_then(|p| n.positions.get(&n.groups[p].path))
                .map(|p| &p.scroll)
        };
        if reveal
            && let Some(scroll) = scroll
            && let Some(path) = self.active.and_then(|tab| self.tabs[tab].path.as_ref())
            && let Some(line) = n.lines.iter().position(|line| match *line {
                Line::Session(p, i, _) => &n.groups[p].sessions[i].session.path == path,
                _ => false,
            })
        {
            scroll.scroll_to_item(line, ScrollStrategy::Center);
        }
        let mut threads = column().flex_1().p_2().gap_1();
        let mut header = section_header("scope").gap_1().group("scope-actions");
        if let Some(p) = selected {
            let group = &n.groups[p];
            let snapshot = n.groups.clone();
            header = header
                .flex_col()
                .items_stretch()
                .gap_0()
                .child(
                    row()
                        .gap_1()
                        .child(n.badge(p))
                        .child(heading(group.name.clone()).text_size(rems(1.)).flex_1())
                        .child(self.project_menu_button(p, cx))
                        .child(
                            icon("\u{e211}")
                                .id("scope-picker")
                                .flex_none()
                                .tooltip(tip("Choose project or folder")),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .h(rems(1.42))
                        .flex()
                        .items_center()
                        .child(
                            label(format!("{} · {} running", total(group), group.running))
                                .truncate()
                                .group_hover("scope-actions", |s| s.invisible()),
                        )
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .invisible()
                                .group_hover("scope-actions", |s| s.visible())
                                .child(self.project_shortcuts(p, true, cx)),
                        ),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |d, e: &MouseDownEvent, w, cx| {
                        d.project_menu(&snapshot[p], e.position, w, cx);
                    }),
                );
        } else {
            header = header
                .child(icon("\u{e247}").text_color(rgb(BLUE)))
                .child(
                    heading("Choose project or folder")
                        .text_size(rems(0.9))
                        .flex_1(),
                )
                .child(icon("\u{e211}").flex_none());
        }
        threads = threads
            .child(
                header
                    .tab_index(0)
                    .focus_visible(lift)
                    .on_click(cx.listener(|d, _, window, cx| d.show_picker(window, cx))),
            )
            .children(self.active_project_crumb(cx))
            .child(
                row()
                    .gap_1()
                    .flex_shrink_0()
                    .child(div().min_w_0().flex_1().child(filter))
                    .when(searching, |r| {
                        r.child(
                            button("clear-session-search")
                                .px_1()
                                .child(icon("\u{e1b2}"))
                                .tooltip(tip("Clear session search"))
                                .on_click(cx.listener(|d, _, w, cx| {
                                    d.nav.filter.update(cx, |f, cx| {
                                        f.clear(cx);
                                        f.focus(w, cx);
                                    });
                                })),
                        )
                    })
                    .child(
                        button("refresh")
                            .px_1()
                            .child(icon("\u{e145}"))
                            .tooltip(tip("Refresh sessions"))
                            .on_click(cx.listener(|d, _, _, _| {
                                d.desktop.refresh_sessions();
                                d.sessions.refresh_now();
                            })),
                    ),
            );
        if searching {
            threads = threads.child(
                row()
                    .gap_1()
                    .flex_none()
                    .child(
                        heading("Results")
                            .text_size(rems(0.84))
                            .text_color(rgb(BLUE)),
                    )
                    .child(
                        label(format!(
                            "{} {} · {} {}",
                            n.search_count,
                            if n.search_count == 1 {
                                "match"
                            } else {
                                "matches"
                            },
                            n.search_projects,
                            if n.search_projects == 1 {
                                "project"
                            } else {
                                "projects"
                            },
                        ))
                        .truncate(),
                    ),
            );
        }
        if n.lines.is_empty() {
            let status = if searching {
                "No matching sessions"
            } else if self.sessions.latest().is_none() {
                "Reading sessions…"
            } else if selected.is_some() {
                "No saved conversations"
            } else if folder.is_some() {
                "No sessions in this folder"
            } else if self.sessions.root_exists() {
                "No saved conversations"
            } else {
                "Sessions folder not found"
            };
            threads = threads.child(label(status).p_2());
        }
        if let Some(scroll) = scroll {
            threads = threads.child(crate::scrollbar::uniform_outside(
                if searching {
                    "session-results-scroll"
                } else {
                    "project-sessions-scroll"
                },
                scroll,
                uniform_list(
                    if searching {
                        "session-results"
                    } else {
                        "project-sessions"
                    },
                    n.lines.len(),
                    cx.processor(|d, range: std::ops::Range<usize>, _, cx| {
                        range.map(|i| d.sidebar_line(i, cx)).collect()
                    }),
                )
                .track_scroll(scroll)
                .w_full()
                .flex_1()
                .min_h_0(),
            ));
        }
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

#[cfg(test)]
mod tests {
    use super::match_range;

    #[test]
    fn highlights_original_unicode_bytes_and_only_accepts_id_prefixes() {
        let title = "fix İ/O in Café";
        let (from, to) = match_range(title, "i\u{307}/o", false).unwrap();
        assert_eq!(&title[from..to], "İ/O");
        let (from, to) = match_range(title, "café", false).unwrap();
        assert_eq!(&title[from..to], "Café");
        assert_eq!(match_range("A8E8-921D", "a8e", true), Some((0, 3)));
        assert_eq!(match_range("A8E8-921D", "921d", true), None);
    }
}
