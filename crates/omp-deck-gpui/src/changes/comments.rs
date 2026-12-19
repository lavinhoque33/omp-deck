use super::*;

fn location(loc: Option<&Loc>) -> String {
    loc.map_or_else(
        || "General comment".into(),
        |l| {
            let side = if l.span.side == Side::Old {
                "old"
            } else {
                "new"
            };
            format!(
                "{} · {} · {side} {}",
                l.path,
                l.section.label(),
                l.span.label()
            )
        },
    )
}

impl Deck {
    pub(super) fn review_action(
        &self,
        title: &'static str,
        action: Act,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let uid = self.desktop.active();
        let request = self
            .desktop
            .changes()
            .and_then(|v| v.ask.as_ref().map(|a| a.request));
        control(title)
            .py_1()
            .px_2()
            .when(action == Act::DismissReview, crate::chrome::neutral)
            .child(title)
            .on_click(cx.listener(move |d, _, _, cx| {
                let Some(v) = d.desktop.changes() else { return };
                // A reply belongs to the request and tab that rendered the control.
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

    pub(super) fn review_edit(
        &mut self,
        id: Option<u64>,
        row: Option<(usize, bool, u64)>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.desktop.changes() else {
            return;
        };
        let Some(root) = &view.root else { return };
        let old = self.review.drafts.get(root);
        if old.is_some_and(|d| d.id != id || (d.loc.is_none() != row.is_none() && id.is_none())) {
            return;
        }
        let (loc, anchor, initial) = if let Some((index, extend, epoch)) = row {
            let DiffPane::Ready(diff) = &view.diff else {
                return;
            };
            if !self.review.diff.is_current(epoch, &diff.model) {
                return;
            }
            let from = old
                .filter(|d| {
                    extend
                        && d.loc.as_ref().is_some_and(|l| {
                            l.path == diff.key.path && l.section == diff.key.section
                        })
                })
                .and_then(|d| d.anchor)
                .and_then(|(side, line)| diff.model.find_row(side, line))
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
                diff.model.commentable(from),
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
                focus: w.focused(cx),
                id,
                loc,
                anchor,
            },
        );
        self.review.diff.reveal_draft = true;
        cx.notify();
    }

    pub(super) fn review_save(&mut self, save: bool, cx: &mut Context<Self>) {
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

    fn comment_actions(&self, id: u64, deck: &WeakEntity<Deck>) -> Div {
        let uid = self.desktop.active();
        let root = self.desktop.changes().and_then(|v| v.root.clone());
        row()
            .gap_1()
            .flex_none()
            .child(
                control("edit-comment")
                    .py_0()
                    .px_1()
                    .child("Edit")
                    .on_click(listen(deck, {
                        let root = root.clone();
                        move |d, _, w, cx| {
                            if d.review_context_matches(uid, root.as_deref()) {
                                d.review_edit(Some(id), None, w, cx);
                            }
                        }
                    })),
            )
            .child(
                crate::chrome::danger_button("remove-comment")
                    .py_0()
                    .px_1()
                    .child("Remove")
                    .on_click(listen(deck, move |d, _, _, cx| {
                        if d.review_context_matches(uid, root.as_deref())
                            && !root
                                .as_ref()
                                .is_some_and(|r| d.review.drafts.contains_key(r))
                        {
                            d.desktop.remove_comment(id);
                            cx.notify();
                        }
                    })),
            )
    }

    fn review_context_matches(&self, uid: Option<u64>, root: Option<&Path>) -> bool {
        self.desktop.active() == uid
            && self
                .desktop
                .changes()
                .is_some_and(|v| v.root.as_deref() == root)
    }

    fn draft_form(&self, draft: &Draft, deck: &WeakEntity<Deck>, inline: bool) -> Div {
        let uid = self.desktop.active();
        let root = self.desktop.changes().and_then(|v| v.root.clone());
        let edit = draft.edit.clone();
        let apply = |save| {
            let (root, edit) = (root.clone(), edit.clone());
            listen(deck, move |d, _: &ClickEvent, _, cx| {
                if d.review_context_matches(uid, root.as_deref())
                    && root
                        .as_ref()
                        .and_then(|r| d.review.drafts.get(r))
                        .is_some_and(|dr| dr.edit == edit)
                {
                    d.review_save(save, cx);
                }
            })
        };
        let (save, cancel) = (apply(true), apply(false));
        column()
            .gap_1()
            .min_w_0()
            .p_2()
            .bg(rgb(CANVAS))
            .rounded_md()
            .border_1()
            .border_color(rgb(BLUE))
            .child(
                label(location(draft.loc.as_ref()))
                    .text_color(rgb(BLUE))
                    .truncate(),
            )
            .child(
                div()
                    .capture_action(listen(
                        deck,
                        move |d, action: &crate::composer::Edit, _, cx| {
                            if matches!(action, crate::composer::Edit::FollowUp)
                                && d.review_context_matches(uid, root.as_deref())
                                && root
                                    .as_ref()
                                    .and_then(|r| d.review.drafts.get(r))
                                    .is_some_and(|dr| dr.edit == edit)
                            {
                                cx.stop_propagation();
                                d.review_save(true, cx);
                            }
                        },
                    ))
                    .child(draft.edit.clone()),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        control("save-comment")
                            .py_1()
                            .px_2()
                            .map(crate::chrome::raised)
                            .child("Save comment")
                            .on_click(save),
                    )
                    .child(
                        control("cancel-comment")
                            .map(crate::chrome::neutral)
                            .py_1()
                            .px_2()
                            .child("Cancel")
                            .on_click(cancel),
                    )
                    .when(!inline, |r| {
                        r.child(label("Ctrl+Enter to save · Esc to cancel"))
                    }),
            )
    }

    pub(super) fn inline_review(&self, slot: usize, deck: &WeakEntity<Deck>) -> Option<Div> {
        let view = self.desktop.changes()?;
        let root = view.root.as_ref()?;
        let draft = self.review.drafts.get(root);
        let inline = self.review.diff.editor_row == Some(slot);
        let ids = self.review.diff.thread_rows.get(&slot);
        if !inline && ids.is_none() {
            return None;
        }
        let mut body = column()
            .flex_shrink_0()
            .px_3()
            .py_2()
            .gap_1()
            .bg(rgb(PANEL));
        if let Some((ids, review)) = ids.zip(view.reviews.of(root)) {
            let first = *ids.first()?;
            let collapsed = self.review.diff.folded_threads.contains(&first) && !inline;
            let epoch = self.review.diff.epoch();
            let mut thread = card_surface()
                .w_full()
                .px_2()
                .py_1()
                .gap_1()
                .border_l_2()
                .border_color(rgb(BLUE))
                .child(
                    control("toggle-thread")
                        .py_0()
                        .px_1()
                        .gap_1()
                        .child(icon(if collapsed { "\u{e06f}" } else { "\u{e06d}" }))
                        .child(
                            label(if ids.len() == 1 {
                                "1 inline comment".to_owned()
                            } else {
                                format!("{} inline comments", ids.len())
                            })
                            .text_color(rgb(BLUE)),
                        )
                        .on_click(listen(deck, move |d, _, _, cx| {
                            if d.review.diff.epoch() == epoch {
                                if !d.review.diff.folded_threads.remove(&first) {
                                    d.review.diff.folded_threads.insert(first);
                                }
                                d.review.diff.list.remeasure_items(slot..slot + 1);
                                cx.notify();
                            }
                        })),
                );
            if !collapsed {
                for &id in ids {
                    let Some(c) = review.get(id) else { continue };
                    thread = thread.child(
                        column()
                            .id(("inline-comment", id))
                            .px_1()
                            .py_1()
                            .gap_1()
                            .border_t_1()
                            .border_color(rgb(LINE))
                            .child(
                                row()
                                    .gap_1()
                                    .justify_between()
                                    .child(
                                        label(location(c.loc.as_ref()))
                                            .text_color(rgb(MUTED))
                                            .truncate()
                                            .flex_1()
                                            .min_w_0(),
                                    )
                                    .when(draft.is_none(), |r| {
                                        r.child(self.comment_actions(id, deck))
                                    }),
                            )
                            .child(div().text_size(rems(0.88)).child(
                                crate::live::rich_markdown::document(
                                    ("inline-comment-markdown", c.id),
                                    c.body.clone(),
                                ),
                            )),
                    );
                }
            }
            body = body.child(thread);
        }
        if inline && let Some(draft) = draft {
            body = body.child(self.draft_form(draft, deck, true));
        }
        Some(body)
    }

    pub(super) fn comment_list(&self, root: &Path, short: bool, cx: &Context<Self>) -> Div {
        let Some(view) = self.desktop.changes() else {
            return div();
        };
        let draft = self.review.drafts.get(root);
        let deck = cx.entity().downgrade();
        let review = view.reviews.of(root).filter(|r| r.len() > 0);
        let closed = self.review.hide_comments;
        let mut header = row().flex_wrap().gap_1();
        if let Some(review) = review {
            header = header.child(
                control("toggle-review")
                    .py_1()
                    .px_2()
                    .child(icon(if closed { "\u{e06f}" } else { "\u{e06d}" }))
                    .child(heading(format!("Review · {}", review.len())))
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.review.hide_comments = !d.review.hide_comments;
                        cx.notify();
                    })),
            );
        }
        header = header.child(div().flex_1());
        if draft.is_none() {
            let (uid, root) = (self.desktop.active(), root.to_path_buf());
            header = header.child(
                control("general-comment")
                    .py_1()
                    .px_2()
                    .child("Add general comment")
                    .on_click(cx.listener(move |d, _, w, cx| {
                        if d.review_context_matches(uid, Some(&root)) {
                            d.review_edit(None, None, w, cx);
                        }
                    })),
            );
            if review.is_some() && view.ask.is_none() && view.busy.is_none() {
                header = header
                    .child(self.review_action("Insert into omp", Act::InsertReview, cx))
                    .child(
                        self.review_action("Send review", Act::SendReview, cx)
                            .tooltip(crate::inventory::tip(
                                "Replace the draft and send this review when idle",
                            )),
                    );
            }
        } else if self.review.diff.editor_row.is_some() {
            header = header.child(label("Editing inline · Ctrl+Enter to save · Esc to cancel"));
        }
        let mut footer = card_surface()
            .flex_shrink_0()
            .gap_1()
            .px_2()
            .py_1()
            .child(header);
        if !closed && let Some(review) = review {
            let mut comments = column()
                .id("all-review-comments")
                .map(crate::scrollbar::vertical)
                .max_h(px(if short || draft.is_some() { 74. } else { 134. }))
                .pr_1();
            for c in review.comments() {
                let mut entry = column().min_w_0().flex_1().gap_1();
                if let Some(l) = &c.loc {
                    let key = FileKey {
                        path: l.path.clone(),
                        section: l.section,
                    };
                    let exists = view.groups.iter().any(|g| {
                        g.section == key.section
                            && g.files.iter().any(|&i| view.files[i].path == key.path)
                    });
                    if exists {
                        let (uid, root, side, start, end) = (
                            self.desktop.active(),
                            root.to_path_buf(),
                            l.span.side,
                            l.span.start,
                            l.span.end,
                        );
                        entry = entry.child(
                            control("comment-target")
                                .py_0()
                                .px_1()
                                .min_w_0()
                                .flex_shrink_1()
                                .child(label(location(Some(l))).truncate().text_color(rgb(BLUE)))
                                .tooltip(crate::inventory::tip("Go to inline comment"))
                                .on_click(cx.listener(move |d, _, _, cx| {
                                    if !d.review_context_matches(uid, Some(&root)) {
                                        return;
                                    }
                                    if let Some(search) = d.review.tree.search.clone() {
                                        search.update(cx, |s, cx| s.clear(cx));
                                    }
                                    d.review.tree.reveal(&key);
                                    d.review.jump = Some((key.clone(), side, start, end));
                                    d.desktop.changes_action(Act::Select(key.clone()));
                                    cx.notify();
                                })),
                        );
                    } else {
                        entry = entry.child(label(location(Some(l))).truncate());
                    }
                    if let Some(quote) = l.span.quote.first() {
                        entry = entry.child(
                            label(quote.clone())
                                .font_family("JetBrains Mono")
                                .line_clamp(1)
                                .border_l_2()
                                .border_color(rgb(if l.span.side == Side::Old {
                                    RED
                                } else {
                                    TEAL
                                }))
                                .pl_2(),
                        );
                    }
                } else {
                    entry = entry.child(label("General comment").text_color(rgb(BLUE)));
                }
                comments = comments.child(
                    row()
                        .id(("review-comment", c.id))
                        .flex_shrink_0()
                        .gap_1()
                        .py_1()
                        .px_1()
                        .border_t_1()
                        .border_color(rgb(LINE))
                        .child(entry.map(|entry| {
                            if c.loc.is_some() {
                                entry.child(div().line_clamp(2).child(c.body.clone()))
                            } else {
                                entry.child(crate::live::rich_markdown::document(
                                    ("review-comment-markdown", c.id),
                                    c.body.clone(),
                                ))
                            }
                        }))
                        .when(draft.is_none(), |r| {
                            r.child(self.comment_actions(c.id, &deck))
                        }),
                );
            }
            footer = footer.child(comments);
        }
        if self.review.diff.editor_row.is_none()
            && let Some(draft) = draft
        {
            footer = footer.child(self.draft_form(draft, &deck, false));
        }
        footer
    }
}
