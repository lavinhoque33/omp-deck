//! Answers to omp's pending dialogs ([`PendingUi`]) in client terms, and the value the live-control
//! extension hands the dialog function ([`deck_core::ctl::CtlCommand::AnswerUi`]). Every client
//! answers through the same translation, validated against the request it answers.

use deck_core::ctl::{PendingUi, PendingUiKind, UiExtension, UiForm, UiFormField, UiOption};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// An answer to one pending dialog.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UiAnswer {
    /// `select` (single): the option index.
    Choice {
        index: u32,
    },
    /// `select` with checkboxes: the option to toggle. omp's checkbox select returns one toggled
    /// label per answer and asks again, so exactly one index is accepted.
    Choices {
        indices: Vec<u32>,
    },
    /// `input` / `editor`.
    Text {
        text: String,
    },
    /// `confirm`.
    Confirm {
        yes: bool,
    },
    /// `ask`: one answer per question.
    Ask {
        answers: Vec<AskAnswer>,
    },
    /// `approve`.
    Approve {
        decision: ApproveDecision,
    },
    /// `form`: one answer per listed field, in order, and one per listed card (`true` = its yes
    /// side, `false` = its no side, `None` = skipped).
    Form {
        fields: Vec<FormAnswer>,
        #[serde(default)]
        cards: Vec<Option<bool>>,
    },
    RichForm {
        fields: Vec<FormAnswer>,
        cards: Vec<Option<bool>>,
        notes: Vec<FormNote>,
        images: Vec<FormImages>,
    },
    Search {
        query: String,
        more: bool,
    },
    SearchChoice {
        revision: u32,
        index: u32,
    },
    Plan {
        revision: u32,
        index: u32,
        feedback: Option<String>,
    },
    /// A declinable `form` ([`PendingUi::declinable`]): refuse it (omp sees `"decline"`).
    Decline,
    /// Any kind: dismiss it (omp sees a cancel).
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FormNote {
    pub field: u32,
    pub option: u32,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FormImages {
    pub field: u32,
    pub uploads: Vec<std::path::PathBuf>,
}

/// The answer to one field of a `form` dialog, of the field's kind.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FormAnswer {
    /// A choice field: the checked option indices and the free-text "Other" (only when the
    /// field offers it).
    Choice {
        checked: Vec<u32>,
        other: Option<String>,
    },
    /// A text field.
    Text { text: String },
}

/// The answer to one question of an `ask` dialog: the selected option indices and an optional
/// own text.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AskAnswer {
    pub id: String,
    pub selected: Vec<u32>,
    pub custom: Option<String>,
}

/// A tool-approval decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ApproveDecision {
    Once,
    /// For the rest of the session (only when the dialog offers it).
    Session,
    Deny,
    /// The dialog's grant `index`; `always` = its always-variant.
    Grant {
        index: u32,
        always: bool,
    },
}

/// Why an answer does not fit the dialog it answers.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AnswerError {
    #[error("that answer does not fit a {0} dialog")]
    WrongKind(&'static str),
    #[error("option {0} does not exist")]
    NoSuchOption(u32),
    #[error("choose exactly one option at a time")]
    OneAtATime,
    #[error("question {0:?} does not exist")]
    NoSuchQuestion(String),
    #[error("question {0:?} is answered twice")]
    Duplicate(String),
    #[error("question {0:?} takes one option")]
    SingleChoice(String),
    #[error("this approval cannot be granted for the session")]
    NoSessionGrant,
    #[error("grant {0} does not exist")]
    NoSuchGrant(u32),
    #[error("the form takes {0} answers")]
    FieldCount(usize),
    #[error("the form takes {0} card answers")]
    CardCount(usize),
    #[error("this form cannot be declined")]
    NotDeclinable,
    #[error("answer {0} does not fit its field")]
    FieldKind(usize),
    #[error("option {0} is checked twice")]
    DuplicateOption(u32),
    #[error("option {0} is disabled")]
    DisabledOption(u32),
    #[error("question {0:?} has no own answer")]
    NoOther(String),
}

