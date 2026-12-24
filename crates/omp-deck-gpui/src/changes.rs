//! Native git and checkpoint review. The desktop host still owns all repository writes,
//! confirmations, checkpoint operations, and delivery to omp.
use crate::{
    Composer, Deck,
    chrome::{ink as rgb, *},
    search::{Changed, Search},
};
use deck_service::review::Side;
use desktop::{
    ChangesAction as Act, ChangesLoad, Compare, DiffPane, FileKey, Loc, RowKind, Section, Standing,
};
use gpui::{prelude::*, *};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

mod checkpoints;
mod comments;
mod commit;
mod compare;
mod diff;
pub(crate) mod diff_document;
mod files;
pub(crate) mod recorded;

use compare::compare_label;

const RED: u32 = 0xff8f8f;
const SURFACE: u32 = 0x101d30;

type FileMenu = (crate::context_menu::Popup, Option<u64>, u64, Section, usize);

#[derive(Default)]
pub(super) struct ReviewPanel {
    pub(super) menu: Option<FileMenu>,
    compare_menu: Option<crate::context_menu::Popup>,
    drafts: HashMap<PathBuf, Draft>,
    commits: HashMap<PathBuf, commit::CommitForm>,
    focus: Option<FocusHandle>,
    scope: Option<(Option<u64>, Option<PathBuf>)>,
    ask_expanded: Option<(Option<u64>, u64)>,
    checkpoint_hidden: Option<(Option<u64>, u32)>,
    tree: files::Tree,
    /// Of the diff on screen.
    diff: diff::Diff,
    recorded: Option<recorded::Open>,
    /// R is down. On X11, GPUI reports a held key as pressed again and again.
    pub(super) r_down: bool,
    hide_comments: bool,
    jump: Option<comments::Jump>,
}
struct Draft {
    edit: Entity<Composer>,
    focus: Option<FocusHandle>,
    id: Option<u64>,
    loc: Option<Loc>,
    anchor: Option<(Side, u32)>,
    /// On its way to the gateway.
    saving: Option<desktop::SaveSlot>,
    /// Why the last attempt to save failed.
    error: Option<String>,
}

fn pill(text: impl Into<SharedString>, color: u32) -> Div {
    crate::chrome::badge_face(color)
        .flex_none()
        .child(text.into())
}

fn card_surface() -> Div {
    panel().rounded_lg().shadow_sm()
}

fn control(id: impl Into<ElementId>) -> Stateful<Div> {
    crate::chrome::raised_button(id)
        .flex_none()
        .px(px(6.))
        .py(px(3.))
}

fn quick(title: &'static str, action: Act, compact: bool, cx: &Context<Deck>) -> Stateful<Div> {
    let glyph = match action {
        Act::Refresh => "\u{e145}",
        Act::CopyDiff => "\u{e09e}",
        Act::Close => "\u{e1b2}",
        _ if title == "Files" => "\u{e0c0}",
        _ => "\u{e1f5}",
    };
    (if action == Act::Close {
        crate::chrome::danger_button(title).px(px(6.)).py(px(3.))
    } else {
        control(title)
    })
    .when(compact, |b| {
        b.child(icon(glyph)).tooltip(crate::inventory::tip(title))
    })
    .when(!compact, |b| b.child(title))
    .on_click(cx.listener(move |d, _, _, cx| {
        if action == Act::Close {
            d.close_changes(cx);
        } else {
            d.review.end_drag();
            d.desktop.changes_action(action.clone());
            cx.notify();
        }
    }))
}

// Variable-height GPUI list rows are rendered with an App, not a Context<Deck>.
fn listen<E>(
    deck: &WeakEntity<Deck>,
    f: impl Fn(&mut Deck, &E, &mut Window, &mut Context<Deck>) + 'static,
) -> impl Fn(&E, &mut Window, &mut App) + 'static {
    let deck = deck.clone();
    move |e, window, app| {
        let _ = deck.update(app, |d, cx| f(d, e, window, cx));
    }
}

impl ReviewPanel {
    /// Drops the text selected in the shown diff.
    pub(super) fn clear_selection(&mut self) -> bool {
        self.diff.clear_selection()
    }
    fn end_drag(&mut self) -> bool {
        self.diff.end_drag() | self.tree.divider_drag.take().is_some()
    }
}

