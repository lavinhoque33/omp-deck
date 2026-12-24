use super::*;
use crate::inventory::tip;
use std::ops::Range;

const FILE_H: f32 = 29.;
/// What the box that marks a file as reviewed takes from its row.
const MARK: f32 = 20.;
const TREE_MIN: f32 = 137. + MARK;

#[derive(Debug)]
enum TreeRow {
    Section(Section, usize),
    Folder(Section, String, usize),
    File(Section, usize, usize),
}

#[derive(Clone, Copy)]
pub(super) struct DividerDrag {
    x: Pixels,
    width: Pixels,
    max: Pixels,
}

#[derive(Default)]
pub(super) struct Tree {
    pub(super) search: Option<Entity<Search>>,
    wanted_width: Option<Pixels>,
    pub(super) divider_drag: Option<DividerDrag>,
    folded: HashSet<Section>,
    folders: HashMap<Section, HashSet<String>>,
    /// The listing and marks `rows` were built from.
    revision: Option<(u64, u64)>,
    /// Lower-case words a file's path has to contain.
    words: Vec<String>,
    rows: Vec<TreeRow>,
    scroll: UniformListScrollHandle,
    filtering: bool,
    /// The row to scroll to once the rows are built.
    wanted: Option<FileKey>,
}

impl Tree {
    pub(super) fn reset(&mut self) {
        self.folded.clear();
        self.folders.clear();
        self.invalidate_filter();
    }
    pub(super) fn invalidate_filter(&mut self) {
        self.revision = None;
        self.scroll
            .0
            .borrow()
            .base_handle
            .set_offset(Point::default());
    }
    pub(super) fn reveal(&mut self, key: &FileKey) {
        self.folded.remove(&key.section);
        if let Some(folders) = self.folders.get_mut(&key.section) {
            folders.retain(|p| {
                !key.path
                    .strip_prefix(p.as_str())
                    .is_some_and(|tail| tail.starts_with('/'))
            });
        }
        self.revision = None;
        self.wanted = Some(key.clone());
    }

    /// Whether the search leaves `file` in.
    fn finds(&self, file: &desktop::ChangedFile) -> bool {
        if self.words.is_empty() {
            return true;
        }
        let path = file.path.to_lowercase();
        let old = file.orig_path.as_ref().map(|p| p.to_lowercase());
        self.words
            .iter()
            .all(|w| path.contains(w) || old.as_ref().is_some_and(|p| p.contains(w)))
    }

    fn max_width(available: Pixels) -> Pixels {
        (available - px(315.))
            .min(available * 0.50)
            .max(px(TREE_MIN))
    }
    pub(super) fn width(&self, available: Pixels) -> Pixels {
        self.wanted_width
            .unwrap_or_else(|| (available * 0.24).min(px(325.)) + px(MARK))
            .max(px(TREE_MIN))
            .min(Self::max_width(available))
    }
    pub(super) fn resize(&mut self, drag: DividerDrag, x: Pixels) {
        self.wanted_width = Some((drag.width + x - drag.x).clamp(px(TREE_MIN), drag.max));
    }
}

impl Deck {
    pub(super) fn open_file_menu(
        &mut self,
        section: Section,
        i: usize,
        right: Pixels,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self.desktop.changes() else {
            return;
        };
        let revision = v.listing_revision;
        let pos = if right == px(0.) {
            w.mouse_position()
        } else {
            point(right - px(338.), px(130.))
        };
        let popup = crate::context_menu::Popup::open(pos, w.focused(cx), w, cx, |d, _, _, cx| {
            d.review.menu = None;
            cx.notify();
        });
        self.review.menu = Some((popup, self.desktop.active(), revision, section, i));
        cx.notify();
    }

