//! A real gateway checks a local release, then verifies and installs its asset in one job.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod support;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration;

use deck_core::selfupdate::InstallKind;
use deck_core::selfupdate::previous::{self, Check, Store};
use deck_service::gateway::client::{ClientEvent, GatewayClient, Link};
use deck_service::gateway::maintenance_marker;
use deck_service::gateway::protocol::{
    Answer, AppUpdateView, Done, LaunchSpec, Mutation, Outcome, Query, SessionRole, Topic,
    TopicValue, UpdatePhase,
};
use sha2::{Digest, Sha256};
use support::device::{OMP_CONFIG, Sandbox, run, wait_for};

const TIMEOUT: Duration = Duration::from_secs(5);
const VERSION: &str = "9999.0.0";
const ASSET: &[u8] = b"new OmpDeck AppImage bytes";

#[test]
fn a_single_install_job_downloads_verifies_and_applies_the_release() {
    if !support::isolated_device_test(
        "a_single_install_job_downloads_verifies_and_applies_the_release",
    ) {
        return;
    }
    let sandbox = Sandbox::new("update", OMP_CONFIG);
    sandbox.report_failures();
    std::fs::write(
        &sandbox.profile.settings,
        br#"{"gateway_mode":"Background","check_app_updates":false,"check_updates":false}"#,
    )
    .unwrap();
    let installed = sandbox.root.join("OmpDeck.AppImage");
    std::fs::write(&installed, b"previous OmpDeck AppImage bytes").unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    // SAFETY: this fixture's isolated child sets up its sandbox before starting any workers.
    unsafe {
        std::env::set_var("OMP_DECK_UPDATE_BASE", &base);
        std::env::set_var(
            "OMP_DECK_UPDATE_KIND",
            format!("appimage:{}", installed.display()),
        );
    }
    let release_server = std::thread::spawn(move || {
        let sha = format!("{:x}\n", Sha256::digest(ASSET));
        let checksum =
            format!("/releases/download/v{VERSION}/omp-deck-{VERSION}-x86_64.AppImage.sha256");
        let asset = checksum.strip_suffix(".sha256").unwrap();
        for (path, status, headers, body) in [
            (
                "/releases/latest",
                "302 Found",
                format!("Location: {base}/releases/tag/v{VERSION}\r\n"),
                &[] as &[u8],
            ),
            (&checksum, "200 OK", String::new(), sha.as_bytes()),
            (asset, "200 OK", String::new(), ASSET),
        ] {
            let (mut stream, _) = server.accept().unwrap();
            stream.set_read_timeout(Some(TIMEOUT)).unwrap();
            let mut request = BufReader::new(&mut stream);
            let mut line = String::new();
            request.read_line(&mut line).unwrap();
            assert_eq!(line, format!("GET {path} HTTP/1.1\r\n"));
            loop {
                line.clear();
                if request.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            write!(
                stream,
                "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
        }
    });

    let client = sandbox.client();
    wait_for("the gateway link", TIMEOUT, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    update_view(&client);
    let checked = run(&client, Mutation::AppUpdateCheck).expect("check local release");
    assert!(matches!(checked, Done::AppUpdate(view) if view.asset.is_some()));

    let job = client.mutate(Mutation::AppUpdateInstall);
    job.accepted
        .wait(TIMEOUT)
        .expect("install accepted in time")
        .expect("install admitted");
    let outcome = job
        .outcome
        .wait(TIMEOUT)
        .expect("install finished in time")
        .expect("install reply");
    let Outcome::Done(done) = outcome else {
        panic!("install failed: {outcome:?}");
    };
    let Done::AppUpdate(view) = *done else {
        panic!("the install did not return the update view");
    };
    assert!(matches!(view.phase, UpdatePhase::Applied(_)), "{view:?}");
    assert_eq!(view.applied_version.as_deref(), Some(VERSION));
    assert_eq!(std::fs::read(installed).unwrap(), ASSET);
    assert!(client.events().into_iter().any(|event| matches!(event,
        ClientEvent::Progress {key, progress} if key == job.key && progress.stage == "download" && progress.done == ASSET.len() as u64
    )));
    release_server.join().unwrap();
}

/// An AppImage whose gateway answers the compatibility check as `version`.
fn image(version: &str, problems: &str) -> String {
    format!(
        "#!/bin/sh\n[ \"$1 $2\" = '--gateway check' ] || exit 1\n\
         echo '{{\"version\":\"{version}\",\"problems\":[{problems}]}}'\n"
    )
}

/// The gateway's update view once it knows how OmpDeck was installed.
fn update_view(client: &GatewayClient) -> AppUpdateView {
    wait_for("install kind detection", TIMEOUT, || {
        let Answer::Topic(value) = client
            .query(Query::Topic(Topic::AppUpdate))
            .wait(TIMEOUT)?
            .ok()?
        else {
            return None;
        };
        let TopicValue::AppUpdate(view) = *value else {
            return None;
        };
        matches!(view.install, InstallKind::AppImage { .. }).then_some(view)
    })
}

#[test]
fn going_back_installs_the_kept_release_and_stops_offering_the_one_that_was_left() {
    if !support::isolated_device_test(
        "going_back_installs_the_kept_release_and_stops_offering_the_one_that_was_left",
    ) {
        return;
    }
    let sandbox = Sandbox::new("back", OMP_CONFIG);
    sandbox.report_failures();
    std::fs::write(
        &sandbox.profile.settings,
        br#"{"gateway_mode":"Background","check_app_updates":false,"check_updates":false}"#,
    )
    .unwrap();
    let installed = sandbox.root.join("OmpDeck.AppImage");
    std::fs::write(&installed, image("0.0.1", "")).unwrap();
    // SAFETY: this fixture's isolated child sets up its sandbox before starting any workers.
    unsafe {
        std::env::set_var(
            "OMP_DECK_UPDATE_KIND",
            format!("appimage:{}", installed.display()),
        );
    }
    // The update from 0.0.1 to this build, as the gateway before it did it.
    let kind = InstallKind::AppImage {
        file: installed.clone(),
    };
    let current = image(env!("CARGO_PKG_VERSION"), "");
    let download = sandbox.root.join("download");
    std::fs::write(&download, &current).unwrap();
    previous::install(&kind, &download, env!("CARGO_PKG_VERSION"), &[]).unwrap();
    let store = Store::of(&kind).unwrap();
    assert_eq!(store.kept().unwrap().version, "0.0.1");
    let only = |dir: std::path::PathBuf, prefix: &str| {
        let mut found = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_name().to_str().unwrap().starts_with(prefix));
        let one = found.next().unwrap().path();
        assert!(found.next().is_none());
        one
    };
    let kept = only(
        only(sandbox.root.join("data/omp-deck/previous"), ""),
        "release-",
    );

    let client = sandbox.client();
    wait_for("the gateway link", TIMEOUT, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    assert_eq!(update_view(&client).previous.as_deref(), Some("0.0.1"));

    // The copy is damaged: nothing is replaced.
    let intact = std::fs::read(kept.join("OmpDeck.AppImage")).unwrap();
    std::fs::write(kept.join("OmpDeck.AppImage"), image("0.0.1", "\"No.\"")).unwrap();
    let error = run(&client, Mutation::AppRollback).unwrap_err();
    assert!(error.contains("damaged"), "{error}");
    assert_eq!(std::fs::read_to_string(&installed).unwrap(), current);
    let view = update_view(&client);
    assert!(
        matches!(&view.phase, UpdatePhase::Failed(e) if e.contains("damaged")),
        "{view:?}"
    );
    assert_eq!(view.previous.as_deref(), Some("0.0.1"), "it can be retried");
    std::fs::write(kept.join("OmpDeck.AppImage"), intact).unwrap();

    let done = run(&client, Mutation::AppRollback).expect("go back");
    let Done::AppUpdate(view) = done else {
        panic!("going back did not return the update view");
    };
    assert!(matches!(view.phase, UpdatePhase::Applied(_)), "{view:?}");
    assert_eq!(view.applied_version.as_deref(), Some("0.0.1"));
    assert_eq!(
        view.rolled_back_from.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(view.previous, None);
    assert_eq!(
        std::fs::read_to_string(&installed).unwrap(),
        image("0.0.1", "")
    );
    let settings = std::fs::read(&sandbox.profile.settings).unwrap();
    let settings = deck_core::config::parse_config(&settings).unwrap();
    assert_eq!(
        settings.skipped_app_version.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    // This owner only waits for its successor.
    let error = run(&client, Mutation::AppRollback).unwrap_err();
    assert!(error.contains("being updated"), "{error}");
}

#[test]
fn the_kept_release_refuses_when_it_cannot_work_with_what_is_there() {
    if !support::isolated_device_test(
        "the_kept_release_refuses_when_it_cannot_work_with_what_is_there",
    ) {
        return;
    }
    let sandbox = Sandbox::new("refuse", OMP_CONFIG);
    sandbox.report_failures();
    std::fs::write(
        &sandbox.profile.settings,
        br#"{"gateway_mode":"Background","check_app_updates":false,"check_updates":false}"#,
    )
    .unwrap();
    let installed = sandbox.root.join("OmpDeck.AppImage");
    std::fs::write(&installed, image("0.0.1", "\"End the session first.\"")).unwrap();
    // SAFETY: this fixture's isolated child sets up its sandbox before starting any workers.
    unsafe {
        std::env::set_var(
            "OMP_DECK_UPDATE_KIND",
            format!("appimage:{}", installed.display()),
        );
    }
    let kind = InstallKind::AppImage {
        file: installed.clone(),
    };
    let current = image(env!("CARGO_PKG_VERSION"), "");
    let download = sandbox.root.join("download");
    std::fs::write(&download, &current).unwrap();
    previous::install(&kind, &download, env!("CARGO_PKG_VERSION"), &[]).unwrap();

    let client = sandbox.client();
    wait_for("the gateway link", TIMEOUT, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    update_view(&client);
    let error = run(&client, Mutation::AppRollback).unwrap_err();
    assert!(error.contains("End the session first."), "{error}");
    assert_eq!(std::fs::read_to_string(&installed).unwrap(), current);
    let settings = std::fs::read(&sandbox.profile.settings).unwrap();
    let settings = deck_core::config::parse_config(&settings).unwrap();
    assert_eq!(settings.skipped_app_version, None, "nothing was left");
}

/// The way back for a release whose window does not start, and what an installer runs before it
/// replaces a release: only the command line, no gateway.
#[test]
fn the_command_line_keeps_a_release_and_goes_back_to_it() {
    if !support::isolated_device_test("the_command_line_keeps_a_release_and_goes_back_to_it") {
        return;
    }
    let sandbox = Sandbox::new("cli", OMP_CONFIG);
    let bin = sandbox.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // SAFETY: this fixture's isolated child sets up its sandbox before starting any workers.
    unsafe {
        std::env::remove_var("OMP_DECK_GATEWAY_EXE");
        std::env::set_var("OMP_DECK_UPDATE_KIND", format!("dir:{}", bin.display()));
    }
    let real = std::path::Path::new(env!("CARGO_BIN_EXE_omp-deck-gateway"));
    let old = |problems: &str| {
        format!(
            "#!/bin/sh\n[ \"$1\" = check ] || {{ echo \"$@\" >> '{}'; exit 0; }}\n\
             echo '{{\"version\":\"0.0.1\",\"problems\":[{problems}]}}'\n",
            sandbox.root.join("ran").display()
        )
    };
    let write = |name: &str, body: &str| {
        let file = bin.join(name);
        let _ = std::fs::remove_file(&file);
        std::fs::write(&file, body).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(&file, mode).unwrap();
    };
    let profile = [
        "--settings".into(),
        sandbox.profile.settings.clone().into_os_string(),
        "--sessions-root".into(),
        sandbox.profile.sessions_root.clone().into_os_string(),
        "--ns".into(),
        sandbox.profile.host_namespace.clone().into(),
    ];
    let gateway = |program: &std::path::Path, args: &[&std::ffi::OsStr]| {
        let out = std::process::Command::new(program)
            .args(args)
            .args(&profile)
            .output()
            .unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    // The installer: keep 0.0.1, then replace it with this build.
    let install = |problems: &str| {
        write("omp-deck-gateway", &old(problems));
        write("omp-deck-host", "host 0.0.1");
        write("omp-deck", "window 0.0.1");
        let kept = gateway(real, &["keep".as_ref(), bin.as_os_str()]);
        assert_eq!(kept.0, 0, "{kept:?}");
        assert!(kept.1.contains("0.0.1 is copied"), "{kept:?}");
        std::fs::remove_file(bin.join("omp-deck-gateway")).unwrap();
        std::fs::copy(real, bin.join("omp-deck-gateway")).unwrap();
        write("omp-deck-host", "host new");
        write("omp-deck", "window new");
    };
    let installed = bin.join("omp-deck-gateway");
    let text = |name: &str| std::fs::read_to_string(bin.join(name)).unwrap();

    // The kept release cannot read something: nothing changes, and nothing is left drained.
    install("\"End the session first.\"");
    let refused = gateway(&installed, &["rollback".as_ref()]);
    assert_ne!(refused.0, 0);
    assert!(refused.2.contains("End the session first."), "{refused:?}");
    assert_eq!(text("omp-deck"), "window new");
    let barrier = maintenance_marker(&sandbox.profile.app_root());
    assert!(!barrier.exists());

    install("");
    let back = gateway(&installed, &["rollback".as_ref()]);
    assert_eq!(back.0, 0, "{back:?}");
    assert_eq!(text("omp-deck"), "window 0.0.1");
    assert_eq!(text("omp-deck-host"), "host 0.0.1");
    assert_eq!(text("omp-deck-gateway"), old(""));
    assert!(barrier.exists(), "the stand-in only records its resume");
    // The restored gateway lowers the barrier of the profile it was asked for.
    let ran = std::fs::read_to_string(sandbox.root.join("ran")).unwrap();
    assert!(
        ran.starts_with("resume --settings ")
            && ran.contains(sandbox.profile.settings.to_str().unwrap()),
        "{ran}"
    );
    let settings = std::fs::read(&sandbox.profile.settings).unwrap();
    let settings = deck_core::config::parse_config(&settings).unwrap();
    assert_eq!(
        settings.skipped_app_version.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );

    // This build's own answer: fine here, and a sentence for settings it cannot read.
    let answer = |args: &[&std::ffi::OsStr]| -> Check {
        let out = gateway(real, args);
        assert_eq!(out.0, 0, "{out:?}");
        serde_json::from_str(out.1.trim()).unwrap()
    };
    let check = answer(&["check".as_ref(), "--json".as_ref()]);
    assert_eq!(check.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(check.problems, Vec::<String>::new());
    std::fs::write(
        &sandbox.profile.settings,
        br#"{"gateway_mode":"SomethingNewer"}"#,
    )
    .unwrap();
    let check = answer(&["check".as_ref(), "--json".as_ref()]);
    assert_eq!(check.problems.len(), 1, "{check:?}");
    assert!(check.problems[0].contains("cannot read the current settings"));
}

fn launch(name: &str, sandbox: &Sandbox) -> Mutation {
    Mutation::Launch(LaunchSpec {
        agent_child: false,
        mux_name: Some(name.to_owned()),
        cwd: sandbox.proj(),
        session_path: None,
        label: name.to_owned(),
        argv: vec![sandbox.idle_program()],
        role: SessionRole::Session,
        copy_of: None,
        view: deck_core::config::SessionView::Terminal,
    })
}

/// The labels of the sessions the gateway holds.
fn sessions(client: &GatewayClient) -> Vec<String> {
    let Some(Ok(Answer::Topic(value))) =
        client.query(Query::Topic(Topic::Controllers)).wait(TIMEOUT)
    else {
        return Vec::new();
    };
    let TopicValue::Controllers(all) = *value else {
        panic!("controllers topic");
    };
    all.into_iter()
        .filter(|c| c.exit_code.is_none())
        .map(|c| c.label)
        .collect()
}

/// While the release from before is asked, put back and takes over, nothing may start that it
/// was not asked about. A refusal lets work in again; a success hands the running session over.
#[test]
fn nothing_new_starts_while_the_kept_release_is_put_back() {
    if !support::isolated_device_test("nothing_new_starts_while_the_kept_release_is_put_back") {
        return;
    }
    support::build_host();
    let sandbox = Sandbox::new("hold", OMP_CONFIG);
    sandbox.report_failures();
    std::fs::write(
        &sandbox.profile.settings,
        br#"{"gateway_mode":"Background","session_backend":"Host","check_app_updates":false,"check_updates":false}"#,
    )
    .unwrap();
    // The kept release answers once `hold` is gone, with what `problems` says.
    let (hold, problems) = (sandbox.root.join("hold"), sandbox.root.join("problems"));
    let installed = sandbox.root.join("OmpDeck.AppImage");
    std::fs::write(
        &installed,
        format!(
            "#!/bin/sh\n[ \"$1 $2\" = '--gateway check' ] || exit 1\n\
             while [ -e '{}' ]; do sleep 0.02; done\n\
             echo \"{{\\\"version\\\":\\\"0.0.1\\\",\\\"problems\\\":[$(cat '{}' 2>/dev/null)]}}\"\n",
            hold.display(),
            problems.display()
        ),
    )
    .unwrap();
    // Accepts update checks and never answers: such a check is work that is not finished.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    // SAFETY: this fixture's isolated child sets up its sandbox before starting any workers.
    unsafe {
        std::env::set_var(
            "OMP_DECK_UPDATE_KIND",
            format!("appimage:{}", installed.display()),
        );
        std::env::set_var(
            "OMP_DECK_UPDATE_BASE",
            format!("http://{}", silent.local_addr().unwrap()),
        );
    }
    let kind = InstallKind::AppImage {
        file: installed.clone(),
    };
    let current = image(env!("CARGO_PKG_VERSION"), "");
    let download = sandbox.root.join("download");
    std::fs::write(&download, &current).unwrap();
    previous::install(&kind, &download, env!("CARGO_PKG_VERSION"), &[]).unwrap();

    let client = sandbox.client();
    let first = wait_for("the gateway link", TIMEOUT, || match client.link() {
        Link::Up(welcome) => Some(welcome.epoch),
        _ => None,
    });
    update_view(&client);
    run(&client, launch("omp-running", &sandbox)).expect("a session that keeps running");

    // Work that is not finished: the running gateway does not leave it behind.
    let check = client.mutate(Mutation::AppUpdateCheck);
    check.accepted.wait(TIMEOUT).unwrap().expect("check");
    let error = run(&client, Mutation::AppRollback).unwrap_err();
    assert!(error.contains("Try again when that is done"), "{error}");
    drop(silent);
    let _ = check.outcome.wait(TIMEOUT).expect("the check ends");

    // Asked, then refused.
    std::fs::write(&hold, "").unwrap();
    std::fs::write(&problems, "\"End it first.\"").unwrap();
    let back = client.mutate(Mutation::AppRollback);
    back.accepted.wait(TIMEOUT).unwrap().expect("accepted");
    let error = run(&client, launch("omp-late", &sandbox)).unwrap_err();
    assert!(error.contains("being updated"), "{error}");
    assert_eq!(sessions(&client), ["omp-running"]);
    std::fs::remove_file(&hold).unwrap();
    let outcome = back.outcome.wait(TIMEOUT).unwrap().unwrap();
    assert!(
        format!("{outcome:?}").contains("End it first."),
        "{outcome:?}"
    );
    run(&client, launch("omp-after", &sandbox)).expect("work goes on after the refusal");

    // Put back: the old owner starts nothing more, and its successor has both sessions.
    std::fs::remove_file(&problems).unwrap();
    run(&client, Mutation::AppRollback).expect("go back");
    let error = run(&client, launch("omp-late", &sandbox)).unwrap_err();
    assert!(error.contains("being updated"), "{error}");
    wait_for("the next owner", Duration::from_secs(20), || {
        matches!(client.link(), Link::Up(welcome) if welcome.epoch != first).then_some(())
    });
    wait_for(
        "the sessions in the next owner",
        Duration::from_secs(20),
        || {
            let mut all = sessions(&client);
            all.sort();
            (all == ["omp-after", "omp-running"]).then_some(())
        },
    );
    run(&client, launch("omp-next", &sandbox)).expect("the next owner works");
}

/// A release that cannot tell whether it works with what is there says so.
#[test]
fn the_check_names_everything_this_release_cannot_see() {
    if !support::isolated_device_test("the_check_names_everything_this_release_cannot_see") {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new("unknown", OMP_CONFIG);
    let problems = || {
        let out = sandbox.gateway(&["check", "--json"]);
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Check>(&out.stdout)
            .unwrap()
            .problems
    };
    assert_eq!(problems(), Vec::<String>::new());

    // A session that is gone does not count, one that never answers does.
    let private = |dir: &std::path::Path, mode| {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let base = sandbox.root.join("run/omp-deck-host");
    let hosts = base.join(&sandbox.ns);
    private(&base, 0o700);
    private(&hosts, 0o700);
    drop(std::os::unix::net::UnixListener::bind(hosts.join("omp-gone.sock")).unwrap());
    assert_eq!(problems(), Vec::<String>::new());
    let silent = std::os::unix::net::UnixListener::bind(hosts.join("omp-silent.sock")).unwrap();
    let found = problems();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("a running session did not answer"),
        "{found:?}"
    );
    drop(silent);

    // The sessions cannot be listed at all.
    private(&hosts, 0o755);
    let found = problems();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("cannot list the running sessions"),
        "{found:?}"
    );
    private(&hosts, 0o700);

    // Files a newer release wrote in a form this one does not know. They stay as they are.
    let state = sandbox.profile.state_dir();
    let data = sandbox.root.join("data/omp-deck");
    let files = [
        (state.join("sessions.json"), r#"{"version":9}"#),
        (
            state.join("agent-plans.json"),
            r#"{"version":9,"plans":[]}"#,
        ),
        (data.join("agent-children.json"), r#"{"version":9}"#),
        (state.join("finish-state.json"), r#"{"version":9}"#),
        (data.join("reviews.json"), r#"{"version":9,"roots":[]}"#),
    ];
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    for (file, newer) in &files {
        std::fs::write(file, newer).unwrap();
    }
    let found = problems();
    assert_eq!(found.len(), files.len(), "{found:?}");
    for ((file, newer), problem) in files.iter().zip(&found) {
        assert!(problem.contains(file.to_str().unwrap()), "{found:?}");
        assert_eq!(std::fs::read_to_string(file).unwrap(), *newer);
    }
}
