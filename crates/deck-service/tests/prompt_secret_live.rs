//! A real omp in the chat view: a prompt sent as one native `send` event gets the check for
//! secrets that omp gives a paste, from the session's very first message on. The user is asked,
//! only a value called "not a secret" reaches the model as written, and a question nobody answers
//! sends nothing.

mod support;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::Duration;

use deck_core::config::SessionView;
use deck_core::ctl::PendingUi;
use deck_service::controller::{Command, Delivery, Rejected, SessionTarget};
use deck_service::gateway::client::{GatewayClient, Link, Pending};
use deck_service::gateway::protocol::{
    Answer, Done, GatewayError, LaunchSpec, Mutation, Outcome, Query, SessionRole, Topic,
    TopicValue,
};
use deck_service::inject::ComposeMode;
use deck_service::ui_answer::UiAnswer;
use support::device::{OMP_CONFIG, STEP, Sandbox, run, wait_for};
use support::fake_model::{self as fm, FakeModel, Reply};

const TURN: Duration = Duration::from_secs(90);

type Sent = Pending<Result<Outcome, GatewayError>>;

/// Shaped like a GitHub token, and assembled here so that no scanner takes this file for a leak.
fn token(tail: &str) -> String {
    format!("ghp_{}{tail}", "x7Kq2LmZ9vRt4WcB8nYs3HdJ6fGp1Aa")
}

struct Chat<'a> {
    gui: &'a GatewayClient,
    target: SessionTarget,
    answered: RefCell<Vec<u64>>,
}

impl Chat<'_> {
    fn idle(&self) {
        wait_for("an idle session with live control", TURN, || {
            let Ok(Answer::Topic(value)) = self
                .gui
                .query(Query::Topic(Topic::Controllers))
                .wait(STEP)?
            else {
                return None;
            };
            let TopicValue::Controllers(controllers) = *value else {
                return None;
            };
            controllers
                .iter()
                .any(|c| {
                    c.target == self.target && c.live_control && !c.busy && !c.activity.is_busy()
                })
                .then_some(())
        });
    }

    /// Sends `text` and returns the wait for its outcome.
    fn send(&self, text: &str) -> Sent {
        wait_for("an accepted message", TURN, || {
            self.idle();
            let sent = self.gui.mutate(Mutation::Submit {
                target: self.target.clone(),
                command: Command::Compose {
                    attachments: Vec::new(),
                    text: text.to_owned(),
                    mode: ComposeMode::Send,
                },
            });
            match sent.accepted.wait(STEP)? {
                Ok(_) => Some(sent.outcome),
                // The turn of the message before this one was not reported yet.
                Err(GatewayError::Rejected(Rejected::Busy)) => None,
                Err(e) => panic!("not accepted: {e:?}"),
            }
        })
    }

    /// A question not answered yet (the last snapshot can still show the previous one).
    fn question(&self) -> Option<PendingUi> {
        let live = Topic::Live(self.target.key.clone());
        let Ok(Answer::Topic(value)) = self.gui.query(Query::Topic(live)).wait(STEP)? else {
            return None;
        };
        let TopicValue::Live { snapshot, .. } = *value else {
            return None;
        };
        let answered = self.answered.borrow();
        let mut asked = snapshot?.pending_ui.into_iter();
        asked.find(|ui| !answered.contains(&ui.id))
    }

    /// Answers the question about the message `sent` with its option `index` (`None` dismisses it).
    fn answer(&self, sent: Sent, index: Option<u32>) -> Outcome {
        let ui = wait_for("the secret question", TURN, || self.question());
        assert!(
            ui.title.starts_with("Secret detected") && !ui.title.contains("ghp_"),
            "{ui:?}"
        );
        self.answered.borrow_mut().push(ui.id);
        let done = run(
            self.gui,
            Mutation::AnswerUi {
                target: self.target.clone(),
                request: ui.id,
                answer: match index {
                    Some(index) => UiAnswer::Choice { index },
                    None => UiAnswer::Cancel,
                },
            },
        );
        assert!(matches!(done, Ok(Done::Answered(true))), "{done:?}");
        self.outcome(sent)
    }

    fn outcome(&self, sent: Sent) -> Outcome {
        sent.wait(TURN)
            .expect("an outcome in time")
            .expect("an outcome")
    }
}

