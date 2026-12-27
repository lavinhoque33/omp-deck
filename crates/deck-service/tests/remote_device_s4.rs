//! Slice 4 of the device protocol end to end (a device announcing `s4`), like
//! `remote_device.rs`: the welcome's features and push key, the folder browser (roots, a
//! listing, `new_session_in`) without absolute paths, an upload composed into omp's editor, an
//! export pulled by download chunks, the `running` feed and `running_kill`, a Manage op refused
//! without the permission, `worktree_create` on the gateway, slice-4 ops answered `unsupported`
//! to a device that did not announce `s4`, and `unpair` answered before the device is revoked.
//!
//! Private HOME/XDG tree, own `omp-deck-test-*` namespace; skipped when omp is not installed.

mod support;

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use deck_remote::api::{
    self, ApiError, DoneView, Event, Feed, FeedValue, Op, OutcomeView, Record, ReplyResult, Resp,
};
use deck_service::gateway::client::Link;
use deck_service::gateway::protocol::{Mutation, Permissions, RelayLink, SecretText};
use support::device::{
    Device, OMP_CONFIG, Relay, SLICE, STEP, Sandbox, accepted, event, pair, run, wait_for,
    wait_mobile,
};

// ---- the test -----------------------------------------------------------------------------------

/// `git` in `dir` with a fixed identity; panics on failure.
fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Every reply and event `d` received so far, as JSON, must be free of `root`.
fn no_paths(d: &Device, root: &str) {
    for r in &d.records {
        if let Record::Event(b) | Record::Reply(b) = r {
            let s = String::from_utf8_lossy(b);
            assert!(!s.contains(root), "absolute path sent to a device: {s}");
        }
    }
}

fn no_path_in<T: serde::Serialize + std::fmt::Debug>(v: &T, root: &str) {
    let json = serde_json::to_string(v).expect("json");
    assert!(
        !json.contains(root),
        "absolute path sent to a device: {json}"
    );
}

fn done(o: OutcomeView) -> DoneView {
    match o {
        OutcomeView::Done { result } => result,
        other => panic!("not done: {other:?}"),
    }
}

#[test]
fn slice4_device_ops_through_the_relay() {
    if !support::isolated_device_test("slice4_device_ops_through_the_relay") {
        return;
    }
    if which(if cfg!(windows) { "omp.exe" } else { "omp" }).is_none() {
        eprintln!("skipped: omp is not installed");
        return;
    }
    let sb = Sandbox::new("rd4", OMP_CONFIG);
    sb.report_failures();
    sb.seed_session("seed-device-4");
    let git_ok = which(if cfg!(windows) { "git.exe" } else { "git" }).is_some();
    if git_ok {
        git(&sb.proj(), &["init", "-q", "-b", "main"]);
        std::fs::write(sb.proj().join("README"), "x\n").expect("readme");
        git(&sb.proj(), &["add", "README"]);
        git(&sb.proj(), &["commit", "-q", "-m", "init"]);
    }
    let relay = Relay::start(sb.root.join("relay"));
    let root = sb.root.to_string_lossy().into_owned();

    let (phone, plain) = {
        let client = sb.client();
        wait_for("the gateway link", Duration::from_secs(30), || {
            matches!(client.link(), Link::Up(_)).then_some(())
        });
        run(
            &client,
            Mutation::RelaySet {
                url: relay.url(),
                room_key: SecretText::new(relay.key.encode()),
            },
        )
        .expect("relay set");
        wait_mobile(&client, "the relay link", |m| m.link == RelayLink::Up);
        let control = Permissions {
            control: true,
            manage: false,
        };
        (
            pair(&client, &relay, "Phone", control),
            pair(&client, &relay, "Plain", control),
        )
    };
    let project = api::project_id(sb.proj().to_string_lossy().as_bytes());

    // -- a device without `s4`: slice-4 ops and feeds are `unsupported` --
    let mut old = Device::connect(&relay, &plain, "Plain", false);
    let draft = Op::EditorDraft {
        live: api::LiveRef {
            key: "not-a-session".into(),
            generation: 1,
        },
    };
    assert_eq!(
        old.call(&mut [], None, draft),
        ReplyResult::Err(ApiError::Unsupported {})
    );
    let r = old.call(&mut [], None, Op::Browse { dir: None });
    assert!(
        matches!(r, ReplyResult::Err(ApiError::Unsupported {})),
        "{r:?}"
    );
    let r = old.call(
        &mut [],
        None,
        Op::Subscribe {
            feed: Feed::Running {},
        },
    );
    assert!(
        matches!(r, ReplyResult::Err(ApiError::Unsupported {})),
        "{r:?}"
    );
    drop(old);

    let mut a = Device::connect(&relay, &phone, "Phone", true);
    assert_eq!(
        a.welcome.features,
        vec![
            api::FEATURE_S4.to_owned(),
            api::FEATURE_FORM.to_owned(),
            api::FEATURE_PROGRESS.to_owned(),
            api::FEATURE_TREE_NAV.to_owned(),
            api::FEATURE_UI_RICH.to_owned(),
            api::FEATURE_TREE_RICH.to_owned(),
            api::FEATURE_FORM_CARDS.to_owned(),
            api::FEATURE_UPDATES_V2.to_owned(),
            api::FEATURE_BOOKMARKS.to_owned(),
            api::FEATURE_SESSION_INDEX.to_owned(),
            api::FEATURE_EDITOR_DRAFT.to_owned(),
            api::FEATURE_LIVE_AUDIO.to_owned(),
            api::FEATURE_PROSE.to_owned(),
            api::FEATURE_WORKSPACE.to_owned(),
            api::FEATURE_TEAM.to_owned(),
            api::FEATURE_RECOVERY.to_owned(),
            api::FEATURE_ADMIN.to_owned(),
            api::FEATURE_RUNS.to_owned(),
            api::FEATURE_PUSH_ANSWERS.to_owned(),
            api::FEATURE_ONGOING.to_owned(),
            api::FEATURE_REVIEW.to_owned(),
            api::FEATURE_REVIEW_MARKS.to_owned(),
        ]
    );
    assert!(!a.welcome.push_key.is_empty(), "no push key in the welcome");
    let mut seq = a.welcome.next_seq;

    // -- Manage refused without the permission --
    let r = a.call(&mut [], Some(seq), Op::BackupConnect {});
    seq += 1;
    assert!(
        matches!(
            r,
            ReplyResult::Err(ApiError::NotAllowed {
                need: api::Class::Manage
            })
        ),
        "{r:?}"
    );

    // -- the folder browser: roots, the home listing, a new session by dir token --
    let roots = match a.call(&mut [], None, Op::Browse { dir: None }) {
        ReplyResult::Ok(Resp::Dir {
            dir: None, entries, ..
        }) => entries,
        other => panic!("browse roots: {other:?}"),
    };
    no_path_in(&roots, &root);
    let home = roots
        .iter()
        .find(|e| e.name == "~")
        .expect("home is a root");
    // Symlinked folders count where they lead: out of every root is never offered, inside one
    // is kept; `flip` leads inside now and out of the roots once its token was handed out.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = sb.root.join("outside");
        std::fs::create_dir_all(outside.join("secret")).expect("outside dir");
        let home_dir = sb.root.join("home");
        symlink(&outside, home_dir.join("escape")).expect("escape link");
        symlink(sb.proj(), home_dir.join("alias")).expect("alias link");
        symlink(sb.proj(), home_dir.join("flip")).expect("flip link");
    }
    let listing = match a.call(
        &mut [],
        None,
        Op::Browse {
            dir: Some(home.dir.clone()),
        },
    ) {
        ReplyResult::Ok(Resp::Dir {
            entries, display, ..
        }) => {
            assert_eq!(display, "~");
            entries
        }
        other => panic!("browse home: {other:?}"),
    };
    no_path_in(&listing, &root);
    let proj = listing
        .iter()
        .find(|e| e.name == "proj")
        .expect("proj listed");
    assert_eq!(proj.project.as_deref(), Some(project.as_str()));
    assert_eq!(proj.repo, git_ok);
    #[cfg(unix)]
    {
        let names: Vec<&str> = listing.iter().map(|e| e.name.as_str()).collect();
        assert!(
            !names.contains(&"escape"),
            "a link out of the roots: {names:?}"
        );
        assert!(names.contains(&"alias"), "a link inside a root: {names:?}");
        let flip = listing
            .iter()
            .find(|e| e.name == "flip")
            .expect("flip listed")
            .dir
            .clone();
        let link = sb.root.join("home/flip");
        std::fs::remove_file(&link).expect("unlink flip");
        std::os::unix::fs::symlink(sb.root.join("outside"), &link).expect("flip out");
        let r = a.call(
            &mut [],
            None,
            Op::Browse {
                dir: Some(flip.clone()),
            },
        );
        assert!(
            matches!(r, ReplyResult::Err(ApiError::NotFound { .. })),
            "a token leading out of the roots: {r:?}"
        );
        // Nor does a session start there.
        let r = a.call(&mut [], Some(seq), Op::NewSessionIn { dir: flip });
        seq += 1;
        assert!(
            matches!(r, ReplyResult::Err(ApiError::NotFound { .. })),
            "a session in a folder out of the roots: {r:?}"
        );
    }
    let launch = seq;
    seq += 1;
    assert!(!accepted(a.call(
        &mut [],
        Some(launch),
        Op::NewSessionIn {
            dir: proj.dir.clone()
        }
    )));
    let live = match done(a.outcome(&mut [], launch, Duration::from_secs(60))) {
        DoneView::Session { live } => live,
        other => panic!("new_session_in: {other:?}"),
    };
    let r = a.call(
        &mut [],
        None,
        Op::Subscribe {
            feed: Feed::Live {},
        },
    );
    assert!(matches!(r, ReplyResult::Ok(Resp::Unit {})), "{r:?}");
    a.live(
        &mut [],
        "an idle live-control session",
        Duration::from_secs(90),
        |s| {
            s.iter()
                .any(|s| s.live == live && s.live_control && !s.busy)
        },
    );

    // The same phone can retry immediately after a quota change, without losing
    // earlier attachments. Use a sparse file only under the isolated Linux XDG root.
    #[cfg(target_os = "linux")]
    {
        let client = sb.client();
        wait_for("the gateway link", STEP, || {
            matches!(client.link(), Link::Up(_)).then_some(())
        });
        let dir = sb.root.join("data/omp-deck/attachments").join(&phone.id);
        std::fs::create_dir_all(&dir).expect("test device uploads");
        let prior = dir.join("0123456789abcdef-previous.bin");
        std::fs::File::create(&prior)
            .expect("prior upload")
            .set_len(1 << 30)
            .expect("fill the configured quota");
        support::device::edit_settings(&client, |cfg| cfg.attachment_quota_gib = 1);
        let ReplyResult::Ok(Resp::Upload { upload }) = a.call(
            &mut [],
            None,
            Op::UploadBegin {
                name: "note.txt".into(),
                mime: "text/plain".into(),
                size: 5,
            },
        ) else {
            panic!("quota is checked at the completed upload");
        };
        let reply = a.call(
            &mut [],
            None,
            Op::UploadChunk {
                upload,
                offset: 0,
                data: "aGVsbG8=".into(),
            },
        );
        let ReplyResult::Err(ApiError::Failed { message }) = reply else {
            panic!("full storage must explain the remaining capacity: {reply:?}");
        };
        assert!(message.contains("0.00 MiB remaining"), "{message}");
        assert!(
            message.contains("Mobile access → Attachment storage"),
            "{message}"
        );
        assert!(!message.contains(&root));
        support::device::edit_settings(&client, |cfg| cfg.attachment_quota_gib = 5);
        assert_eq!(prior.metadata().expect("kept prior upload").len(), 1 << 30);
    }

    // -- an upload composed into omp's editor --
    let upload = match a.call(
        &mut [],
        None,
        Op::UploadBegin {
            name: "note.txt".into(),
            mime: "text/plain".into(),
            size: 5,
        },
    ) {
        ReplyResult::Ok(Resp::Upload { upload }) => upload,
        other => panic!("upload_begin: {other:?}"),
    };
    let r = a.call(
        &mut [],
        None,
        Op::UploadChunk {
            upload: upload.clone(),
            offset: 0,
            data: "aGVsbG8=".into(),
        },
    );
    assert!(matches!(r, ReplyResult::Ok(Resp::Unit {})), "{r:?}");
    let compose = seq;
    seq += 1;
    assert!(!accepted(a.call(
        &mut [],
        Some(compose),
        Op::Compose {
            live: live.clone(),
            text: "device-s4-compose".into(),
            attachments: vec![upload],
            mode: api::ComposeMode::Insert,
        },
    )));
    match a.outcome(&mut [], compose, Duration::from_secs(60)) {
        OutcomeView::Done { .. } => {}
        other => panic!("compose: {other:?}"),
    }

    // -- an export pulled by download chunks --
    let (download, size) = match a.call(
        &mut [],
        None,
        Op::Export {
            session: "seed-device-4".into(),
        },
    ) {
        ReplyResult::Ok(Resp::Download {
            download,
            size,
            mime,
            ..
        }) => {
            assert_eq!(mime, "text/html");
            (download, size)
        }
        other => panic!("export: {other:?}"),
    };
    let mut offset = 0u64;
    loop {
        match a.call(
            &mut [],
            None,
            Op::Download {
                download: download.clone(),
                offset,
            },
        ) {
            ReplyResult::Ok(Resp::Chunk { data, eof }) => {
                let pad = data.bytes().rev().take_while(|b| *b == b'=').count();
                offset += (data.len() / 4 * 3 - pad) as u64;
                if eof {
                    break;
                }
            }
            other => panic!("download: {other:?}"),
        }
    }
    assert_eq!(offset, size, "every byte of the export was downloaded");

    // -- worktree_create on the gateway --
    if git_ok {
        let create = seq;
        seq += 1;
        assert!(!accepted(a.call(
            &mut [],
            Some(create),
            Op::WorktreeCreate {
                project: project.clone(),
                branch: "device-wt".into(),
                base: None,
                open: false,
            },
        )));
        match done(a.outcome(&mut [], create, Duration::from_secs(60))) {
            DoneView::Unit {} => {}
            other => panic!("worktree_create: {other:?}"),
        }
        let list = git(&sb.proj(), &["worktree", "list", "--porcelain"]);
        assert!(list.contains("refs/heads/device-wt"), "{list}");
    }

    // -- the backup feed: the active destination, described without a secret --
    let r = a.call(
        &mut [],
        None,
        Op::Subscribe {
            feed: Feed::Backup {},
        },
    );
    assert!(matches!(r, ReplyResult::Ok(Resp::Unit {})), "{r:?}");
    let (destination, connected) = a.take(
        &mut [],
        "the backup feed",
        Duration::from_secs(60),
        |r| match event(r)? {
            Event::Feed {
                value:
                    FeedValue::Backup {
                        destination,
                        connected,
                        ..
                    },
                ..
            } => Some((destination, connected)),
            _ => None,
        },
    );
    assert_eq!(destination.kind, api::BackupKind::Drive);
    assert_eq!(destination.label, "Google Drive");
    assert!(!connected, "nobody signed in to Google in the sandbox");
    no_path_in(&destination, &root);

    // -- the running feed and running_kill --
    let r = a.call(
        &mut [],
        None,
        Op::Subscribe {
            feed: Feed::Running {},
        },
    );
    assert!(matches!(r, ReplyResult::Ok(Resp::Unit {})), "{r:?}");
    let running = a.take(
        &mut [],
        "the running session",
        Duration::from_secs(60),
        |r| match event(r)? {
            Event::Feed {
                value: FeedValue::Running { sessions, .. },
                ..
            } => sessions
                .into_iter()
                .find(|s| s.live.as_ref() == Some(&live)),
            _ => None,
        },
    );
    no_path_in(&running, &root);
    assert!(running.id.starts_with("r-"), "{}", running.id);
    let kill = seq;
    seq += 1;
    assert!(!accepted(a.call(
        &mut [],
        Some(kill),
        Op::RunningKill {
            ids: vec![running.id.clone()]
        }
    )));
    match done(a.outcome(&mut [], kill, Duration::from_secs(60))) {
        DoneView::Killed { results } => {
            assert_eq!(results.len(), 1);
            assert_eq!(results[0].id, running.id);
            assert_eq!(results[0].error, None);
        }
        other => panic!("running_kill: {other:?}"),
    }
    a.take(
        &mut [],
        "the killed session gone",
        Duration::from_secs(60),
        |r| match event(r)? {
            Event::Feed {
                value: FeedValue::Running { sessions, .. },
                ..
            } if sessions.iter().all(|s| s.id != running.id) => Some(()),
            _ => None,
        },
    );
    let _ = seq;
    no_paths(&a, &root);

    // -- unpair: answered, then revoked --
    let r = a.call(&mut [], None, Op::Unpair {});
    assert!(matches!(r, ReplyResult::Ok(Resp::Unit {})), "{r:?}");
    let client = sb.client();
    wait_for("the gateway link", Duration::from_secs(30), || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    wait_mobile(&client, "the device revoked", |m| {
        !m.devices.iter().any(|d| d.id == phone.id) && m.devices.iter().any(|d| d.id == plain.id)
    });
    let end = Instant::now() + STEP;
    while a.closed.is_none() && Instant::now() < end {
        a.poll(SLICE);
    }
    assert!(a.closed.is_some(), "the unpaired device stays connected");
}

