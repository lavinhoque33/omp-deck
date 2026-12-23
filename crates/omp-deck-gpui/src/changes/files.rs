use super::*;
use crate::inventory::tip;
use std::ops::Range;

const FILE_H: f32 = 29.;
const TREE_MIN: f32 = 137.;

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
    revision: Option<u64>,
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
    fn max_width(available: Pixels) -> Pixels {
        (available - px(315.))
            .min(available * 0.50)
            .max(px(TREE_MIN))
    }
    pub(super) fn width(&self, available: Pixels) -> Pixels {
        self.wanted_width
            .unwrap_or_else(|| (available * 0.24).min(px(325.)))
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
        let mut items = vec![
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
                                    || matches!(&a, Act::CopyPath(_) | Act::OpenFolder(_)))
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
        if tree.revision != Some(v.listing_revision) {
            tree.revision = Some(v.listing_revision);
            let query = search.read(cx).value().to_lowercase();
            let words: Vec<_> = query.split_whitespace().collect();
            tree.filtering = !words.is_empty();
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
                    if tree.filtering {
                        let path = file.path.to_lowercase();
                        let old = file.orig_path.as_ref().map(|p| p.to_lowercase());
                        if !words.iter().all(|word| {
                            path.contains(word) || old.as_ref().is_some_and(|p| p.contains(word))
                        }) {
                            continue;
                        }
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
            ChangesLoad::Ready if tree.rows.is_empty() => "No matching files",
            _ => "",
        };
        if let Some(key) = &tree.wanted.take()
            && let Some(pos) = tree.rows.iter().position(|row| matches!(row, TreeRow::File(s, i, _) if *s == key.section && v.files[*i].path == key.path))
        {
            tree.scroll.scroll_to_item_strict(pos, ScrollStrategy::Center);
        }
        card_surface()
            .w(tree.width(available))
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
                    .child(search),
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

    fn bulk_key(&self, section: Section, destructive: bool, cx: &Context<Self>) -> Stateful<Div> {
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
        let revision = self.desktop.changes().map(|v| v.listing_revision);
        (if color == RED {
            crate::chrome::danger_button(title)
        } else {
            control(title)
        })
        .px_1()
        .py_0()
        .tooltip(tip(title))
        .child(icon(glyph).text_color(rgb(color)))
        .on_click(cx.listener(move |d, _, _, cx| {
            let Some(v) = d.desktop.changes() else { return };
            if d.desktop.active() != uid || Some(v.listing_revision) != revision || v.busy.is_some()
            {
                return;
            }
            let Some(group) = v.groups.iter().find(|g| g.section == section) else {
                return;
            };
            let action = match (section, destructive) {
                (Section::Staged, _) => Act::Unstage(group.files.clone()),
                (Section::Changes, true) => Act::Discard(group.files.clone()),
                (Section::Untracked, true) => Act::DeleteUntracked(group.files.clone()),
                _ => Act::Stage(group.files.clone()),
            };
            d.desktop.changes_action(action);
            cx.notify();
        }))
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
                    .child(label(count.to_string()).flex_none())
                    .when(!filtering, |r| {
                        r.on_click(cx.listener(move |d, _, _, cx| {
                            if !d.review.tree.folded.remove(&section) {
                                d.review.tree.folded.insert(section);
                            }
                            d.review.tree.revision = None;
                            cx.notify();
                        }))
                    });
                // Destructive group commands always act on the repository's whole section.
                // Hide them while filtered so a result count cannot imply a narrower scope.
                row()
                    .h_full()
                    .gap_0()
                    .rounded_md()
                    .bg(rgb(SELECT))
                    .child(title)
                    .when(
                        !filtering && v.busy.is_none() && section != Section::Compared,
                        |r| {
                            r.when(
                                matches!(section, Section::Changes | Section::Untracked),
                                |r| r.child(self.bulk_key(section, true, cx)),
                            )
                            .child(self.bulk_key(section, false, cx))
                        },
                    )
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
                        .text_color(rgb(INK)),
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
