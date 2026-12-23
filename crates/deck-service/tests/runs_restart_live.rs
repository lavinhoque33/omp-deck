//! A real omp with live control: the GitHub runs of its branch reach the client, and a session
//! that asked for it gets one message when they end. "Restart when idle" resumes the same
//! conversation in place, and refuses while the session waits for runs, works or holds a draft.
#![cfg(unix)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command as Process;
use std::time::Duration;

use deck_core::ci::RunState;
use deck_core::config::SessionView;
use deck_service::controller::{Command, Delivery, SessionTarget};
use deck_service::gateway::client::{GatewayClient, Link};
use deck_service::gateway::protocol::{
    CiState, ControllerInfo, Done, GatewayError, LaunchSpec, Mutation, Outcome, SessionRole,
};
use deck_service::inject::ComposeMode;
use deck_service::notifications::inbox::Kind;
use support::device::{OMP_CONFIG, STEP, Sandbox, run, wait_for};
use support::fake_model::{self as fm, FakeModel, Gate, Reply};

const TURN: Duration = Duration::from_secs(90);

fn git(dir: &Path, args: &[&str]) {
    let done = Process::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git");
    assert!(done.status.success(), "{args:?}: {done:?}");
}

fn runs_json(status: &str, conclusion: &str) -> String {
    let started = Process::new("date")
        .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
        .output()
        .expect("date");
    let now = String::from_utf8_lossy(&started.stdout).trim().to_owned();
    serde_json::json!([{
        "databaseId": 7,
        "workflowName": "CI",
        "status": status,
        "conclusion": conclusion,
        "url": "https://github.com/o/r/actions/runs/7",
        "startedAt": now,
        "updatedAt": now,
    }])
    .to_string()
}

struct Chat<'a> {
    gui: &'a GatewayClient,
    target: SessionTarget,
}

impl Chat<'_> {
    fn info(&self) -> Option<ControllerInfo> {
        let list = self.gui.state().controllers.get()?;
        list.iter().find(|c| c.target == self.target).cloned()
    }

    fn idle(&self) {
        wait_for("an idle session with live control", TURN, || {
            self.info()
                .filter(|c| c.live_control && !c.busy && !c.activity.is_busy())
        });
    }

    fn compose(&self, text: &str, mode: ComposeMode) {
        wait_for("an accepted message", TURN, || {
            let sent = self.gui.mutate(Mutation::Submit {
                target: self.target.clone(),
                command: Command::Compose {
                    attachments: Vec::new(),
                    text: text.to_owned(),
                    mode,
                },
            });
            sent.accepted.wait(STEP)?.ok()?;
            // A session that is still starting refuses it.
            match sent.outcome.wait(TURN)?.ok()? {
                Outcome::Done(done) => {
                    matches!(*done, Done::Submitted(r) if r.delivery == Delivery::Delivered)
                        .then_some(())
                }
                _ => None,
            }
        });
    }

    fn restart(&self) -> Result<SessionTarget, String> {
        let op = self.gui.mutate(Mutation::RestartIdle(self.target.clone()));
        op.accepted
            .wait(STEP)
            .expect("an answer")
            .expect("accepted");
        match op.outcome.wait(TURN).expect("an outcome in time") {
            Ok(Outcome::Done(done)) => match *done {
                Done::Session(target, SessionView::Chat) => Ok(target),
                other => panic!("{other:?}"),
            },
            Ok(Outcome::Failed(why)) | Err(GatewayError::Refused(why)) => Err(why),
            other => panic!("{other:?}"),
        }
    }

    /// [`Self::restart`] once omp itself reports the end of the turn, a moment after the tab does.
    fn restart_after_turn(&self) -> Result<SessionTarget, String> {
        wait_for("omp to report that it is idle", STEP, || {
            Some(self.restart())
                .filter(|r| r.as_ref().err().is_none_or(|why| why != "it is working"))
        })
    }

    fn runs(&self) -> Option<(CiState, usize)> {
        let state = self.gui.state().ci.get()?;
        let at = state
            .sessions
            .iter()
            .position(|s| s.key == self.target.key)?;
        Some(((*state).clone(), at))
    }
}

