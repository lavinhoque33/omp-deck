use super::{
    Change, Controls, DANGER, Group, Review, State, badge, card, editor, invalid, rich, title,
};
use crate::{
    Deck,
    chrome::{ink as rgb, *},
};
use deck_core::ctl::{UiForm, UiFormBlock as Block, UiFormField as Field, UiSpan};
use desktop::needs_you_model::{Draft, FormDraft};
use gpui::{prelude::*, *};

pub(super) fn render(
    form: &UiForm,
    state: &mut State,
    ui: &Controls<'_>,
    review: &Review,
    cx: &mut Context<Deck>,
) -> Div {
    let mut view = FormView {
        form,
        state,
        ui,
        review,
        cx,
        placed: vec![false; form.fields.len()],
    };
    let mut body = column().flex_shrink_0().gap_3();
    for (i, section) in form.sections.iter().enumerate() {
        if section.title.is_empty() && section.blocks.is_empty() {
            continue;
        }
        let group = Group::Section(i);
        let expanded = !view.state.collapsed.contains(&group);
        let caption = if section.title.is_empty() {
            title("Form details")
        } else {
            div()
                .text_color(rgb(INK))
                .text_size(rems(0.875))
                .font_weight(FontWeight::SEMIBOLD)
                .child(rich::spans(&section.title))
        };
        let section_card = card().child(ui.disclosure(group, expanded, caption));
        body = body.child(
            view.blocks(section_card, &section.blocks, expanded, &section.title)
                .id(("decision-form-section", i)),
        );
    }
    // A field can still belong to an answer even if its display block was left out.
    if view.placed.contains(&false) {
        let expanded = !view.state.collapsed.contains(&Group::ExtraFields);
        let mut unplaced =
            card().child(ui.disclosure(Group::ExtraFields, expanded, title("Additional fields")));
        if expanded {
            for i in 0..form.fields.len() {
                if let Some(field) = view.field(i, &[]) {
                    unplaced = unplaced.child(field);
                }
            }
        }
        body = body.child(unplaced.id("decision-unplaced-fields"));
    }
    for (i, entry) in form.cards.iter().enumerate() {
        let group = Group::Verdict(i);
        let expanded = !view.state.collapsed.contains(&group);
        let show_title = !entry.question.trim().is_empty() && (!expanded || !entry.blocks.iter().any(|block| {
            matches!(block, Block::Text { spans, .. } if rich::matches_text(spans, &entry.question))
        }));
        let reviewed = view.state.reviewed.contains(&i);
        let card_header = column()
            .gap_1()
            .child(
                row()
                    .flex_wrap()
                    .child(badge(format!("Decision {}", i + 1), BLUE))
                    .child(
                        label(if reviewed { "Reviewed" } else { "Optional" })
                            .text_color(rgb(if reviewed { TEAL } else { MUTED })),
                    ),
            )
            .when(show_title, |c| {
                c.child(title("").child(crate::live::rich_markdown::inline_links(&entry.question)))
            });
        let item = card().child(ui.disclosure(group, expanded, card_header));
        if !expanded {
            body = body.child(item.id(("decision-form-card", i)));
            continue;
        }
        let item = view.blocks(item, &entry.blocks, true, &[]);
        let Draft::Form { cards, .. } = &view.state.draft else {
            break;
        };
        let mut options = row().flex_wrap().items_start();
        for (text, value) in [
            (entry.yes.as_str(), Some(true)),
            (entry.no.as_str(), Some(false)),
            ("Skip", None),
        ] {
            let text = if text.trim().is_empty() {
                if value == Some(true) { "Yes" } else { "No" }
            } else {
                text
            };
            options = options.child(
                ui.choice(
                    column().child(text.to_owned()),
                    false,
                    cards[i] == value,
                    false,
                    Change::Card(i, value),
                )
                .flex_1()
                .min_w(px(86.)),
            );
        }
        body = body.child(item.child(options).id(("decision-form-card", i)));
    }
    body
}

struct FormView<'a, 'key, 'app> {
    form: &'a UiForm,
    state: &'a mut State,
    ui: &'a Controls<'key>,
    review: &'a Review,
    cx: &'a mut Context<'app, Deck>,
    placed: Vec<bool>,
}

