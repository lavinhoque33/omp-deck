//! What a push about a waiting dialog says, and which answers it carries as buttons.
//!
//! The user decides from the notification alone, so an answer that lets something happen is
//! offered only when the notification shows all of what it is about: a long or multi-screen
//! command, or one with characters that do not print, can be denied there but not allowed. A
//! session-wide or permanent grant is never offered.

use deck_core::ctl::{PendingUi, PendingUiKind, UiExtension, UiForm, UiFormField, UiOption};

use crate::ui_answer::{ApproveDecision, AskAnswer, FormAnswer, UiAnswer};

/// Characters and lines of a dialog's text in a notification.
const DETAIL_CHARS: usize = 400;
const DETAIL_LINES: usize = 8;
/// The longest answer that fits a notification button.
const LABEL_CHARS: usize = 24;
/// Android shows this many buttons.
const MAX_ANSWERS: usize = 3;
/// How omp ends an argument it shortened (`tools/approval.ts` `truncateForPrompt`).
const OMP_ELIDED: &str = "ch elided…]";

/// A waiting dialog as a notification states it.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    /// Follows the session's name: `wants to run`, `asks`.
    pub lead: String,
    pub detail: String,
    /// Empty: it can only be answered in the app.
    pub answers: Vec<Choice>,
}

/// One button.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub label: String,
    pub answer: UiAnswer,
    /// It lets something happen on the computer: the phone asks for an unlock first.
    pub unlock: bool,
}

impl Question {
    /// The notification's body, naming the session when `title` is given.
    pub fn body(&self, title: Option<&str>) -> String {
        let who = title
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map_or("A session", |t| super::cut(t, super::TITLE_CHARS));
        if self.detail.is_empty() {
            format!("{who} {}", self.lead)
        } else {
            format!("{who} {}:\n{}", self.lead, self.detail)
        }
    }
}

/// `text` as a notification shows it, and whether that is all of it.
fn shown(text: &str) -> (String, bool) {
    let mut out = String::new();
    let mut whole = !text.contains(OMP_ELIDED);
    let (mut chars, mut lines) = (0, 1);
    let mut rest = text.trim().chars().peekable();
    while let Some(c) = rest.next() {
        if chars == DETAIL_CHARS || c == '\n' && lines == DETAIL_LINES {
            whole = false;
            out.push('…');
            break;
        }
        match c {
            '\r' if rest.peek() == Some(&'\n') => continue,
            '\n' => {
                lines += 1;
                out.push('\n');
            }
            '\t' => out.push(' '),
            c if c.is_control() || unprinted(c) => {
                whole = false;
                continue;
            }
            c => out.push(c),
        }
        chars += 1;
    }
    (out, whole)
}

/// Formatting characters that hide or reorder text without showing themselves.
fn unprinted(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{e0000}'..='\u{e007f}'
    )
}

fn choice(label: &str, answer: UiAnswer, unlock: bool) -> Choice {
    Choice {
        label: label.to_owned(),
        answer,
        unlock,
    }
}

/// The options as buttons, when all of them fit; `answer` answers with one.
fn buttons<'a>(
    labels: impl ExactSizeIterator<Item = &'a str>,
    answer: impl Fn(u32) -> UiAnswer,
) -> Vec<Choice> {
    if labels.len() == 0 || labels.len() > MAX_ANSWERS {
        return Vec::new();
    }
    let mut out: Vec<Choice> = Vec::with_capacity(labels.len());
    for (label, index) in labels.zip(0..) {
        let (text, whole) = shown(label);
        let fits = whole
            && !text.is_empty()
            && !text.contains('\n')
            && text.chars().count() <= LABEL_CHARS
            && out.iter().all(|c| c.label != text);
        if !fits {
            return Vec::new();
        }
        out.push(choice(&text, answer(index), true));
    }
    out
}

fn labels(options: &[UiOption]) -> impl ExactSizeIterator<Item = &str> {
    options.iter().map(|o| o.label.as_str())
}

fn asks(detail: &str, answers: Vec<Choice>) -> Question {
    let (detail, _) = shown(detail);
    Question {
        lead: "asks".to_owned(),
        detail,
        answers,
    }
}