#[test]
fn runs_are_told_once_and_an_idle_restart_keeps_what_the_session_holds() {
    let Some(bin) = support::test_omp_override() else {
        eprintln!("skipped: OMPDECK_TEST_OMP is not set");
        return;
    };
    support::build_host();
    let config = format!("{OMP_CONFIG}modelRoles:\n  default: {}\n", fm::MODEL);
    let sb = Sandbox::new("runs", &config);
    sb.report_failures();

    // The first folder on PATH: `gh` answers from a file.
    let answers = sb.root.join("runs.json");
    let gh = bin.path().join("gh");
    std::fs::write(&gh, format!("#!/bin/sh\ncat '{}'\n", answers.display())).expect("gh");
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    std::fs::write(&answers, runs_json("in_progress", "")).expect("runs");
    let origin = sb.root.join("origin.git");
    git(&sb.root, &["init", "-q", "--bare", "origin.git"]);
    git(&sb.proj(), &["init", "-q", "-b", "main"]);
    git(&sb.proj(), &["commit", "-q", "--allow-empty", "-m", "one"]);
    git(
        &sb.proj(),
        &["remote", "add", "origin", &origin.to_string_lossy()],
    );
    git(&sb.proj(), &["push", "-q", "origin", "main"]);

    let hold = Gate::default();
    let gate = hold.clone();
    let model = FakeModel::start(move |req| {
        if !fm::has_tools(req) {
            return Reply::text("Fake title");
        }
        if fm::last_user_text(req).contains("work on it") {
            return Reply::text("done").hold_at_start(&gate);
        }
        Reply::text("ok")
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
            mux_name: Some("omp-runs".into()),
            cwd: sb.proj(),
            session_path: None,
            label: "Runs".into(),
            argv: vec!["omp".into()],
            role: SessionRole::Session,
            copy_of: None,
            view: SessionView::Chat,
        }),
    );
    let Ok(Done::Session(target, SessionView::Chat)) = launched else {
        panic!("launch: {launched:?}")
    };
    let mut chat = Chat { gui: &gui, target };
    chat.idle();
    // OmpDeck or omp says so, whoever looks first.
    let why = chat.restart_after_turn().expect_err("nothing saved yet");
    assert!(
        why.contains("not saved yet") || why.contains("no durable journal"),
        "{why}"
    );
    chat.compose("remember the word heron", ComposeMode::Send);
    chat.idle();

    // The runs of the pushed commit, and a request to be told about them.
    let state = wait_for("the running CI", TURN, || {
        let (state, at) = chat.runs()?;
        (state.sessions[at].can_tell && !state.repos[state.sessions[at].repo].runs.is_empty())
            .then_some(state)
    });
    assert_eq!(state.repos[0].state(), Some(RunState::Running));
    assert!(state.repos[0].pushed_here, "{state:?}");
    let tell = Mutation::CiTell {
        target: chat.target.clone(),
        on: true,
    };
    run(&gui, tell).expect("asked to be told");
    wait_for("the request to show", STEP, || {
        let (state, at) = chat.runs()?;
        state.sessions[at].tell.then_some(())
    });
    assert_eq!(
        chat.restart().expect_err("waiting for runs"),
        "it waits for GitHub runs"
    );

    std::fs::write(&answers, runs_json("completed", "failure")).expect("runs");
    wait_for("the message at the model", TURN, || {
        model.find(0, |r| {
            fm::has_tools(r) && r.to_string().contains("CI failed for commit")
        })
    });
    chat.idle();
    let (state, at) = chat.runs().expect("the session's runs");
    assert!(!state.sessions[at].tell, "told once");
    let entry = |wanted: fn(&Kind) -> bool| {
        let inbox = gui.state().notifications.get()?;
        inbox.entries.iter().find(|e| wanted(&e.kind)).cloned()
    };
    wait_for("the inbox entry", STEP, || {
        entry(|k| matches!(k, Kind::Runs { ok: false, .. }))
    });

    // Working: left alone, and the turn goes on.
    chat.compose("work on it", ComposeMode::Send);
    wait_for("the held turn", TURN, || {
        (hold.arrivals() > 0).then_some(())
    });
    assert_eq!(chat.restart().expect_err("busy"), "it is working");
    hold.open();
    chat.idle();

    // Idle: a new process with the same conversation, in place.
    let before = chat.info().expect("the session");
    chat.target = chat.restart_after_turn().expect("restarted");
    chat.idle();
    let after = chat.info().expect("the restarted session");
    assert_eq!(after.session_path, before.session_path);
    assert_ne!(after.target, before.target);
    let seen = model.count();
    chat.compose("which word was it", ComposeMode::Send);
    let request = wait_for("the resumed conversation", TURN, || {
        model.find(seen, |r| fm::last_user_text(r).contains("which word"))
    });
    assert!(request.to_string().contains("heron"), "{request}");
    chat.idle();
    assert_eq!(
        entry(|k| matches!(k, Kind::Exited { .. })),
        None,
        "a restart is no session end"
    );

    // A draft stays where it is.
    chat.compose("half a thought", ComposeMode::Insert);
    let why = chat.restart_after_turn().expect_err("a draft");
    assert!(why.contains("draft"), "{why}");
    chat.idle();
    run(&gui, Mutation::Kill(chat.target)).expect("stop the session");
}
