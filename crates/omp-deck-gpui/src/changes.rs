//! Native git review. Only presentation and unfinished comments live here; the desktop
//! owns listing, diff generation, confirmed writes, checkpoints and review submission.
use crate::{
    Composer, Deck,
    chrome::{ink as rgb, *},
};
use desktop::{
    ChangesAction as Act, ChangesLoad, CheckpointPreview, DiffPane, FileKey, Loc, RowKind, Section,
};
use gpui::{prelude::*, *};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

mod files;
const RED: u32 = 0xff8f8f;

#[derive(Default)]
pub(super) struct ReviewPanel {
    drafts: HashMap<PathBuf, Draft>,
    folded: HashSet<Section>,
    focus: Option<FocusHandle>,
    diff: UniformListScrollHandle,
    shown: Option<FileKey>,
    hide_comments: bool,
    jump: Option<(FileKey, deck_service::review::Side, u32)>,
}
struct Draft {
    edit: Entity<Composer>,
    id: Option<u64>,
    loc: Option<Loc>,
    anchor: Option<usize>,
}
fn location(loc: Option<&Loc>) -> String {
    loc.map_or_else(
        || "General comment".into(),
        |l| {
            let side = if l.span.side == deck_service::review::Side::Old {
                "old"
            } else {
                "new"
            };
            let mut text = format!(
                "{} · {} · {side} {}",
                l.path,
                l.section.label(),
                l.span.start
            );
            if l.span.end != l.span.start {
                text.push_str(&format!("–{}", l.span.end));
            }
            text
        },
    )
}
fn act(title: &'static str, action: Act, cx: &Context<Deck>) -> Stateful<Div> {
    button(title)
        .flex_shrink_0()
        .border_color(rgb(LINE))
        .bg(rgb(0x101d30))
        .shadow_sm()
        .child(title)
        .on_click(cx.listener(move |d, _, _, cx| {
            if action == Act::Close {
                d.request_focus = true;
                d.review.focus = None;
            }
            d.desktop.changes_action(action.clone());
            cx.notify();
        }))
}
impl Deck {
    // A reply belongs to the request and tab that rendered the button, never a
    // replacement request which happened to arrive before mouse-up.
    fn review_action(&self, title: &'static str, action: Act, cx: &Context<Self>) -> Stateful<Div> {
        let uid = self.desktop.active();
        let request = self
            .desktop
            .changes()
            .and_then(|v| v.ask.as_ref().map(|a| a.request));
        button(title)
            .border_color(rgb(LINE))
            .shadow_sm()
            .flex_none()
            .when(matches!(action, Act::ReturnReview | Act::SendReview), |b| {
                b.bg(rgb(SELECT)).text_color(rgb(BLUE))
            })
            .child(title)
            .on_click(cx.listener(move |d, _, _, cx| {
                let Some(v) = d.desktop.changes() else { return };
                if uid == d.desktop.active()
                    && request == v.ask.as_ref().map(|a| a.request)
                    && !v.ask.as_ref().is_some_and(|a| a.sending)
                    && !v
                        .root
                        .as_ref()
                        .is_some_and(|root| d.review.drafts.contains_key(root))
                {
                    d.desktop.changes_action(action.clone());
                    cx.notify();
                }
            }))
    }
    pub(super) fn review_key(&mut self, k: &Keystroke, cx: &mut Context<Self>) {
        let editing = self
            .desktop
            .changes()
            .and_then(|v| v.root.as_ref())
            .and_then(|root| self.review.drafts.get(root));
        match k.key.as_str() {
            "escape"
                if editing.is_some()
                    && self.desktop.changes().is_some_and(|v| !v.show_checkpoints) =>
            {
                self.review_save(false, cx)
            }
            "escape" | "g" if k.key == "escape" || (k.modifiers.control && k.modifiers.shift) => {
                self.desktop.changes_action(Act::Close);
                self.review.focus = None;
                self.request_focus = true;
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }
    fn review_edit(
        &mut self,
        id: Option<u64>,
        row: Option<(usize, bool)>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.desktop.changes() else {
            return;
        };
        let Some(root) = &view.root else { return };
        let old = self.review.drafts.get(root);
        if old.is_some_and(|d| d.id != id) {
            return;
        }
        if old.is_some_and(|d| d.loc.is_none()) && row.is_some() {
            return;
        }
        let (loc, anchor, initial) = if let Some((index, extend)) = row {
            let DiffPane::Ready(diff) = &view.diff else {
                return;
            };
            let from = old
                .filter(|d| {
                    extend
                        && d.loc.as_ref().is_some_and(|l| {
                            l.path == diff.key.path && l.section == diff.key.section
                        })
                })
                .and_then(|d| d.anchor)
                .unwrap_or(index);
            let Some((from, span)) = diff
                .model
                .select(from, index)
                .map(|s| (from, s))
                .or_else(|| diff.model.select(index, index).map(|s| (index, s)))
            else {
                return;
            };
            (
                Some(Loc {
                    path: diff.key.path.clone(),
                    section: diff.key.section,
                    span,
                }),
                Some(from),
                "",
            )
        } else if let Some(id) = id {
            let Some(c) = view.reviews.of(root).and_then(|r| r.get(id)) else {
                return;
            };
            (c.loc.clone(), None, c.body.as_str())
        } else {
            (None, None, "")
        };
        let edit = old
            .filter(|o| o.id == id)
            .map(|o| o.edit.clone())
            .unwrap_or_else(|| cx.new(|cx| Composer::field(initial, cx)));
        edit.update(cx, |e, cx| e.focus(w, cx));
        self.review.drafts.insert(
            root.clone(),
            Draft {
                edit,
                id,
                loc,
                anchor,
            },
        );
        cx.notify();
    }
    fn review_save(&mut self, save: bool, cx: &mut Context<Self>) {
        let Some(root) = self.desktop.changes().and_then(|v| v.root.clone()) else {
            return;
        };
        if let Some(draft) = self.review.drafts.get(&root)
            && (!save
                || self.desktop.review_comment(
                    &root,
                    draft.loc.clone(),
                    draft.id,
                    draft.edit.read(cx).value(),
                ))
        {
            self.review.drafts.remove(&root);
            if save {
                self.review.hide_comments = false;
            }
            self.review.focus = None;
            cx.notify();
        }
    }
    fn comment_list(&self, root: &Path, cx: &Context<Self>) -> Div {
        let mut list = column().gap_1().pt_2().border_t_1().border_color(rgb(LINE));
        let Some(view) = self.desktop.changes() else {
            return list;
        };
        let draft = self.review.drafts.get(root);
        if let Some(r) = view.reviews.of(root).filter(|r| r.len() > 0) {
            let closed = self.review.hide_comments;
            let mut header = row()
                .flex_wrap()
                .child(
                    button("toggle-review")
                        .child(icon(if closed { "\u{e06f}" } else { "\u{e06d}" }))
                        .child(heading(format!("Review · {}", r.len())))
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.review.hide_comments = !d.review.hide_comments;
                            cx.notify();
                        })),
                )
                .child(div().flex_1());
            if view.ask.is_none() && view.busy.is_none() && draft.is_none() {
                header = header
                    .child(self.review_action("Insert into omp", Act::InsertReview, cx))
                    .child(
                        self.review_action("Send review", Act::SendReview, cx)
                            .tooltip(crate::inventory::tip(
                                "Replace the draft and send this review when idle",
                            )),
                    );
            }
            list = list.child(header);
            if !closed {
                let mut comments = column()
                    .id("review-comments")
                    .overflow_y_scroll()
                    .max_h(px(160.));
                for c in r.comments() {
                    let id = c.id;
                    let mut body = column().flex_1().gap_1();
                    if let Some(l) = &c.loc {
                        let key = FileKey {
                            path: l.path.clone(),
                            section: l.section,
                        };
                        let here = view.groups.iter().any(|g| {
                            g.section == key.section
                                && g.files.iter().any(|&i| view.files[i].path == key.path)
                        });
                        let (side, line) = (l.span.side, l.span.start);
                        let target = button("comment-target").min_w_0().py_0().px_1().child(
                            label(location(Some(l)))
                                .text_color(rgb(if here { BLUE } else { MUTED }))
                                .truncate(),
                        );
                        body = body.child(if here {
                            target
                                .tooltip(crate::inventory::tip("Go to this change"))
                                .on_click(cx.listener(move |d, _, _, cx| {
                                    d.review.folded.remove(&key.section);
                                    d.review.jump = Some((key.clone(), side, line));
                                    d.desktop.changes_action(Act::Select(key.clone()));
                                    cx.notify();
                                }))
                        } else {
                            target
                                .cursor_default()
                                .tooltip(crate::inventory::tip("File no longer in this section"))
                        });
                        if !l.span.quote.is_empty() {
                            body = body.child(
                                label(l.span.quote.join("\n"))
                                    .font_family("JetBrains Mono")
                                    .line_clamp(3)
                                    .border_l_2()
                                    .border_color(rgb(if side == deck_service::review::Side::Old {
                                        RED
                                    } else {
                                        TEAL
                                    }))
                                    .pl_2(),
                            );
                        }
                    } else {
                        body = body.child(label("General comment").text_color(rgb(BLUE)));
                    }
                    comments = comments.child(
                        row()
                            .id(("comment", id))
                            .flex_shrink_0()
                            .py_1()
                            .border_b_1()
                            .border_color(rgb(LINE))
                            .child(body.child(c.body.clone()))
                            .when(draft.is_none(), |row| {
                                row.child(button("edit").child("Edit").on_click(cx.listener(
                                    move |d, _, w, cx| d.review_edit(Some(id), None, w, cx),
                                )))
                                .child(
                                    button("remove").child("Remove").on_click(cx.listener(
                                        move |d, _, _, cx| {
                                            d.desktop.remove_comment(id);
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    );
                }
                list = list.child(comments);
            }
        }
        if let Some(d) = self.review.drafts.get(root) {
            list = list
                .child(
                    row()
                        .child(
                            label(location(d.loc.as_ref()))
                                .truncate()
                                .flex_1()
                                .text_color(rgb(BLUE)),
                        )
                        .child(label("Ctrl+Enter to save · Esc to cancel")),
                )
                .child(
                    div()
                        .capture_action(cx.listener(|d, action: &crate::composer::Edit, _, cx| {
                            if matches!(action, crate::composer::Edit::FollowUp) {
                                cx.stop_propagation();
                                d.review_save(true, cx);
                            }
                        }))
                        .child(d.edit.clone()),
                )
                .child(
                    row()
                        .child(
                            button("save-comment")
                                .bg(rgb(SELECT))
                                .border_color(rgb(BLUE))
                                .text_color(rgb(INK))
                                .shadow_sm()
                                .child("Save comment")
                                .on_click(cx.listener(|d, _, _, cx| d.review_save(true, cx))),
                        )
                        .child(
                            button("cancel-comment")
                                .border_color(rgb(LINE))
                                .child("Cancel")
                                .on_click(cx.listener(|d, _, _, cx| d.review_save(false, cx))),
                        ),
                );
        } else {
            list = list.child(
                row().child(
                    button("general")
                        .border_color(rgb(LINE))
                        .bg(rgb(0x101d30))
                        .shadow_sm()
                        .text_color(rgb(INK))
                        .child(icon("\u{e13d}").text_color(rgb(BLUE)))
                        .child("Add general comment")
                        .on_click(cx.listener(|d, _, w, cx| d.review_edit(None, None, w, cx))),
                ),
            );
        }
        list
    }
    fn checkpoints(&self, cx: &Context<Self>) -> Div {
        let Some(v) = self.desktop.changes() else {
            return column();
        };
        let c = &v.checkpoints;
        let mut body = column()
            .id("restore-points")
            .overflow_y_scroll()
            .gap_2()
            .flex_1();
        if let Some(reason) = &c.blocked {
            body = body.child(label(reason.clone()).text_color(rgb(GOLD)));
        }
        if let Some(data) = &c.view {
            if let Some(e) = &data.error {
                body = body.child(e.clone());
            }
            if data.items.is_empty() {
                body = body.child("No checkpoints in this session.");
            }
            for item in &data.items {
                let seq = item.seq;
                let mut line = column()
                    .id(("point", seq as usize))
                    .flex_shrink_0()
                    .bg(rgb(PANEL))
                    .p_3()
                    .rounded_lg()
                    .child(
                        row()
                            .child(heading(format!("#{seq} · {:?}", item.kind)))
                            .child(label(item.prompt.clone()).flex_1())
                            .child(act("Preview", Act::PreviewCheckpoint(seq), cx))
                            .when(c.blocked.is_none() && c.restoring.is_none(), |r| {
                                r.child(
                                    act("Roll back…", Act::RollBack(seq), cx).text_color(rgb(GOLD)),
                                )
                            }),
                    );
                match &c.preview {
                    CheckpointPreview::Loading(i) if *i == seq => {
                        line = line.child(label("Loading preview…"))
                    }
                    CheckpointPreview::Failed(i, error) if *i == seq => {
                        line = line.child(error.clone())
                    }
                    CheckpointPreview::Ready(i, files, total) if *i == seq => {
                        line = line.child(heading(format!("{total} changed files")));
                        for f in files {
                            line = line.child(
                                row()
                                    .child(format!("{}  {}", f.status, f.path))
                                    .child(
                                        label(format!("+{}", f.added.unwrap_or_default()))
                                            .text_color(rgb(TEAL)),
                                    )
                                    .child(
                                        label(format!("−{}", f.removed.unwrap_or_default()))
                                            .text_color(rgb(0xff8f8f)),
                                    ),
                            );
                        }
                    }
                    _ => {}
                }
                body = body.child(line);
            }
        } else if c.session.is_none() {
            body = body.child("No session file for this tab.");
        } else {
            body = body.child("Reading checkpoints…");
        }
        column().flex_1().child(body)
    }
    fn diff_line(&self, i: usize, cx: &Context<Self>) -> Div {
        let Some(v) = self.desktop.changes() else {
            return div();
        };
        let DiffPane::Ready(diff) = &v.diff else {
            return div();
        };
        let Some(r) = diff.model.rows().get(i) else {
            return div();
        };
        let color = match r.kind {
            RowKind::Add => TEAL,
            RowKind::Del => 0xff8f8f,
            RowKind::Hunk => BLUE,
            RowKind::Meta | RowKind::NoNewline => MUTED,
            _ => INK,
        };
        let marked = v
            .root
            .as_ref()
            .and_then(|root| self.review.drafts.get(root))
            .and_then(|d| d.loc.as_ref())
            .is_some_and(|l| {
                l.path == diff.key.path
                    && l.section == diff.key.section
                    && diff
                        .model
                        .commentable(i)
                        .is_some_and(|(side, no)| l.span.contains(side, no))
            });
        let commented = diff.model.commentable(i).is_some_and(|(side, line)| {
            v.root
                .as_ref()
                .and_then(|root| v.reviews.of(root))
                .is_some_and(|review| {
                    review
                        .comments()
                        .iter()
                        .filter_map(|c| c.loc.as_ref())
                        .any(|l| {
                            l.section == diff.key.section
                                && l.path == diff.key.path
                                && l.span.contains(side, line)
                        })
                })
        });
        let old = r.old.map(|v| v.to_string()).unwrap_or_default();
        let new = r.new.map(|v| v.to_string()).unwrap_or_default();
        div().child(
            row()
                .id(("diff", i))
                .h(px(22.))
                .min_w(px(116. + diff.model.display_columns().0 as f32 * 8.))
                .font_family("JetBrains Mono")
                .text_size(px(13.))
                .text_color(rgb(color))
                .when(r.kind == RowKind::Add, |s| s.bg(rgba(0x22bf9820)))
                .when(r.kind == RowKind::Del, |s| s.bg(rgba(0xf45a7020)))
                .when(marked, |r| r.bg(rgb(SELECT)))
                .child(
                    div()
                        .w(px(96.))
                        .flex_shrink_0()
                        .text_color(rgb(MUTED))
                        .when(commented, |s| s.text_color(rgb(GOLD)))
                        .child(format!(
                            "{}{old:>5} {new:>5}",
                            if commented { "▎" } else { " " }
                        )),
                )
                .child(div().whitespace_nowrap().flex_none().child({
                    let text = diff.model.text_of(r);
                    let limit = diff.model.display_columns().1;
                    let mut display = String::with_capacity(text.len().min(limit));
                    for (index, c) in text.chars().enumerate() {
                        if index == limit {
                            display.push('…');
                            break;
                        }
                        match c {
                            '\t' => display.push_str("    "),
                            c if c.is_control() => display.push('·'),
                            c => display.push(c),
                        }
                    }
                    display
                }))
                .when(diff.model.commentable(i).is_some(), |r| {
                    r.cursor_pointer()
                        .hover(|s| s.bg(rgb(SELECT)))
                        .on_click(cx.listener(move |d, e: &ClickEvent, w, cx| {
                            d.review_edit(None, Some((i, e.modifiers().shift)), w, cx)
                        }))
                }),
        )
    }
    pub(super) fn changes_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let Some(v) = self.desktop.changes() else {
            return div();
        };
        let focus = self.review.focus.get_or_insert_with(|| {
            let f = cx.focus_handle();
            f.focus(window, cx);
            f
        });
        let mut card = panel()
            .track_focus(focus)
            .size_full()
            .p_4()
            .gap_3()
            .shadow_lg()
            .child(
                row()
                    .flex_shrink_0()
                    .flex_wrap()
                    .child(icon("\u{e0e4}").text_color(rgb(BLUE)))
                    .child(heading("Changes"))
                    .child(label(v.branch.clone().unwrap_or_default()).text_color(rgb(BLUE)))
                    .child(
                        label(
                            v.root
                                .as_ref()
                                .map(|r| r.display().to_string())
                                .unwrap_or_default(),
                        )
                        .truncate()
                        .flex_1(),
                    )
                    .child(act("Refresh", Act::Refresh, cx))
                    .when(v.load == ChangesLoad::Ready && v.busy.is_none(), |s| {
                        s.child(act("Copy diff", Act::CopyDiff, cx))
                    })
                    .child(act(
                        if v.show_checkpoints {
                            "Files"
                        } else {
                            "Checkpoints"
                        },
                        Act::ToggleCheckpoints,
                        cx,
                    ))
                    .child(act("Close", Act::Close, cx)),
            );
        if let Some(status) = &v.busy {
            card = card.child(
                row()
                    .child(busy_ring())
                    .child(label(status.clone()).text_color(rgb(GOLD))),
            );
        }
        if let Some(notice) = &v.notice {
            card = card.child(label(notice.clone()).text_color(rgb(RED)));
        }
        if let Some(ask) = &v.ask {
            let comments = v
                .root
                .as_ref()
                .and_then(|r| v.reviews.of(r))
                .is_some_and(|r| r.len() > 0);
            let editing = v
                .root
                .as_ref()
                .is_some_and(|r| self.review.drafts.contains_key(r));
            let mut banner = column()
                .gap_1()
                .p_2()
                .rounded_lg()
                .border_1()
                .border_color(rgb(GOLD))
                .bg(rgb(0x211f20));
            let mut actions = row()
                .flex_wrap()
                .child(heading("Review requested").text_color(rgb(GOLD)))
                .child(div().flex_1());
            if ask.sending {
                actions = actions.child(label("Returning review…"));
            } else if editing {
                actions = actions.child(label("Save or cancel the draft before replying."));
            } else {
                if comments {
                    actions = actions.child(self.review_action(
                        "Return review to agent",
                        Act::ReturnReview,
                        cx,
                    ));
                }
                actions = actions
                    .child(self.review_action("No comments", Act::NoComments, cx))
                    .child(self.review_action("Dismiss", Act::DismissReview, cx));
            }
            banner = banner.child(actions);
            if let Some(summary) = &ask.summary {
                banner = banner.child(label(summary.clone()).line_clamp(3));
            }
            if !ask.paths.is_empty() {
                let mut paths = row().id("review-paths").overflow_x_scroll();
                for (index, path) in ask.paths.iter().enumerate() {
                    paths = paths.child(
                        label(path.clone())
                            .flex_none()
                            .id(("ask", index))
                            .tooltip(crate::inventory::tip(path)),
                    );
                }
                banner = banner.child(paths);
            }
            card = card.child(banner);
        }
        if v.show_checkpoints {
            card = card.child(self.checkpoints(cx));
        } else {
            let mut files = column()
                .w(relative(0.3))
                .min_w(px(185.))
                .h_full()
                .pr_2()
                .border_r_1()
                .border_color(rgb(LINE));
            let hint = match &v.load {
                ChangesLoad::Loading => "Reading changes…",
                ChangesLoad::NotRepo => "Not a Git repository",
                ChangesLoad::Failed(e) => e,
                ChangesLoad::NoTab => "No session selected",
                ChangesLoad::Ready if v.files.is_empty() => "Working tree clean",
                _ => "",
            };
            if !hint.is_empty() {
                files = files.child(hint.to_owned());
            }
            if self.review.shown != v.selected
                && let Some(key) = &v.selected
            {
                self.review.folded.remove(&key.section);
            }
            let count = v
                .groups
                .iter()
                .map(|g| {
                    1 + if self.review.folded.contains(&g.section) {
                        0
                    } else {
                        g.files.len()
                    }
                })
                .sum::<usize>();
            if count > 0 {
                files = files.child(
                    uniform_list(
                        "changed-files",
                        count,
                        cx.processor(|d, range: Range<usize>, _, cx| {
                            range.map(|i| d.file_row(i, cx)).collect::<Vec<_>>()
                        }),
                    )
                    .flex_1(),
                );
            }
            let mut diff = column().flex_1().min_w_0().gap_2().h_full();
            if self.review.shown != v.selected {
                self.review.shown = v.selected.clone();
                self.review
                    .diff
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(Point::default());
            }
            if let Some(key) = &v.selected
                && let Some(i) = v
                    .groups
                    .iter()
                    .find(|g| g.section == key.section)
                    .and_then(|g| {
                        g.files
                            .iter()
                            .copied()
                            .find(|&i| v.files[i].path == key.path)
                    })
            {
                let section = key.section;
                let f = &v.files[i];
                let revision = v.listing_revision;
                let uid = self.desktop.active();
                let act = |name: &'static str, action: Act, cx: &Context<Deck>| {
                    button(name)
                        .border_color(rgb(LINE))
                        .shadow_sm()
                        .text_color(rgb(INK))
                        .child(name)
                        .on_click(cx.listener(move |d, _, _, cx| {
                            if uid == d.desktop.active()
                                && d.desktop.changes().is_some_and(|v| {
                                    v.listing_revision == revision && v.busy.is_none()
                                })
                            {
                                d.desktop.changes_action(action.clone());
                            }
                            cx.notify();
                        }))
                };
                let mut ops = row()
                    .flex_wrap()
                    .child(
                        heading(f.path.clone())
                            .flex_1()
                            .truncate()
                            .text_color(rgb(INK)),
                    )
                    .child(act("Copy path", Act::CopyPath(i), cx))
                    .child(act("Open folder", Act::OpenFolder(i), cx));
                if v.busy.is_none() {
                    ops = match section {
                        Section::Staged => ops.child(act("Unstage", Act::Unstage(vec![i]), cx)),
                        Section::Untracked => {
                            ops.child(act("Stage", Act::Stage(vec![i]), cx)).child(
                                act("Delete…", Act::DeleteUntracked(vec![i]), cx)
                                    .text_color(rgb(RED)),
                            )
                        }
                        Section::Changes => ops
                            .child(act("Stage", Act::Stage(vec![i]), cx))
                            .child(act("Discard…", Act::Discard(vec![i]), cx).text_color(rgb(RED))),
                        Section::Conflicted => ops.child(act("Stage", Act::Stage(vec![i]), cx)),
                    };
                }
                diff = diff.child(ops);
            }
            if !matches!(v.diff, DiffPane::Loading)
                && let Some((key, side, line)) = self.review.jump.take()
                && let DiffPane::Ready(shown) = &v.diff
                && shown.key == key
                && let Some(i) = shown.model.find_row(side, line)
            {
                self.review
                    .diff
                    .scroll_to_item_strict(i, ScrollStrategy::Center);
            }
            diff = match &v.diff {
                DiffPane::Idle => diff.child(label("Select a file to review its changes.")),
                DiffPane::Loading => diff.child(label("Loading diff…")),
                DiffPane::Failed(e) => diff.child(e.clone()),
                DiffPane::Ready(d) => diff
                    .child(label(format!(
                        "+{} −{} · {}",
                        d.added,
                        d.removed,
                        if d.binary {
                            "Binary file"
                        } else if d.truncated {
                            "Truncated"
                        } else {
                            "Click a line to comment · Shift+click to extend"
                        }
                    )))
                    .child(
                        uniform_list(
                            "file-diff",
                            d.model.rows().len(),
                            cx.processor(|d, range: Range<usize>, _, cx| {
                                range.map(|i| d.diff_line(i, cx)).collect::<Vec<_>>()
                            }),
                        )
                        .with_horizontal_sizing_behavior(
                            ListHorizontalSizingBehavior::Unconstrained,
                        )
                        .track_scroll(&self.review.diff)
                        .flex_1(),
                    ),
            };
            card = card.child(
                div()
                    .flex()
                    .min_h_0()
                    .flex_1()
                    .gap_3()
                    .child(files)
                    .child(diff),
            );
            if let Some(root) = &v.root {
                card = card.child(self.comment_list(root, cx));
            }
        }
        div()
            .absolute()
            .inset_0()
            .occlude()
            .p_6()
            .bg(rgba(0x020510b0))
            .child(card)
    }
}
use std::ops::Range;