/// What to say about `ui`. `None`: omp opened it in its own terminal by itself, or it needs the
/// app (a plan review, a search).
pub fn of(ui: &PendingUi) -> Option<Question> {
    if ui.internal
        || matches!(
            ui.extension,
            Some(UiExtension::Plan { .. } | UiExtension::Search { .. })
        )
    {
        return None;
    }
    Some(match ui.kind {
        PendingUiKind::Approve => approval(ui)?,
        PendingUiKind::Confirm => {
            let text = match &ui.message {
                Some(m) if !m.trim().is_empty() => format!("{}\n{m}", ui.title),
                _ => ui.title.clone(),
            };
            let (detail, whole) = shown(&text);
            let mut answers = vec![choice("No", UiAnswer::Confirm { yes: false }, false)];
            if whole {
                answers.insert(0, choice("Yes", UiAnswer::Confirm { yes: true }, true));
            }
            Question {
                lead: "asks".to_owned(),
                detail,
                answers,
            }
        }
        PendingUiKind::Select if !ui.multi => asks(
            &ui.title,
            buttons(labels(&ui.options), |index| UiAnswer::Choice { index }),
        ),
        PendingUiKind::Ask => match &ui.questions[..] {
            [q] if !q.multi => asks(
                &q.question,
                buttons(labels(&q.options), |index| UiAnswer::Ask {
                    answers: vec![AskAnswer {
                        id: q.id.clone(),
                        selected: vec![index],
                        custom: None,
                    }],
                }),
            ),
            [q, ..] => asks(&q.question, Vec::new()),
            [] => return None,
        },
        PendingUiKind::Form => form(ui.form.as_ref()?),
        PendingUiKind::Select | PendingUiKind::Input | PendingUiKind::Editor => {
            asks(&ui.title, Vec::new())
        }
    })
}

fn approval(ui: &PendingUi) -> Option<Question> {
    let approve = ui.approve.as_ref()?;
    // `Allow tool: <name>`, an optional `Reason: …`, then what the call would do.
    let (tool, rest) = match approve.full.strip_prefix("Allow tool: ") {
        Some(full) => full.split_once('\n').unwrap_or((full, "")),
        None => ("", approve.full.as_str()),
    };
    let (lead, text) = match &approve.command {
        Some(command) => {
            let reason = rest.lines().next().filter(|l| l.starts_with("Reason: "));
            let text = reason.map_or_else(|| command.clone(), |r| format!("{command}\n{r}"));
            ("wants to run".to_owned(), text)
        }
        None if tool.is_empty() => ("asks for approval".to_owned(), rest.to_owned()),
        None => (format!("wants to use {}", shown(tool).0), rest.to_owned()),
    };
    let (detail, whole) = shown(&text);
    let mut answers = vec![choice(
        "Deny",
        UiAnswer::Approve {
            decision: ApproveDecision::Deny,
        },
        false,
    )];
    if whole {
        answers.insert(
            0,
            choice(
                "Allow",
                UiAnswer::Approve {
                    decision: ApproveDecision::Once,
                },
                true,
            ),
        );
    }
    Some(Question {
        lead,
        detail,
        answers,
    })
}