#[test]
fn recovery_through_the_relay() {
    if !support::isolated_device_test("recovery_through_the_relay") {
        return;
    }
    let sb = Sandbox::new("rec", OMP_CONFIG);
    let repo = sb.proj();
    sb.seed_session("recovery-test");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    git(&repo, &["branch", "fix/test"]);
    git(&repo, &["update-ref", "refs/remotes/origin/remote", "HEAD"]);
    let cp = deck_core::checkpoints::create(
        &repo,
        "recovery-test",
        deck_core::checkpoints::CheckpointKind::Turn,
        "Start",
    )
    .unwrap()
    .unwrap();
    std::fs::write(repo.join("draft"), "local\n").unwrap();
    let relay = Relay::start(sb.root.join("relay"));
    let client = sb.client();
    wait_for("gateway link", STEP, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    run(
        &client,
        Mutation::RelaySet {
            url: relay.url(),
            room_key: SecretText::new(relay.key.encode()),
        },
    )
    .unwrap();
    wait_mobile(&client, "relay", |m| m.link == RelayLink::Up);
    let features = &[api::FEATURE_S4, api::FEATURE_RECOVERY];
    let project = api::project_id(repo.to_string_lossy().as_bytes());
    let branches = Op::LocalBranches {
        project: project.clone(),
    };
    let switch = |name: &str| Op::SwitchBranch {
        project: project.clone(),
        current: Some("main".into()),
        branch: name.to_owned(),
    };
    let reader = pair(
        &client,
        &relay,
        "Reader",
        Permissions {
            control: true,
            manage: false,
        },
    );
    let mut old = Device::connect(&relay, &reader, "Reader", true);
    assert_eq!(
        old.call(&mut [], None, branches.clone()),
        ReplyResult::Err(ApiError::Unsupported {})
    );
    drop(old);
    let mut d = Device::connect_with(&relay, &reader, "Reader", features);
    assert_eq!(
        d.call(&mut [], None, branches),
        ReplyResult::Ok(Resp::LocalBranches {
            current: Some("main".into()),
            branches: vec!["fix/test".into(), "main".into()],
            truncated: false
        })
    );
    let session = "recovery-test".to_owned();
    assert_eq!(
        d.call(
            &mut [],
            None,
            Op::Subscribe {
                feed: Feed::Checkpoints {
                    session: session.clone()
                }
            }
        ),
        ReplyResult::Ok(Resp::Unit {})
    );
    d.take(&mut [], "checkpoints", STEP, |r| match event(r)? {
        Event::Feed {
            value: FeedValue::Checkpoints { items, .. },
            ..
        } if items.first()?.seq == cp.seq => Some(()),
        _ => None,
    });
    let ReplyResult::Ok(Resp::CheckpointPreview { files, preview, .. }) = d.call(
        &mut [],
        None,
        Op::CheckpointPreview {
            session: session.clone(),
            seq: cp.seq,
        },
    ) else {
        panic!("missing preview")
    };
    assert_eq!(files[0].path, "draft");
    assert_eq!(files[0].added, Some(1));
    let restore = Op::CheckpointRestore {
        session,
        live: api::LiveRef {
            key: "missing".into(),
            generation: 99,
        },
        seq: cp.seq,
        preview,
    };
    for op in [
        switch("fix/test"),
        restore.clone(),
        Op::AccountChange {
            change: api::AccountChange::Logout {
                id: "not-a-credential".into(),
            },
        },
    ] {
        assert_eq!(
            d.call(&mut [], Some(d.welcome.next_seq), op),
            ReplyResult::Err(ApiError::NotAllowed {
                need: api::Class::Manage
            })
        );
    }
    no_paths(&d, &sb.root.to_string_lossy());
    drop(d);
    let manager = pair(
        &client,
        &relay,
        "Manager",
        Permissions {
            control: false,
            manage: true,
        },
    );
    let mut d = Device::connect_with(&relay, &manager, "Manager", features);
    let mut seq = d.welcome.next_seq;
    assert!(matches!(
        d.call(&mut [], Some(seq), restore),
        ReplyResult::Err(_)
    ));
    seq += 1;
    for name in ["fix/test", "origin/remote", "HEAD~1", "missing"] {
        assert!(!accepted(d.call(&mut [], Some(seq), switch(name))));
        assert!(matches!(
            d.outcome(&mut [], seq, STEP),
            OutcomeView::Failed { .. }
        ));
        seq += 1;
    }
    assert_eq!(
        std::fs::read_to_string(repo.join("draft")).unwrap(),
        "local\n"
    );
    std::fs::remove_file(repo.join("draft")).unwrap();
    assert!(!accepted(d.call(&mut [], Some(seq), switch("fix/test"))));
    assert_eq!(done(d.outcome(&mut [], seq, STEP)), DoneView::Unit {});
    assert_eq!(git(&repo, &["branch", "--show-current"]).trim(), "fix/test");
}

#[test]
fn team_catalog_and_orchestration_through_the_relay() {
    if !support::isolated_device_test("team_catalog_and_orchestration_through_the_relay") {
        return;
    }
    let sb = Sandbox::new("team", OMP_CONFIG);
    let relay = Relay::start(sb.root.join("relay"));
    let client = sb.client();
    wait_for("gateway link", STEP, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    run(
        &client,
        Mutation::RelaySet {
            url: relay.url(),
            room_key: SecretText::new(relay.key.encode()),
        },
    )
    .unwrap();
    wait_mobile(&client, "relay", |m| m.link == RelayLink::Up);
    let features = &[api::FEATURE_S4, api::FEATURE_TEAM];
    let read = Op::AgentCatalog { project: None };
    let viewer = pair(
        &client,
        &relay,
        "Viewer",
        Permissions {
            control: true,
            manage: false,
        },
    );
    let mut old = Device::connect(&relay, &viewer, "Viewer", true);
    assert_eq!(
        old.call(&mut [], None, read.clone()),
        ReplyResult::Err(ApiError::Unsupported {})
    );
    drop(old);
    let mut reader = Device::connect_with(&relay, &viewer, "Viewer", features);
    assert_eq!(
        reader.call(
            &mut [],
            None,
            Op::Subscribe {
                feed: Feed::Orchestration {}
            }
        ),
        ReplyResult::Ok(Resp::Unit {})
    );
    reader.take(&mut [], "empty team", STEP, |r| match event(r)? {
        Event::Feed {
            value:
                FeedValue::Orchestration {
                    rows,
                    truncated: false,
                },
            ..
        } if rows.is_empty() => Some(()),
        _ => None,
    });
    let delete = |target| Op::AgentChange {
        target,
        change: api::AgentChange::Delete {},
    };
    assert_eq!(
        reader.call(
            &mut [],
            Some(reader.welcome.next_seq),
            delete("not-a-path".into())
        ),
        ReplyResult::Err(ApiError::NotAllowed {
            need: api::Class::Manage
        })
    );
    drop(reader);

    let manager = pair(
        &client,
        &relay,
        "Manager",
        Permissions {
            control: false,
            manage: true,
        },
    );
    let mut phone = Device::connect_with(&relay, &manager, "Manager", features);
    let personal = |d: &mut Device| {
        let ReplyResult::Ok(Resp::AgentCatalog { dirs, .. }) = d.call(&mut [], None, read.clone())
        else {
            panic!("catalog unavailable")
        };
        dirs.into_iter().find(|dir| dir.scope == "User").unwrap()
    };
    let mut seq = phone.welcome.next_seq;
    let dir = personal(&mut phone);
    let create = Op::AgentChange {
        target: dir.id,
        change: api::AgentChange::Create {
            name: "review-me".into(),
            description: "Review".into(),
            model: Some("@smol".into()),
            body: "Check the output.".into(),
        },
    };
    assert!(!accepted(phone.call(&mut [], Some(seq), create)));
    assert_eq!(done(phone.outcome(&mut [], seq, STEP)), DoneView::Unit {});
    seq += 1;
    let find = |phone: &mut Device| {
        personal(phone)
            .agents
            .into_iter()
            .find(|a| a.name == "review-me")
            .unwrap()
    };
    let agent = find(&mut phone);
    let edit = Op::AgentChange {
        target: agent.id,
        change: api::AgentChange::Model {
            model: Some("openai/gpt-5:high, @smol".into()),
        },
    };
    assert!(!accepted(phone.call(&mut [], Some(seq), edit)));
    assert_eq!(done(phone.outcome(&mut [], seq, STEP)), DoneView::Unit {});
    seq += 1;
    let agent = find(&mut phone);
    assert_eq!(agent.model.as_deref(), Some("openai/gpt-5:high, @smol"));
    assert_eq!(agent.prompt.as_deref(), Some("Check the output."));
    let path = sb.agent().join("agents/review-me.md");
    std::fs::write(&path, "changed by desktop").unwrap();
    assert!(!accepted(phone.call(&mut [], Some(seq), delete(agent.id))));
    assert!(matches!(
        phone.outcome(&mut [], seq, STEP),
        OutcomeView::Failed { .. }
    ));
    assert_eq!(std::fs::read_to_string(path).unwrap(), "changed by desktop");
}

#[test]
fn workspace_settings_through_the_relay() {
    use api::{WorkspaceChange as Change, WorkspaceSwitch as Switch};
    if !support::isolated_device_test("workspace_settings_through_the_relay") {
        return;
    }
    let sb = Sandbox::new("wsp", OMP_CONFIG);
    let relay = Relay::start(sb.root.join("relay"));
    let client = sb.client();
    wait_for("gateway link", STEP, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    run(
        &client,
        Mutation::RelaySet {
            url: relay.url(),
            room_key: SecretText::new(relay.key.encode()),
        },
    )
    .expect("relay set");
    wait_mobile(&client, "relay", |m| m.link == RelayLink::Up);
    let features = &[api::FEATURE_S4, api::FEATURE_WORKSPACE];
    let read = Op::Subscribe {
        feed: Feed::Workspace {},
    };
    let toggle = Change::Switch {
        key: Switch::Checkpoints,
        on: true,
    };
    let viewer = pair(
        &client,
        &relay,
        "Reader",
        Permissions {
            control: true,
            manage: false,
        },
    );
    let mut old = Device::connect(&relay, &viewer, "Reader", true);
    assert_eq!(
        old.call(&mut [], None, read.clone()),
        ReplyResult::Err(ApiError::Unsupported {})
    );
    drop(old);
    let mut reader = Device::connect_with(&relay, &viewer, "Reader", features);
    assert!(matches!(
        reader.call(&mut [], None, read.clone()),
        ReplyResult::Ok(Resp::Unit {})
    ));
    assert_eq!(
        reader.call(
            &mut [],
            Some(reader.welcome.next_seq),
            Op::WorkspaceSet { change: toggle }
        ),
        ReplyResult::Err(ApiError::NotAllowed {
            need: api::Class::Manage
        })
    );
    drop(reader);

    let phone = pair(
        &client,
        &relay,
        "Manager",
        Permissions {
            control: true,
            manage: true,
        },
    );
    let mut d = Device::connect_with(&relay, &phone, "Manager", features);
    assert!(matches!(
        d.call(&mut [], None, read),
        ReplyResult::Ok(Resp::Unit {})
    ));
    let changes = [
        toggle,
        Change::Switch {
            key: Switch::FanOut,
            on: false,
        },
        Change::Switch {
            key: Switch::CheckOmp,
            on: false,
        },
        Change::Switch {
            key: Switch::CheckApp,
            on: false,
        },
        Change::Profile {
            profile: api::MemoryProfile::Custom,
        },
        Change::Limit {
            key: api::MemoryLimit::CacheSecs,
            value: 188,
        },
        Change::Backup {
            interval: api::SyncInterval::Daily,
        },
        Change::Sync {
            interval: api::SyncInterval::ThirtyMinutes,
        },
    ];
    for (seq, change) in (d.welcome.next_seq..).zip(changes) {
        let op = Op::WorkspaceSet { change };
        assert!(!accepted(d.call(&mut [], Some(seq), op.clone())));
        assert_eq!(done(d.outcome(&mut [], seq, STEP)), DoneView::Unit {});
        assert!(accepted(d.call(&mut [], Some(seq), op)));
    }
    d.take(
        &mut [],
        "effective workspace policy",
        STEP,
        |r| match event(r)? {
            Event::Feed {
                value:
                    FeedValue::Workspace {
                        enabled, effective, ..
                    },
                ..
            } if enabled.contains(&Switch::Checkpoints)
                && !enabled.contains(&Switch::FanOut)
                && effective.cache_secs == 188 =>
            {
                Some(())
            }
            _ => None,
        },
    );
    let stored =
        deck_core::config::parse_config(&std::fs::read(&sb.profile.settings).unwrap()).unwrap();
    assert!(stored.checkpoints && !stored.agent_tools.fan_out);
    assert!(!stored.check_updates && !stored.check_app_updates);
    assert_eq!(stored.memory.custom.cache_secs, 188);
    assert_eq!(
        stored.drive_backup_interval,
        deck_core::config::SyncInterval::Daily
    );
    assert_eq!(
        stored.project_sync_interval,
        deck_core::config::SyncInterval::Every30Minutes
    );
    support::device::edit_settings(&client, |cfg| cfg.memory.custom.cache_secs = 111);
    d.take(
        &mut [],
        "desktop edits reach the phone",
        STEP,
        |r| match event(r)? {
            Event::Feed {
                value: FeedValue::Workspace { custom, .. },
                ..
            } if custom.cache_secs == 111 => Some(()),
            _ => None,
        },
    );
}

#[test]
fn mobile_admin_through_the_relay() {
    use deck_core::backup::{
        Destination, Parts,
        server::{Protocol, ServerAccount, ServerAuth, ServerConfig, ServerStore},
    };
    if !support::isolated_device_test("mobile_admin_through_the_relay") {
        return;
    }
    let sb = Sandbox::new("adm", OMP_CONFIG);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    // Withhold the FTP greeting so cancellation can target an actual in-flight project backup.
    ServerStore::at(sb.root.join("config/omp-deck/backup-server.json"))
        .save(&ServerAccount {
            config: ServerConfig {
                protocol: Protocol::Ftp,
                host: "127.0.0.1".into(),
                port: listener.local_addr().unwrap().port(),
                auth: ServerAuth::Password {
                    user: "private-login".into(),
                    password: "private-password".into(),
                },
                folder: "private-folder".into(),
                pinned: None,
            },
            last_backup: None,
            synced_fingerprint: None,
        })
        .unwrap();
    let project = sb.proj();
    std::fs::create_dir_all(project.join(".omp")).unwrap();
    std::fs::write(project.join(".omp/config.yml"), OMP_CONFIG).unwrap();
    let relay = Relay::start(sb.root.join("relay"));
    let client = sb.client();
    wait_for("gateway link", STEP, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    run(
        &client,
        Mutation::RelaySet {
            url: relay.url(),
            room_key: SecretText::new(relay.key.encode()),
        },
    )
    .unwrap();
    wait_mobile(&client, "relay", |m| m.link == RelayLink::Up);
    let read = Op::Subscribe {
        feed: Feed::Admin {},
    };
    let features = &[api::FEATURE_S4, api::FEATURE_ADMIN];
    let viewer = pair(
        &client,
        &relay,
        "Reader",
        Permissions {
            control: true,
            manage: false,
        },
    );
    let mut old = Device::connect(&relay, &viewer, "Reader", true);
    assert_eq!(
        old.call(&mut [], None, read.clone()),
        ReplyResult::Err(ApiError::Unsupported {})
    );
    assert_eq!(
        old.call(&mut [], None, Op::PushTest {}),
        ReplyResult::Err(ApiError::Unsupported {})
    );
    drop(old);
    let mut reader = Device::connect_with(&relay, &viewer, "Reader", features);
    assert!(matches!(
        reader.call(&mut [], None, read.clone()),
        ReplyResult::Ok(Resp::Unit {})
    ));
    assert!(matches!(
        reader.call(&mut [], None, Op::PushTest {}),
        ReplyResult::Err(ApiError::BadRequest { .. })
    ));
    for op in [
        Op::AttachmentQuota { gib: 12 },
        Op::BackupDestination {
            target: "other".into(),
        },
        Op::BackupCancel { job: "old".into() },
    ] {
        assert_eq!(
            reader.call(&mut [], Some(reader.welcome.next_seq), op),
            ReplyResult::Err(ApiError::NotAllowed {
                need: api::Class::Manage
            })
        );
    }
    drop(reader);
    let phone = pair(
        &client,
        &relay,
        "Manager",
        Permissions {
            control: true,
            manage: true,
        },
    );
    let mut d = Device::connect_with(&relay, &phone, "Manager", features);
    assert!(matches!(
        d.call(&mut [], None, read),
        ReplyResult::Ok(Resp::Unit {})
    ));
    let target = d.take(&mut [], "saved server", STEP, |r| match event(r)? {
        Event::Feed {
            value:
                v @ FeedValue::Admin {
                    alternative: Some(_),
                    ..
                },
            ..
        } => {
            assert!(!format!("{v:?}").contains("private-"));
            let FeedValue::Admin { alternative, .. } = v else {
                unreachable!()
            };
            alternative
        }
        _ => None,
    });
    let mut seq = d.welcome.next_seq;
    for gib in [0, 101] {
        assert!(matches!(
            d.call(&mut [], Some(seq), Op::AttachmentQuota { gib }),
            ReplyResult::Err(ApiError::BadRequest { .. })
        ));
    }
    for op in [
        Op::AttachmentQuota { gib: 1 },
        Op::AttachmentQuota { gib: 100 },
        Op::BackupDestination {
            target: target.clone(),
        },
    ] {
        assert!(!accepted(d.call(&mut [], Some(seq), op.clone())));
        assert_eq!(done(d.outcome(&mut [], seq, STEP)), DoneView::Unit {});
        assert!(accepted(d.call(&mut [], Some(seq), op)));
        seq += 1;
    }
    let cfg =
        deck_core::config::parse_config(&std::fs::read(&sb.profile.settings).unwrap()).unwrap();
    assert_eq!(cfg.attachment_quota_gib, 100);
    assert_eq!(cfg.backup_destination, Destination::Server);
    assert!(matches!(
        d.call(&mut [], Some(seq), Op::BackupDestination { target }),
        ReplyResult::Err(ApiError::BadRequest { .. })
    ));
    seq += 1;
    let work = client.mutate(Mutation::ProjectBackup {
        project,
        parts: Parts {
            omp: true,
            sessions: false,
            memory: false,
        },
        excluded: Default::default(),
        force: true,
    });
    work.accepted.wait(STEP).unwrap().unwrap();
    let job = d.take(
        &mut [],
        "cancellable project backup",
        STEP,
        |r| match event(r)? {
            Event::Feed {
                value:
                    FeedValue::Admin {
                        job: Some(j),
                        quota_gib: 100,
                        using_server: true,
                        ..
                    },
                ..
            } if j.cancellable => Some(j.id),
            _ => None,
        },
    );
    assert!(matches!(
        d.call(
            &mut [],
            Some(seq),
            Op::BackupCancel {
                job: "stale".into()
            }
        ),
        ReplyResult::Err(ApiError::BadRequest { .. })
    ));
    seq += 1;
    let cancel = Op::BackupCancel { job };
    assert!(!accepted(d.call(&mut [], Some(seq), cancel.clone())));
    assert_eq!(done(d.outcome(&mut [], seq, STEP)), DoneView::Unit {});
    drop(listener);
    assert!(matches!(
        work.outcome.wait(STEP),
        Some(Ok(deck_service::gateway::protocol::Outcome::Cancelled))
    ));
    assert!(accepted(d.call(&mut [], Some(seq), cancel)));
}

/// The first session of every `sessions` feed value `d` gets, until one matches `want`.
fn first_session(d: &mut Device, what: &str, want: (&str, bool)) -> String {
    d.take(&mut [], what, STEP, |r| {
        let Record::Event(body) = r else {
            return None;
        };
        match event(r)? {
            Event::Feed {
                value: FeedValue::Sessions { sessions, .. },
                ..
            } => sessions
                .first()
                .filter(|s| (s.id.as_str(), s.bookmarked) == want)
                .map(|_| String::from_utf8_lossy(body).into_owned()),
            _ => None,
        }
    })
}

/// Bookmarks from the phone (feature `bookmarks`): `set_bookmark` pins through omp (the desktop's
/// source), the `sessions` page of a bookmarks device puts the bookmarked session first with its
/// flag, a device without the feature keeps newest-first and never sees a flag, and removing the
/// bookmark restores the order.
#[test]
fn phone_bookmarks_pin_through_omp() {
    if !support::isolated_device_test("phone_bookmarks_pin_through_omp") {
        return;
    }
    if which(if cfg!(windows) { "omp.exe" } else { "omp" }).is_none() {
        eprintln!("skipped: omp is not installed");
        return;
    }
    let sb = Sandbox::new("rdb", OMP_CONFIG);
    sb.report_failures();
    sb.seed_session("bm-old");
    sb.seed_session("bm-new");
    std::fs::File::options()
        .write(true)
        .open(sb.profile.sessions_root.join("--proj--/bm-old.jsonl"))
        .expect("old session")
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))
        .expect("age the old session");
    let relay = Relay::start(sb.root.join("relay"));
    let client = sb.client();
    wait_for("the gateway link", STEP, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    run(
        &client,
        Mutation::RelaySet {
            url: relay.url(),
            room_key: SecretText::new(relay.key.encode()),
        },
    )
    .expect("relay set");
    wait_mobile(&client, "the relay link", |m| m.link == RelayLink::Up);
    let control = Permissions {
        control: true,
        manage: false,
    };
    let phone = pair(&client, &relay, "Bookmark phone", control);
    let plain = pair(&client, &relay, "Plain phone", control);
    let feed = Feed::Sessions {
        project: api::project_id(sb.proj().to_string_lossy().as_bytes()),
        limit: 1,
    };
    let subscribe = |d: &mut Device| {
        let r = d.call(&mut [], None, Op::Subscribe { feed: feed.clone() });
        assert!(matches!(r, ReplyResult::Ok(Resp::Unit {})), "{r:?}");
    };
    let mut d = Device::connect_with(
        &relay,
        &phone,
        "Bookmark phone",
        &[
            api::FEATURE_S4,
            api::FEATURE_BOOKMARKS,
            api::FEATURE_SESSION_INDEX,
        ],
    );
    subscribe(&mut d);
    first_session(&mut d, "newest first without bookmarks", ("bm-new", false));
    assert_eq!(
        d.call(
            &mut [],
            None,
            Op::Subscribe {
                feed: Feed::SessionIndex { offset: 0 }
            }
        ),
        ReplyResult::Ok(Resp::Unit {}),
    );
    let index_revision = |d: &mut Device, pinned| {
        d.take(&mut [], "session index bookmark", STEP, |r| {
            match event(r)? {
                Event::Feed {
                    value:
                        FeedValue::SessionIndex {
                            revision, entries, ..
                        },
                    ..
                } if entries
                    .iter()
                    .any(|e| e.session.id == "bm-old" && e.session.bookmarked == pinned) =>
                {
                    Some(revision)
                }
                _ => None,
            }
        })
    };
    let unpinned_revision = index_revision(&mut d, false);

    let mut seq = d.welcome.next_seq;
    let mut set = |d: &mut Device, bookmarked| {
        let sent = seq;
        seq += 1;
        let op = Op::SetBookmark {
            session: "bm-old".into(),
            bookmarked,
        };
        assert!(!accepted(d.call(&mut [], Some(sent), op)));
        assert_eq!(
            done(d.outcome(&mut [], sent, STEP)),
            DoneView::Unit {},
            "set_bookmark {bookmarked}"
        );
    };
    set(&mut d, true);
    let pins = std::fs::read_to_string(sb.agent().join("session-pins.json")).expect("omp's pins");
    assert!(pins.contains("\"bm-old\""), "pinned through omp: {pins}");
    first_session(&mut d, "the bookmarked session first", ("bm-old", true));
    let pinned_revision = index_revision(&mut d, true);
    assert_ne!(pinned_revision, unpinned_revision);

    // A device that did not announce `bookmarks`: newest first, no flag.
    let mut p = Device::connect_with(&relay, &plain, "Plain phone", &[api::FEATURE_S4]);
    subscribe(&mut p);
    let raw = first_session(&mut p, "newest first for a plain device", ("bm-new", false));
    assert!(!raw.contains("bookmarked"), "{raw}");

    set(&mut d, false);
    first_session(&mut d, "newest first again", ("bm-new", false));
    assert_ne!(index_revision(&mut d, false), pinned_revision);
}

#[test]
fn session_index_pages_the_desktop_session_list() {
    if !support::isolated_device_test("session_index_pages_the_desktop_session_list") {
        return;
    }
    let sb = Sandbox::new("rdi", OMP_CONFIG);
    sb.report_failures();
    // Windows resolves the profile through Known Folders, not the sandbox's USERPROFILE.
    // These are header labels only; neither project directory needs to exist.
    let home = dirs::home_dir().expect("desktop home");
    let main_cwd = home.join("index-project");
    let old_cwd = home.join("old-project");
    for i in 0..501 {
        sb.seed_session_in(&format!("row-{i:03}"), &main_cwd);
    }
    let old_file = sb.profile.sessions_root.join("--old--/old.jsonl");
    std::fs::create_dir_all(old_file.parent().unwrap()).unwrap();
    let header = |id: &str| serde_json::json!({"type":"session","id":id,"cwd":old_cwd,"timestamp":"2025-01-01T00:00:00Z"});
    let old_header = header("old");
    std::fs::write(
        &old_file,
        format!("{old_header}\n{{\"type\":\"title\",\"title\":\"Old project session\"}}\n"),
    )
    .unwrap();
    std::fs::File::options()
        .write(true)
        .open(&old_file)
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        .unwrap();
    std::fs::write(
        old_file.with_file_name("stub.jsonl"),
        format!("{}\n", header("stub")),
    )
    .unwrap();
    std::fs::write(sb.agent().join("session-pins.json"), br#"["row-500"]"#).unwrap();

    let relay = Relay::start(sb.root.join("relay"));
    let client = sb.client();
    wait_for("the gateway link", STEP, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    run(
        &client,
        Mutation::RelaySet {
            url: relay.url(),
            room_key: SecretText::new(relay.key.encode()),
        },
    )
    .expect("relay set");
    wait_mobile(&client, "the relay link", |m| m.link == RelayLink::Up);
    let phone = pair(
        &client,
        &relay,
        "Index phone",
        Permissions {
            control: false,
            manage: false,
        },
    );
    for features in [[api::FEATURE_S4], [api::FEATURE_SESSION_INDEX]] {
        let mut d = Device::connect_with(&relay, &phone, "Index phone", &features);
        for op in [
            Op::Subscribe {
                feed: Feed::SessionIndex { offset: 0 },
            },
            Op::Unsubscribe {
                feed: Feed::SessionIndex { offset: 0 },
            },
        ] {
            assert_eq!(
                d.call(&mut [], None, op),
                ReplyResult::Err(ApiError::Unsupported {})
            );
        }
    }
    // The index has bookmark bits even without the separate feature for changing bookmarks.
    let mut d = Device::connect_with(
        &relay,
        &phone,
        "Index phone",
        &[api::FEATURE_S4, api::FEATURE_SESSION_INDEX],
    );
    assert!(
        d.welcome
            .features
            .iter()
            .any(|f| f == api::FEATURE_SESSION_INDEX)
    );
    let subscribe = |d: &mut Device, offset| {
        assert_eq!(
            d.call(
                &mut [],
                None,
                Op::Subscribe {
                    feed: Feed::SessionIndex { offset }
                }
            ),
            ReplyResult::Ok(Resp::Unit {}),
        );
    };
    fn page(
        d: &mut Device,
        offset: u32,
        accept: impl Fn(u32, &str, &[api::SessionIndexEntry]) -> bool,
    ) -> (u32, String, Vec<api::SessionIndexEntry>) {
        d.take(&mut [], "session index page", STEP, |r| match event(r)? {
            Event::Feed {
                feed: Feed::SessionIndex { offset: key },
                value:
                    FeedValue::SessionIndex {
                        offset: value,
                        total,
                        revision,
                        entries,
                    },
            } if key == offset && accept(total, &revision, &entries) => {
                assert_eq!(value, offset);
                Some((total, revision, entries))
            }
            _ => None,
        })
    }
    let has_pin = |entries: &[api::SessionIndexEntry]| {
        entries
            .iter()
            .any(|e| e.session.id == "row-500" && e.session.bookmarked)
    };
    let main = api::project_id(main_cwd.to_string_lossy().as_bytes());
    let old = api::project_id(old_cwd.to_string_lossy().as_bytes());
    subscribe(&mut d, 0);
    let (_, first_revision, mut entries) = page(&mut d, 0, |total, _, _| total == 502);
    assert_eq!(entries.len(), 500);
    subscribe(&mut d, 500);
    // Pins are initially read on a worker. Once the second page shows the pin, both
    // subscriptions must report the same current revision.
    let (total, revision, tail) = page(&mut d, 500, |_, _, entries| has_pin(entries));
    assert_eq!(total, 502);
    if revision != first_revision {
        entries = page(&mut d, 0, |_, r, _| r == revision).2;
    }
    entries.extend(tail);
    let mut expected: Vec<_> = (0..501)
        .map(|i| (main.clone(), format!("row-{i:03}")))
        .collect();
    let edited_page = if main < old { 500 } else { 0 };
    expected.push((old, "old".into()));
    expected.sort_unstable();
    assert_eq!(
        entries
            .iter()
            .map(|e| (&e.project, &e.session.id))
            .collect::<Vec<_>>(),
        expected.iter().map(|(p, id)| (p, id)).collect::<Vec<_>>(),
    );
    let old = entries.iter().find(|e| e.session.id == "old").unwrap();
    assert_eq!(
        old.display,
        format!("~{}old-project", std::path::MAIN_SEPARATOR)
    );
    assert_eq!(old.session.title.as_deref(), Some("Old project session"));
    assert!(!old.worktree);
    assert!(entries.iter().all(|e| !e.session.stub && e.model.is_none()));
    no_path_in(&entries, &sb.root.to_string_lossy());

    // Follow an add and a remove on an already subscribed page.
    sb.seed_session_in("row-999", &main_cwd);
    let (_, added_revision, _) = page(&mut d, 0, |total, _, _| total == 503);
    assert_ne!(added_revision, revision);
    std::fs::remove_file(sb.profile.sessions_root.join("--proj--/row-999.jsonl")).unwrap();
    let (_, removed_revision, _) = page(&mut d, 0, |total, _, _| total == 502);
    assert_ne!(removed_revision, added_revision);

    // An edit does not change the total, but invalidates previously retained pages.
    std::fs::write(
        &old_file,
        format!("{old_header}\n{{\"type\":\"title\",\"title\":\"Edited old session\"}}\n"),
    )
    .unwrap();
    let (_, edited_revision, _) = page(&mut d, edited_page, |total, _, entries| {
        total == 502
            && entries
                .iter()
                .any(|e| e.session.title.as_deref() == Some("Edited old session"))
    });
    assert_ne!(edited_revision, removed_revision);
}

/// What a phone holds of a transcript after `value`: the PWA's merge (`client.ts` `#onFeed`).
fn merge_transcript(held: &mut Option<(u64, Vec<String>)>, value: FeedValue) {
    let FeedValue::Transcript {
        start,
        items,
        reset,
    } = value
    else {
        panic!("not a transcript value");
    };
    let items: Vec<String> = items
        .into_iter()
        .map(|item| match item {
            api::Item::User { text, .. } => text,
            other => panic!("unexpected transcript item {other:?}"),
        })
        .collect();
    let Some((at, list)) = held.as_mut().filter(|_| !reset) else {
        *held = Some((start, items));
        return;
    };
    let end = start + items.len() as u64;
    let have = *at + list.len() as u64;
    if start < *at && (*at..=have).contains(&end) {
        // Older items in front: the rest stays.
        let keep = list.split_off((end - *at) as usize);
        *held = Some((start, items.into_iter().chain(keep).collect()));
    } else if start < *at || start > have {
        *held = Some((start, items));
    } else {
        let keep = list.split_off(((end - *at) as usize).min(list.len()));
        list.truncate((start - *at) as usize);
        list.extend(items);
        list.extend(keep);
    }
}

#[test]
fn reply_images_are_scoped_to_the_subscribed_transcript() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use serde_json::json;
    use std::io::Write as _;

    if !support::isolated_device_test("reply_images_are_scoped_to_the_subscribed_transcript") {
        return;
    }
    // Windows TEMP is under hidden AppData; keep Unix sockets on their short /tmp paths.
    let parent = cfg!(windows).then(|| std::env::current_dir().unwrap());
    let sb = Sandbox::new_in("rdimg", OMP_CONFIG, parent);
    sb.report_failures();
    sb.seed_session("pictures");
    sb.seed_session("unrelated");
    let relative = "A youtube rvx/work/port-out/yt-163-m160/device/caption-pair.png";
    let path = sb.proj().join(relative);
    let png = support::fake_model::gradient_png(32);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &png).unwrap();
    std::fs::write(sb.proj().join("fake.png"), "<html>not a PNG</html>").unwrap();
    std::fs::write(sb.root.join("proof.png"), &png).unwrap();
    std::fs::write(sb.root.join("not-an-image.png"), b"<html>").unwrap();
    let alt = "English and Korean bilingual captions wrapping at sentence boundaries";
    let tag = format!(r#"<img src="{relative}" alt="{alt}">"#);
    let markdown = format!("![second]({})", relative.replace(' ', "%20"));
    let nested = format!(r#"<IMG loading="lazy" SRC = "{relative}" alt="third">"#);
    let text = format!(
        "Before\n\n{tag}\n\nAfter\n<img src='fake.png'>\n<img src='missing.jpg'>\n\
        ```text\n<img src='code.png'>\n```\n<img src='../../proof.png' width='480'>\n<img src='../../not-an-image.png'>\n<img src='https://example.org/x.png'>\n<img src='a.svg'>\n\n\
        \u{1d11e} inline {markdown} and {nested}.\n```html\n<figure>{tag}</figure>\n```"
    );
    let parts = json!([
        {"type":"text","text":text},
        {"type":"toolCall","name":"write","id":"out","arguments":{"path":"out://reply.md","content":tag}},
        {"type":"toolCall","name":"write","id":"file","arguments":{"path":"index.html","content":tag}}
    ]);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(sb.profile.sessions_root.join("--proj--/pictures.jsonl"))
        .unwrap();
    writeln!(file, r#"{{"type":"message","id":"u","parentId":null,"message":{{"role":"user","details":{{"role":"assistant"}},"content":{}}}}}"#, json!(tag)).unwrap();
    writeln!(file, r#"{{"type":"message","id":"a","parentId":"u","message":{{"role":"assistant","content":{parts}}}}}"#).unwrap();
    drop(file);

    let relay = Relay::start(sb.root.join("relay"));
    let client = sb.client();
    wait_for("gateway", STEP, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    run(
        &client,
        Mutation::RelaySet {
            url: relay.url(),
            room_key: SecretText::new(relay.key.encode()),
        },
    )
    .unwrap();
    wait_mobile(&client, "relay", |m| m.link == RelayLink::Up);
    let phone = pair(
        &client,
        &relay,
        "View phone",
        Permissions {
            control: false,
            manage: false,
        },
    );
    let mut d = Device::connect_with(&relay, &phone, "View phone", &[api::FEATURE_S4]);
    let feed = Feed::Transcript {
        session: "pictures".into(),
        agent: None,
        tail: 50,
    };
    wait_for("session scan", STEP, || {
        match d.call(&mut [], None, Op::Subscribe { feed: feed.clone() }) {
            ReplyResult::Ok(Resp::Unit {}) => Some(()),
            ReplyResult::Err(ApiError::NotFound { .. }) => None,
            other => panic!("{other:?}"),
        }
    });
    let items = d.take(&mut [], "reply images", STEP, |r| match event(r)? {
        Event::Feed {
            value: FeedValue::Transcript { items, .. },
            ..
        } if !items.is_empty() => Some(items),
        _ => None,
    });
    let [
        api::Item::User { .. },
        api::Item::Assistant {
            text: sent,
            previews,
            ..
        },
        api::Item::ToolCall { previews: out, .. },
        api::Item::ToolCall { previews: file, .. },
    ] = items.as_slice()
    else {
        panic!("{items:?}")
    };
    assert_eq!(sent, &text);
    assert!(file.is_empty());
    let [
        image,
        fake,
        missing,
        outside,
        invalid,
        second,
        third,
        figure,
    ] = previews.as_slice()
    else {
        panic!("{previews:?}")
    };
    assert_eq!((image.line, image.alt.as_str()), (2, alt));
    let utf16 = text.encode_utf16().collect::<Vec<_>>();
    for (preview, expected) in [(second, &markdown), (third, &nested), (figure, &tag)] {
        let span = preview.start.unwrap() as usize..preview.end.unwrap() as usize;
        assert_eq!(String::from_utf16(&utf16[span]).unwrap(), *expected);
    }
    assert_eq!(second.line, third.line);
    assert_eq!(third.image.blob, image.image.blob);
    assert_eq!(out[0].line, 0);
    assert_ne!(image.image.blob, out[0].image.blob);
    let blob = |session: &str, id: &str| Op::Blob {
        session: session.into(),
        agent: None,
        blob: id.into(),
    };
    assert_eq!(outside.outside.as_deref(), Some("../../proof.png"));
    assert!(outside.image.blob.starts_with("x-"));
    let reveal = format!("show-{}", outside.image.blob);
    assert!(matches!(
        d.call(&mut [], None, blob("pictures", &reveal)),
        ReplyResult::Err(ApiError::NotAllowed {
            need: api::Class::Control
        })
    ));
    for reply in [image, second, &out[0]] {
        let id = &reply.image.blob;
        assert!(id.starts_with("p-") && !id.contains(relative));
        let ReplyResult::Ok(Resp::Download {
            download,
            mime,
            size,
            ..
        }) = d.call(&mut [], None, blob("pictures", id))
        else {
            panic!("missing {id}")
        };
        assert_eq!(mime, "image/png");
        assert_eq!(size, png.len() as u64);
        let ReplyResult::Ok(Resp::Chunk { data, eof: true }) = d.call(
            &mut [],
            None,
            Op::Download {
                download,
                offset: 0,
            },
        ) else {
            panic!("download failed")
        };
        assert_eq!(STANDARD.decode(data).unwrap(), png);
    }
    let set_control = |control| {
        run(
            &client,
            Mutation::DeviceSetPermissions {
                id: phone.id.clone(),
                permissions: Permissions {
                    control,
                    manage: false,
                },
            },
        )
        .unwrap();
    };
    set_control(true);
    let ReplyResult::Ok(Resp::Download { download, .. }) =
        d.call(&mut [], None, blob("pictures", &reveal))
    else {
        panic!("explicit reveal did not return a download");
    };
    let chunk = || Op::Download {
        download: download.clone(),
        offset: 0,
    };
    set_control(false);
    assert!(matches!(
        d.call(&mut [], None, chunk()),
        ReplyResult::Err(ApiError::NotAllowed {
            need: api::Class::Control
        })
    ));
    set_control(true);
    let ReplyResult::Ok(Resp::Chunk { data, eof: true }) = d.call(&mut [], None, chunk()) else {
        panic!("missing outside preview bytes");
    };
    assert_eq!(STANDARD.decode(data).unwrap(), png);
    for op in [
        blob("pictures", relative),
        blob("pictures", "p-0000000000000000"),
        blob("pictures", &outside.image.blob),
        blob("pictures", &outside.image.blob.replace("x-", "p-")),
        blob("unrelated", &reveal),
        blob("pictures", &format!("show-{}", invalid.image.blob)),
        blob("pictures", &fake.image.blob),
        blob("pictures", &missing.image.blob),
        blob("unrelated", &image.image.blob),
    ] {
        assert!(matches!(
            d.call(&mut [], None, op),
            ReplyResult::Err(ApiError::BadRequest { .. } | ApiError::NotFound { .. })
        ));
    }
    assert!(matches!(
        d.call(&mut [], None, Op::Unsubscribe { feed }),
        ReplyResult::Ok(Resp::Unit {})
    ));
    assert!(matches!(
        d.call(&mut [], None, blob("pictures", &image.image.blob)),
        ReplyResult::Err(ApiError::NotFound { .. })
    ));
    assert!(matches!(
        d.call(&mut [], None, blob("pictures", &reveal)),
        ReplyResult::Err(ApiError::NotFound { .. })
    ));
    no_paths(&d, &sb.root.to_string_lossy());
}

/// A large session opens from its end: the phone gets the newest items of a transcript whose
/// file is too big to index quickly, the older ones the tail asks for follow, a longer tail
/// reaches the first item at position 0 ("nothing earlier"), and appends keep arriving.
#[test]
fn a_large_session_opens_from_its_end() {
    use std::io::Write as _;
    if !support::isolated_device_test("a_large_session_opens_from_its_end") {
        return;
    }
    const PROMPTS: usize = 150;
    let sb = Sandbox::new("rdt", OMP_CONFIG);
    sb.report_failures();
    sb.seed_session("tail-open");
    let path = sb.profile.sessions_root.join("--proj--/tail-open.jsonl");
    // omp's on-disk key order: the entry discriminator is read at the line start.
    let prompt = |i: usize, parent: Option<String>| {
        format!(
            r#"{{"type":"message","id":"u{i}","parentId":{},"message":{{"role":"user","content":"prompt {i}"}}}}"#,
            serde_json::json!(parent)
        )
    };
    {
        // Each prompt is followed by 64 KiB the transcript does not show (10 MiB in all), so
        // the end of the file holds fewer prompts than the phone asks for.
        let filler = "x".repeat(64 * 1024);
        let mut file = std::io::BufWriter::new(
            std::fs::File::options()
                .append(true)
                .open(&path)
                .expect("session file"),
        );
        for i in 0..PROMPTS {
            let parent = i.checked_sub(1).map(|n| format!("f{n}"));
            writeln!(file, "{}", prompt(i, parent)).expect("prompt");
            writeln!(
                file,
                r#"{{"type":"custom","customType":"pad","id":"f{i}","parentId":"u{i}","data":"{filler}"}}"#
            )
            .expect("filler");
        }
        file.flush().expect("flush");
    }
    let relay = Relay::start(sb.root.join("relay"));
    let client = sb.client();
    wait_for("the gateway link", STEP, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    run(
        &client,
        Mutation::RelaySet {
            url: relay.url(),
            room_key: SecretText::new(relay.key.encode()),
        },
    )
    .expect("relay set");
    wait_mobile(&client, "the relay link", |m| m.link == RelayLink::Up);
    let control = Permissions {
        control: true,
        manage: false,
    };
    let phone = pair(&client, &relay, "Tail phone", control);
    let mut d = Device::connect_with(&relay, &phone, "Tail phone", &[api::FEATURE_S4]);
    let feed = |tail| Feed::Transcript {
        session: "tail-open".into(),
        agent: None,
        tail,
    };
    // What the phone holds once `want` is met.
    let follow = |d: &mut Device, held: &mut Option<(u64, Vec<String>)>, want: &[String]| {
        let end = Instant::now() + STEP;
        while held.as_ref().is_none_or(|(_, list)| list != want) {
            assert!(
                Instant::now() < end,
                "the phone holds {:?}, not {} items ending in {:?}",
                held.as_ref()
                    .map(|(at, list)| (at, list.len(), list.last())),
                want.len(),
                want.last()
            );
            d.poll(SLICE);
            while let Some(i) = d.records.iter().position(|r| {
                matches!(
                    event(r),
                    Some(Event::Feed {
                        value: FeedValue::Transcript { .. },
                        ..
                    })
                )
            }) {
                let record = d.records.remove(i).expect("record");
                if let Some(Event::Feed { value, .. }) = event(&record) {
                    merge_transcript(held, value);
                }
            }
        }
    };
    let names = |range: std::ops::Range<usize>| -> Vec<String> {
        range.map(|i| format!("prompt {i}")).collect()
    };
    let subscribe = |d: &mut Device, tail| {
        let r = d.call(&mut [], None, Op::Subscribe { feed: feed(tail) });
        assert!(matches!(r, ReplyResult::Ok(Resp::Unit {})), "{r:?}");
    };

    // The gateway's first scan lists the session before it can be followed.
    wait_for("the session scan", STEP, || {
        match d.call(&mut [], None, Op::Subscribe { feed: feed(120) }) {
            ReplyResult::Ok(Resp::Unit {}) => Some(()),
            ReplyResult::Err(ApiError::NotFound { .. }) => None,
            other => panic!("{other:?}"),
        }
    });
    let mut held = None;
    follow(&mut d, &mut held, &names(PROMPTS - 120..PROMPTS));
    assert!(
        held.as_ref().is_some_and(|(at, _)| *at > 0),
        "earlier items exist: {:?}",
        held.as_ref().map(|(at, _)| at)
    );

    // An append reaches the phone as one.
    let last = prompt(PROMPTS, Some(format!("f{}", PROMPTS - 1)));
    writeln!(
        std::fs::File::options()
            .append(true)
            .open(&path)
            .expect("session file"),
        "{last}"
    )
    .expect("append");
    follow(&mut d, &mut held, &names(PROMPTS - 120..PROMPTS + 1));

    // "Load earlier": a longer tail is a subscription of its own, and here it reaches the
    // first item.
    let r = d.call(&mut [], None, Op::Unsubscribe { feed: feed(120) });
    assert!(matches!(r, ReplyResult::Ok(Resp::Unit {})), "{r:?}");
    subscribe(&mut d, 500);
    let mut held = None;
    follow(&mut d, &mut held, &names(0..PROMPTS + 1));
    assert_eq!(held.map(|(at, _)| at), Some(0), "nothing earlier");
}

#[cfg(unix)]
mod tree_nav {
    use super::*;
    use serde_json::{Value, json};
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::os::unix::{
        fs::PermissionsExt as _,
        net::{UnixListener, UnixStream},
    };
    use std::path::Path;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    const SEED: &str = "tree-seed";

    fn install_script(sb: &Sandbox) {
        let fake = sb.root.join("bin");
        std::fs::create_dir(&fake).unwrap();
        let omp = fake.join("omp");
        std::fs::write(
            &omp,
            r#"#!/bin/sh
case "$*" in
  *--version*) printf 'omp/19.2.1\n'; exit;;
  '--mode rpc --fork '*)
    file="$PI_CODING_AGENT_DIR/sessions/--proj--/tree-copy.jsonl"
    cp "$PI_CODING_AGENT_DIR/tree-copy.fixture" "$file" || exit 1
    while IFS= read -r line; do
      printf '{"type":"response","id":"2","success":true,"data":{"sessionFile":"%s"}}\n' "$file"
    done
    exit;;
  '--mode rpc '*) exit 1;;
esac
printf '%s\n' "$OMPDECK_CTL_DIR" > "$PI_CODING_AGENT_DIR/ctl-path"
exec sleep 120
"#,
        )
        .unwrap();
        std::fs::set_permissions(&omp, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = std::env::join_paths(
            std::iter::once(fake).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        // SAFETY: this case runs by itself, before any test worker is started.
        unsafe { std::env::set_var("PATH", path) };
    }

    fn write_entry(
        file: &mut std::fs::File,
        id: &str,
        parent: Option<&str>,
        role: &str,
        text: &str,
    ) {
        // Keep omp's on-disk key order: its entry discriminator is read at the line start.
        writeln!(
            file,
            r#"{{"type":"message","id":{},"parentId":{},"timestamp":"2026-10-29T00:00:01Z","message":{{"role":{},"content":{},"stopReason":"stop"}}}}"#,
            json!(id),
            json!(parent),
            json!(role),
            json!([{"type":"text","text":text}]),
        )
        .unwrap();
    }

    fn serve_ctl(mut stream: UnixStream, source: &Path, fork: &Path, fixture: &Path) {
        let snapshot = json!({
            "t":"agents", "pid":std::process::id(), "agents":[], "mainIdle":true,
            "sessionFile":source, "leaf":"a2", "tail":"a2"
        });
        if writeln!(
            stream,
            "{}\n{snapshot}",
            json!({"t":"hello","v":1,"pid":std::process::id()})
        )
        .is_err()
        {
            return;
        }
        for line in BufReader::new(stream.try_clone().unwrap())
            .lines()
            .map_while(Result::ok)
        {
            let cmd: Value = serde_json::from_str(&line).unwrap();
            let mut reply = json!({"t":"reply","rid":cmd["rid"],"ok":true});
            match cmd["t"].as_str().unwrap() {
                "navigate" => match cmd["entryId"].as_str().unwrap() {
                    "u4" => {
                        assert_eq!(cmd["takeEditor"], true);
                        if cmd["summarize"] == true {
                            assert_eq!(cmd["customInstructions"], "Keep the test findings");
                        }
                        reply["leaf"] = json!("a3");
                        reply["value"] = json!({"editorText":"retry wording","editorImages":1,"editorBlobs":[["0123456789abcdef"]]});
                        // A preceding snapshot and the reply may arrive in the same read.
                        if writeln!(stream, "{snapshot}\n{reply}").is_err() {
                            break;
                        }
                        continue;
                    }
                    "a1" => {
                        assert_ne!(cmd["takeEditor"], true);
                        reply["leaf"] = json!("a1");
                        let mut legacy = snapshot.clone();
                        legacy["tail"] = Value::Null;
                        if writeln!(stream, "{reply}\n{legacy}").is_err() {
                            break;
                        }
                        continue;
                    }
                    "a3" => {
                        assert_eq!(cmd["takeEditor"], true);
                        reply["leaf"] = json!("a3");
                        reply["tail"] = json!("u5");
                    }
                    _ => {
                        reply["ok"] = json!(false);
                        reply["error"] = json!("no such entry");
                    }
                },
                "fork_at" => {
                    assert_eq!(cmd["entryId"], "a1");
                    std::fs::copy(fixture, fork).unwrap();
                    reply["newFile"] = json!(fork);
                }
                "subscribe" => {}
                _ => {
                    reply["ok"] = json!(false);
                    reply["error"] = json!("unexpected scripted ctl command");
                }
            }
            if writeln!(stream, "{reply}").is_err() {
                break;
            }
        }
    }

    fn journaled(d: &mut Device, seq: &mut u64, op: Op) -> OutcomeView {
        let sent = *seq;
        *seq += 1;
        assert!(!accepted(d.call(&mut [], Some(sent), op)));
        d.outcome(&mut [], sent, STEP)
    }

    fn transcript(d: &mut Device) -> Vec<String> {
        d.take(&mut [], "a transcript reset", STEP, |r| match event(r)? {
            Event::Feed {
                value:
                    FeedValue::Transcript {
                        reset: true, items, ..
                    },
                ..
            } => Some(
                items
                    .into_iter()
                    .map(|item| match item {
                        api::Item::User { text, .. } | api::Item::Assistant { text, .. } => text,
                        other => panic!("unexpected transcript item {other:?}"),
                    })
                    .collect(),
            ),
            _ => None,
        })
    }

    /// Resumes `SEED` from the phone; the running session and the folder its live-control
    /// socket belongs in.
    fn resume_scripted(sb: &Sandbox, d: &mut Device, seq: &mut u64) -> (api::LiveRef, PathBuf) {
        let DoneView::Session { live } = done(journaled(
            d,
            seq,
            Op::Resume {
                session: SEED.into(),
            },
        )) else {
            panic!("no resumed session");
        };
        let marker = sb.agent().join("ctl-path");
        let ctl = wait_for("the scripted session's control dir", STEP, || {
            let shown = std::fs::read_to_string(&marker).ok()?;
            (!shown.trim().is_empty()).then(|| PathBuf::from(shown.trim()))
        });
        (live, ctl)
    }

    /// omp's agent registry behind a live-control socket: every link gets the current agents
    /// and each later change.
    struct Registry {
        /// The links and the snapshot a new one starts with.
        state: Arc<std::sync::Mutex<(Vec<UnixStream>, String)>>,
        source: PathBuf,
    }

    impl Registry {
        fn snapshot(source: &Path, agents: Value) -> String {
            let v = json!({
                "t":"agents", "pid":std::process::id(), "agents":agents, "mainIdle":true,
                "sessionFile":source
            });
            format!("{v}\n")
        }

        fn serve(ctl: &Path, source: &Path, agents: Value) -> Registry {
            let listener = UnixListener::bind(ctl.join("ctl.sock")).unwrap();
            let first = Registry::snapshot(source, agents);
            let state = Arc::new(std::sync::Mutex::new((Vec::new(), first)));
            let shared = state.clone();
            // Ends with this case's own process.
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let mut stream = stream.unwrap();
                    let lines = BufReader::new(stream.try_clone().unwrap()).lines();
                    {
                        let mut state = shared.lock().unwrap();
                        let hello = json!({"t":"hello","v":1,"pid":std::process::id()});
                        let _ = stream.write_all(format!("{hello}\n{}", state.1).as_bytes());
                        state.0.push(stream.try_clone().unwrap());
                    }
                    let shared = shared.clone();
                    std::thread::spawn(move || {
                        for line in lines.map_while(Result::ok) {
                            let cmd: Value = serde_json::from_str(&line).unwrap();
                            let reply = json!({"t":"reply","rid":cmd["rid"],"ok":true});
                            let _one_writer = shared.lock().unwrap();
                            if stream.write_all(format!("{reply}\n").as_bytes()).is_err() {
                                break;
                            }
                        }
                    });
                }
            });
            Registry {
                state,
                source: source.to_owned(),
            }
        }

        fn says(&self, agents: Value) {
            let mut state = self.state.lock().unwrap();
            state.1 = Registry::snapshot(&self.source, agents);
            let (links, line) = &mut *state;
            links.retain_mut(|s| s.write_all(line.as_bytes()).is_ok());
        }
    }

    /// The phone's agent list and card counts follow omp's own registry, also while nothing is
    /// written to a transcript, and a running omp that has no session file open is still alive.
    #[test]
    fn phone_agents_follow_omps_own_status() {
        if !support::isolated_device_test("tree_nav::phone_agents_follow_omps_own_status") {
            return;
        }
        let sb = Sandbox::new("ta", OMP_CONFIG);
        sb.report_failures();
        install_script(&sb);
        sb.seed_session(SEED);
        let dir = sb.profile.sessions_root.join("--proj--");
        let source = dir.join(format!("{SEED}.jsonl"));
        std::fs::create_dir(dir.join(SEED)).unwrap();
        let answer = |stop: &str| {
            let content = match stop {
                "stop" => json!([{"type":"text","text":"Done."}]),
                _ => {
                    json!([{"type":"toolCall","id":"t1","name":"bash","arguments":{"command":"make"}}])
                }
            };
            format!(
                r#"{{"type":"message","id":"a1","parentId":"u1","timestamp":"2026-10-29T00:00:02Z","message":{{"role":"assistant","content":{content},"stopReason":"{stop}"}}}}"#
            )
        };
        let parked = r#"{"type":"custom","customType":"session_exit","data":{"reason":"dispose","kind":"normal"},"id":"x1","parentId":"a1","timestamp":"2026-10-29T00:00:03Z"}"#;
        for (id, rest) in [
            // Finished and parked by omp.
            ("Worker", format!("{}\n{parked}", answer("stop"))),
            // At work, and missing from omp's registry: only its transcript speaks.
            ("Busy", answer("toolUse")),
        ] {
            std::fs::write(
                dir.join(SEED).join(format!("{id}.jsonl")),
                format!(
                    "{}\n{}\n{rest}\n",
                    json!({"type":"session","version":3,"id":id,"cwd":sb.proj(),"timestamp":"2026-10-29T00:00:00Z"}),
                    r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-10-29T00:00:01Z","message":{"role":"user","content":[{"type":"text","text":"Build it"}]}}"#,
                ),
            )
            .unwrap();
        }
        let relay = Relay::start(sb.root.join("relay"));
        let client = sb.client();
        wait_for("the gateway link", STEP, || {
            matches!(client.link(), Link::Up(_)).then_some(())
        });
        run(
            &client,
            Mutation::RelaySet {
                url: relay.url(),
                room_key: SecretText::new(relay.key.encode()),
            },
        )
        .unwrap();
        wait_mobile(&client, "the relay link", |m| m.link == RelayLink::Up);
        let permissions = Permissions {
            control: true,
            manage: true,
        };
        let phone = pair(&client, &relay, "Agents phone", permissions);
        let mut d = Device::connect_with(&relay, &phone, "Agents phone", &[api::FEATURE_S4]);
        let mut seq = d.welcome.next_seq;
        let (live, ctl) = resume_scripted(&sb, &mut d, &mut seq);
        let worker = |status: &str, activity: Option<&str>| json!([{"id":"Worker","name":"task","status":status,"activity":activity}]);
        let omp = Registry::serve(&ctl, &source, worker("parked", None));
        for feed in [
            Feed::Agents {
                session: SEED.into(),
            },
            Feed::Cards {
                sessions: vec![SEED.into()],
            },
        ] {
            assert!(matches!(
                d.call(&mut [], None, Op::Subscribe { feed }),
                ReplyResult::Ok(Resp::Unit {})
            ));
        }
        // Both feeds must arrive at `Worker`, `Busy` and the counts (running, done, failed).
        let shows = |d: &mut Device,
                     what: &str,
                     worker: (api::AgentStatus, Option<&str>),
                     busy: api::AgentStatus,
                     counts: (u32, u32, u32)| {
            d.take(&mut [], &format!("the list: {what}"), STEP, |r| {
                let Event::Feed {
                    value: FeedValue::Agents { agents, .. },
                    ..
                } = event(r)?
                else {
                    return None;
                };
                let of = |id: &str| agents.iter().find(|a| a.id == id);
                let (w, b) = (of("Worker")?, of("Busy")?);
                ((w.status, w.current.as_deref()) == worker && b.status == busy).then_some(())
            });
            d.take(&mut [], &format!("the card: {what}"), STEP, |r| {
                let Event::Feed {
                    value: FeedValue::Cards { cards, .. },
                    ..
                } = event(r)?
                else {
                    return None;
                };
                let n = cards.first()?.agents;
                ((n.running, n.done, n.failed) == counts).then_some(())
            });
            d.records.retain(|r| {
                !matches!(
                    event(r),
                    Some(Event::Feed {
                        value: FeedValue::Agents { .. } | FeedValue::Cards { .. },
                        ..
                    })
                )
            });
        };
        use api::AgentStatus as S;
        shows(&mut d, "parked", (S::Parked, None), S::Running, (1, 1, 0));
        // From here on no transcript is written.
        for _ in 0..2 {
            omp.says(worker("running", Some("Reading the log")));
            shows(
                &mut d,
                "woken",
                (S::Running, Some("Reading the log")),
                S::Running,
                (2, 0, 0),
            );
            omp.says(worker("parked", None));
            shows(
                &mut d,
                "parked again",
                (S::Parked, None),
                S::Running,
                (1, 1, 0),
            );
        }
        omp.says(worker("running", Some("Reading the log")));
        shows(
            &mut d,
            "woken last",
            (S::Running, Some("Reading the log")),
            S::Running,
            (2, 0, 0),
        );
        // The session ends: its last words no longer count, only the files do.
        done(journaled(&mut d, &mut seq, Op::Kill { live }));
        shows(&mut d, "ended", (S::Done, None), S::Interrupted, (0, 1, 1));
    }

    #[test]
    fn scripted_phone_tree_and_fork_resume() {
        if !support::isolated_device_test("tree_nav::scripted_phone_tree_and_fork_resume") {
            return;
        }
        let sb = Sandbox::new("tn", OMP_CONFIG);
        sb.report_failures();
        install_script(&sb);
        sb.seed_session(SEED);
        let dir = sb.profile.sessions_root.join("--proj--");
        let source = dir.join(format!("{SEED}.jsonl"));
        let fork = dir.join("tree-fork.jsonl");
        let fixture = sb.agent().join("tree-fork.fixture");
        for (file, id) in [
            (&fixture, "tree-fork"),
            (&sb.agent().join("tree-copy.fixture"), "tree-copy"),
        ] {
            std::fs::write(file, format!("{}\n{}\n",
                json!({"type":"session","id":id,"cwd":sb.proj(),"timestamp":"2026-10-29T00:00:00Z"}),
                json!({"type":"title","title":"New session fixture"}),
            )).unwrap();
        }
        {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&source)
                .unwrap();
            write_entry(&mut file, "u1", None, "user", "first");
            write_entry(&mut file, "a1", Some("u1"), "assistant", "first reply");
            write_entry(&mut file, "u3", Some("a1"), "user", "other branch");
            write_entry(&mut file, "a3", Some("u3"), "assistant", "same reply");
            write_entry(&mut file, "u4", Some("a3"), "user", "retry wording");
            write_entry(&mut file, "u2", Some("a1"), "user", "abandoned branch");
            write_entry(&mut file, "a2", Some("u2"), "assistant", "same reply");
        }
        let relay = Relay::start(sb.root.join("relay"));
        let client = sb.client();
        wait_for("the gateway link", STEP, || {
            matches!(client.link(), Link::Up(_)).then_some(())
        });
        run(
            &client,
            Mutation::RelaySet {
                url: relay.url(),
                room_key: SecretText::new(relay.key.encode()),
            },
        )
        .unwrap();
        wait_mobile(&client, "the relay link", |m| m.link == RelayLink::Up);
        let permissions = Permissions {
            control: true,
            manage: true,
        };
        let phone = pair(&client, &relay, "Tree phone", permissions);
        let old = pair(&client, &relay, "Legacy phone", permissions);
        let mut d = Device::connect_with(
            &relay,
            &phone,
            "Tree phone",
            &[
                api::FEATURE_S4,
                api::FEATURE_TREE_NAV,
                api::FEATURE_TREE_RICH,
                api::FEATURE_PROSE,
            ],
        );
        let mut seq = d.welcome.next_seq;
        let (live, ctl) = resume_scripted(&sb, &mut d, &mut seq);
        let listener = UnixListener::bind(ctl.join("ctl.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let stop = stop.clone();
            let source = source.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let (source, fork, fixture) =
                                (source.clone(), fork.clone(), fixture.clone());
                            std::thread::spawn(move || serve_ctl(stream, &source, &fork, &fixture));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5))
                        }
                        Err(e) => panic!("accept ctl: {e}"),
                    }
                }
            })
        };
        assert!(matches!(
            d.call(
                &mut [],
                None,
                Op::Subscribe {
                    feed: Feed::Live {}
                }
            ),
            ReplyResult::Ok(Resp::Unit {})
        ));
        d.take(&mut [], "the scripted ctl link", STEP, |r| {
            match event(r)? {
                Event::Feed {
                    value: FeedValue::Live { sessions, .. },
                    ..
                } if sessions.iter().any(|s| s.live == live && s.live_control) => Some(()),
                _ => None,
            }
        });
        let feed = Feed::Transcript {
            session: SEED.into(),
            agent: None,
            tail: 20,
        };
        let subscribe = |d: &mut Device| {
            assert!(matches!(
                d.call(&mut [], None, Op::Subscribe { feed: feed.clone() }),
                ReplyResult::Ok(Resp::Unit {})
            ));
        };
        let unsubscribe = |d: &mut Device| {
            assert!(matches!(
                d.call(&mut [], None, Op::Unsubscribe { feed: feed.clone() }),
                ReplyResult::Ok(Resp::Unit {})
            ));
        };
        let drop_transcript_records = |d: &mut Device| {
            d.records.retain(|r| {
                !matches!(
                    event(r),
                    Some(Event::Feed {
                        value: FeedValue::Transcript { .. },
                        ..
                    })
                )
            });
        };
        subscribe(&mut d);
        assert_eq!(
            transcript(&mut d),
            ["first", "first reply", "abandoned branch", "same reply"]
        );

        let applied = seq;
        assert_eq!(
            done(journaled(
                &mut d,
                &mut seq,
                Op::Navigate {
                    live: live.clone(),
                    entry: "u4".into(),
                    summary: Some(api::TreeSummary {
                        instructions: Some("Keep the test findings".into())
                    }),
                }
            )),
            DoneView::Moved {
                leaf: Some("a3".into()),
                before_prompt: true,
                editor_text: Some("retry wording".into()),
                dropped_images: 0,
                editor_blobs: vec![vec!["0123456789abcdef".into()]],
                message: None,
            }
        );
        assert!(matches!(
            d.call(&mut [], None, Op::Outcome { seq: applied }),
            ReplyResult::Ok(Resp::Outcome {
                outcome: OutcomeView::Done {
                    result: DoneView::Moved {
                        before_prompt: true,
                        ..
                    }
                }
            })
        ));
        // This branch has the same length and final item as the one it replaced.
        assert_eq!(
            transcript(&mut d),
            ["first", "first reply", "other branch", "same reply"]
        );

        let preview = |entry: Option<&str>| Op::Prose {
            session: SEED.into(),
            entry: entry.map(str::to_owned),
        };
        for (entry, expected) in [
            (None, "first"),
            (Some("u2"), "abandoned branch"),
            (Some("a1"), "first reply"),
        ] {
            assert!(matches!(d.call(&mut [], None, preview(entry)),
                ReplyResult::Ok(Resp::Text { text, truncated: false }) if text == expected));
        }

        let tree = |d: &mut Device, cursor| {
            d.call(
                &mut [],
                None,
                Op::Tree {
                    session: SEED.into(),
                    filter: api::TreeFilter::Conversation,
                    cursor,
                    limit: 2,
                    at_leaf: true,
                },
            )
        };
        let previous = match tree(&mut d, None) {
            ReplyResult::Ok(Resp::Tree {
                nodes,
                active_leaf,
                prev_cursor,
                next_cursor,
                total,
                ..
            }) => {
                assert_eq!(active_leaf.as_deref(), Some("a3"));
                assert_eq!(
                    nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
                    ["a3", "u4"]
                );
                assert_eq!(total, Some(7));
                assert_eq!(next_cursor.as_deref(), Some("t-5"));
                assert_eq!(prev_cursor.as_deref(), Some("b-3"));
                prev_cursor
            }
            other => panic!("centered tree page: {other:?}"),
        };
        match tree(&mut d, previous) {
            ReplyResult::Ok(Resp::Tree {
                nodes,
                prev_cursor,
                next_cursor,
                total,
                ..
            }) => {
                assert_eq!(
                    nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
                    ["a1", "u3"]
                );
                assert_eq!(prev_cursor.as_deref(), Some("b-1"));
                assert_eq!(next_cursor.as_deref(), Some("t-3"));
                assert_eq!(total, Some(7));
            }
            other => panic!("backwards tree page: {other:?}"),
        }
        match journaled(
            &mut d,
            &mut seq,
            Op::Navigate {
                live: live.clone(),
                entry: "missing".into(),
                summary: None,
            },
        ) {
            OutcomeView::Failed { message } => assert_eq!(message, "no such entry"),
            other => panic!("refused navigate: {other:?}"),
        }
        let mut legacy = Device::connect(&relay, &old, "Legacy phone", true);
        assert!(matches!(
            legacy.call(&mut [&mut d], None, preview(Some("a1"))),
            ReplyResult::Err(ApiError::Unsupported {})
        ));
        let mut legacy_seq = legacy.welcome.next_seq;
        assert!(matches!(
            legacy.call(
                &mut [&mut d],
                Some(legacy_seq),
                Op::Navigate {
                    live: live.clone(),
                    entry: "a1".into(),
                    summary: Some(api::TreeSummary { instructions: None }),
                }
            ),
            ReplyResult::Err(ApiError::Unsupported {})
        ));
        assert_eq!(
            done(journaled(
                &mut legacy,
                &mut legacy_seq,
                Op::Navigate {
                    live: live.clone(),
                    entry: "a1".into(),
                    summary: None,
                }
            )),
            DoneView::Unit {}
        );
        assert!(matches!(tree(&mut d, None),
            ReplyResult::Ok(Resp::Tree { active_leaf: Some(leaf), .. }) if leaf == "a2"));
        drop(legacy);

        // Recreating a watcher without an intervening append can replay the last reply.
        // Once the file advances, the old reply cannot truncate the watcher on creation.
        for append in [false, true] {
            unsubscribe(&mut d);
            drop_transcript_records(&mut d);
            assert!(matches!(
                done(journaled(
                    &mut d,
                    &mut seq,
                    Op::Navigate {
                        live: live.clone(),
                        entry: "u4".into(),
                        summary: None,
                    }
                )),
                DoneView::Moved { .. }
            ));
            if append {
                let mut file = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&source)
                    .unwrap();
                write_entry(&mut file, "u5", Some("a2"), "user", "later append");
            }
            subscribe(&mut d);
            let expected: &[&str] = if append {
                &[
                    "first",
                    "first reply",
                    "abandoned branch",
                    "same reply",
                    "later append",
                ]
            } else {
                &["first", "first reply", "other branch", "same reply"]
            };
            assert_eq!(transcript(&mut d), expected);
        }

        unsubscribe(&mut d);
        drop_transcript_records(&mut d);
        let moved = done(journaled(
            &mut d,
            &mut seq,
            Op::Navigate {
                live: live.clone(),
                entry: "a3".into(),
                summary: None,
            },
        ));
        assert!(matches!(moved, DoneView::Moved { leaf: Some(leaf), .. } if leaf == "a3"));
        assert!(matches!(tree(&mut d, None),
            ReplyResult::Ok(Resp::Tree { active_leaf: Some(leaf), .. }) if leaf == "a3"));
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&source)
            .unwrap();
        // An unresolved pointer after the tail must leave the exact anchor selected. A
        // file-only read would keep u5 on the abandoned branch, so this checks that the
        // gateway really retained the anchored reply across the append and recreation.
        writeln!(
            file,
            "{}",
            json!({"type":"branch_summary","id":"marker","parentId":"a3","activeLeafId":"missing"})
        )
        .unwrap();
        subscribe(&mut d);
        assert_eq!(
            transcript(&mut d),
            ["first", "first reply", "other branch", "same reply"]
        );

        unsubscribe(&mut d);
        drop_transcript_records(&mut d);
        write_entry(
            &mut file,
            "u6",
            Some("a3"),
            "user",
            "after the anchored jump",
        );
        subscribe(&mut d);
        assert_eq!(
            transcript(&mut d),
            [
                "first",
                "first reply",
                "other branch",
                "same reply",
                "after the anchored jump"
            ]
        );

        for (op, id) in [
            (
                Op::ForkAt {
                    session: SEED.into(),
                    entry: "a1".into(),
                },
                "tree-fork",
            ),
            (
                Op::CopySession {
                    session: SEED.into(),
                    project: api::project_id(sb.proj().to_string_lossy().as_bytes()),
                },
                "tree-copy",
            ),
        ] {
            let result = done(journaled(&mut d, &mut seq, op));
            let DoneView::File {
                session: Some(session),
            } = result
            else {
                panic!("new file has no session: {result:?}");
            };
            assert_eq!(session, id);
            assert!(matches!(
                done(journaled(&mut d, &mut seq, Op::Resume { session })),
                DoneView::Session { .. }
            ));
        }
        stop.store(true, Ordering::Relaxed);
        worker.join().unwrap();
    }
}

fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(program))
        .find(|p| p.is_file())
}
