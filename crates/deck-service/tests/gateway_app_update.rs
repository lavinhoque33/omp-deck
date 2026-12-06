//! A real gateway checks a local release, then verifies and installs its asset in one job.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod support;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration;

use deck_service::gateway::client::{ClientEvent, Link};
use deck_service::gateway::protocol::{
    Answer, Done, Mutation, Outcome, Query, Topic, TopicValue, UpdatePhase,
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
        matches!(
            view.install,
            deck_core::selfupdate::InstallKind::AppImage { .. }
        )
        .then_some(())
    });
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
