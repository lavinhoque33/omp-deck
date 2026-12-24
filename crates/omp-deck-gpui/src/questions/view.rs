use super::{Change, Group, Inbox, Key, State, find_request, rich};
use crate::{
    Deck,
    chrome::{ink as rgb, *},
};
use deck_core::ctl::{PendingUi, PendingUiKind as Kind, UiFormField};
use deck_service::{
    gateway::protocol::ControllerInfo,
    ui_answer::{ApproveDecision, UiAnswer},
};
use desktop::needs_you_model::{self as model, Draft, Tone};
use gpui::{prelude::*, *};
use std::cell::Cell;

mod form;

const DANGER: u32 = 0xff8f8f;

#[derive(Clone, Copy)]
enum Accent {
    Neutral,
    Primary,
    Positive,
    Persistent,
    Danger,
}

impl Accent {
    fn token(self) -> u32 {
        match self {
            Self::Neutral => MUTED,
            Self::Primary => BLUE,
            Self::Positive => TEAL,
            Self::Persistent => GOLD,
            Self::Danger => DANGER,
        }
    }
}

fn focusable(control: Stateful<Div>) -> Stateful<Div> {
    control
        .role(Role::Button)
        .tab_index(0)
        .focus_visible(|style| style.border_color(rgb(BLUE)))
}

fn control(id: impl Into<ElementId>, accent: Accent) -> Stateful<Div> {
    let face = match accent {
        Accent::Neutral => crate::chrome::neutral_button(id),
        // The accent face needs a focus ring that is not its own colour.
        Accent::Primary => {
            return crate::chrome::accent_button(id)
                .role(Role::Button)
                .tab_index(0)
                .focus_visible(|style| style.border_color(rgb(INK)))
                .min_h(px(31.))
                .px_3()
                .py_1()
                .flex_shrink_0();
        }
        tone => crate::chrome::toned_button(id, tone.token()),
    };
    focusable(face)
        .min_h(px(31.))
        .px_3()
        .py_1()
        .flex_shrink_0()
        .font_weight(FontWeight::SEMIBOLD)
}

fn badge(text: impl Into<SharedString>, token: u32) -> Div {
    crate::chrome::badge_face(token).child(text.into())
}

fn card() -> Div {
    column()
        .flex_shrink_0()
        .gap_2()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(PANEL))
}

fn title(text: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(INK))
        .text_size(rems(0.875))
        .child(text.into())
}

fn invalid(error: impl Into<SharedString>) -> Div {
    label(error)
        .text_color(rgb(DANGER))
        .font_weight(FontWeight::SEMIBOLD)
}

struct Controls<'a> {
    key: &'a Key,
    deck: WeakEntity<Deck>,
    sending: bool,
    approvals: Vec<(&'a str, ApproveDecision, Tone)>,
    sequence: Cell<usize>,
}