impl Deck {
    /// Whether keys without an app command belong to the open panel.
    pub(super) fn review_has_keys(&self, w: &Window, cx: &App) -> bool {
        if self.recorded_on_screen() {
            return self.recorded_has_keys(w, cx);
        }
        self.desktop.changes().is_some()
            && (self.side.expanded
                || self
                    .review
                    .focus
                    .as_ref()
                    .is_some_and(|f| f.contains_focused(w, cx)))
    }

    pub(super) fn close_changes(&mut self, cx: &mut Context<Self>) {
        self.review.end_drag();
        self.review.diff.clear_selection();
        self.review.focus = None;
        self.review.menu = None;
        self.review.compare_menu = None;
        self.side.close();
        self.desktop.changes_action(Act::Close);
        self.request_focus = true;
        cx.notify();
    }

    pub(super) fn review_key(
        &mut self,
        k: &Keystroke,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.desktop.changes() else {
            return;
        };
        let committing = self.commit_focused(window, cx);
        let editing = committing
            || view
                .root
                .as_ref()
                .is_some_and(|root| self.review.drafts.contains_key(root));
        let search = self.review.tree.search.clone();
        let searching = search
            .as_ref()
            .is_some_and(|s| !view.show_checkpoints && s.read(cx).focused(window));
        let primary = k.modifiers.control || k.modifiers.platform;
        let plain = !k.modifiers.alt && !k.modifiers.shift;
        match k.key.as_str() {
            "escape"
                if searching
                    && search
                        .as_ref()
                        .is_some_and(|s| !s.read(cx).value().is_empty()) =>
            {
                if let Some(search) = search {
                    search.update(cx, |s, cx| s.clear(cx));
                }
            }
            "escape" if committing && !view.show_checkpoints => {
                if let Some(focus) = &self.review.focus {
                    focus.focus(window, cx);
                }
            }
            "escape" if editing && !view.show_checkpoints => self.review_save(false, cx),
            "escape" => self.close_changes(cx),
            "g" if k.modifiers.control && k.modifiers.shift => self.close_changes(cx),
            "f" if primary && plain && !view.show_checkpoints => {
                if let Some(search) = search {
                    search.update(cx, |s, cx| s.focus(window, cx));
                }
            }
            _ if crate::context_menu::keyboard_open(k) && !view.show_checkpoints && !editing => {
                if let Some(key) = &view.selected
                    && let Some(i) = view.files.iter().position(|f| f.path == key.path)
                {
                    self.open_file_menu(key.section, i, window.viewport_size().width, window, cx);
                }
            }
            "enter" | "up" | "down"
                if (searching || !editing) && !view.show_checkpoints && !primary && plain =>
            {
                self.select_tree_file(&k.key, window, cx);
            }
            "r" | "n"
                if !searching
                    && !editing
                    && !view.show_checkpoints
                    && view.can_mark
                    && !primary
                    && !k.modifiers.alt =>
            {
                let held = held || k.key == "r" && std::mem::replace(&mut self.review.r_down, true);
                match (k.key.as_str(), k.modifiers.shift) {
                    // A key that is held marks one file, not one after the other.
                    ("r", _) if held => {}
                    ("r", false) => self.mark_shown(true, true, cx),
                    ("r", true) => {
                        let key = view.selected.as_ref();
                        let standing = key.and_then(|key| view.standing(key));
                        self.mark_shown(standing != Some(Standing::Reviewed), false, cx);
                    }
                    (_, false) => {
                        self.next_unreviewed(cx);
                    }
                    _ => return,
                }
            }
            "c" | "a"
                if primary
                    && plain
                    && !view.show_checkpoints
                    && self
                        .review
                        .focus
                        .as_ref()
                        .is_some_and(|f| f.is_focused(window)) =>
            {
                if k.key == "c" {
                    self.copy_diff_selection(cx);
                } else {
                    self.select_diff_all(cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn review_request(&self, compact: bool, cx: &Context<Self>) -> Option<Div> {
        let v = self.desktop.changes()?;
        let ask = v.ask.as_ref()?;
        let key = (self.desktop.active(), ask.request);
        let expanded = self.review.ask_expanded == Some(key);
        let comments = !v.review.is_empty();
        let editing = v
            .root
            .as_ref()
            .is_some_and(|r| self.review.drafts.contains_key(r));
        let has_details = ask.summary.is_some() || !ask.paths.is_empty();
        let title = row()
            .gap_2()
            .min_w_0()
            .child(icon("\u{e13d}").text_color(rgb(GOLD)))
            .child(heading("Agent review request"));
        let mut header = row()
            .flex_wrap()
            .gap_1()
            .child(if has_details {
                control("review-instructions")
                    .py_1()
                    .px_2()
                    .child(icon(if expanded { "\u{e06d}" } else { "\u{e06f}" }))
                    .child(title)
                    .on_click(cx.listener(move |d, _, _, cx| {
                        if d.desktop.active() == key.0
                            && d.desktop
                                .changes()
                                .and_then(|v| v.ask.as_ref())
                                .is_some_and(|a| a.request == key.1)
                        {
                            d.review.ask_expanded =
                                (d.review.ask_expanded != Some(key)).then_some(key);
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            } else {
                title.into_any_element()
            })
            .child(div().flex_1());
        if ask.sending {
            header = header.child(label("Returning review…"));
        } else if editing {
            header = header.child(label("Save or cancel your draft before replying."));
        } else {
            if comments {
                header = header.child(self.review_action(
                    "Return review to agent",
                    Act::ReturnReview,
                    cx,
                ));
            }
            header = header
                .child(self.review_action("No comments", Act::NoComments, cx))
                .child(self.review_action("Dismiss", Act::DismissReview, cx));
        }
        let mut card = card_surface()
            .flex_shrink_0()
            .px_2()
            .py_1()
            .gap_1()
            .border_color(rgb(GOLD))
            .bg(rgb(0x211f20))
            .child(header);
        if expanded {
            let mut body = column()
                .id(("review-instructions-body", ask.request))
                .map(crate::scrollbar::vertical)
                .min_h(px(36.))
                .max_h(px(if compact { 112. } else { 220. }))
                .p_2()
                .gap_2()
                .border_t_1()
                .border_color(rgb(LINE));
            if let Some(summary) = &ask.summary {
                body = body.child(div().flex_shrink_0().child(
                    crate::live::rich_markdown::document(
                        ("review-summary-markdown", ask.request),
                        summary.clone(),
                    ),
                ));
            }
            if !ask.paths.is_empty() {
                body = body.child(label("REQUESTED FILES").flex_shrink_0());
                for path in &ask.paths {
                    body = body.child(
                        div()
                            .flex_shrink_0()
                            .font_family("JetBrains Mono")
                            .text_size(rems(0.79))
                            .text_color(rgb(BLUE))
                            .child(path.clone()),
                    );
                }
            }
            card = card.child(body);
        } else if let Some(summary) = &ask.summary {
            card = card.child(
                label(
                    summary
                        .as_str()
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                )
                .px_2()
                .truncate(),
            );
        } else if !ask.paths.is_empty() {
            card = card.child(
                label(format!(
                    "{} requested files · expand for details",
                    ask.paths.len()
                ))
                .px_2(),
            );
        }
        Some(card)
    }

    fn change_file_toolbar(&self, compact: bool, cx: &Context<Self>) -> Option<Div> {
        let v = self.desktop.changes()?;
        let key = v.selected.as_ref()?;
        let i = v
            .groups
            .iter()
            .find(|g| g.section == key.section)?
            .files
            .iter()
            .copied()
            .find(|&i| v.files[i].path == key.path)?;
        let section = key.section;
        let file = &v.files[i];
        let revision = v.listing_revision;
        let uid = self.desktop.active();
        let op = |name: &'static str, action: Act| {
            (if matches!(action, Act::Discard(_) | Act::DeleteUntracked(_)) {
                crate::chrome::danger_button(name)
            } else {
                control(name)
            })
            .py_1()
            .px_2()
            .child(name)
            .on_click(cx.listener(move |d, _, _, cx| {
                if uid == d.desktop.active()
                    && d.desktop
                        .changes()
                        .is_some_and(|v| v.listing_revision == revision && v.busy.is_none())
                {
                    d.desktop.changes_action(action.clone());
                    cx.notify();
                }
            }))
        };
        let standing = v.standing(key);
        let reviewed = standing == Some(Standing::Reviewed);
        let blocked = (!reviewed).then(|| v.unmarkable()).flatten();
        let shown = key.clone();
        let mark = v.can_mark.then(|| {
            crate::chrome::choice("Reviewed", reviewed)
                .flex_none()
                .py_1()
                .px_2()
                .gap_1()
                .child(icon("\u{e06c}"))
                .child(match standing {
                    None => "Mark reviewed",
                    Some(Standing::Reviewed) => "Reviewed",
                    Some(Standing::Changed) => "Changed since reviewed",
                })
                .when(standing == Some(Standing::Changed), |b| {
                    b.text_color(rgb(GOLD))
                })
                .when(blocked.is_some(), |b| b.opacity(0.5))
                .tooltip(crate::inventory::tip(blocked.unwrap_or(
                    "R marks this file and goes to the next · Shift+R only marks it",
                )))
                .on_click(cx.listener(move |d, _, _, cx| {
                    if uid == d.desktop.active()
                        && (d.desktop.changes())
                            .is_some_and(|v| v.selected.as_ref() == Some(&shown))
                    {
                        d.mark_shown(!reviewed, false, cx);
                    }
                }))
        });
        let mut ops = row()
            .flex_wrap()
            .gap_1()
            .children(mark)
            .when(!file.is_dir && !files::gone(file), |r| {
                r.child(
                    control("Open file")
                        .child("Open file")
                        .tooltip(crate::inventory::tip(
                            "Read the whole file, at the lines shown here",
                        ))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            let line = d.line_in_view();
                            d.desktop.changes_action(Act::OpenFile(i, line));
                            cx.notify();
                        })),
                )
            })
            .child(op("Copy path", Act::CopyPath(i)))
            .child(op("Open folder", Act::OpenFolder(i)));
        if v.busy.is_none() {
            for (title, action) in files::file_ops(section) {
                ops = ops.child(op(title, action(vec![i])));
            }
        }
        let name = row()
            .id("review-current-path")
            .min_w_0()
            .flex_1()
            .gap_1()
            .tooltip(crate::inventory::tip(&file.path))
            .child(icon("\u{e0e4}").text_color(rgb(BLUE)))
            .child(heading(file.path.clone()).text_size(rems(0.89)).min_w_0());
        let mut header = card_surface().flex_shrink_0().gap_1().p_2();
        if compact {
            header = header.child(name.w_full()).child(ops);
        } else {
            header = header.child(row().gap_2().child(name).child(ops));
        }
        Some(header)
    }

    pub(super) fn changes_panel(
        &mut self,
        width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.settle_drafts();
        self.ready_commit(window, cx);
        self.advance_review(cx);
        let Some(v) = self.desktop.changes() else {
            return div();
        };
        let uid = self.desktop.active();
        if self
            .review
            .scope
            .as_ref()
            .is_none_or(|(session, root)| *session != uid || *root != v.root)
        {
            self.review.scope = Some((uid, v.root.clone()));
            self.review.end_drag();
            self.review.diff.reset_document();
            self.review.tree.reset();
            self.review.jump = None;
            self.review.checkpoint_hidden = None;
        }
        if !v.show_checkpoints {
            self.sync_diff();
            self.follow_jump();
        }
        let Some(v) = self.desktop.changes() else {
            return div();
        };
        let expanded = self.side.expanded;
        let compact = width < px(970.);
        let short = window.viewport_size().height < px(760.);
        let tight = width / window.rem_size() < 30. && short;
        let checkpoints = v.show_checkpoints;
        let search = self
            .review
            .tree
            .search
            .get_or_insert_with(|| {
                let search = cx.new(|cx| Search::new("Find changed files…", cx));
                cx.subscribe(&search, |d, _, _: &Changed, cx| {
                    d.review.tree.invalidate_filter();
                    cx.notify();
                })
                .detach();
                search
            })
            .clone();
        let focus = self
            .review
            .focus
            .get_or_insert_with(|| {
                let focus = cx.focus_handle();
                if expanded && self.desktop.confirmation().is_none() {
                    focus.focus(window, cx);
                }
                focus
            })
            .clone();
        let mut header = row()
            .gap_1()
            .flex_wrap()
            .child(icon("\u{e0e4}").text_color(rgb(BLUE)))
            .child(heading("Changes"))
            .when_some(v.branch.clone().filter(|_| !tight), |r, branch| {
                r.child(
                    pill(branch.clone(), BLUE)
                        .max_w(px(if compact { 144. } else { 300. }))
                        .truncate()
                        .id("review-branch")
                        .tooltip(crate::inventory::tip(&branch)),
                )
            })
            .when(!checkpoints, |r| r.child(self.compare_button(compact, cx)))
            .child(div().flex_1())
            .child(quick("Refresh", Act::Refresh, compact, cx))
            .when(v.load == ChangesLoad::Ready && v.busy.is_none(), |r| {
                r.child(quick("Copy diff", Act::CopyDiff, compact, cx))
            })
            .child(quick(
                if checkpoints { "Files" } else { "Checkpoints" },
                Act::ToggleCheckpoints,
                tight,
                cx,
            ))
            .child(
                control("review-expand")
                    .child(if expanded { "Dock" } else { "Expand" })
                    .on_click(cx.listener(move |d, _, w, cx| {
                        d.side.expanded = !expanded;
                        if !expanded && let Some(f) = &d.review.focus {
                            f.focus(w, cx);
                        }
                        d.request_focus = expanded;
                        cx.notify();
                    })),
            )
            .child(quick("Close", Act::Close, compact, cx));
        if !compact && let Some(root) = &v.root {
            header = header.child(label(root.display().to_string()).w_full().truncate().pl_1());
        }
        let mut shell = panel()
            .when(!self.desktop.preferences().separated_panels, |p| {
                p.rounded_none()
            })
            .track_focus(&focus)
            .size_full()
            .gap_2()
            .p_2()
            .shadow_lg()
            .child(
                card_surface()
                    .px(px(5.))
                    .py(px(4.))
                    .flex_shrink_0()
                    .child(header),
            );
        if let Some(status) = &v.busy {
            shell = shell.child(
                row()
                    .px_2()
                    .flex_shrink_0()
                    .child(busy_ring())
                    .child(label(status.clone()).text_color(rgb(GOLD))),
            );
        }
        if let Some(notice) = &v.notice {
            shell = shell.child(
                label(notice.clone())
                    .px_2()
                    .line_clamp(2)
                    .flex_shrink_0()
                    .text_color(rgb(RED)),
            );
        }
        if let Some(ask) = self.review_request(short, cx) {
            shell = shell.child(ask);
        }
        if checkpoints {
            shell = shell.child(self.checkpoint_timeline(compact, cx));
        } else {
            let available = width - px(if expanded { 60. } else { 24. });
            let tree = self.changed_files(search, available, cx);
            let mut content = column().h_full().min_w_0().flex_1().gap_1();
            if let Some(toolbar) = self.change_file_toolbar(compact, cx) {
                content = content.child(toolbar);
            }
            let diff_width = available - self.review.tree.width(available) - px(11.);
            content = content.child(self.file_diff(compact, diff_width, cx));
            shell = shell.child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(tree)
                    .child(self.file_divider(available, cx))
                    .child(content),
            );
            shell = shell.children(self.commit_strip(tight, cx));
            if let Some(root) = self.desktop.changes().and_then(|v| v.root.as_deref()) {
                shell = shell.child(self.comment_list(root, short, cx));
            }
        }
        self.diff_drag_area(self.side.frame(width, cx), cx)
            .child(shell)
            .children(self.side.grip(width, cx))
    }

    /// `frame` following drags in the diff and the file list inside it.
    fn diff_drag_area(&self, frame: Div, cx: &Context<Self>) -> Div {
        frame
            .capture_any_mouse_down(cx.listener(|d, e: &MouseDownEvent, _, cx| {
                if e.button == MouseButton::Left
                    && !e.modifiers.shift
                    && !d.on_selection_bar(e.position)
                    && d.review.clear_selection()
                {
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(|d, e: &MouseMoveEvent, w, cx| {
                if e.pressed_button != Some(MouseButton::Left) {
                    if d.review.end_drag() {
                        cx.notify();
                    }
                } else if let Some(drag) = d.review.tree.divider_drag {
                    d.review.tree.resize(drag, e.position.x);
                    cx.notify();
                } else {
                    d.diff_drag_move(e.position, w, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| {
                    if d.review.end_drag() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| {
                    if d.review.end_drag() {
                        cx.notify();
                    }
                }),
            )
    }
}
