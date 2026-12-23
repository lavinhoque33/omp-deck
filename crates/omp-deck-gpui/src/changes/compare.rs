//! What the panel compares with: the uncommitted changes, everything the branch changed since its
//! base, or one commit.

use super::*;
use crate::context_menu::{Item, Popup};
use crate::inventory::tip;
use desktop::Commits;

/// The comparison in few words.
pub(super) fn compare_label(v: &desktop::ChangesView) -> String {
    match &v.compare {
        Compare::Uncommitted => "Uncommitted".into(),
        Compare::Branch => v
            .base
            .as_ref()
            .map_or_else(|| "This branch".into(), |b| format!("Since {}", b.base)),
        Compare::Commit { short, .. } => format!("Commit {short}"),
    }
}

impl Deck {
    pub(super) fn compare_button(&self, compact: bool, cx: &Context<Self>) -> Stateful<Div> {
        let Some(v) = self.desktop.changes() else {
            return control("review-compare");
        };
        let detail = match &v.compare {
            Compare::Uncommitted => "Uncommitted changes".to_owned(),
            Compare::Branch => v.base.as_ref().map_or_else(
                || "Everything this branch changed".to_owned(),
                |b| format!("Everything changed since {}", b.base),
            ),
            Compare::Commit { subject, .. } => subject.clone(),
        };
        control("review-compare")
            .gap_1()
            .max_w(px(if compact { 150. } else { 240. }))
            // The tooltip would cover the open menu.
            .when(self.review.compare_menu.is_none(), |b| {
                b.tooltip(tip(&format!("{detail} · choose what to review")))
            })
            .child(label(compare_label(v)).text_color(rgb(INK)).truncate())
            .child(icon(desktop::chat_glyph("chevron-down")).flex_none())
            .on_click(cx.listener(|d, e: &ClickEvent, w, cx| {
                let popup = Popup::open(e.position(), w.focused(cx), w, cx, |d, _, _, cx| {
                    d.review.compare_menu = None;
                    cx.notify();
                });
                d.review.compare_menu = Some(popup.wide());
                d.desktop.changes_action(Act::LoadCommits);
                cx.notify();
            }))
    }

    pub(crate) fn compare_menu(&self, w: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let popup = self.review.compare_menu.as_ref()?;
        let v = self.desktop.changes()?;
        let glyph = |picked: bool, other: &'static str| if picked { "check" } else { other };
        let mut items = vec![Item::new(
            Act::Compare(Compare::Uncommitted),
            "Uncommitted changes",
            glyph(v.compare == Compare::Uncommitted, "file"),
        )];
        let branch = |title: String| {
            Item::new(
                Act::Compare(Compare::Branch),
                title,
                glyph(v.compare == Compare::Branch, "branch"),
            )
        };
        match &v.commits {
            Commits::Loading => {
                items.push(branch("Everything on this branch".into()).disabled("Reading commits…"));
            }
            Commits::Failed(why) => items
                .push(branch("Branch and commits are not available".into()).disabled(why.clone())),
            Commits::Ready(history) => {
                items.push(match &history.base {
                    Some(b) => branch(format!("Everything since {}", b.base)),
                    None => branch("Everything on this branch".into())
                        .disabled("There is no other branch or upstream to compare with"),
                });
                let mut group = None;
                for c in &history.commits {
                    let compare = Compare::Commit {
                        id: c.id.clone(),
                        short: c.short.clone(),
                        subject: c.subject.clone(),
                    };
                    let glyph = glyph(v.compare == compare, "commit");
                    let mut item = Item::new(Act::Compare(compare), c.subject.clone(), glyph);
                    item.keys = Some(c.short.clone().into());
                    if group != Some(c.own) {
                        group = Some(c.own);
                        item = item.section(if c.own {
                            "Commits on this branch"
                        } else {
                            "Earlier commits"
                        });
                    }
                    items.push(item);
                }
            }
        }
        Some(popup.render("Review", items, w, cx, |d, action, w, cx| {
            if let Some(popup) = d.review.compare_menu.take() {
                popup.restore_focus(w, cx);
                if let Some(action) = action {
                    d.review.jump = None;
                    d.desktop.changes_action(action);
                }
            }
            cx.notify();
        }))
    }
}