impl Controls<'_> {
    fn next_id(&self) -> (&'static str, usize) {
        let i = self.sequence.get();
        self.sequence.set(i + 1);
        ("decision-control", i)
    }

    fn bind(&self, button: Stateful<Div>, change: Change) -> Stateful<Div> {
        let key = self.key.clone();
        let deck = self.deck.clone();
        button.on_click(move |_, window, cx| {
            let _ = deck.update(cx, |d, cx| d.respond(&key, &change, window, cx));
        })
    }

    fn action(
        &self,
        text: impl Into<SharedString>,
        accent: Accent,
        change: Change,
    ) -> Stateful<Div> {
        self.bind(control(self.next_id(), accent).child(text.into()), change)
    }

    fn disclosure(&self, group: Group, expanded: bool, heading: Div) -> Stateful<Div> {
        let id = match group {
            Group::Choices => ("decision-choices", 0),
            Group::Answer => ("decision-answer", 0),
            Group::Approval => ("decision-approval", 0),
            Group::Ask(i) => ("decision-question", i),
            Group::Section(i) => ("decision-section", i),
            Group::ExtraFields => ("decision-extra-fields", 0),
            Group::Verdict(i) => ("decision-verdict", i),
        };
        let key = self.key.clone();
        let deck = self.deck.clone();
        focusable(crate::chrome::section_header(id))
            .w_full()
            .items_start()
            .child(heading.flex_1().min_w_0())
            .child(
                label(if expanded { "−" } else { "+" })
                    .text_color(rgb(BLUE))
                    .flex_shrink_0(),
            )
            .on_click(move |_, _, cx| {
                let _ = deck.update(cx, |d, cx| {
                    if d.questions.open
                        && d.questions.selected.as_ref() == Some(&key)
                        && let Some(state) = d.questions.drafts.get_mut(&key)
                    {
                        if !state.collapsed.remove(&group) {
                            state.collapsed.insert(group);
                        }
                        cx.notify();
                    }
                });
            })
    }

    fn choice(
        &self,
        content: Div,
        multi: bool,
        selected: bool,
        disabled: bool,
        change: Change,
    ) -> Stateful<Div> {
        let id = self.next_id();
        let unavailable = disabled || self.sending;
        let button = if unavailable {
            row()
                .id(id)
                .px_2()
                .py_1()
                .border_1()
                .rounded_lg()
                .opacity(0.60)
                .cursor_not_allowed()
        } else {
            self.bind(
                focusable(button(id))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default()),
                change,
            )
        };
        let marker = div()
            .size(px(15.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .when(multi, |m| m.rounded_sm())
            .when(!multi, |m| m.rounded_full())
            .border_1()
            .border_color(rgb(if selected { BLUE } else { MUTED }))
            .when(multi && selected, |m| {
                m.bg(rgb(BLUE))
                    .text_color(rgb(0x09111d))
                    .text_size(px(11.))
                    .child("✓")
            })
            .when(!multi && selected, |m| {
                m.child(div().size(px(7.)).rounded_full().bg(rgb(BLUE)))
            });
        button
            .min_h(px(32.))
            .px_2()
            .py(px(5.))
            .border_color(rgb(CONTROL_LINE))
            .bg(button_face(PANEL))
            .when(selected, crate::chrome::chosen_row)
            .text_color(rgb(if unavailable { MUTED } else { INK }))
            .child(marker)
            .child(content.flex_1().min_w_0())
            .when(disabled, |b| b.child(label("Unavailable").flex_shrink_0()))
    }
}

fn editor(state: &mut State, ui: &Controls<'_>, i: usize, cx: &mut Context<Deck>) -> AnyElement {
    if ui.sending {
        return div()
            .p_2()
            .rounded_lg()
            .min_h(px(36.))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(LINE))
            .text_color(rgb(MUTED))
            .child(state.editor_value(i).to_owned())
            .into_any_element();
    }
    state.editor(ui.key, i, cx).into_any_element()
}

struct Review {
    errors: Vec<Option<String>>,
    valid: usize,
    cards: usize,
}

impl Review {
    fn new(state: &State, p: &PendingUi) -> Self {
        let errors: Vec<_> = match &state.draft {
            Draft::Ask(questions) => p
                .questions
                .iter()
                .zip(questions)
                .map(|(question, draft)| {
                    (!model::ask_answered(draft)).then(|| {
                        if question.options.is_empty() {
                            "Enter your answer."
                        } else {
                            "Choose an option or enter your own answer."
                        }
                        .to_owned()
                    })
                })
                .collect(),
            Draft::Form { fields, .. } => p
                .form
                .as_ref()
                .into_iter()
                .flat_map(|f| &f.fields)
                .enumerate()
                .map(|(i, field)| model::form_field_error(field, fields.get(i)))
                .collect(),
            _ => Vec::new(),
        };
        Self {
            valid: errors.iter().filter(|e| e.is_none()).count(),
            errors,
            cards: p.form.as_ref().map_or(0, |f| f.cards.len()),
        }
    }