fn kind_name(kind: PendingUiKind) -> &'static str {
    match kind {
        PendingUiKind::Select => "select",
        PendingUiKind::Confirm => "confirm",
        PendingUiKind::Input => "input",
        PendingUiKind::Editor => "editor",
        PendingUiKind::Ask => "ask",
        PendingUiKind::Approve => "approve",
        PendingUiKind::Form => "form",
    }
}

fn label(options: &[UiOption], index: u32) -> Result<&str, AnswerError> {
    usize::try_from(index)
        .ok()
        .and_then(|i| options.get(i))
        .map(|o| o.label.as_str())
        .ok_or(AnswerError::NoSuchOption(index))
}

/// The dialog function's own result for `answer` to `ui`: a label (`select`), a bool (`confirm`),
/// text (`input`/`editor`), omp's `{kind:"submit",results:[…]}` (`ask`), `"once"` / `"session"` /
/// `"deny"` / `{grant,always}` (`approve`), the extension's `{fields:[…],cards:[…]}` or
/// `"decline"` (`form`), or `null` (cancel).
pub fn value_for(ui: &PendingUi, answer: &UiAnswer) -> Result<Value, AnswerError> {
    let wrong = || AnswerError::WrongKind(kind_name(ui.kind));
    match &ui.extension {
        Some(UiExtension::Search { revision, .. }) => {
            return match answer {
                UiAnswer::Search { query, more } if query.len() <= 1024 => {
                    Ok(json!({"query": query, "more": more}))
                }
                UiAnswer::SearchChoice {
                    revision: seen,
                    index,
                } if seen == revision => {
                    label(&ui.options, *index)?;
                    Ok(json!({"revision": seen, "index": index}))
                }
                UiAnswer::Cancel => Ok(Value::Null),
                _ => Err(wrong()),
            };
        }
        Some(UiExtension::Plan { revision, refine }) => {
            return match answer {
                UiAnswer::Plan {
                    revision: seen,
                    index,
                    feedback,
                } if seen == revision
                    && feedback.as_ref().is_none_or(|s| s.len() <= 16384)
                    && refine.is_some_and(|i| i == *index)
                        == feedback.as_ref().is_some_and(|s| !s.trim().is_empty()) =>
                {
                    label(&ui.options, *index)?;
                    Ok(json!({"revision": seen, "index": index, "feedback": feedback}))
                }
                _ => Err(wrong()),
            };
        }
        _ => {}
    }
    match (ui.kind, answer) {
        (_, UiAnswer::Cancel) => Ok(Value::Null),
        (PendingUiKind::Form, UiAnswer::Decline) if ui.declinable => Ok(json!("decline")),
        (PendingUiKind::Form, UiAnswer::Decline) => Err(AnswerError::NotDeclinable),
        (PendingUiKind::Select, UiAnswer::Choice { index }) if !ui.multi => {
            Ok(json!(label(&ui.options, *index)?))
        }
        (PendingUiKind::Select, UiAnswer::Choices { indices }) if ui.multi => match indices[..] {
            [index] => Ok(json!(label(&ui.options, index)?)),
            _ => Err(AnswerError::OneAtATime),
        },
        (PendingUiKind::Confirm, UiAnswer::Confirm { yes }) => Ok(json!(yes)),
        (PendingUiKind::Input | PendingUiKind::Editor, UiAnswer::Text { text }) => Ok(json!(text)),
        (PendingUiKind::Ask, UiAnswer::Ask { answers }) => ask_value(ui, answers),
        (PendingUiKind::Form, UiAnswer::Form { fields, cards }) => {
            form_value(ui.form.as_ref().ok_or_else(wrong)?, fields, cards)
        }
        (
            PendingUiKind::Form,
            UiAnswer::RichForm {
                fields,
                cards,
                notes,
                images,
            },
        ) if ui.extension == Some(UiExtension::RichForm) => {
            let form = ui.form.as_ref().ok_or_else(wrong)?;
            let mut value = form_value(form, fields, cards)?;
            if notes.len() > 400 || images.len() > form.fields.len() {
                return Err(wrong());
            }
            let mut note_keys = std::collections::HashSet::new();
            for note in notes {
                let field = note.field as usize;
                let Some(UiFormField::Choice { options, .. }) = form.fields.get(field) else {
                    return Err(AnswerError::FieldKind(field));
                };
                if options.get(note.option as usize).is_none_or(|o| o.disabled) {
                    return Err(AnswerError::NoSuchOption(note.option));
                }
                if note.text.len() > 16384 || !note_keys.insert((note.field, note.option)) {
                    return Err(wrong());
                }
            }
            let mut image_fields = std::collections::HashSet::new();
            let mut count = 0;
            for images in images {
                let field = images.field as usize;
                let valid = match (form.fields.get(field), fields.get(field)) {
                    (
                        Some(UiFormField::Text {
                            name, input_type, ..
                        }),
                        _,
                    ) => !name.is_empty() && matches!(input_type.as_str(), "text" | "textarea"),
                    (
                        Some(UiFormField::Choice {
                            name,
                            multi,
                            other: true,
                            ..
                        }),
                        Some(FormAnswer::Choice {
                            checked,
                            other: Some(_),
                        }),
                    ) => !name.is_empty() && (*multi || checked.is_empty()),
                    _ => false,
                };
                if !valid || !image_fields.insert(field) {
                    return Err(AnswerError::FieldKind(field));
                }
                count += images.uploads.len();
                if count > 8 {
                    return Err(wrong());
                }
            }
            value["notes"] = json!(notes);
            value["images"] = json!(images);
            Ok(value)
        }
        (PendingUiKind::Approve, UiAnswer::Approve { decision }) => {
            let approve = ui.approve.as_ref().ok_or_else(wrong)?;
            match decision {
                ApproveDecision::Once => Ok(json!("once")),
                ApproveDecision::Deny => Ok(json!("deny")),
                ApproveDecision::Session if approve.session.is_some() => Ok(json!("session")),
                ApproveDecision::Session => Err(AnswerError::NoSessionGrant),
                ApproveDecision::Grant { index, always } => {
                    let grant = usize::try_from(*index)
                        .ok()
                        .and_then(|i| approve.grants.get(i))
                        .ok_or(AnswerError::NoSuchGrant(*index))?;
                    Ok(json!({"grant": grant.scope, "always": always}))
                }
            }
        }
        _ => Err(wrong()),
    }
}