impl FormView<'_, '_, '_> {
    fn blocks(
        &mut self,
        mut container: Div,
        blocks: &[Block],
        expanded: bool,
        legend: &[UiSpan],
    ) -> Div {
        for (i, block) in blocks.iter().enumerate() {
            let content = match block {
                Block::Field { field } if expanded => self.field(*field as usize, legend),
                Block::Field { field } => {
                    if let Some(placed) = self.placed.get_mut(*field as usize) {
                        *placed = true;
                    }
                    None
                }
                _ if expanded => rich::block(block, i),
                _ => None,
            };
            if let Some(content) = content {
                container = container.child(content);
            }
        }
        container
    }

    fn field(&mut self, i: usize, legend: &[UiSpan]) -> Option<Div> {
        let field = self.form.fields.get(i)?;
        if std::mem::replace(&mut self.placed[i], true) {
            return None;
        }
        let (question, name, spans, required) = match field {
            Field::Text {
                question,
                name,
                label,
                required,
                ..
            }
            | Field::Choice {
                question,
                name,
                label,
                required,
                ..
            } => (question, name, label, *required && !name.is_empty()),
        };
        let repeats = !legend.is_empty()
            && if spans.is_empty() {
                rich::matches_text(legend, question)
            } else {
                spans
                    .iter()
                    .flat_map(|s| s.text.chars())
                    .eq(legend.iter().flat_map(|s| s.text.chars()))
            };
        let error = self.review.error(self.state, i);
        let mut field_view = column()
            .gap_2()
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(if error.is_some() {
                rgb(DANGER).alpha(0.62)
            } else {
                rgb(LINE)
            })
            .when(!repeats || required, |field| {
                field.child(
                    row()
                        .items_start()
                        .flex_wrap()
                        .gap_2()
                        .when(!repeats, |r| {
                            let caption = div()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(INK));
                            r.child(if !spans.is_empty() {
                                caption.child(rich::spans(spans))
                            } else if !question.is_empty() {
                                caption.child(question.clone())
                            } else if !name.is_empty() {
                                caption.child(name.clone())
                            } else {
                                caption.child(format!("Field {}", i + 1))
                            })
                        })
                        .when(required, |row| row.child(badge("Required", GOLD))),
                )
            });
        let Draft::Form { fields, .. } = &self.state.draft else {
            return None;
        };
        match (field, &fields[i]) {
            (Field::Text { placeholder, .. }, FormDraft::Text(_)) => {
                if !placeholder.is_empty() {
                    field_view = field_view.child(label(placeholder.clone()));
                }
                field_view = field_view.child(editor(self.state, self.ui, i, self.cx));
            }
            (
                Field::Choice {
                    multi,
                    select,
                    options,
                    other,
                    ..
                },
                FormDraft::Choice {
                    checked,
                    other_picked,
                    ..
                },
            ) => {
                field_view = field_view.child(label(if *multi {
                    "Select any that apply"
                } else {
                    "Select one"
                }));
                if *select && !multi && !other && !required {
                    field_view = field_view.child(self.ui.choice(
                        div().child("No selection"),
                        false,
                        checked.is_empty(),
                        false,
                        Change::ClearSelection(i),
                    ));
                }
                for (j, option) in options.iter().enumerate() {
                    field_view = field_view.child(self.ui.choice(
                        div().child(rich::spans(&option.label)),
                        *multi,
                        checked.contains(&(j as u32)),
                        option.disabled,
                        Change::Choice(i, j),
                    ));
                }
                if *other {
                    field_view = if *multi {
                        field_view.child(label("Other — your own answer"))
                    } else {
                        field_view.child(self.ui.choice(
                            div().child("Other"),
                            false,
                            *other_picked,
                            false,
                            Change::Other(i),
                        ))
                    };
                    field_view = field_view.child(editor(self.state, self.ui, i, self.cx));
                }
            }
            _ => return None,
        }
        Some(field_view.when_some(error, |c, e| c.child(invalid(e.to_owned()))))
    }
}