    fn error(&self, state: &State, i: usize) -> Option<&str> {
        if !state.attempted && !state.touched.contains(&i) {
            return None;
        }
        self.errors.get(i)?.as_deref()
    }

    fn progress(&self, kind: Kind, reviewed: usize) -> Option<Div> {
        let total = self.errors.len();
        if total == 0 && self.cards == 0 {
            return None;
        }
        let group = |count: usize, total: usize, metric: &str| {
            let complete = count == total;
            row()
                .gap_2()
                .child(
                    label(format!("{count}/{total} {metric}")).text_color(rgb(if complete {
                        TEAL
                    } else {
                        MUTED
                    })),
                )
                .child(
                    div()
                        .w(px(62.))
                        .h(px(4.))
                        .flex_shrink_0()
                        .rounded_full()
                        .overflow_hidden()
                        .bg(rgb(LINE))
                        .child(
                            div()
                                .h_full()
                                .w(relative(count as f32 / total as f32))
                                .bg(rgb(if complete { TEAL } else { BLUE })),
                        ),
                )
        };
        Some(
            row()
                .flex_wrap()
                .gap_3()
                .when(total > 0, |r| {
                    r.child(group(
                        self.valid,
                        total,
                        if kind == Kind::Ask {
                            "answered"
                        } else {
                            "fields valid"
                        },
                    ))
                })
                .when(self.cards > 0, |r| {
                    r.child(group(reviewed, self.cards, "cards reviewed"))
                }),
        )
    }
}

fn queue(
    inbox: &mut Inbox,
    source: &[ControllerInfo],
    selected: Option<&Key>,
    compact: bool,
    opening: bool,
    cx: &Context<Deck>,
) -> Div {
    let reveal = opening || inbox.queue_compact != Some(compact);
    inbox.queue_compact = Some(compact);
    let scroll = &inbox.queue_scroll[compact as usize];
    let mut rows = if compact {
        row()
            .id("decision-queue-compact")
            .p_1()
            .map(crate::scrollbar::horizontal)
    } else {
        column()
            .id("decision-queue-wide")
            .flex_1()
            .px_1()
            .pb_1()
            .gap_2()
            .map(crate::scrollbar::vertical)
    }
    .track_scroll(scroll);
    let now = std::time::SystemTime::now();
    for (index, item) in model::waiting(source).into_iter().enumerate() {
        let controller = item.controller;
        let target = controller.target.clone();
        let key = item.ui.map(|request| (target.clone(), request.id));
        let active = key.is_some() && key.as_ref() == selected;
        if reveal && active {
            scroll.scroll_to_item(index);
        }
        let sending = key
            .as_ref()
            .and_then(|key| inbox.drafts.get(key))
            .is_some_and(State::sending);
        let tone = if active { BLUE } else { MUTED };
        let age = item.age(now);
        let (kind, name) = match item.ui {
            Some(request) => (
                model::kind_label(request.kind),
                model::headline(request).to_owned(),
            ),
            None => ("In its tab", "Open the session to answer".to_owned()),
        };
        rows = rows.child(
            focusable(button(("decision-queue-item", index)))
                .flex_shrink_0()
                .p_2()
                .items_start()
                .when(compact, |b| b.w(px(196.)))
                .bg(rgb(PANEL))
                .when(active, crate::chrome::chosen_row)
                .border_color(rgb(if active { CHOSEN_LINE } else { CONTROL_LINE }))
                .child(
                    div()
                        .mt(px(6.))
                        .size(px(6.))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(rgb(tone)),
                )
                .child(
                    column()
                        .flex_1()
                        .gap(px(2.))
                        .child(
                            row()
                                .gap_1()
                                .child(label(kind).text_color(rgb(tone)).flex_1())
                                .map(|r| match age {
                                    _ if sending => {
                                        r.child(label("Sending…").text_color(rgb(TEAL)))
                                    }
                                    Some(age) => r.child(label(age).text_color(rgb(GOLD))),
                                    None => r,
                                }),
                        )
                        .child(title(name).truncate())
                        .child(label(controller.label.clone()).truncate()),
                )
                .when(item.since_unix_ms.is_some(), |b| {
                    b.tooltip(crate::inventory::tip(&match item.age(now) {
                        Some(age) => format!("Waiting for {age}"),
                        None => "Waiting for less than a minute".to_owned(),
                    }))
                })
                .on_click(cx.listener(move |d, _, _, cx| {
                    let Some(key) = &key else {
                        d.desktop.show_target(target.clone());
                        d.questions.open = false;
                        d.questions.focus = None;
                        cx.notify();
                        return;
                    };
                    if d.questions
                        .source
                        .as_deref()
                        .is_some_and(|s| find_request(s, key).is_some())
                    {
                        d.questions.select(Some(key.clone()));
                        cx.notify();
                    }
                })),
        );
    }
    column()
        .bg(rgb(PANEL))
        .p_2()
        .gap_1()
        .flex_shrink_0()
        .when(compact, |q| q.border_b_1())
        .when(!compact, |q| q.border_r_1().w(px(230.)))
        .border_color(rgb(LINE))
        .child(
            row()
                .justify_between()
                .px_1()
                .py_1()
                .flex_shrink_0()
                .child(label("DECISION QUEUE").font_weight(FontWeight::SEMIBOLD))
                .child(label(format!("{} pending", inbox.count))),
        )
        .child(rows)
        .child(
            label("Ctrl+Shift+N  next waiting session")
                .text_size(px(10.5))
                .px_1()
                .flex_shrink_0(),
        )
}