fn delivered(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Done(done)
        if matches!(&**done, Done::Submitted(r) if r.delivery == Delivery::Delivered))
}

fn files_with(dir: &Path, text: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            found.extend(files_with(&path, text));
        } else if std::fs::read(&path)
            .is_ok_and(|bytes| bytes.windows(text.len()).any(|w| w == text.as_bytes()))
        {
            found.push(path);
        }
    }
    found
}

#[test]
fn a_secret_in_a_prompt_is_asked_about_and_kept_from_the_model() {
    let Some(_omp) = support::test_omp_override() else {
        eprintln!("skipped: OMPDECK_TEST_OMP is not set");
        return;
    };
    support::build_host();
    let config = format!("{OMP_CONFIG}modelRoles:\n  default: {}\n", fm::MODEL);
    let sb = Sandbox::new("psecret", &config);
    sb.report_failures();
    let model = FakeModel::start(|req| {
        Reply::text(if fm::has_tools(req) {
            "ok"
        } else {
            "Fake title"
        })
    });
    std::fs::write(sb.agent().join("models.yml"), model.models_yml()).expect("models.yml");
    let gui = sb.client();
    wait_for("the gateway link", STEP, || {
        matches!(gui.link(), Link::Up(_)).then_some(())
    });
    let launched = run(
        &gui,
        Mutation::Launch(LaunchSpec {
            agent_child: false,
            mux_name: Some("omp-prompt-secret".into()),
            cwd: sb.proj(),
            session_path: None,
            label: "Prompt secret".into(),
            argv: vec!["omp".into()],
            role: SessionRole::Session,
            copy_of: None,
            view: SessionView::Chat,
        }),
    );
    let Ok(Done::Session(target, SessionView::Chat)) = launched else {
        panic!("launch: {launched:?}")
    };
    let chat = Chat {
        gui: &gui,
        target,
        answered: RefCell::default(),
    };
    chat.idle();
    gui.subscribe(Topic::Live(chat.target.key.clone()));

    // The first message of a session without a file yet; dismissed, nothing goes out.
    let secret = token("bC3dE");
    let sent = chat.send(&format!("first use {secret} here"));
    let outcome = chat.answer(sent, None);
    assert!(
        matches!(&outcome, Outcome::Failed(e) if e.contains("Nothing was sent")),
        "{outcome:?}"
    );
    assert_eq!(model.count(), 0, "nothing reached the model");

    // Protected: the message goes out with a placeholder.
    let sent = chat.send(&format!("second use {secret} here"));
    let outcome = chat.answer(sent, Some(0));
    assert!(delivered(&outcome), "{outcome:?}");
    let prompt = |start: &str| {
        let request = wait_for("the message at the model", TURN, || {
            model.find(0, |r| {
                fm::has_tools(r) && fm::last_user_text(r).contains(start)
            })
        });
        fm::last_user_text(&request)
    };
    let text = prompt("second use");
    assert!(!text.contains(&secret), "{text}");

    // A value omp already keeps, and a text without one: no question.
    for start in ["third use", "fourth word"] {
        let value = if start == "third use" {
            &secret
        } else {
            "plain"
        };
        let sent = chat.send(&format!("{start} {value} here"));
        let outcome = chat.outcome(sent);
        assert!(delivered(&outcome), "{outcome:?}");
        assert!(prompt(start).ends_with(" here"));
    }

    // Called harmless: sent as written.
    let harmless = token("fG4hJ");
    let sent = chat.send(&format!("fifth use {harmless} here"));
    let outcome = chat.answer(sent, Some(1));
    assert!(delivered(&outcome), "{outcome:?}");
    assert!(prompt("fifth use").contains(&harmless));

    chat.idle();
    assert!(
        model.find(0, |r| r.to_string().contains(&secret)).is_none(),
        "the protected value reached the model"
    );
    let leaks = files_with(&sb.agent(), &secret);
    assert!(leaks.is_empty(), "the protected value is in {leaks:?}");
    run(&gui, Mutation::Kill(chat.target)).expect("stop the session");
}