/// omp's `ask` result: every question in the dialog's order, each with its options, the selected
/// labels and the own text when given.
fn ask_value(ui: &PendingUi, answers: &[AskAnswer]) -> Result<Value, AnswerError> {
    for (i, a) in answers.iter().enumerate() {
        if !ui.questions.iter().any(|q| q.id == a.id) {
            return Err(AnswerError::NoSuchQuestion(a.id.clone()));
        }
        if answers[..i].iter().any(|b| b.id == a.id) {
            return Err(AnswerError::Duplicate(a.id.clone()));
        }
    }
    let mut results = Vec::with_capacity(ui.questions.len());
    for q in &ui.questions {
        let answer = answers.iter().find(|a| a.id == q.id);
        let selected = answer.map_or(&[][..], |a| &a.selected[..]);
        if !q.multi && selected.len() > 1 {
            return Err(AnswerError::SingleChoice(q.id.clone()));
        }
        let selected: Vec<&str> = selected
            .iter()
            .map(|i| label(&q.options, *i))
            .collect::<Result<_, _>>()?;
        let mut r = json!({
            "id": q.id,
            "question": q.question,
            "options": q.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(),
            "multi": q.multi,
            "selectedOptions": selected,
        });
        if let Some(custom) = answer
            .and_then(|a| a.custom.as_deref())
            .filter(|c| !c.trim().is_empty())
        {
            r["customInput"] = json!(custom);
        }
        results.push(r);
    }
    Ok(json!({"kind": "submit", "results": results}))
}