fn active_header(controller: &ControllerInfo, p: &PendingUi) -> Div {
    row()
        .flex_wrap()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(rgb(LINE))
        .flex_shrink_0()
        .child(badge(
            model::kind_label(p.kind),
            if p.kind == Kind::Approve { GOLD } else { BLUE },
        ))
        .child(label("FROM SESSION"))
        .child(
            label(controller.label.clone())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(INK)),
        )
}

fn select_card(p: &PendingUi, ui: &Controls<'_>, expanded: bool) -> Div {
    let group = card().child(ui.disclosure(Group::Choices, expanded, title("Options")));
    if !expanded {
        return group;
    }
    group
        .child(label(if p.multi {
            "Toggle one option at a time."
        } else {
            "Select an option to answer."
        }))
        .children(p.options.iter().enumerate().filter_map(|(i, option)| {
            let answer = model::select_answer(p, i as u32)?;
            let name = column()
                .gap_1()
                .child(
                    row()
                        .flex_wrap()
                        .child(rich::option_label(&option.label))
                        .when(p.initial == Some(i as u32), |r| {
                            r.child(badge("Initially highlighted", BLUE))
                        }),
                )
                .when_some(option.description.as_ref(), |c, value| {
                    c.child(
                        label("")
                            .whitespace_normal()
                            .child(crate::live::rich_markdown::inline_links(value)),
                    )
                });
            Some(ui.choice(name, p.multi, false, false, Change::Send(answer)))
        }))
}

