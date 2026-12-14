//! Inline questions share the gateway's target and request identity. Never send a draft
//! to the next question just because it occupies the same place in the inbox.
use crate::{
    Composer, Deck,
    chrome::{ink as rgb, *},
};
use deck_core::ctl::{
    PendingUi, PendingUiKind as Kind, UiFormBlock as Block, UiFormField as Field, UiSpan,
};
use deck_service::{
    controller::SessionTarget, gateway::protocol::ControllerInfo, ui_answer::UiAnswer,
};
use desktop::needs_you_model::{self as model, Draft, FormDraft};
use gpui::{prelude::*, *};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

type Key = (SessionTarget, u64);
#[derive(Default)]
pub(super) struct Inbox {
    source: Option<Arc<Vec<ControllerInfo>>>,
    active: Option<Key>,
    selected: Option<Key>,
    count: usize,
    drafts: HashMap<Key, State>,
    focus: Option<FocusHandle>,
    pub open: bool,
}
struct State {
    draft: Draft,
    editors: HashMap<usize, Entity<Composer>>,
    sent: Option<Instant>,
    error: Option<String>,
}
fn pending<'a>(source: &'a [ControllerInfo], key: &Key) -> Option<&'a PendingUi> {
    source
        .iter()
        .find(|c| c.target == key.0)?
        .pending_ui
        .iter()
        .find(|p| p.id == key.1)
}
impl Inbox {
    pub fn count(&self) -> usize {
        self.count
    }
    pub fn current(&self) -> bool {
        self.active.is_some()
    }
    pub fn sync(
        &mut self,
        source: Option<Arc<Vec<ControllerInfo>>>,
        active: Option<&SessionTarget>,
    ) {
        let entries = source.as_deref().map(Vec::as_slice).unwrap_or_default();
        let current = entries
            .iter()
            .find(|c| Some(&c.target) == active)
            .and_then(|c| Some((c.target.clone(), c.pending_ui.first()?.id)));
        if current != self.active && current.is_some() {
            self.open = true;
            self.selected = current.clone();
            self.focus = None;
        }
        self.active = current;
        let count = entries.iter().map(|c| c.pending_ui.len()).sum();
        if count == 0 && self.count != 0 {
            self.open = false;
        }
        self.count = count;
        self.drafts.retain(|k, _| pending(entries, k).is_some());
        if self
            .selected
            .as_ref()
            .is_none_or(|k| pending(entries, k).is_none())
        {
            self.selected = entries
                .iter()
                .find_map(|c| Some((c.target.clone(), c.pending_ui.first()?.id)));
        }
        if !self.open {
            self.focus = None;
        }
        self.source = source;
    }
}
fn spans(s: &[UiSpan]) -> String {
    s.iter().map(|s| s.text.as_str()).collect()
}
fn block_text(b: &Block) -> String {
    match b {
        Block::Text { spans: s, .. } => spans(s),
        Block::Pre { text } => text.clone(),
        Block::Image { alt } => alt.clone(),
        Block::List { items, ordered } => items
            .iter()
            .enumerate()
            .map(|(i, s)| {
                if *ordered {
                    format!("{}. {}", i + 1, spans(s))
                } else {
                    format!("• {}", spans(s))
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Block::Table { rows, .. } => rows
            .iter()
            .map(|r| r.iter().map(|s| spans(s)).collect::<Vec<_>>().join("  │  "))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}
impl State {
    fn editor(&mut self, i: usize, initial: &str, cx: &mut Context<Deck>) -> Entity<Composer> {
        self.editors
            .entry(i)
            .or_insert_with(|| cx.new(|cx| Composer::field(initial, cx)))
            .clone()
    }
    fn answer(&mut self, p: &PendingUi, cx: &App) -> Option<UiAnswer> {
        let value = |i: usize| {
            self.editors
                .get(&i)
                .map(|e| e.read(cx).value())
                .unwrap_or_default()
        };
        match &mut self.draft {
            Draft::None => None,
            Draft::Text(_) => Some(model::text_answer(p.kind, value(0))),
            Draft::Ask(questions) => {
                for (i, d) in questions.iter_mut().enumerate() {
                    d.custom = value(i).to_owned();
                }
                model::ask_answer(&p.questions, questions)
            }
            Draft::Form { fields, cards } => {
                let form = p.form.as_ref()?;
                for (i, (f, d)) in form.fields.iter().zip(fields.iter_mut()).enumerate() {
                    if !self.editors.contains_key(&i) {
                        continue;
                    }
                    match d {
                        FormDraft::Text(t) => *t = value(i).to_owned(),
                        FormDraft::Choice { other, .. } => {
                            *other = value(i).to_owned();
                            if !other.trim().is_empty() {
                                model::pick_form_other(f, d);
                            }
                        }
                    }
                    if let Some(error) = model::form_field_error(f, Some(d)) {
                        self.error = Some(format!("Field {}: {error}", i + 1));
                        return None;
                    }
                }
                model::form_answer(form, fields, cards)
            }
        }
    }
}
#[derive(Clone)]
enum Change {
    Choice(usize, usize),
    Card(usize, Option<bool>),
    Send(Option<UiAnswer>),
}
impl Deck {
    fn respond(&mut self, key: &Key, change: &Change, cx: &mut Context<Self>) {
        let Some(source) = self.desktop.controllers() else {
            return;
        };
        let Some(p) = pending(&source, key) else {
            return;
        };
        let Some(state) = self.questions.drafts.get_mut(key) else {
            return;
        };
        if state
            .sent
            .is_some_and(|at| at.elapsed() < Duration::from_secs(6))
        {
            return;
        }
        state.error = None;
        match change {
            Change::Choice(i, j) => match &mut state.draft {
                Draft::Ask(ds) => model::toggle_ask(&p.questions[*i], &mut ds[*i], *j as u32),
                Draft::Form { fields, .. } => {
                    if let Some(f) = &p.form {
                        model::toggle_form_option(&f.fields[*i], &mut fields[*i], *j as u32);
                        if matches!(f.fields[*i], Field::Choice { multi: false, .. }) {
                            state.editors.remove(i);
                        }
                    }
                }
                _ => {}
            },
            Change::Card(i, v) => {
                if let Draft::Form { cards, .. } = &mut state.draft {
                    cards[*i] = *v;
                }
            }
            Change::Send(answer) => {
                if let Some(answer) = answer.clone().or_else(|| state.answer(p, cx)) {
                    state.sent = Some(Instant::now());
                    self.desktop.answer(key.0.clone(), key.1, answer);
                } else if state.error.is_none() {
                    state.error = Some("Complete the required fields before sending.".into());
                }
            }
        }
        cx.notify();
    }
    pub(super) fn question_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let inbox = &mut self.questions;
        let opening = inbox.focus.is_none();
        let focus = inbox.focus.get_or_insert_with(|| {
            let h = cx.focus_handle();
            h.focus(window, cx);
            h
        });
        let mut outer = div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x030711b0))
            .flex()
            .items_center()
            .justify_center()
            .track_focus(focus);
        let mut card = panel()
            .w(px(680.))
            .max_w(relative(0.92))
            .max_h(relative(0.85))
            .p_4()
            .gap_3()
            .shadow_lg()
            .child(
                row()
                    .child(heading(format!("Needs you · {}", inbox.count)).flex_1())
                    .child(
                        button("hide-questions")
                            .child("Close")
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.questions.open = false;
                                d.request_focus = true;
                                cx.notify();
                            })),
                    ),
            );
        let Some((key, source)) = inbox.selected.clone().zip(inbox.source.clone()) else {
            return outer.child(card.child(label("No unanswered questions.")));
        };
        let Some(p) = pending(&source, &key) else {
            return outer.child(card);
        };
        let mut strip = row()
            .id("question-targets")
            .overflow_x_scroll()
            .flex_shrink_0();
        for (i, c) in source.iter().enumerate() {
            for req in &c.pending_ui {
                let k = (c.target.clone(), req.id);
                strip = strip.child(
                    button(format!("ask-{i}-{}", req.id))
                        .flex_shrink_0()
                        .when(k == key, |b| b.bg(rgb(SELECT)))
                        .child(
                            label(format!("{} · {}", c.label, model::kind_label(req.kind)))
                                .truncate()
                                .max_w(px(280.)),
                        )
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.questions.selected = Some(k.clone());
                            d.questions.focus = None;
                            cx.notify();
                        })),
                );
            }
        }
        card = card.child(strip);
        let state = inbox.drafts.entry(key.clone()).or_insert_with(|| State {
            draft: model::initial(p),
            editors: HashMap::new(),
            sent: None,
            error: None,
        });
        // Give ordinary text questions a real editing target from the first frame.
        // Never put unsolicited typing in an optional "Other" choice or approval.
        if opening {
            let target = match p.kind {
                Kind::Input | Kind::Editor => Some((0, p.prefill.as_deref().unwrap_or_default())),
                Kind::Form => p.form.as_ref().and_then(|f| {
                    f.fields
                        .iter()
                        .enumerate()
                        .find_map(|(i, field)| match field {
                            Field::Text { value, .. } => Some((i, value.as_str())),
                            _ => None,
                        })
                }),
                _ => None,
            };
            if let Some((i, value)) = target {
                state
                    .editor(i, value, cx)
                    .update(cx, |editor, cx| editor.focus(window, cx));
            }
        }
        let mut sequence = 0usize;
        let deck = cx.weak_entity();
        let mut option = |name: String, active: bool, change: Change| {
            let key = key.clone();
            let deck = deck.clone();
            sequence += 1;
            button(("answer", sequence))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .flex_shrink_0()
                .py_2()
                .when(active, |b| {
                    b.bg(rgb(SELECT))
                        .border_color(rgb(BLUE))
                        .text_color(rgb(INK))
                })
                .child(div().min_w_0().whitespace_normal().child(name))
                .on_click(move |_, _, cx| {
                    let _ = deck.update(cx, |d, cx| d.respond(&key, &change, cx));
                })
        };
        let mut body = column()
            .id(("question-body", p.id))
            .overflow_y_scroll()
            .gap_2()
            .child(heading(model::headline(p).to_owned()).text_color(rgb(GOLD)));
        if let Some(msg) = &p.message
            && msg != model::headline(p)
        {
            body = body.child(msg.clone());
        }
        let send = |answer| Change::Send(Some(answer));
        match p.kind {
            Kind::Confirm => {
                for yes in [true, false] {
                    body = body.child(option(
                        if yes { "Yes" } else { "No" }.into(),
                        false,
                        send(UiAnswer::Confirm { yes }),
                    ));
                }
            }
            Kind::Select => {
                for (i, o) in p.options.iter().enumerate() {
                    if let Some(answer) = model::select_answer(p, i as u32) {
                        body = body.child(option(
                            o.label.clone(),
                            p.initial == Some(i as u32),
                            send(answer),
                        ));
                        if let Some(t) = &o.description {
                            body = body.child(label(t.clone()));
                        }
                    }
                }
            }
            Kind::Approve => {
                if let Some(a) = &p.approve {
                    body = body.child(
                        div()
                            .font_family("JetBrains Mono")
                            .p_2()
                            .bg(rgb(SELECT))
                            .child(if a.full.trim().is_empty() {
                                a.compact.clone()
                            } else {
                                a.full.clone()
                            }),
                    );
                    for (name, decision, _) in model::approve_choices(a) {
                        body = body.child(option(
                            name.into(),
                            false,
                            send(UiAnswer::Approve { decision }),
                        ));
                    }
                }
            }
            Kind::Input | Kind::Editor => {
                body = body.child(state.editor(0, p.prefill.as_deref().unwrap_or_default(), cx))
            }
            Kind::Ask => {
                for (i, q) in p.questions.iter().enumerate() {
                    body = body.child(heading(q.question.clone()).mt_3());
                    if let Draft::Ask(ds) = &state.draft {
                        for (j, o) in q.options.iter().enumerate() {
                            body = body.child(option(
                                o.label.clone(),
                                ds[i].selected.contains(&(j as u32)),
                                Change::Choice(i, j),
                            ));
                            if let Some(t) = &o.description {
                                body = body.child(label(t.clone()));
                            }
                        }
                    }
                    body = body.child(state.editor(i, "", cx));
                }
            }
            Kind::Form => {
                if let Some(form) = &p.form {
                    if form.cards.is_empty() {
                        for section in &form.sections {
                            let title = spans(&section.title);
                            if !title.is_empty() && title != model::headline(p) {
                                body = body.child(heading(title.clone()).mt_3());
                            }
                            for block in &section.blocks {
                                let Block::Field { field } = block else {
                                    body = body.child(block_text(block));
                                    continue;
                                };
                                let i = *field as usize;
                                match form.fields.get(i) {
                                    Some(Field::Text {
                                        question,
                                        value,
                                        placeholder,
                                        ..
                                    }) => {
                                        body = body
                                            .child(heading(question.clone()).mt_2())
                                            .when(!placeholder.is_empty(), |b| {
                                                b.child(label(placeholder.clone()))
                                            })
                                            .child(state.editor(i, value, cx));
                                    }
                                    Some(Field::Choice {
                                        question,
                                        options,
                                        other,
                                        ..
                                    }) => {
                                        if *question != title && question != model::headline(p) {
                                            body = body.child(heading(question.clone()).mt_2());
                                        }
                                        if let Draft::Form { fields, .. } = &state.draft
                                            && let FormDraft::Choice { checked, .. } = &fields[i]
                                        {
                                            for (j, o) in options.iter().enumerate() {
                                                if !o.disabled {
                                                    body = body.child(option(
                                                        spans(&o.label),
                                                        checked.contains(&(j as u32)),
                                                        Change::Choice(i, j),
                                                    ));
                                                }
                                            }
                                        }
                                        if *other {
                                            body = body
                                                .child(label("Other"))
                                                .child(state.editor(i, "", cx));
                                        }
                                    }
                                    None => {}
                                }
                            }
                        }
                    } else if let Draft::Form { cards, .. } = &state.draft {
                        for (i, c) in form.cards.iter().enumerate() {
                            body = body.child(heading(c.question.clone()).mt_3());
                            for b in &c.blocks {
                                let text = block_text(b);
                                if text != c.question {
                                    body = body.child(text);
                                }
                            }
                            let mut choices = row().flex_wrap();
                            for (name, value) in [
                                (c.yes.as_str(), Some(true)),
                                (c.no.as_str(), Some(false)),
                                ("Skip", None),
                            ] {
                                choices = choices.child(option(
                                    name.into(),
                                    cards[i] == value,
                                    Change::Card(i, value),
                                ));
                            }
                            body = body.child(choices);
                        }
                    }
                }
            }
        }
        let mut actions = row().flex_wrap().flex_shrink_0();
        if state
            .sent
            .is_some_and(|at| at.elapsed() < Duration::from_secs(6))
        {
            actions = actions.child(label("Sending answer…"));
        } else {
            if !matches!(state.draft, Draft::None) {
                actions = actions.child(option("Send answer".into(), true, Change::Send(None)));
            }
            if p.declinable {
                actions = actions.child(option("Decline".into(), false, send(UiAnswer::Decline)));
            }
            actions = actions.child(option(
                "Cancel request".into(),
                false,
                send(UiAnswer::Cancel),
            ));
        }
        actions = actions.child(button("show-question").child("Show session").on_click(
            cx.listener(move |d, _, _, cx| {
                d.desktop.show_target(key.0.clone());
                d.questions.open = false;
                cx.notify();
            }),
        ));
        if let Some(error) = &state.error {
            card = card.child(label(error.clone()).text_color(rgb(GOLD)));
        }
        outer = outer.child(card.child(body).child(actions));
        outer
    }
}