/// The extension's form answer: `{"fields":[…],"cards":[…]}`, one `{"checked":[…],"other":…}`
/// or `{"text":…}` per listed field and one `true`/`false`/`null` per listed card. Only the shape
/// is checked here; omp's own `fieldError` (required, pattern, number bounds) runs in the
/// extension.
fn form_value(
    form: &UiForm,
    answers: &[FormAnswer],
    cards: &[Option<bool>],
) -> Result<Value, AnswerError> {
    let fields = &form.fields;
    if answers.len() != fields.len() {
        return Err(AnswerError::FieldCount(fields.len()));
    }
    if cards.len() != form.cards.len() {
        return Err(AnswerError::CardCount(form.cards.len()));
    }
    let mut out = Vec::with_capacity(fields.len());
    for (i, (field, answer)) in fields.iter().zip(answers).enumerate() {
        match (field, answer) {
            (
                UiFormField::Choice {
                    name,
                    multi,
                    other: offers_other,
                    options,
                    ..
                },
                FormAnswer::Choice { checked, other },
            ) => {
                for (j, index) in checked.iter().enumerate() {
                    let option = usize::try_from(*index)
                        .ok()
                        .and_then(|k| options.get(k))
                        .ok_or(AnswerError::NoSuchOption(*index))?;
                    if checked[..j].contains(index) {
                        return Err(AnswerError::DuplicateOption(*index));
                    }
                    if option.disabled {
                        return Err(AnswerError::DisabledOption(*index));
                    }
                }
                if !multi && checked.len() > 1 {
                    return Err(AnswerError::SingleChoice(name.clone()));
                }
                if other.is_some() && !offers_other {
                    return Err(AnswerError::NoOther(name.clone()));
                }
                out.push(json!({"checked": checked, "other": other}));
            }
            (UiFormField::Text { .. }, FormAnswer::Text { text }) => {
                out.push(json!({"text": text}))
            }
            _ => return Err(AnswerError::FieldKind(i)),
        }
    }
    Ok(json!({"fields": out, "cards": cards}))
}

#[cfg(test)]
mod tests {
    use deck_core::ctl::{UiApprove, UiForm, UiFormOption, UiGrant, UiQuestion};

    use super::*;

    fn options(labels: &[&str]) -> Vec<UiOption> {
        labels
            .iter()
            .map(|l| UiOption {
                label: (*l).to_owned(),
                description: None,
            })
            .collect()
    }

    fn ui(kind: PendingUiKind) -> PendingUi {
        PendingUi {
            id: 7,
            kind,
            title: "t".to_owned(),
            message: None,
            options: Vec::new(),
            multi: false,
            initial: None,
            prefill: None,
            questions: Vec::new(),
            approve: None,
            form: None,
            timeout_ms: None,
            internal: false,
            declinable: false,
            extension: None,
        }
    }

    fn select(multi: bool) -> PendingUi {
        PendingUi {
            options: options(&["a", "b"]),
            multi,
            ..ui(PendingUiKind::Select)
        }
    }

    fn question(id: &str, multi: bool) -> UiQuestion {
        UiQuestion {
            id: id.to_owned(),
            question: format!("{id}?"),
            header: None,
            options: options(&["x", "y"]),
            multi,
            recommended: None,
        }
    }

    fn ask() -> PendingUi {
        PendingUi {
            questions: vec![question("q1", false), question("q2", true)],
            ..ui(PendingUiKind::Ask)
        }
    }

    fn approve(session: bool) -> PendingUi {
        PendingUi {
            approve: Some(UiApprove {
                full: "rm -rf build".to_owned(),
                session: session.then(|| "this session".to_owned()),
                grants: vec![UiGrant {
                    scope: "rm:*".to_owned(),
                    label: "rm".to_owned(),
                    always_label: "always rm".to_owned(),
                }],
                ..UiApprove::default()
            }),
            ..ui(PendingUiKind::Approve)
        }
    }