fn ask_card(
    p: &PendingUi,
    state: &mut State,
    ui: &Controls<'_>,
    review: &Review,
    cx: &mut Context<Deck>,
) -> Div {
    let mut content = column().flex_shrink_0().gap_3();
    for (i, question) in p.questions.iter().enumerate() {
        let Draft::Ask(drafts) = &state.draft else {
            break;
        };
        let draft = &drafts[i];
        let answered = model::ask_answered(draft);
        let error = review.error(state, i);
        let group = Group::Ask(i);
        let expanded = !state.collapsed.contains(&group);
        let caption = column()
            .gap_1()
            .child(
                row()
                    .flex_wrap()
                    .child(badge(format!("Question {}", i + 1), BLUE))
                    .when_some(
                        question.header.as_ref().filter(|s| !s.trim().is_empty()),
                        |r, s| r.child(label(s.clone())),
                    )
                    .child(
                        label(if answered { "Answered" } else { "Required" })
                            .text_color(rgb(if answered { TEAL } else { GOLD })),
                    ),
            )
            .child(title("").child(crate::live::rich_markdown::inline_links(&question.question)));
        let mut item = card()
            .when(error.is_some(), |c| c.border_color(rgb(DANGER).alpha(0.64)))
            .child(ui.disclosure(group, expanded, caption));
        if !expanded {
            content = content.child(item.id(("decision-ask-card", i)));
            continue;
        }
        item = item.when(!question.options.is_empty(), |c| {
            c.child(label(if question.multi {
                "Choose one or more"
            } else {
                "Choose one"
            }))
        });
        for (j, option) in question.options.iter().enumerate() {
            let text = column()
                .gap_1()
                .child(
                    row()
                        .flex_wrap()
                        .child(rich::option_label(&option.label))
                        .when(question.recommended == Some(j as u32), |r| {
                            r.child(badge("Recommended", TEAL))
                        }),
                )
                .when_some(option.description.as_ref(), |c, value| {
                    c.child(
                        label("")
                            .whitespace_normal()
                            .child(crate::live::rich_markdown::inline_links(value)),
                    )
                });
            item = item.child(ui.choice(
                text,
                question.multi,
                draft.selected.contains(&(j as u32)),
                false,
                Change::Choice(i, j),
            ));
        }
        content = content.child(
            item.child(label(if question.options.is_empty() {
                "Your answer"
            } else {
                "Or write your own answer"
            }))
            .child(editor(state, ui, i, cx))
            .when_some(error, |c, e| c.child(invalid(e.to_owned())))
            .id(("decision-ask-card", i)),
        );
    }
    content
}

fn approval_card(p: &PendingUi, ui: &Controls<'_>, expanded: bool) -> Option<Div> {
    let approval = p.approve.as_ref()?;
    let mut item =
        card().child(ui.disclosure(Group::Approval, expanded, title("Approval details")));
    if !expanded {
        return Some(item);
    }
    // omp shortens a long command in its prompt text; the call's own is shown below it.
    if let Some(command) = approval
        .command
        .as_deref()
        .filter(|command| !approval.full.contains(command))
    {
        item = item.child(rich::code("approval-command", command));
    }
    let code = if approval.full.trim().is_empty() {
        &approval.compact
    } else {
        &approval.full
    };
    if !code.trim().is_empty() {
        item = item.child(rich::code("approval-details", code));
    }
    if approval.session.is_some() || !approval.grants.is_empty() {
        item = item.child(
            div()
                .mt_1()
                .pt_2()
                .border_t_1()
                .border_color(rgb(LINE))
                .child(title("Other ways to allow")),
        );
        for &(name, decision, tone) in &ui.approvals {
            if tone != Tone::Plain {
                continue;
            }
            let (scope, token, accent) = match decision {
                ApproveDecision::Session => ("This session", BLUE, Accent::Neutral),
                ApproveDecision::Grant { always: true, .. } => {
                    ("Persistent", GOLD, Accent::Persistent)
                }
                _ => ("Scoped", BLUE, Accent::Neutral),
            };
            let row = row()
                .flex_wrap()
                .justify_between()
                .gap_1()
                .child(div().min_w_0().child(name.to_owned()))
                .child(badge(scope, token));
            item = item.child(if ui.sending {
                div()
                    .p_2()
                    .text_color(rgb(MUTED))
                    .child(row)
                    .into_any_element()
            } else {
                ui.bind(
                    control(ui.next_id(), accent).child(row.flex_1()),
                    Change::Send(UiAnswer::Approve { decision }),
                )
                .into_any_element()
            });
        }
    }
    Some(item)
}