    pub(crate) fn file_menu(&self, w: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        use crate::context_menu::Item;
        let (popup, uid, revision, section, i) = self.review.menu.as_ref()?;
        let v = self.desktop.changes()?;
        if *uid != self.desktop.active() || v.listing_revision != *revision {
            return None;
        }
        let i = *i;
        let file = v.files.get(i)?;
        let mut items = vec![
            Item::new(Act::OpenFile(i, None), "Open file", "file-text")
                .enabled(!file.is_dir && !gone(file)),
            Item::new(Act::CopyPath(i), "Copy path", "clipboard"),
            Item::new(Act::OpenFolder(i), "Open folder", "folder"),
        ];
        for (label, act) in file_ops(*section) {
            let mut item = Item::new(act(vec![i]), label, "git");
            if v.busy.is_some() {
                item = item.disabled("A file operation is already in progress.");
            }
            item.danger = label.ends_with('…');
            items.push(item);
        }
        let key = FileKey {
            section: *section,
            path: v.files.get(i)?.path.clone(),
        };
        if v.can_mark {
            let reviewed = v.standing(&key) == Some(Standing::Reviewed);
            items.push(Item::new(
                Act::Mark(vec![key], !reviewed),
                if reviewed {
                    "Mark as not reviewed"
                } else {
                    "Mark as reviewed"
                },
                "check",
            ));
        }
        Some(popup.render(
            v.files.get(i)?.path.clone(),
            items,
            w,
            cx,
            |d, action, w, cx| {
                if let Some((popup, uid, rev, _, _)) = d.review.menu.take() {
                    popup.restore_focus(w, cx);
                    if let Some(a) = action
                        && d.desktop.active() == uid
                        && d.desktop.changes().is_some_and(|v| {
                            v.listing_revision == rev
                                && (v.busy.is_none()
                                    || matches!(
                                        &a,
                                        Act::OpenFile(..)
                                            | Act::CopyPath(_)
                                            | Act::OpenFolder(_)
                                            | Act::Mark(..)
                                    ))
                        })
                    {
                        d.desktop.changes_action(a);
                    }
                }
                cx.notify();
            },
        ))
    }

    pub(super) fn file_divider(&self, available: Pixels, cx: &Context<Self>) -> Div {
        let width = self.review.tree.width(available);
        div().w(px(9.)).flex_none().h_full().child(
            div()
                .size_full()
                .flex()
                .justify_center()
                .cursor(CursorStyle::ResizeLeftRight)
                .id("review-file-divider")
                .tooltip(tip("Drag to resize files · double-click to reset"))
                .child(div().w(px(1.)).h_full().bg(rgb(
                    if self.review.tree.divider_drag.is_some() {
                        BLUE
                    } else {
                        LINE
                    },
                )))
                .hover(|s| s.bg(rgb(BLUE).alpha(0.15)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |d, e: &MouseDownEvent, w, cx| {
                        if e.click_count > 1 {
                            d.review.tree.wanted_width = None;
                        } else {
                            d.review.tree.divider_drag = Some(DividerDrag {
                                x: e.position.x,
                                width,
                                max: Tree::max_width(available),
                            });
                        }
                        w.prevent_default();
                        cx.notify();
                    }),
                ),
        )
    }