    fn answer(id: &str, selected: &[u32], custom: Option<&str>) -> AskAnswer {
        AskAnswer {
            id: id.to_owned(),
            selected: selected.to_vec(),
            custom: custom.map(str::to_owned),
        }
    }

    fn choice(name: &str, multi: bool, other: bool) -> UiFormField {
        let option = |disabled| UiFormOption {
            label: Vec::new(),
            checked: false,
            disabled,
        };
        UiFormField::Choice {
            name: name.to_owned(),
            question: format!("{name}?"),
            label: Vec::new(),
            multi,
            select: false,
            other,
            required: false,
            options: vec![option(false), option(false), option(true)],
        }
    }

    fn text_field(name: &str) -> UiFormField {
        UiFormField::Text {
            name: name.to_owned(),
            question: format!("{name}?"),
            label: Vec::new(),
            input_type: "number".to_owned(),
            multiline: false,
            value: String::new(),
            placeholder: String::new(),
            required: true,
            min: Some(0.0),
            max: Some(5.0),
            pattern: None,
            min_length: None,
            max_length: None,
            rows: 1,
        }
    }

    /// A radio group with Other, a checkbox group without, a number input.
    fn form() -> PendingUi {
        PendingUi {
            form: Some(UiForm {
                sections: Vec::new(),
                fields: vec![
                    choice("color", false, true),
                    choice("extras", true, false),
                    text_field("retries"),
                ],
                cards: Vec::new(),
            }),
            ..ui(PendingUiKind::Form)
        }
    }

    fn picked(checked: &[u32], other: Option<&str>) -> FormAnswer {
        FormAnswer::Choice {
            checked: checked.to_vec(),
            other: other.map(str::to_owned),
        }
    }

    fn typed(text: &str) -> FormAnswer {
        FormAnswer::Text {
            text: text.to_owned(),
        }
    }

    #[test]
    fn cancel_fits_every_kind() {
        for kind in [
            PendingUiKind::Select,
            PendingUiKind::Confirm,
            PendingUiKind::Input,
            PendingUiKind::Editor,
            PendingUiKind::Ask,
            PendingUiKind::Approve,
            PendingUiKind::Form,
        ] {
            assert_eq!(value_for(&ui(kind), &UiAnswer::Cancel), Ok(Value::Null));
        }
    }

    #[test]
    fn a_select_answers_with_the_option_label() {
        assert_eq!(
            value_for(&select(false), &UiAnswer::Choice { index: 1 }),
            Ok(json!("b"))
        );
        assert_eq!(
            value_for(&select(false), &UiAnswer::Choice { index: 2 }),
            Err(AnswerError::NoSuchOption(2))
        );
        // A checkbox select takes one toggle per answer, not a single choice.
        assert_eq!(
            value_for(&select(true), &UiAnswer::Choice { index: 0 }),
            Err(AnswerError::WrongKind("select"))
        );
        assert_eq!(
            value_for(&select(true), &UiAnswer::Choices { indices: vec![0] }),
            Ok(json!("a"))
        );
        assert_eq!(
            value_for(
                &select(true),
                &UiAnswer::Choices {
                    indices: vec![0, 1]
                }
            ),
            Err(AnswerError::OneAtATime)
        );
        assert_eq!(
            value_for(&select(false), &UiAnswer::Choices { indices: vec![0] }),
            Err(AnswerError::WrongKind("select"))
        );
    }