fn footer(
    p: &PendingUi,
    ui: &Controls<'_>,
    review: &Review,
    state: &State,
    cx: &Context<Deck>,
) -> Div {
    let mut actions = row().flex_wrap().gap_2();
    let target = ui.key.0.clone();
    actions = actions.child(
        control("show-question-session", Accent::Neutral)
            .map(crate::chrome::raised)
            .child("Show session")
            .on_click(cx.listener(move |d, _, _, cx| {
                d.desktop.show_target(target.clone());
                d.questions.open = false;
                d.questions.focus = None;
                cx.notify();
            })),
    );
    if ui.sending {
        return column()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .flex_shrink_0()
            .child(actions.child(label("Sending answer…").text_color(rgb(TEAL))));
    }
    actions = actions.child(div().flex_1());
    if p.declinable {
        actions =
            actions.child(ui.action("Decline", Accent::Neutral, Change::Send(UiAnswer::Decline)));
    }
    actions = actions.child(ui.action(
        "Cancel request",
        Accent::Neutral,
        Change::Send(UiAnswer::Cancel),
    ));
    match p.kind {
        Kind::Confirm => {
            actions = actions
                .child(ui.action(
                    "No",
                    Accent::Neutral,
                    Change::Send(UiAnswer::Confirm { yes: false }),
                ))
                .child(ui.action(
                    "Yes",
                    Accent::Primary,
                    Change::Send(UiAnswer::Confirm { yes: true }),
                ));
        }
        Kind::Approve => {
            for &(name, decision, tone) in ui.approvals.iter().rev() {
                let accent = match tone {
                    Tone::Primary => Accent::Positive,
                    Tone::Danger => Accent::Danger,
                    Tone::Plain => continue,
                };
                actions = actions.child(ui.action(
                    name.to_owned(),
                    accent,
                    Change::Send(UiAnswer::Approve { decision }),
                ));
            }
        }
        Kind::Select => {}
        Kind::Form if p.form.is_none() => {}
        _ => actions = actions.child(ui.action("Send answer", Accent::Primary, Change::Submit)),
    }
    column()
        .gap_2()
        .px_3()
        .py_2()
        .border_t_1()
        .border_color(rgb(LINE))
        .bg(rgb(PANEL))
        .flex_shrink_0()
        .when_some(
            review.progress(p.kind, state.reviewed.len()),
            |c, progress| c.child(progress),
        )
        .when(state.attempted && review.valid < review.errors.len(), |c| {
            c.child(invalid("Check the highlighted answers before sending."))
        })
        .child(actions)
}