/// A form of one choice, or of one yes/no card, can be answered; any other is only announced.
fn form(form: &UiForm) -> Question {
    match (&form.fields[..], &form.cards[..]) {
        (
            [
                UiFormField::Choice {
                    question,
                    multi: false,
                    options,
                    ..
                },
            ],
            [],
        ) => {
            let texts: Vec<String> = options
                .iter()
                .map(|o| o.label.iter().map(|s| s.text.as_str()).collect())
                .collect();
            let answers = if options.iter().any(|o| o.disabled) {
                Vec::new()
            } else {
                buttons(texts.iter().map(String::as_str), |index| UiAnswer::Form {
                    fields: vec![FormAnswer::Choice {
                        checked: vec![index],
                        other: None,
                    }],
                    cards: Vec::new(),
                })
            };
            asks(question, answers)
        }
        ([], [card]) => asks(
            &card.question,
            buttons([card.yes.as_str(), card.no.as_str()].into_iter(), |index| {
                UiAnswer::Form {
                    fields: Vec::new(),
                    cards: vec![Some(index == 0)],
                }
            }),
        ),
        (
            [
                UiFormField::Choice { question, .. } | UiFormField::Text { question, .. },
                ..,
            ],
            _,
        ) => asks(question, Vec::new()),
        ([], [card, ..]) => asks(&card.question, Vec::new()),
        ([], []) => asks("", Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::ui_answer::value_for;

    fn ui(value: serde_json::Value) -> PendingUi {
        serde_json::from_value(value).unwrap()
    }

    fn approve(value: serde_json::Value) -> Question {
        of(&ui(json!({"id": 1, "kind": "approve", "approve": value}))).unwrap()
    }

    fn offered(q: &Question) -> Vec<(&str, bool)> {
        q.answers
            .iter()
            .map(|c| (c.label.as_str(), c.unlock))
            .collect()
    }

    #[test]
    fn a_command_that_is_shown_whole_can_be_allowed_and_never_for_good() {
        let q = approve(json!({
            "full": "Allow tool: bash\nReason: compound command\nCommand: cargo test",
            "command": "cargo test && \\\n  cargo clippy",
            "session": "Approve cargo for this session",
            "grants": [{"scope": "folder", "label": "Directory", "alwaysLabel": "Always"}],
        }));
        assert_eq!(
            q.body(Some("fix bug")),
            "fix bug wants to run:\ncargo test && \\\n  cargo clippy\nReason: compound command"
        );
        assert_eq!(offered(&q), [("Allow", true), ("Deny", false)]);
        assert_eq!(q.body(None).lines().next(), Some("A session wants to run:"));
    }

    #[test]
    fn what_the_notification_cannot_show_can_only_be_denied() {
        let hidden = [
            // Its end would be cut off.
            format!("echo {}; rm -rf ~", "a".repeat(DETAIL_CHARS)),
            format!("echo{}rm -rf ~", "\n".repeat(DETAIL_LINES)),
            // It would not read as what runs.
            "echo ok \u{202e}# ~ fr- mr".to_owned(),
            "echo ok\rrm -rf ~".to_owned(),
            "echo \u{1b}[8mrm -rf ~".to_owned(),
            // omp shortened it already.
            "echo a[…900ch elided…]".to_owned(),
        ];
        for command in hidden {
            let q = approve(json!({"full": "", "command": command}));
            assert_eq!(offered(&q), [("Deny", false)], "{command:?}");
        }
        let q = approve(json!({"full": "Allow tool: write\nPath: a.rs\nContent:\nfn a() {}"}));
        assert_eq!(q.lead, "wants to use write");
        assert_eq!(q.detail, "Path: a.rs\nContent:\nfn a() {}");
        assert_eq!(offered(&q), [("Allow", true), ("Deny", false)]);
    }

    #[test]
    fn every_offered_answer_answers_its_dialog() {
        let dialogs = [
            json!({"id": 1, "kind": "approve", "approve": {"full": "Allow tool: write"}}),
            json!({"id": 1, "kind": "confirm", "title": "Continue?", "message": "It takes long"}),
            json!({"id": 1, "kind": "select", "title": "Which?", "options": [{"label": "A"}, {"label": "B"}]}),
            json!({"id": 1, "kind": "ask", "questions": [
                {"id": "q", "question": "Which?", "options": [{"label": "A"}, {"label": "B"}]}]}),
            json!({"id": 1, "kind": "form", "form": {"fields": [
                {"kind": "choice", "question": "Which?", "options": [
                    {"label": [{"text": "A"}]}, {"label": [{"text": "B"}]}]}]}}),
            json!({"id": 1, "kind": "form", "form": {"cards": [
                {"question": "Keep it?", "yes": "Keep", "no": "Drop"}]}}),
        ];
        for dialog in dialogs {
            let ui = ui(dialog);
            let q = of(&ui).unwrap();
            assert_eq!(q.answers.len(), 2, "{ui:?}");
            for c in &q.answers {
                assert!(value_for(&ui, &c.answer).is_ok(), "{ui:?} {c:?}");
            }
        }
    }

    #[test]
    fn a_question_that_does_not_fit_buttons_is_only_asked() {
        let option = |label: &str| json!({"label": label});
        let select = |options: Vec<serde_json::Value>, multi: bool| {
            of(&ui(json!({"id": 1, "kind": "select", "title": "Which?",
                "options": options, "multi": multi})))
            .unwrap()
        };
        for q in [
            select(
                vec![option("a"), option("b"), option("c"), option("d")],
                false,
            ),
            select(
                vec![option("a"), option(&"b".repeat(LABEL_CHARS + 1))],
                false,
            ),
            select(vec![option("same"), option("same")], false),
            select(vec![option("a"), option("b")], true),
        ] {
            assert_eq!((q.detail.as_str(), q.answers.len()), ("Which?", 0));
        }
        for private in [
            json!({"id": 1, "kind": "confirm", "title": "t", "internal": true}),
            json!({"id": 1, "kind": "select", "title": "Plan",
                "extension": {"kind": "plan", "revision": 1, "refine": null}}),
        ] {
            assert_eq!(of(&ui(private)), None);
        }
    }
}