    #[test]
    fn confirm_and_text_answer_with_their_value() {
        assert_eq!(
            value_for(
                &ui(PendingUiKind::Confirm),
                &UiAnswer::Confirm { yes: true }
            ),
            Ok(json!(true))
        );
        for kind in [PendingUiKind::Input, PendingUiKind::Editor] {
            assert_eq!(
                value_for(&ui(kind), &UiAnswer::Text { text: "hi".into() }),
                Ok(json!("hi"))
            );
        }
        assert_eq!(
            value_for(&ui(PendingUiKind::Input), &UiAnswer::Confirm { yes: false }),
            Err(AnswerError::WrongKind("input"))
        );
    }

    #[test]
    fn ask_submits_every_question_in_dialog_order() {
        let v = value_for(
            &ask(),
            &UiAnswer::Ask {
                answers: vec![
                    answer("q2", &[0, 1], Some("mine")),
                    answer("q1", &[1], Some("  ")),
                ],
            },
        );
        assert_eq!(
            v,
            Ok(json!({
                "kind": "submit",
                "results": [
                    {"id": "q1", "question": "q1?", "options": ["x", "y"], "multi": false,
                     "selectedOptions": ["y"]},
                    {"id": "q2", "question": "q2?", "options": ["x", "y"], "multi": true,
                     "selectedOptions": ["x", "y"], "customInput": "mine"},
                ],
            }))
        );
        // An unanswered question is submitted with nothing selected.
        let v = value_for(
            &ask(),
            &UiAnswer::Ask {
                answers: Vec::new(),
            },
        )
        .expect("value");
        assert_eq!(v["results"][0]["selectedOptions"], json!([]));
    }

    #[test]
    fn ask_refuses_answers_that_do_not_fit() {
        let ask_with = |answers| value_for(&ask(), &UiAnswer::Ask { answers });
        assert_eq!(
            ask_with(vec![answer("q9", &[0], None)]),
            Err(AnswerError::NoSuchQuestion("q9".into()))
        );
        assert_eq!(
            ask_with(vec![answer("q1", &[0], None), answer("q1", &[1], None)]),
            Err(AnswerError::Duplicate("q1".into()))
        );
        assert_eq!(
            ask_with(vec![answer("q1", &[0, 1], None)]),
            Err(AnswerError::SingleChoice("q1".into()))
        );
        assert_eq!(
            ask_with(vec![answer("q2", &[5], None)]),
            Err(AnswerError::NoSuchOption(5))
        );
    }

    #[test]
    fn approve_answers_with_the_decision() {
        let decide = |ui: &PendingUi, decision| value_for(ui, &UiAnswer::Approve { decision });
        assert_eq!(
            decide(&approve(false), ApproveDecision::Once),
            Ok(json!("once"))
        );
        assert_eq!(
            decide(&approve(false), ApproveDecision::Deny),
            Ok(json!("deny"))
        );
        assert_eq!(
            decide(&approve(true), ApproveDecision::Session),
            Ok(json!("session"))
        );
        assert_eq!(
            decide(&approve(false), ApproveDecision::Session),
            Err(AnswerError::NoSessionGrant)
        );
        assert_eq!(
            decide(
                &approve(false),
                ApproveDecision::Grant {
                    index: 0,
                    always: true
                }
            ),
            Ok(json!({"grant": "rm:*", "always": true}))
        );
        assert_eq!(
            decide(
                &approve(false),
                ApproveDecision::Grant {
                    index: 3,
                    always: false
                }
            ),
            Err(AnswerError::NoSuchGrant(3))
        );
        // Without its approval details the dialog cannot be answered as one.
        assert_eq!(
            decide(&ui(PendingUiKind::Approve), ApproveDecision::Once),
            Err(AnswerError::WrongKind("approve"))
        );
    }