impl Deck {
    pub(crate) fn question_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let inbox = &mut self.questions;
        let opening = inbox.focus.is_none();
        let focus = inbox
            .focus
            .get_or_insert_with(|| {
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                focus
            })
            .clone();
        let size = window.viewport_size();
        let width = (size.width - px(32.)).min(px(1050.));
        let compact = width < px(760.);
        let header = row()
            .px_4()
            .py_3()
            .gap_3()
            .border_b_1()
            .border_color(rgb(LINE))
            .flex_shrink_0()
            .child(badge("NEEDS YOU", BLUE))
            .child(heading("Decision center").flex_1().min_w_0().truncate())
            .child(
                control("hide-questions", Accent::Danger)
                    .child("Close")
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.questions.open = false;
                        d.questions.focus = None;
                        d.request_focus = true;
                        cx.notify();
                    })),
            );
        let panel = panel()
            .id("decision-center")
            .w(width)
            .h((size.height - px(32.)).min(px(760.)))
            .shadow_lg()
            .occlude()
            .track_focus(&focus)
            .tab_group()
            .tab_stop(false)
            .child(header);
        let outer = div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(black().alpha(0.68))
            .flex()
            .items_center()
            .justify_center()
            .text_color(rgb(INK))
            .text_size(rems(0.82));
        let Some((key, source)) = inbox.selected.clone().zip(inbox.source.clone()) else {
            let source = inbox.source.clone().filter(|_| inbox.count > 0);
            return outer.child(match source {
                Some(source) => panel.child(
                    column()
                        .flex_1()
                        .when(!compact, |layout| layout.flex_row())
                        .child(queue(inbox, &source, None, compact, opening, cx))
                        .child(div().flex_1().p_4().child(label(
                            "These sessions can only be answered in their own tabs. Select one to open it.",
                        ))),
                ),
                None => panel.child(div().p_4().child(label("No unanswered questions."))),
            });
        };
        let Some((controller, p)) = find_request(&source, &key) else {
            return outer.child(panel);
        };
        let queue = queue(inbox, &source, Some(&key), compact, opening, cx);
        let state = inbox
            .drafts
            .entry(key.clone())
            .or_insert_with(|| State::new(p));
        let ui = Controls {
            key: &key,
            deck: cx.weak_entity(),
            sending: state.sending(),
            approvals: p
                .approve
                .as_ref()
                .map(model::approve_choices)
                .unwrap_or_default(),
            sequence: Cell::new(0),
        };
        // Focus ordinary text inputs, not an approval or an optional "Other" answer.
        if opening && !ui.sending && state.collapsed.is_empty() {
            let index = match p.kind {
                Kind::Input | Kind::Editor => Some(0),
                Kind::Form => p.form.as_ref().and_then(|f| {
                    f.fields
                        .iter()
                        .position(|f| matches!(f, UiFormField::Text { .. }))
                }),
                _ => None,
            };
            if let Some(i) = index {
                state
                    .editor_with_mode(ui.key, i, p.kind == Kind::Input, cx)
                    .update(cx, |e, cx| e.focus(window, cx));
            }
        }
        let review = Review::new(state, p);
        let headline = model::headline(p);
        let mut body = column()
            .id("decision-body")
            .map(crate::scrollbar::vertical)
            .track_scroll(&state.scroll)
            .flex_1()
            .p_3()
            .gap_3()
            .child(
                column()
                    .flex_shrink_0()
                    .gap_1()
                    .child(heading(headline.to_owned()).text_size(rems(1.125)))
                    .when_some(
                        p.message
                            .as_ref()
                            .filter(|m| !m.trim().is_empty() && m.trim() != headline),
                        |c, m| {
                            c.child(div().line_height(rems(1.2)).text_color(rgb(MUTED)).child(
                                if p.kind == Kind::Approve {
                                    div().child(m.clone())
                                } else {
                                    rich::option_label(m)
                                },
                            ))
                        },
                    ),
            );
        match p.kind {
            Kind::Confirm => {}
            Kind::Select => {
                body = body.child(select_card(
                    p,
                    &ui,
                    !state.collapsed.contains(&Group::Choices),
                ))
            }
            Kind::Approve => {
                if let Some(approval) =
                    approval_card(p, &ui, !state.collapsed.contains(&Group::Approval))
                {
                    body = body.child(approval);
                }
            }
            Kind::Input | Kind::Editor => {
                let expanded = !state.collapsed.contains(&Group::Answer);
                body = body.child(
                    card()
                        .child(ui.disclosure(
                            Group::Answer,
                            expanded,
                            title(if p.kind == Kind::Editor {
                                "Edit your answer"
                            } else {
                                "Your answer"
                            }),
                        ))
                        .when(expanded, |c| {
                            if p.kind == Kind::Input {
                                c.child(state.editor_with_mode(ui.key, 0, true, cx))
                            } else {
                                c.child(editor(state, &ui, 0, cx))
                            }
                        }),
                );
            }
            Kind::Ask => body = body.child(ask_card(p, state, &ui, &review, cx)),
            Kind::Form => {
                if let Some(form) = &p.form {
                    body = body.child(form::render(form, state, &ui, &review, cx));
                }
            }
        }
        let active = column()
            .flex_1()
            .bg(rgb(PANEL))
            .child(active_header(controller, p))
            .child(body)
            .child(footer(p, &ui, &review, state, cx));
        outer.child(
            panel.child(
                column()
                    .flex_1()
                    .when(!compact, |layout| layout.flex_row())
                    .child(queue)
                    .child(active),
            ),
        )
    }
}