    pub(super) fn changed_files(
        &mut self,
        search: Entity<Search>,
        available: Pixels,
        cx: &Context<Self>,
    ) -> Div {
        let Some(v) = self.desktop.changes() else {
            return div();
        };
        let tree = &mut self.review.tree;
        let revision = Some((v.listing_revision, v.marks_revision));
        if tree.revision != revision {
            tree.revision = revision;
            let query = search.read(cx).value().to_lowercase();
            tree.words = query.split_whitespace().map(str::to_owned).collect();
            tree.filtering = !tree.words.is_empty();
            tree.rows.clear();
            for group in &v.groups {
                let section = group.section;
                let start = tree.rows.len();
                tree.rows.push(TreeRow::Section(section, 0));
                let closed = !tree.filtering && tree.folded.contains(&section);
                let mut prev: Vec<&str> = Vec::new();
                let folded = tree.folders.get(&section);
                let mut count = 0;
                for &index in &group.files {
                    let file = &v.files[index];
                    if !tree.finds(file) || (v.hide_reviewed && v.is_reviewed(section, index)) {
                        continue;
                    }
                    count += 1;
                    if closed {
                        continue;
                    }
                    let path = file.path.trim_end_matches('/');
                    let dirs = path.match_indices('/').map(|(i, _)| &path[..i]);
                    let mut depth = 0;
                    let mut hidden = false;
                    for dir in dirs {
                        let unchanged = prev.get(depth).copied() == Some(dir);
                        if !unchanged {
                            prev.truncate(depth);
                            prev.push(dir);
                            tree.rows
                                .push(TreeRow::Folder(section, dir.to_owned(), depth));
                        }
                        depth += 1;
                        if !tree.filtering && folded.is_some_and(|folded| folded.contains(dir)) {
                            hidden = true;
                            break;
                        }
                    }
                    prev.truncate(depth);
                    if !hidden {
                        tree.rows.push(TreeRow::File(section, index, depth));
                    }
                }
                if count > 0 {
                    tree.rows[start] = TreeRow::Section(section, count);
                } else {
                    tree.rows.pop();
                }
            }
        }
        let hint = match &v.load {
            ChangesLoad::Loading => "Reading changes…",
            ChangesLoad::NotRepo => "Not a Git repository",
            ChangesLoad::Failed(e) => e,
            ChangesLoad::NoTab => "No session selected",
            ChangesLoad::Ready if v.files.is_empty() => match v.compare {
                Compare::Uncommitted => "Working tree clean",
                Compare::Branch => "Nothing changed since the base",
                Compare::Commit { .. } => "This commit changes no files",
            },
            ChangesLoad::Ready if tree.rows.is_empty() && !tree.filtering => {
                "Everything here is reviewed"
            }
            ChangesLoad::Ready if tree.rows.is_empty() => "No matching files",
            _ => "",
        };
        if let Some(key) = &tree.wanted.take()
            && let Some(pos) = tree.rows.iter().position(|row| matches!(row, TreeRow::File(s, i, _) if *s == key.section && v.files[*i].path == key.path))
        {
            tree.scroll.scroll_to_item_strict(pos, ScrollStrategy::Center);
        }
        let width = tree.width(available);
        card_surface()
            .w(width)
            .flex_none()
            .h_full()
            .child(
                column()
                    .flex_shrink_0()
                    .p(px(5.))
                    .gap_1()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .when(available >= px(600.), |c| {
                        c.child(
                            row()
                                .child(heading("Changed files").min_w_0().flex_1())
                                .child(pill(v.files.len().to_string(), BLUE)),
                        )
                    })
                    .child(search)
                    .children(review_progress(v, width < px(180.), cx)),
            )
            .when(!hint.is_empty(), |p| p.child(label(hint.to_owned()).p_2()))
            .when(!tree.rows.is_empty(), |p| {
                p.child(crate::scrollbar::uniform(
                    "review-files-scroll",
                    &tree.scroll,
                    uniform_list(
                        "review-files",
                        tree.rows.len(),
                        cx.processor(|d, range: Range<usize>, _, cx| {
                            range.map(|i| d.file_row(i, cx)).collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&tree.scroll)
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .px_1()
                    .py_1(),
                ))
            })
    }

    pub(super) fn select_tree_file(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self.desktop.changes() else {
            return;
        };
        let rows = &self.review.tree.rows;
        let matches_selected = |row: &TreeRow| matches!(row, TreeRow::File(s, i, _) if v.selected.as_ref().is_some_and(|k| k.section == *s && k.path == v.files[*i].path));
        let is_file = |row: &TreeRow| matches!(row, TreeRow::File(..));
        let current = rows.iter().position(matches_selected);
        let pos = match (key, current) {
            ("down", Some(i)) => rows[i + 1..].iter().position(is_file).map(|p| p + i + 1),
            ("up", Some(i)) => rows[..i].iter().rposition(is_file),
            ("up", None) => rows.iter().rposition(is_file),
            ("enter", Some(i)) => Some(i),
            _ => rows.iter().position(is_file),
        };
        let Some(pos) = pos else { return };
        let TreeRow::File(section, index, _) = rows[pos] else {
            return;
        };
        let file = FileKey {
            section,
            path: v.files[index].path.clone(),
        };
        self.review.jump = None;
        self.review
            .tree
            .scroll
            .scroll_to_item_strict(pos, ScrollStrategy::Top);
        self.desktop.changes_action(Act::Select(file));
        if key == "enter"
            && let Some(focus) = &self.review.focus
        {
            focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Goes to the next file of the list that is not reviewed; whether there was one.
    pub(super) fn next_unreviewed(&mut self, cx: &mut Context<Self>) -> bool {
        let tree = &self.review.tree;
        let next = self
            .desktop
            .changes()
            .and_then(|v| v.next_unreviewed(|f| tree.finds(f)));
        let Some(next) = next else {
            return false;
        };
        self.review.jump = None;
        self.review.tree.reveal(&next);
        self.desktop.changes_action(Act::Select(next));
        cx.notify();
        true
    }

    /// Marks the shown file, or takes its mark back. With `advance` the next one that is not
    /// reviewed follows, once the mark is saved ([`Self::advance_review`]).
    pub(super) fn mark_shown(&mut self, reviewed: bool, advance: bool, cx: &mut Context<Self>) {
        self.desktop
            .changes_action(Act::MarkShown { reviewed, advance });
        cx.notify();
    }

    /// Goes on when the mark of the shown file is saved, unless a comment is being written.
    pub(super) fn advance_review(&mut self, cx: &mut Context<Self>) {
        if !self.desktop.take_changes_advance() {
            return;
        }
        let root = self.desktop.changes().and_then(|v| v.root.as_ref());
        if root.is_some_and(|root| self.review.drafts.contains_key(root)) {
            return;
        }
        if !self.next_unreviewed(cx) {
            self.desktop
                .note("That was the last one: every file here is reviewed");
        }
    }

    /// Marks a file of the list.
    fn mark_file(&mut self, key: FileKey, reviewed: bool, cx: &mut Context<Self>) {
        self.desktop.changes_action(Act::Mark(vec![key], reviewed));
        cx.notify();
    }

    /// The box that marks `key` as reviewed.
    fn review_box(&self, key: FileKey, cx: &Context<Self>) -> Stateful<Div> {
        let standing = self.desktop.changes().and_then(|v| v.standing(&key));
        let state = match standing {
            None => 0,
            Some(Standing::Changed) => 1,
            Some(Standing::Reviewed) => 2,
        };
        let uid = self.desktop.active();
        crate::inventory::checkbox(state)
            .id("file-reviewed")
            .flex_none()
            .cursor_pointer()
            .hover(|s| s.border_color(rgb(BLUE)))
            .when(state == 1, |b| {
                b.border_color(rgb(GOLD)).text_color(rgb(GOLD))
            })
            .tooltip(tip(match state {
                0 => "Mark as reviewed · R marks the open file and goes to the next",
                1 => "Changed since you reviewed it. Mark as reviewed again",
                _ => "Reviewed. Click to take the mark back",
            }))
            .on_click(cx.listener(move |d, _, _, cx| {
                cx.stop_propagation();
                if d.desktop.active() == uid {
                    d.mark_file(key.clone(), state != 2, cx);
                }
            }))
    }

    /// The button for a whole section, where it has one ([`desktop::ChangesView::group_action`]).
    fn bulk_key(
        &self,
        section: Section,
        destructive: bool,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let v = self.desktop.changes()?;
        v.group_action(section, destructive)?;
        let (glyph, title, color) = match (section, destructive) {
            (Section::Staged, _) => ("\u{e11c}", "Unstage all", GOLD),
            (Section::Conflicted, _) => ("\u{e06c}", "Mark all resolved (stage)", TEAL),
            (Section::Changes, true) => ("\u{e148}", "Discard all unstaged changes…", RED),
            (Section::Untracked, true) => {
                ("\u{e18e}", "Delete all untracked files and folders…", RED)
            }
            _ => ("\u{e13d}", "Stage all", TEAL),
        };
        let uid = self.desktop.active();
        let revision = v.listing_revision;
        let button = if color == RED {
            crate::chrome::danger_button(title)
        } else {
            control(title)
        };
        Some(
            button
                .px_1()
                .py_0()
                .tooltip(tip(title))
                .child(icon(glyph).text_color(rgb(color)))
                .on_click(cx.listener(move |d, _, _, cx| {
                    let Some(v) = d.desktop.changes() else { return };
                    if d.desktop.active() != uid
                        || v.listing_revision != revision
                        || v.busy.is_some()
                    {
                        return;
                    }
                    if let Some(action) = v.group_action(section, destructive) {
                        d.desktop.changes_action(action);
                        cx.notify();
                    }
                })),
        )
    }

    fn file_row(&self, pos: usize, cx: &Context<Self>) -> Div {
        let slot = column()
            .id(("file-tree-row", pos))
            .w_full()
            .h(px(FILE_H))
            .pb(px(2.));
        let Some(v) = self.desktop.changes() else {
            return div();
        };
        let tree = &self.review.tree;
        let Some(item) = tree.rows.get(pos) else {
            return div();
        };
        let filtering = tree.filtering;
        let child = match item {
            &TreeRow::Section(section, count) => {
                let closed = !filtering && tree.folded.contains(&section);
                let hidden = v.hidden(section);
                let title = control("section-fold")
                    .h_full()
                    .py_0()
                    .px_1()
                    .gap_1()
                    .min_w_0()
                    .flex_1()
                    .border_color(gpui::transparent_black())
                    .text_color(rgb(BLUE))
                    .child(icon(if closed { "\u{e06f}" } else { "\u{e06d}" }))
                    .child(
                        heading(if section == Section::Compared {
                            compare_label(v).into()
                        } else {
                            SharedString::from(section.label())
                        })
                        .text_size(rems(0.83))
                        .flex_1()
                        .min_w_0(),
                    )
                    .child(if hidden > 0 && !filtering {
                        label(format!("{count} of {}", count + hidden))
                            .flex_none()
                            .id("section-hidden")
                            .tooltip(tip(
                                "Reviewed files are hidden. Show them for actions on the whole section",
                            ))
                            .into_any_element()
                    } else {
                        label(count.to_string()).flex_none().into_any_element()
                    })
                    .when(!filtering, |r| {
                        r.on_click(cx.listener(move |d, _, _, cx| {
                            if !d.review.tree.folded.remove(&section) {
                                d.review.tree.folded.insert(section);
                            }
                            d.review.tree.revision = None;
                            cx.notify();
                        }))
                    });
                // Group commands always act on the repository's whole section. They are gone while
                // files are left out, so a count cannot imply a narrower scope.
                row()
                    .h_full()
                    .gap_0()
                    .rounded_md()
                    .bg(rgb(SELECT))
                    .child(title)
                    .when(!filtering && v.busy.is_none(), |r| {
                        r.children(self.bulk_key(section, true, cx))
                            .children(self.bulk_key(section, false, cx))
                    })
                    .into_any_element()
            }
            TreeRow::Folder(section, dir, depth) => {
                let section = *section;
                let key = dir.clone();
                let closed = !filtering
                    && tree
                        .folders
                        .get(&section)
                        .is_some_and(|folders| folders.contains(dir));
                button("folder")
                    .min_w_0()
                    .h_full()
                    .gap_1()
                    .py_0()
                    .pl(indent(*depth))
                    .pr_1()
                    .tooltip(tip(dir))
                    .child(
                        icon(if closed { "\u{e06f}" } else { "\u{e06d}" }).text_color(rgb(MUTED)),
                    )
                    .child(
                        heading(dir.rsplit('/').next().unwrap_or(dir).to_owned())
                            .text_size(rems(0.81))
                            .min_w_0(),
                    )
                    .when(!filtering, |r| {
                        r.on_click(cx.listener(move |d, _, _, cx| {
                            let folders = d.review.tree.folders.entry(section).or_default();
                            if !folders.remove(&key) {
                                folders.insert(key.clone());
                            }
                            d.review.tree.revision = None;
                            cx.notify();
                        }))
                    })
                    .into_any_element()
            }
            &TreeRow::File(section, i, depth) => {
                let file = &v.files[i];
                let key = FileKey {
                    section,
                    path: file.path.clone(),
                };
                let uid = self.desktop.active();
                let revision = v.listing_revision;
                let letter = desktop::change_letter(file, section);
                let color = match letter {
                    'D' | '!' => RED,
                    '?' => GOLD,
                    'R' | 'C' => BLUE,
                    _ => TEAL,
                };
                let name = file
                    .path
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or(&file.path);
                let path_tip = file
                    .orig_path
                    .as_ref()
                    .map(|old| format!("{old} → {}", file.path));
                let requested = v.ask.as_ref().is_some_and(|a| a.requests(&file.path));
                let actions = row()
                    .absolute()
                    .right_0()
                    .top_0()
                    .bottom_0()
                    .gap(px(2.))
                    .bg(rgb(PANEL))
                    .invisible()
                    .group_hover("review-file", |s| s.visible())
                    .when(v.busy.is_none(), |mut actions| {
                        for (title, action) in file_ops(section) {
                            actions = actions.child(
                                (if title.ends_with('…') {
                                    crate::chrome::danger_button(title)
                                } else {
                                    control(title)
                                })
                                .size(px(23.))
                                .justify_center()
                                .text_size(px(16.))
                                .p_0()
                                .text_color(rgb(if title.ends_with('…') { RED } else { TEAL }))
                                .child(if title.ends_with('…') {
                                    "×"
                                } else if section == Section::Staged {
                                    "−"
                                } else {
                                    "+"
                                })
                                .tooltip(tip(title))
                                .on_click(cx.listener(
                                    move |d, _, _, cx| {
                                        cx.stop_propagation();
                                        if d.desktop.active() == uid
                                            && d.desktop.changes().is_some_and(|v| {
                                                v.listing_revision == revision && v.busy.is_none()
                                            })
                                        {
                                            d.desktop.changes_action(action(vec![i]));
                                            cx.notify();
                                        }
                                    },
                                )),
                            );
                        }
                        actions
                    })
                    .child(
                        control("file-more")
                            .size(px(23.))
                            .justify_center()
                            .text_size(px(13.))
                            .p_0()
                            .child("···")
                            .tooltip(tip("File actions · Shift+F10"))
                            .on_click(cx.listener(move |d, _, w, cx| {
                                cx.stop_propagation();
                                if d.desktop.active() == uid
                                    && d.desktop
                                        .changes()
                                        .is_some_and(|v| v.listing_revision == revision)
                                {
                                    d.open_file_menu(section, i, px(0.), w, cx);
                                }
                            })),
                    );
                button("file")
                    .group("review-file")
                    .relative()
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |d, _, w, cx| {
                            if d.desktop.active() == uid
                                && d.desktop
                                    .changes()
                                    .is_some_and(|v| v.listing_revision == revision)
                            {
                                d.open_file_menu(section, i, px(0.), w, cx);
                            }
                            cx.stop_propagation();
                        }),
                    )
                    .h_full()
                    .min_w_0()
                    .py_0()
                    .pl(indent(depth) + px(5.))
                    .pr_1()
                    .gap_1()
                    .tooltip(tip(path_tip.as_deref().unwrap_or(&file.path)))
                    .when(v.selected.as_ref() == Some(&key), crate::chrome::chosen_row)
                    .when(v.can_mark, |r| r.child(self.review_box(key.clone(), cx)))
                    .child(
                        label(letter.to_string())
                            .w(px(14.))
                            .flex_none()
                            .text_color(rgb(color)),
                    )
                    .child(
                        label(if file.is_dir {
                            format!("{name}/")
                        } else {
                            name.to_owned()
                        })
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_color(rgb(if v.is_reviewed(section, i) {
                            MUTED
                        } else {
                            INK
                        })),
                    )
                    .when(requested, |r| {
                        r.child(div().size(px(6.)).flex_none().rounded_full().bg(rgb(GOLD)))
                    })
                    .child(actions)
                    .on_click(cx.listener(move |d, _, w, cx| {
                        if d.desktop.active() == uid
                            && d.desktop
                                .changes()
                                .is_some_and(|v| v.listing_revision == revision)
                        {
                            if let Some(focus) = &d.review.focus {
                                focus.focus(w, cx);
                            }
                            d.review.jump = None;
                            d.desktop.changes_action(Act::Select(key.clone()));
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            }
        };
        div().child(slot.child(child))
    }
}

/// How much of the listing is reviewed, with the ways through the rest.
fn review_progress(v: &desktop::ChangesView, narrow: bool, cx: &Context<Deck>) -> Option<Div> {
    let rows = v.rows();
    if rows == 0 || !v.can_mark {
        return None;
    }
    let hidden = v.hide_reviewed;
    let whole = format!("{} of {rows} reviewed", v.reviewed);
    let done = v.reviewed == rows;
    // The checkboxes below say what is counted.
    let count = if narrow && !done {
        format!("{} of {rows}", v.reviewed)
    } else {
        whole.clone()
    };
    Some(
        row()
            .gap_1()
            .min_w_0()
            .child(
                label(count)
                    .id("review-count")
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .tooltip(tip(&whole))
                    .when(done, |l| l.text_color(rgb(TEAL))),
            )
            .child(
                crate::chrome::choice("review-hide", hidden)
                    .flex_none()
                    .px(px(5.))
                    .py(px(2.))
                    .child(icon(if hidden { "\u{e0bb}" } else { "\u{e0ba}" }))
                    .tooltip(tip(if hidden {
                        "Reviewed files are hidden. Click to show them"
                    } else {
                        "Hide reviewed files"
                    }))
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.desktop.changes_action(Act::ToggleReviewed);
                        cx.notify();
                    })),
            )
            .when(!done, |r| {
                r.child(
                    control("review-next")
                        .py(px(1.))
                        .child("Next")
                        .tooltip(tip("Next file that is not reviewed · N"))
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.next_unreviewed(cx);
                        })),
                )
            }),
    )
}

/// The file is not in the folder any more.
pub(super) fn gone(file: &desktop::ChangedFile) -> bool {
    use deck_core::changes::Change;
    file.unstaged == Some(Change::Deleted)
        || file.unstaged.is_none() && file.staged == Some(Change::Deleted)
}

type FileOp = (&'static str, fn(Vec<usize>) -> Act);
pub(super) fn file_ops(section: Section) -> impl Iterator<Item = FileOp> {
    let first: Option<FileOp> = match section {
        Section::Staged => Some(("Unstage", Act::Unstage)),
        Section::Conflicted => Some(("Mark resolved", Act::Stage)),
        Section::Changes | Section::Untracked => Some(("Stage", Act::Stage)),
        Section::Compared => None,
    };
    let other: Option<FileOp> = match section {
        Section::Changes => Some(("Discard…", Act::Discard)),
        Section::Untracked => Some(("Delete…", Act::DeleteUntracked)),
        _ => None,
    };
    first.into_iter().chain(other)
}
fn indent(depth: usize) -> Pixels {
    px(7. + depth.min(5) as f32 * 10.)
}