    #[test]
    fn a_form_answers_with_one_entry_per_field_in_order() {
        let v = value_for(
            &form(),
            &UiAnswer::Form {
                fields: vec![picked(&[1], None), picked(&[0, 1], None), typed("3")],
                cards: Vec::new(),
            },
        );
        assert_eq!(
            v,
            Ok(json!({"fields": [
                {"checked": [1], "other": null},
                {"checked": [0, 1], "other": null},
                {"text": "3"},
            ], "cards": []}))
        );
        // Nothing checked plus an own answer; omp's `fieldError` judges `required` and bounds.
        let v = value_for(
            &form(),
            &UiAnswer::Form {
                fields: vec![picked(&[], Some("teal")), picked(&[], None), typed("99")],
                cards: Vec::new(),
            },
        );
        assert_eq!(
            v,
            Ok(json!({"fields": [
                {"checked": [], "other": "teal"},
                {"checked": [], "other": null},
                {"text": "99"},
            ], "cards": []}))
        );
    }

    #[test]
    fn rich_form_validates_notes_even_when_the_option_is_not_selected() {
        let mut ui = form();
        ui.extension = Some(UiExtension::RichForm);
        let answer = |option| UiAnswer::RichForm {
            fields: vec![picked(&[0], None), picked(&[], None), typed("3")],
            cards: vec![],
            notes: vec![FormNote {
                field: 0,
                option,
                text: "No for now".into(),
            }],
            images: vec![],
        };
        assert_eq!(
            value_for(&ui, &answer(1)).unwrap()["notes"][0],
            json!({"field": 0, "option": 1, "text": "No for now"})
        );
        assert_eq!(
            value_for(&ui, &answer(99)),
            Err(AnswerError::NoSuchOption(99))
        );
        ui.extension = None;
        assert_eq!(
            value_for(&ui, &answer(1)),
            Err(AnswerError::WrongKind("form"))
        );
    }

    #[test]
    fn live_search_and_plan_reject_answers_for_a_different_revision() {
        let mut ui = select(false);
        ui.extension = Some(UiExtension::Search {
            query: "pending".into(),
            placeholder: "".into(),
            revision: 3,
            loading: false,
            more: true,
            error: None,
        });
        assert_eq!(
            value_for(
                &ui,
                &UiAnswer::SearchChoice {
                    revision: 2,
                    index: 0
                }
            ),
            Err(AnswerError::WrongKind("select"))
        );
        assert_eq!(
            value_for(
                &ui,
                &UiAnswer::SearchChoice {
                    revision: 3,
                    index: 1
                }
            ),
            Ok(json!({"revision": 3, "index": 1}))
        );
        assert_eq!(
            value_for(&ui, &UiAnswer::Choice { index: 1 }),
            Err(AnswerError::WrongKind("select"))
        );

        ui.extension = Some(UiExtension::Plan {
            revision: 4,
            refine: Some(1),
        });
        let answer = |revision, feedback| UiAnswer::Plan {
            revision,
            index: 1,
            feedback,
        };
        assert_eq!(
            value_for(&ui, &answer(4, None)),
            Err(AnswerError::WrongKind("select"))
        );
        assert_eq!(
            value_for(&ui, &answer(3, Some("Review the risks".into()))),
            Err(AnswerError::WrongKind("select"))
        );
        assert_eq!(
            value_for(&ui, &answer(4, Some("Review the risks".into()))),
            Ok(json!({"revision": 4, "index": 1, "feedback": "Review the risks"}))
        );
    }

    /// A `<booldeck>` form: two cards, no fields.
    fn deck(declinable: bool) -> PendingUi {
        let card = |name: &str| deck_core::ctl::UiFormCard {
            name: name.to_owned(),
            question: format!("{name}?"),
            blocks: Vec::new(),
            yes: "Fix".to_owned(),
            no: "Ignore".to_owned(),
        };
        PendingUi {
            form: Some(UiForm {
                sections: Vec::new(),
                fields: Vec::new(),
                cards: vec![card("a"), card("b")],
            }),
            declinable,
            ..ui(PendingUiKind::Form)
        }
    }

