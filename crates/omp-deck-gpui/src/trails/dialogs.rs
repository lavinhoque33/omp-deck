//! The two questions of the tree window: "Summarize branch?" before a Go here, and the label
//! field. Each is a modal card over the window with a header, a body and its buttons; what they
//! decide is in [`desktop::trails::TrailsState`].

use desktop::trails::SummaryChoice;
use gpui::{prelude::*, *};

use super::{Deck, Open};
use crate::chrome::{
    BLUE, GOLD, LINE, MUTED, PANEL, SELECT, TEAL, button, column, heading, icon, ink as rgb, label,
    row,
};

impl Deck {
    /// Save (the button, or Enter in the field): the field's text as one line.
    pub(super) fn trails_label_apply(&mut self, cx: &mut Context<Self>) {
        let text = self
            .trails
            .open
            .as_ref()
            .and_then(|o| o.label.as_ref())
            .map(|e| {
                e.read(cx)
                    .value()
                    .split('\n')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        self.trails_label_save(&text, cx);
    }
}

/// The open question as a dimmed layer over the window, if there is one.
pub(super) fn overlay(open: &Open, cx: &Context<Deck>) -> Option<Div> {
    let card = if let Some(choice) = open.state.summary_choice() {
        summary(open, choice, cx)
    } else if open.state.label_edit().is_some() && open.label.is_some() {
        label_field(open, cx)
    } else {
        return None;
    };
    Some(
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x030813aa))
            .child(
                column()
                    .id("trails-dialog-scroll")
                    .max_w(relative(0.94))
                    .max_h(relative(0.92))
                    .map(crate::scrollbar::vertical)
                    .child(card.max_w_full().flex_shrink_0()),
            ),
    )
}

/// A modal card: a header set apart from the body, the body, and a row of buttons.
fn modal(glyph: &'static str, title: &'static str, note: &'static str, width: f32) -> Div {
    column()
        .w(px(width))
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(0x527fab))
        .rounded_xl()
        .overflow_hidden()
        .shadow_lg()
        .child(
            row()
                .px_4()
                .py_2()
                .gap_2()
                .bg(rgb(SELECT))
                .border_b_1()
                .border_color(rgb(LINE))
                .child(icon(glyph).text_color(rgb(BLUE)))
                .child(heading(title))
                .child(div().flex_1())
                .child(label(note).text_size(px(11.))),
        )
}

fn summary(open: &Open, choice: SummaryChoice, cx: &Context<Deck>) -> Div {
    let mut options = column().gap_1();
    for (i, c) in SummaryChoice::ALL.into_iter().enumerate() {
        let on = c == choice;
        options = options.child(
            button(("trails-summary", i))
                .w_full()
                .items_start()
                .px_3()
                .py_2()
                .gap_3()
                .when(on, crate::chrome::chosen_row)
                .child(
                    div()
                        .text_size(px(14.))
                        .text_color(rgb(if on { TEAL } else { MUTED }))
                        .child(if on { "●" } else { "○" }),
                )
                .child(
                    column()
                        .flex_1()
                        .child(heading(c.title()).text_size(px(13.)))
                        .child(label(c.hint())),
                )
                .on_click(
                    cx.listener(move |d, _, window, cx| d.trails_summary_choose(c, window, cx)),
                ),
        );
    }
    let editor = (choice == SummaryChoice::Custom)
        .then(|| open.custom.clone())
        .flatten();
    modal(
        "\u{e45f}",
        "Summarize branch?",
        "↑↓ choose · Enter · Esc",
        460.,
    )
    .child(
        column()
            .p_3()
            .gap_2()
            .child(
                div().text_size(rems(0.85)).text_color(rgb(MUTED)).whitespace_normal().child(
                    "This moves the existing session. Should omp carry a summary of the branch you are leaving?",
                ),
            )
            .child(options)
            .when_some(editor, |c, e| {
                c.child(e).child(label("Ctrl+Enter to move · Tab to return to choices"))
            }),
    )
    .child(
        row()
            .px_3()
            .py_2()
            .gap_2()
            .justify_end()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                crate::chrome::neutral_button("trails-summary-cancel")
                    .shadow_sm()
                    .child("Cancel")
                    .on_click(cx.listener(|d, _, _, cx| d.trails_summary_cancel(cx))),
            )
            .child(
                crate::chrome::toned_button("trails-summary-go", TEAL)
                    .shadow_sm()
                    .text_color(rgb(TEAL))

                    .child(icon("\u{e049}").text_size(px(13.)))
                    .child("Move session")
                    .on_click(cx.listener(|d, _, _, cx| d.trails_summary_confirm(cx))),
            ),
    )
}

fn label_field(open: &Open, cx: &Context<Deck>) -> Div {
    let editor = open.label.clone();
    let had = open
        .state
        .label_edit()
        .is_some_and(|(_, original)| !original.trim().is_empty());
    modal(
        "\u{e060}",
        "Entry label",
        "Enter saves · empty removes · Esc cancels",
        440.,
    )
    .child(
        column()
            .p_3()
            .gap_2()
            .child(label(if had {
                "Change the label of this entry."
            } else {
                "A label marks this entry in the tree and in the Labeled filter."
            }))
            .when_some(editor, |c, e| c.child(e)),
    )
    .child(
        row()
            .px_3()
            .py_2()
            .gap_2()
            .justify_end()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                crate::chrome::neutral_button("trails-label-cancel")
                    .shadow_sm()
                    .child("Cancel")
                    .on_click(cx.listener(|d, _, _, cx| d.trails_label_cancel(cx))),
            )
            .child(
                crate::chrome::toned_button("trails-label-save", GOLD)
                    .shadow_sm()
                    .text_color(rgb(GOLD))
                    .child("Save")
                    .on_click(cx.listener(|d, _, _, cx| d.trails_label_apply(cx))),
            ),
    )
}
