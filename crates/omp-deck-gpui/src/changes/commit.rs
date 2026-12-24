//! The commit form of the Changes panel: a message for what is staged, kept per repository until
//! it is committed.
use super::*;

pub(super) struct CommitForm {
    edit: Entity<Composer>,
    /// The message on its way to the gateway.
    sent: Option<(String, desktop::SaveSlot)>,
    /// Why the last attempt failed.
    error: Option<String>,
}

impl Deck {
    /// The form of the listed repository, once there is something to commit or a message.
    pub(super) fn ready_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut done = None;
        for (root, form) in &mut self.review.commits {
            let Some((message, outcome)) = form
                .sent
                .as_ref()
                .and_then(|(text, slot)| Some((text.clone(), slot.borrow_mut().take()?)))
            else {
                continue;
            };
            form.sent = None;
            form.error = outcome.err();
            // What was typed meanwhile is the next message.
            if form.error.is_none() && form.edit.read(cx).value() == message {
                done = Some((root.clone(), form.edit.read(cx).focused(window)));
            }
        }
        if let Some((root, focused)) = done {
            self.review.commits.remove(&root);
            if focused && let Some(focus) = &self.review.focus {
                focus.focus(window, cx);
            }
        }
        let Some(root) = self
            .desktop
            .changes()
            .filter(|v| v.can_commit && v.compare == Compare::Uncommitted && v.staged_files() > 0)
            .and_then(|v| v.root.clone())
        else {
            return;
        };
        self.review
            .commits
            .entry(root)
            .or_insert_with(|| CommitForm {
                edit: cx.new(|cx| Composer::field("", cx).with_hint("Commit message")),
                sent: None,
                error: None,
            });
    }

    fn commit_form(&self) -> Option<&CommitForm> {
        self.review
            .commits
            .get(self.desktop.changes()?.root.as_ref()?)
    }

    pub(super) fn commit_focused(&self, window: &Window, cx: &App) -> bool {
        self.commit_form()
            .is_some_and(|form| form.edit.read(cx).focused(window))
    }

    fn commit(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.desktop.changes().and_then(|v| v.root.clone()) else {
            return;
        };
        let Some(form) = self
            .review
            .commits
            .get_mut(&root)
            .filter(|form| form.sent.is_none())
        else {
            return;
        };
        let message = form.edit.read(cx).value().to_owned();
        if message.trim().is_empty() {
            form.error = Some("Write a message first".to_owned());
        } else {
            form.error = None;
            let slot = self.desktop.commit_staged(message.clone());
            form.sent = Some((message, slot));
        }
        cx.notify();
    }

    pub(super) fn commit_strip(&self, tight: bool, cx: &Context<Self>) -> Option<Div> {
        let v = self
            .desktop
            .changes()
            .filter(|v| v.can_commit && v.compare == Compare::Uncommitted)?;
        let form = self.commit_form()?;
        let files = v.staged_files();
        if files == 0 && form.edit.read(cx).value().is_empty() {
            return None;
        }
        let why = v.uncommittable();
        let committing = form.sent.is_some();
        let on = match &v.branch {
            Some(branch) => format!("on {branch}"),
            None => "on no branch".to_owned(),
        };
        let what = match files {
            0 => "nothing staged".to_owned(),
            1 => format!("1 staged file {on}"),
            n => format!("{n} staged files {on}"),
        };
        let button = crate::chrome::accent_button("commit-staged")
            .flex_none()
            .px_2()
            .py_1()
            .when(why.is_some() || committing, |b| b.opacity(0.5))
            .child(if committing {
                "Committing…"
            } else {
                "Commit"
            })
            .tooltip(crate::inventory::tip(why.unwrap_or(
                "Commit what is staged, and nothing else · Ctrl+Enter",
            )))
            .on_click(cx.listener(|d, _, _, cx| d.commit(cx)));
        Some(
            card_surface()
                .flex_shrink_0()
                .gap_1()
                .px_2()
                .py_1()
                .child(
                    row()
                        .gap_1()
                        .child(icon("\u{e0e3}").text_color(rgb(BLUE)))
                        .when(!tight, |r| r.child(heading("Commit")))
                        .child(label(what).min_w_0().flex_1().truncate())
                        .child(button),
                )
                .child(
                    div()
                        .capture_action(cx.listener(|d, action: &crate::composer::Edit, _, cx| {
                            if matches!(action, crate::composer::Edit::FollowUp) {
                                cx.stop_propagation();
                                d.commit(cx);
                            }
                        }))
                        .child(form.edit.clone()),
                )
                .children(form.error.as_ref().map(|why| {
                    column()
                        .id("commit-error")
                        .map(crate::scrollbar::vertical)
                        .max_h(px(96.))
                        .child(
                            label(why.clone())
                                .flex_shrink_0()
                                .whitespace_normal()
                                .text_color(rgb(RED)),
                        )
                })),
        )
    }
}