    #[test]
    fn a_deck_answers_one_verdict_per_card_and_skips_with_none() {
        let answer = |cards: Vec<Option<bool>>| {
            value_for(
                &deck(false),
                &UiAnswer::Form {
                    fields: Vec::new(),
                    cards,
                },
            )
        };
        assert_eq!(
            answer(vec![Some(true), None]),
            Ok(json!({"fields": [], "cards": [true, null]}))
        );
        assert_eq!(answer(vec![Some(false)]), Err(AnswerError::CardCount(2)));
        assert_eq!(
            answer(vec![None, None, Some(true)]),
            Err(AnswerError::CardCount(2))
        );
        // Card answers never fit a form without cards.
        assert_eq!(
            value_for(
                &form(),
                &UiAnswer::Form {
                    fields: vec![picked(&[0], None), picked(&[], None), typed("1")],
                    cards: vec![Some(true)],
                },
            ),
            Err(AnswerError::CardCount(0))
        );
    }

    #[test]
    fn only_a_declinable_form_can_be_declined() {
        assert_eq!(
            value_for(&deck(true), &UiAnswer::Decline),
            Ok(json!("decline"))
        );
        assert_eq!(
            value_for(&deck(false), &UiAnswer::Decline),
            Err(AnswerError::NotDeclinable)
        );
        assert_eq!(
            value_for(&ui(PendingUiKind::Confirm), &UiAnswer::Decline),
            Err(AnswerError::WrongKind("confirm"))
        );
        // A cancel stays a cancel; the extension hands omp its "cancel".
        assert_eq!(value_for(&deck(true), &UiAnswer::Cancel), Ok(Value::Null));
    }

    #[test]
    fn a_form_refuses_answers_that_do_not_fit() {
        let answer = |fields| {
            value_for(
                &form(),
                &UiAnswer::Form {
                    fields,
                    cards: Vec::new(),
                },
            )
        };
        let ok = || vec![picked(&[0], None), picked(&[], None), typed("1")];
        let with = |i: usize, a: FormAnswer| {
            let mut fields = ok();
            fields[i] = a;
            fields
        };
        assert!(answer(ok()).is_ok());
        assert_eq!(answer(ok()[..2].to_vec()), Err(AnswerError::FieldCount(3)));
        let mut long = ok();
        long.push(typed("x"));
        assert_eq!(answer(long), Err(AnswerError::FieldCount(3)));
        assert_eq!(
            answer(with(0, typed("red"))),
            Err(AnswerError::FieldKind(0))
        );
        assert_eq!(
            answer(with(2, picked(&[0], None))),
            Err(AnswerError::FieldKind(2))
        );
        assert_eq!(
            answer(with(1, picked(&[3], None))),
            Err(AnswerError::NoSuchOption(3))
        );
        assert_eq!(
            answer(with(1, picked(&[0, 0], None))),
            Err(AnswerError::DuplicateOption(0))
        );
        assert_eq!(
            answer(with(1, picked(&[2], None))),
            Err(AnswerError::DisabledOption(2))
        );
        assert_eq!(
            answer(with(0, picked(&[0, 1], None))),
            Err(AnswerError::SingleChoice("color".into()))
        );
        // Several are fine in a checkbox group.
        assert!(answer(with(1, picked(&[0, 1], None))).is_ok());
        assert_eq!(
            answer(with(1, picked(&[], Some("own")))),
            Err(AnswerError::NoOther("extras".into()))
        );
        // A form answer fits only a form, and a form only a form answer (or cancel).
        assert_eq!(
            value_for(
                &ask(),
                &UiAnswer::Form {
                    fields: ok(),
                    cards: Vec::new()
                }
            ),
            Err(AnswerError::WrongKind("ask"))
        );
        assert_eq!(
            value_for(&form(), &UiAnswer::Text { text: "x".into() }),
            Err(AnswerError::WrongKind("form"))
        );
        // Without its parsed form the dialog cannot be answered as one.
        assert_eq!(
            value_for(
                &ui(PendingUiKind::Form),
                &UiAnswer::Form {
                    fields: Vec::new(),
                    cards: Vec::new()
                }
            ),
            Err(AnswerError::WrongKind("form"))
        );
    }
}
