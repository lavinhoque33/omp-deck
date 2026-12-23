//! Quick replies: the numbered options a reply ends with, as buttons above the composer. A pick is
//! sent as its own message; whatever the composer holds stays there.

use super::{Deck, chrome::*, inventory::tip};
use crate::chrome::ink as rgb;
use deck_core::choices::{Choice, answer, choices};
use gpui::{prelude::*, *};
use std::rc::Rc;

#[derive(Default)]
pub(super) struct QuickReplies {
    /// The reply they come from: tab, node and the node's revision.
    source: Option<(u64, String, u64)>,
    options: Rc<[Choice]>,
    /// Numbers chosen while several are picked, in that order.
    picked: Vec<usize>,
    several: bool,
    /// Closed by the user, or answered.
    done: Option<Done>,
}

#[derive(PartialEq)]
enum Done {
    Closed,
    /// Comes back when the message could not be sent.
    Sent,
}

impl Deck {
    /// The buttons for `uid`'s last reply, while omp waits for an answer to it.
    pub(super) fn quick_replies(
        &mut self,
        uid: u64,
        idle: bool,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let (id, stamp, text) = self.live.closing_reply().filter(|_| idle)?;
        let known = matches!(&self.choices.source, Some((tab, node, at))
            if *tab == uid && node == id && *at == stamp);
        if !known {
            self.choices = QuickReplies {
                source: Some((uid, id.to_owned(), stamp)),
                options: choices(text).into(),
                ..Default::default()
            };
        }
        let strip = &self.choices;
        let editor = self.drafts.get(&uid)?.read(cx);
        let shown = match strip.done {
            None => true,
            Some(Done::Closed) => false,
            Some(Done::Sent) => editor.delivery_failed(),
        };
        if strip.options.is_empty() || !shown {
            return None;
        }
        let ready = editor.can_answer();
        let several = strip.several;
        let options = strip.options.iter().map(|o| {
            let n = o.n;
            let selected = several && strip.picked.contains(&n);
            let face = if several {
                choice(("quick-reply", n), selected)
            } else {
                raised_button(("quick-reply", n)).rounded_md()
            };
            let hint = if several {
                "Add to the answer".to_owned()
            } else {
                format!("Send “{}”", answer(&strip.options, &[n]))
            };
            face.min_w_0()
                .max_w_full()
                .px(px(8.))
                .py(px(3.))
                .gap(px(6.))
                .text_size(px(12.5))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(BLUE))
                        .child(n.to_string()),
                )
                .child(div().min_w_0().truncate().child(o.label.clone()))
                .when(o.recommended, |b| {
                    b.child(
                        icon("\u{e176}")
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(rgb(GOLD)),
                    )
                })
                .tooltip(tip(&if o.recommended {
                    format!("{hint} · recommended")
                } else {
                    hint
                }))
                .when(ready, |b| {
                    b.on_click(cx.listener(move |d, _, w, cx| {
                        if d.choices.several {
                            let picked = &mut d.choices.picked;
                            match picked.iter().position(|p| *p == n) {
                                Some(i) => drop(picked.remove(i)),
                                None => picked.push(n),
                            }
                            cx.notify();
                        } else {
                            d.answer_with(uid, &[n], w, cx);
                        }
                    }))
                })
                .when(!ready, |b| b.opacity(0.5))
        });
        let small = |b: Stateful<Div>| {
            b.flex_none()
                .px(px(7.))
                .py(px(3.))
                .gap(px(5.))
                .text_size(px(12.))
        };
        let picked = strip.picked.len();
        Some(
            row()
                .id("quick-replies")
                .flex_none()
                .flex_wrap()
                .pt(px(6.))
                .px(px(8.))
                .gap(px(6.))
                .children(options)
                .child(
                    small(choice("quick-several", several))
                        .rounded_md()
                        .child(icon("\u{e1d0}").text_size(px(12.)))
                        .child("Several")
                        .tooltip(tip("Pick more than one, in the order they should happen"))
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.choices.several = !d.choices.several;
                            d.choices.picked.clear();
                            cx.notify();
                        })),
                )
                .when(several && picked > 0, |strip| {
                    strip.child(
                        small(accent_button("quick-send"))
                            .rounded_md()
                            .child(icon("\u{e04a}").text_size(px(12.)))
                            .child(answer(&self.choices.options, &self.choices.picked))
                            .when(ready, |b| {
                                b.on_click(cx.listener(move |d, _, w, cx| {
                                    let picked = std::mem::take(&mut d.choices.picked);
                                    d.answer_with(uid, &picked, w, cx);
                                }))
                            }),
                    )
                })
                .child(
                    neutral_button("quick-close")
                        .size(px(22.))
                        .p_0()
                        .justify_center()
                        .child(icon("\u{e1b2}").text_size(px(12.)))
                        .tooltip(tip("Hide these options"))
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.choices.done = Some(Done::Closed);
                            cx.notify();
                        })),
                ),
        )
    }

    fn answer_with(&mut self, uid: u64, picked: &[usize], w: &mut Window, cx: &mut Context<Self>) {
        let text = answer(&self.choices.options, picked);
        let Some(editor) = self.drafts.get(&uid).cloned() else {
            return;
        };
        self.choices.done = Some(Done::Sent);
        self.choices.several = false;
        editor.update(cx, |composer, cx| {
            composer.answer(text, cx);
            composer.focus(w, cx);
        });
        cx.notify();
    }
}
