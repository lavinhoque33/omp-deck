//! A clicked session link: a process that is no window asks the gateway to show the session. It
//! goes to the window that is open, else one is started for it.
#![cfg(unix)]

mod support;

use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;
use std::time::Duration;

use deck_service::gateway::client::{ClientEvent, GatewayClient, GatewayOptions, Link};
use deck_service::gateway::protocol::{
    Answer, ClientState, Done, LaunchSpec, Mutation, Query, Role, SessionRole, Topic, TopicValue,
    ViewRole,
};
use support::device::{OMP_CONFIG, Sandbox, run, wait_for};

const TIMEOUT: Duration = Duration::from_secs(20);
const SESSION: &str = "01a2a64b-5c7c-76bc-b56d-ea18b52402f4";

#[test]
fn a_session_link_goes_to_the_open_window_or_starts_one() {
    if !support::isolated_device_test("a_session_link_goes_to_the_open_window_or_starts_one") {
        return;
    }
    let sandbox = Sandbox::new("link", OMP_CONFIG);
    sandbox.report_failures();
    // An installation whose window only writes down how it was started.
    let bin = sandbox.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let gateway = bin.join("omp-deck-gateway");
    std::fs::copy(env!("CARGO_BIN_EXE_omp-deck-gateway"), &gateway).unwrap();
    let started = sandbox.root.join("started");
    let window = bin.join("omp-deck");
    std::fs::write(
        &window,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", started.display()),
    )
    .unwrap();
    std::fs::set_permissions(&window, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: this fixture's isolated child sets up its sandbox before starting any workers.
    unsafe { std::env::remove_var("OMP_DECK_GATEWAY_EXE") };
    let connect = |role| {
        let mut options = GatewayOptions::new(sandbox.profile.clone(), role, Arc::new(|| {}));
        options.autostart = true;
        options.gateway_exe = Some(gateway.clone());
        let client = GatewayClient::start(options);
        wait_for("the gateway", TIMEOUT, || {
            matches!(client.link(), Link::Up(_)).then_some(())
        });
        client
    };
    let link = || Mutation::OpenSessionLink {
        session: SESSION.to_owned(),
        token: None,
    };

    let clicked = connect(Role::Cli);
    run(&clicked, link()).unwrap();
    let args = wait_for("the window", TIMEOUT, || {
        std::fs::read_to_string(&started)
            .ok()
            .filter(|args| args.ends_with('\n'))
    });
    assert_eq!(args, format!("--open-session {SESSION}\n"));

    let open = connect(Role::Gui);
    run(&clicked, link()).unwrap();
    wait_for("the link in the open window", TIMEOUT, || {
        open.events()
            .into_iter()
            .any(
                |e| matches!(e, ClientEvent::OpenSessionLink { session, .. } if session == SESSION),
            )
            .then_some(())
    });
    assert_eq!(std::fs::read_to_string(&started).unwrap(), args);

    let bad = Mutation::OpenSessionLink {
        session: "../x --activate y".to_owned(),
        token: None,
    };
    assert!(run(&clicked, bad).is_err());
}

/// Two windows: the session keeps its one tab, also when the other window is newer and in front,
/// and when its file is named after another session.
#[test]
fn a_session_link_goes_to_the_window_that_has_the_session_open() {
    if !support::isolated_device_test("a_session_link_goes_to_the_window_that_has_the_session_open")
    {
        return;
    }
    support::build_host();
    let sandbox = Sandbox::new("links", OMP_CONFIG);
    sandbox.report_failures();
    std::fs::write(
        &sandbox.profile.settings,
        br#"{"gateway_mode":"Background","session_backend":"Host"}"#,
    )
    .unwrap();
    sandbox.seed_session(SESSION);
    let dir = sandbox.profile.sessions_root.join("--proj--");
    let file = dir.join("2026-12-23T10-00-00-000Z_0199f0aa-1111-7222-8333-444455556666.jsonl");
    std::fs::rename(dir.join(format!("{SESSION}.jsonl")), &file).unwrap();

    let has_it = sandbox.client();
    wait_for("the gateway", TIMEOUT, || {
        matches!(has_it.link(), Link::Up(_)).then_some(())
    });
    let launch = Mutation::Launch(LaunchSpec {
        agent_child: false,
        mux_name: Some("omp-link".to_owned()),
        cwd: sandbox.proj(),
        session_path: Some(file.clone()),
        label: "linked".to_owned(),
        argv: vec![sandbox.idle_program()],
        role: SessionRole::Session,
        copy_of: None,
        view: deck_core::config::SessionView::Terminal,
    });
    let Done::Session(target, _) = run(&has_it, launch).unwrap() else {
        panic!("a session");
    };
    let topic = |topic| match has_it.query(Query::Topic(topic)).wait(TIMEOUT) {
        Some(Ok(Answer::Topic(value))) => *value,
        other => panic!("{other:?}"),
    };
    wait_for("the session in the list", TIMEOUT, || {
        let TopicValue::Sessions(list) = topic(Topic::Sessions) else {
            panic!("sessions");
        };
        list.groups
            .iter()
            .flat_map(|g| &g.sessions)
            .any(|e| e.id == SESSION && e.path == file)
            .then_some(())
    });
    let views = |n: usize| {
        wait_for("the tab", TIMEOUT, || {
            let TopicValue::Controllers(all) = topic(Topic::Controllers) else {
                panic!("controllers");
            };
            all.iter()
                .any(|c| c.target == target && c.views == n)
                .then_some(())
        });
    };
    let (mut tab, input) = has_it
        .frontend(target.clone(), ViewRole::Controlling)
        .split();
    let reading = std::thread::spawn(move || {
        while !matches!(tab.recv(), Ok(deck_term::RemoteEvent::Closed) | Err(_)) {}
    });
    views(1);

    let in_front = sandbox.client();
    wait_for("the second window", TIMEOUT, || {
        matches!(in_front.link(), Link::Up(_)).then_some(())
    });
    in_front.set_client_state(ClientState {
        focused: true,
        ..ClientState::default()
    });
    let links = |client: &GatewayClient| {
        client
            .events()
            .into_iter()
            .filter(
                |e| matches!(e, ClientEvent::OpenSessionLink { session, .. } if session == SESSION),
            )
            .count()
    };
    let link = || Mutation::OpenSessionLink {
        session: SESSION.to_owned(),
        token: None,
    };
    run(&has_it, link()).unwrap();
    wait_for("the link in the window with the tab", TIMEOUT, || {
        (links(&has_it) == 1).then_some(())
    });
    assert_eq!(links(&in_front), 0);

    // Without the tab it is the window in front.
    input.detach().unwrap();
    reading.join().unwrap();
    views(0);
    run(&has_it, link()).unwrap();
    wait_for("the link in the window in front", TIMEOUT, || {
        (links(&in_front) == 1).then_some(())
    });
    assert_eq!(links(&has_it), 0);
}
