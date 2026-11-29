//! A live-control job ends with its session. A stand-in `omp` never opens its control socket
//! (as omp 19.3 did when it refused OmpDeck's extension), so a model change on the fresh session
//! waits in the gateway's queue for the socket; the session then exits. The change must fail
//! then: a job left open blocks the gateway's drain, and with it every OmpDeck update.
//!
//! Unix only (the stand-in is a shell script). Runs without a real omp: a sandboxed gateway on
//! its own host namespace; the real omp store and OmpDeck's own sessions are never touched.
#![cfg(unix)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use deck_core::config::SessionView;
use deck_service::controller::Command;
use deck_service::gateway::client::Link;
use deck_service::gateway::protocol::{
    Answer, Done, LaunchSpec, Mutation, Outcome, Query, SessionRole, Topic, TopicValue,
};
use support::device::{GATEWAY, OMP_CONFIG, Sandbox, wait_for};

/// A model change waits this long for the socket before it is typed instead (`CTL_CONNECT`).
const CTL_CONNECT: Duration = Duration::from_secs(3);

#[test]
fn a_model_change_queued_for_live_control_fails_when_its_session_ends() {
    let sb = Sandbox::new("ctlend", OMP_CONFIG);
    sb.report_failures();
    let host = PathBuf::from(GATEWAY).with_file_name("omp-deck-host");
    let built = std::process::Command::new(env!("CARGO"))
        .args(["build", "-p", "deck-host", "--bin", "omp-deck-host"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .status()
        .expect("run cargo build");
    assert!(built.success() && host.is_file(), "omp-deck-host built");
    // The host backend, whatever is installed: its sessions report their exit to the gateway.
    std::fs::write(
        &sb.profile.settings,
        br#"{"gateway_mode":"Background","session_backend":"Host"}"#,
    )
    .expect("settings");

    // The session's omp prints a line and exits once `exit` exists; any other omp command fails.
    let bin = sb.root.join("bin");
    std::fs::create_dir_all(&bin).expect("bin dir");
    let exit = sb.root.join("exit");
    let omp = bin.join("omp");
    std::fs::write(
        &omp,
        format!(
            "#!/bin/sh\n\
             [ -n \"$OMPDECK_CTL_DIR\" ] || exit 1\n\
             echo 'stand-in omp: no live control'\n\
             while [ ! -e '{}' ]; do sleep 0.05; done\n",
            exit.display()
        ),
    )
    .expect("stand-in omp");
    std::fs::set_permissions(&omp, std::fs::Permissions::from_mode(0o755)).expect("chmod omp");
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path)))
        .expect("PATH");
    // SAFETY: no thread exists yet (no client, owner or session started).
    unsafe {
        std::env::set_var("PATH", path);
        std::env::set_var(deck_host::HOST_EXE_ENV, &host);
    }

    let client = sb.client();
    wait_for("the gateway link", Duration::from_secs(30), || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    let launch = client.mutate(Mutation::Launch(LaunchSpec {
        agent_child: false,
        mux_name: Some("omp-new-ctlend".to_owned()),
        cwd: sb.proj(),
        session_path: None,
        label: "ctlend".into(),
        argv: vec!["omp".into()],
        role: SessionRole::Session,
        copy_of: None,
        view: SessionView::Terminal,
    }));
    let target = match launch.outcome.wait(Duration::from_secs(60)) {
        Some(Ok(Outcome::Done(d))) => match *d {
            Done::Session(target, _) => target,
            other => panic!("launch result: {other:?}"),
        },
        other => panic!("launch outcome: {other:?}"),
    };
    let running = || match client
        .query(Query::Topic(Topic::Controllers))
        .wait(Duration::from_secs(10))
    {
        Some(Ok(Answer::Topic(v))) => match *v {
            TopicValue::Controllers(all) => all.into_iter().find(|c| c.target == target),
            _ => None,
        },
        _ => None,
    };
    let info = wait_for("the running session", Duration::from_secs(30), || {
        running().filter(|c| c.exit_code.is_none())
    });
    assert!(!info.live_control, "the stand-in never offers live control");

    // Queued for the socket the fresh session is expected to open, not typed.
    let change = client.submit(
        target.clone(),
        Command::SwitchModel {
            selector: "fake/other".to_owned(),
            level: None,
        },
    );
    change
        .accepted
        .wait(Duration::from_secs(10))
        .expect("answered in time")
        .expect("model change accepted");
    std::fs::write(&exit, b"").expect("end the session");
    wait_for("the session to exit", CTL_CONNECT, || {
        running().filter(|c| c.exit_code.is_some()).map(|_| ())
    });

    match change.outcome.wait(Duration::from_secs(20)) {
        Some(Ok(Outcome::Failed(text))) => assert_eq!(
            text, "the session ended before omp answered",
            "the change fails with its session"
        ),
        other => panic!("model change outcome after the session ended: {other:?}"),
    }
    let status = sb.gateway(&["status", "--json"]);
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).expect("status json");
    assert_eq!(
        status["status"]["jobs"],
        serde_json::json!([]),
        "no job outlives the session"
    );
}
