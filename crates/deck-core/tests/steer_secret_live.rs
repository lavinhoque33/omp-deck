//! A real omp (`OMPDECK_TEST_OMP`, else skipped): text OmpDeck hands a running agent past omp's
//! composer (a steer, a subagent's chat) gets the composer's secret check. The user is asked, and
//! only a value called "not a secret" reaches the model or the session files as written. A question
//! nobody answers sends nothing.

mod support;

use deck_core::ctl::{CtlCommand, CtlReply, PendingUi};
use serde_json::{Value, json};
use support::fake_model::{self as fm, Gate, Reply};
use support::{Live, TURN, wait_for};

/// Shaped like a GitHub token, and assembled here so that no scanner takes this file for a leak.
fn token(tail: &str) -> String {
    format!("ghp_{}{tail}", "x7Kq2LmZ9vRt4WcB8nYs3HdJ6fGp1Aa")
}

/// Sends `cmd` and answers the question it raises with `answer` (`null` dismisses it).
fn send_and_answer(live: &Live, cmd: CtlCommand, answer: Value) -> (PendingUi, CtlReply) {
    let rid = live.client().send(cmd);
    let (ui, pid) = wait_for("the secret question", TURN, || {
        let snapshot = live.client().latest()?;
        Some((snapshot.pending_ui.first()?.clone(), snapshot.pid))
    });
    live.client().send(CtlCommand::AnswerUi {
        id: ui.id,
        value: answer,
        root: live.session_file(),
        pid: Some(pid),
    });
    let reply = wait_for("the message's outcome", TURN, || {
        let mut replies = live.client().take_replies().into_iter();
        replies.find(|(r, _)| *r == rid).map(|(_, reply)| reply)
    });
    wait_for("the question to close", TURN, || {
        live.client().latest()?.pending_ui.is_empty().then_some(())
    });
    (ui, reply)
}

#[test]
fn a_secret_in_a_steer_or_a_subagent_message_is_asked_about_and_kept_from_the_model() {
    let gate = Gate::default();
    let hold = gate.clone();
    let Some(live) = Live::start(
        "secret",
        move |r| {
            if fm::is_subagent(r) {
                return Reply::text("done").hold_at_start(&hold);
            }
            if !fm::has_tools(r) || fm::messages(r).iter().any(|m| fm::role(m) == "tool") {
                return Reply::text("finished");
            }
            Reply::tool_call(
                "task",
                &json!({
                    "name": "Solo",
                    "agent": "solo",
                    "task": "Reply done.",
                    "solutionSpace": "one fix: reply, nothing to research",
                }),
            )
        },
        |live| {
            let config = live.agent.join("config.yml");
            let text = std::fs::read_to_string(&config).unwrap();
            std::fs::write(&config, text + "steeringTarget: aside\n").unwrap();
            std::fs::create_dir_all(live.agent.join("agents")).unwrap();
            // Blocking: the main turn stays busy for as long as the subagent does.
            std::fs::write(
                live.agent.join("agents/solo.md"),
                "---\nname: solo\ndescription: Fixture\nblocking: true\n---\nReply done.\n",
            )
            .unwrap();
        },
        |_| None,
    ) else {
        eprintln!("skipped: OMPDECK_TEST_OMP is not set");
        return;
    };
    let steer = |text: String| CtlCommand::Steer {
        root: live.session_file(),
        text,
        attachments: Vec::new(),
    };
    let (steered, chatted, harmless) = (token("Q1w2e"), token("R3t4y"), token("U5i6o"));

    live.send("start the subagent");
    let child = wait_for("the running subagent", TURN, || {
        let snapshot = live.client().latest()?;
        let child = snapshot.agents.iter().find(|a| a.live)?;
        (gate.arrivals() > 0).then(|| child.id.clone())
    });

    let first = || steer(format!("steer-one {steered}"));
    let (_, dismissed) = send_and_answer(&live, first(), Value::Null);
    assert!(!dismissed.ok, "{dismissed:?}");
    let (ui, reply) = send_and_answer(&live, first(), json!("Protect"));
    assert!(reply.ok, "{reply:?}");
    assert!(ui.internal, "never forwarded to a parent agent: {ui:?}");
    assert!(!format!("{ui:?}").contains("x7Kq2"), "{ui:?}");
    // The session knows the value now, so nobody is asked again.
    let again = live.ctl(steer(format!("steer-two {steered}")), TURN);
    assert!(again.ok, "{again:?}");
    let chat = CtlCommand::Chat {
        root: live.session_file(),
        id: child,
        text: format!("chat-one {chatted}"),
    };
    let (_, reply) = send_and_answer(&live, chat, json!("Protect"));
    assert!(reply.ok, "{reply:?}");
    let third = steer(format!("steer-three {harmless}"));
    let (_, reply) = send_and_answer(&live, third, json!("Not a secret"));
    assert!(reply.ok, "{reply:?}");

    gate.open();
    let texts = |r: &Value| fm::messages(r).iter().map(fm::text).collect::<String>();
    wait_for("the steers' request", TURN, || {
        live.model.find(0, |r| {
            let text = texts(r);
            ["steer-one ", "steer-two ", &harmless]
                .iter()
                .all(|part| text.contains(part))
        })
    });
    wait_for("the subagent's request", TURN, || {
        live.model.find(0, |r| texts(r).contains("chat-one "))
    });
    wait_for("the end of the turn", TURN, || {
        live.main_idle().then_some(())
    });

    let sent = |r: &Value| texts(r).matches("steer-one ").count();
    let most = live.model.since(0).iter().map(sent).max();
    assert_eq!(most, Some(1), "the dismissed steer was sent as well");
    for request in live.model.since(0) {
        let request = request.to_string();
        assert!(!request.contains(&steered), "{request}");
        assert!(!request.contains(&chatted), "{request}");
    }
    let main = live.session_file();
    let mut files = vec![main.clone()];
    let nested = std::fs::read_dir(main.with_extension("")).expect("the subagent's directory");
    files.extend(nested.map(|e| e.unwrap().path()).filter(|p| p.is_file()));
    assert!(files.len() > 1, "{files:?}");
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        assert!(!text.contains(&steered), "{}", file.display());
        assert!(!text.contains(&chatted), "{}", file.display());
    }
}
