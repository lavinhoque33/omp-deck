//! `CtlClient` against an in-test fake extension server on a unix socket.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use deck_core::ctl::{
    CtlClient, CtlCommand, CtlReply, DeleteOutcome, DeleteTarget, LiveAccount, LiveCredential,
    LiveModel, LiveSnapshot, LiveStatus, SkippedAgent, probe_control, probe_feature,
};
use deck_core::usage::OAuthIdentity;

const HELLO: &str = r#"{"t":"hello","v":1,"pid":4242}"#;
const VERSIONED_HELLO: &str = r#"{"t":"hello","v":1,"extension_revision":"older-build","ui_hook":true,"features":["tools"],"omp":"19.8.9"}"#;

#[test]
fn extension_writer_preserves_bytes_order_coalescing_and_backlog_limit() {
    let bun = std::env::var_os("OMPDECK_TEST_BUN").unwrap_or_else(|| "bun".into());
    let output = match std::process::Command::new(bun)
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/ctl_writer.ts"))
        .output()
    {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipping: Bun is not installed (set OMPDECK_TEST_BUN)");
            return;
        }
        Err(error) => panic!("starting Bun writer regression: {error}"),
    };
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn snapshot_line(pid: u32, agents: &str) -> String {
    let agents = agents.replace('\n', "");
    format!(
        r#"{{"t":"agents","pid":{pid},"sessionFile":"/s/main.jsonl","mainIdle":true,"leaf":"e7","agents":[{agents}]}}"#
    )
}

const AGENTS: &str = r#"
 {"id":"0-A","name":"Alpha","kind":"sub","parent":null,"status":"running","activity":"running bash","live":true,"streaming":true,"createdAt":1,"lastActivity":2,"sessionFile":"/s/main/0-A.jsonl","model":"m1"},
 {"id":"1-B","name":"Beta","kind":"sub","parent":"0-A","status":"parked","activity":null,"live":false,"streaming":null,"sessionFile":"/s/main/1-B.jsonl","model":null},
 {"id":"2-C","status":"nonsense"},
 {"id":"3-D","name":"Dead","status":"aborted","live":false}"#;

struct Fake {
    listener: UnixListener,
}

fn fake(dir: &Path) -> Fake {
    let path = dir.join("ctl.sock");
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).unwrap();
    Fake { listener }
}

impl Fake {
    fn accept(&self) -> UnixStream {
        let (s, _) = self.listener.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s
    }
}

fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

fn say(s: &mut UnixStream, line: &str) {
    s.write_all(line.as_bytes()).unwrap();
    s.write_all(b"\n").unwrap();
    if line.starts_with(r#"{"t":"hello","v":1"#) {
        let mut subscription = String::new();
        BufReader::new(s.try_clone().unwrap())
            .read_line(&mut subscription)
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&subscription).unwrap(),
            serde_json::json!({"rid":0,"t":"subscribe","snapshots":true,"tools":false})
        );
    }
}

fn snapshot(c: &CtlClient) -> Arc<LiveSnapshot> {
    wait_for("snapshot", || c.latest().is_some());
    c.latest().unwrap()
}

#[test]
fn parses_hello_and_snapshot_including_parked() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let updates = Arc::new(AtomicUsize::new(0));
    let u = Arc::clone(&updates);
    let client = CtlClient::spawn(tmp.path().to_path_buf(), move || {
        u.fetch_add(1, Ordering::SeqCst);
    });
    assert!(client.latest().is_none());
    let mut s = srv.accept();
    say(&mut s, HELLO);
    say(&mut s, &snapshot_line(4242, AGENTS));

    let snap = snapshot(&client);
    assert!(client.connected());
    assert_eq!(snap.pid, 4242);
    assert_eq!(
        snap.session_file.as_deref(),
        Some(Path::new("/s/main.jsonl"))
    );
    assert_eq!(snap.main_idle, Some(true));
    assert_eq!(snap.leaf.as_deref(), Some("e7"));
    assert_eq!(snap.tail, None, "older snapshots have no journal tail");
    assert!(!snap.steer_aside, "older snapshots never say so");
    assert_eq!(client.omp_version(), None, "older hellos name no omp");
    // the malformed "2-C" entry is skipped, the rest survive
    let ids: Vec<_> = snap.agents.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, ["0-A", "1-B", "3-D"]);
    let a = &snap.agents[0];
    assert_eq!(a.status, LiveStatus::Running);
    assert_eq!(a.activity.as_deref(), Some("running bash"));
    assert_eq!(a.streaming, Some(true));
    assert!(a.live);
    assert_eq!(a.model.as_deref(), Some("m1"));
    let b = &snap.agents[1];
    assert_eq!(b.status, LiveStatus::Parked);
    assert_eq!(b.parent.as_deref(), Some("0-A"));
    assert!(!b.live);
    assert_eq!(
        b.session_file.as_deref(),
        Some(Path::new("/s/main/1-B.jsonl"))
    );
    assert_eq!(snap.agents[2].status, LiveStatus::Aborted);
    assert_eq!(snap.agents[2].name, "Dead");

    // an identical re-push is not an update; a changed one is
    let before = updates.load(Ordering::SeqCst);
    say(&mut s, &snapshot_line(4242, AGENTS));
    say(&mut s, &snapshot_line(4242, ""));
    wait_for("empty snapshot", || {
        client.latest().is_some_and(|s| s.agents.is_empty())
    });
    assert_eq!(updates.load(Ordering::SeqCst), before + 1);
}
#[test]
fn unread_is_parsed_and_absent_without_it() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    say(&mut s, HELLO);
    // Older extensions send no `unread`: it deserializes as None, not an error.
    say(&mut s, &snapshot_line(4242, AGENTS));
    let snap = snapshot(&client);
    assert!(snap.agents.iter().all(|a| a.unread.is_none()));
    // Newer extensions send a count (and null stays None).
    say(
        &mut s,
        &snapshot_line(
            4242,
            r#" {"id":"0-A","name":"Alpha","status":"running","unread":3},
 {"id":"1-B","name":"Beta","status":"parked","unread":null}"#,
        ),
    );
    wait_for("unread snapshot", || {
        client
            .latest()
            .is_some_and(|s| s.agents.iter().any(|a| a.unread == Some(3)))
    });
    let snap = client.latest().unwrap();
    assert_eq!(snap.agents[0].unread, Some(3));
    assert_eq!(snap.agents[1].unread, None);
}

#[test]
fn reconnect_clears_extension_revision_even_when_the_next_hello_is_legacy() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    say(&mut s, VERSIONED_HELLO);
    say(&mut s, &snapshot_line(1, AGENTS));
    assert_eq!(snapshot(&client).pid, 1);
    assert_eq!(client.extension_revision().as_deref(), Some("older-build"));
    assert_eq!(client.omp_version().as_deref(), Some("19.8.9"));

    drop(s);
    drop(srv); // omp /restart: the socket vanishes
    wait_for("disconnect", || {
        !client.connected() && client.latest().is_none()
    });
    assert_eq!(client.extension_revision(), None);

    let srv = fake(tmp.path());
    let mut s = srv.accept();
    assert_eq!(client.extension_revision(), None, "still awaiting hello");
    say(&mut s, HELLO);
    say(&mut s, &snapshot_line(2, ""));
    wait_for("reconnect", || client.latest().is_some_and(|s| s.pid == 2));
    assert!(client.connected());
    assert_eq!(client.extension_revision(), None);
    assert_eq!(
        client.omp_version(),
        None,
        "the omp behind it may be another"
    );
}

#[test]
fn a_steer_past_the_aside_setting_is_announced_and_encoded() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    say(&mut s, HELLO);
    say(
        &mut s,
        r#"{"t":"agents","pid":9,"agents":[],"steerAside":true}"#,
    );
    assert!(snapshot(&client).steer_aside);
    let rid = client.send(CtlCommand::Steer {
        root: "/s/main.jsonl".into(),
        text: "use the other file".into(),
        attachments: vec!["/tmp/a.png".into()],
    });
    let mut line = String::new();
    BufReader::new(s.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line).unwrap(),
        serde_json::json!({
            "rid": rid, "t": "steer", "root": "/s/main.jsonl",
            "text": "use the other file", "attachments": ["/tmp/a.png"],
        })
    );
}

#[test]
fn probes_current_and_legacy_hellos_without_subscribing() {
    fn probe<T>(hello: &str, read: impl FnOnce(&Path) -> T) -> T {
        let tmp = tempfile::tempdir().unwrap();
        let srv = fake(tmp.path());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut stream = srv.accept();
                stream.write_all(format!("{hello}\n").as_bytes()).unwrap();
                let mut line = String::new();
                assert_eq!(BufReader::new(stream).read_line(&mut line).unwrap(), 0);
            });
            read(tmp.path())
        })
    }

    assert_eq!(
        probe(VERSIONED_HELLO, probe_control),
        Some((Some("older-build".to_owned()), true))
    );
    assert_eq!(probe(HELLO, probe_control), Some((None, false)));
    assert_eq!(
        probe(r#"{"t":"hello","v":2}"#, probe_control),
        None,
        "an incompatible hello is not a legacy hello"
    );
    assert_eq!(
        probe(VERSIONED_HELLO, |dir| probe_feature(dir, "tools")),
        Some(true)
    );
    assert_eq!(probe(HELLO, |dir| probe_feature(dir, "tools")), Some(false));
}

#[test]
fn tool_pushes_and_desired_subscription_survive_reconnect() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_owned(), || {});
    let mut s = srv.accept();
    say(
        &mut s,
        r#"{"t":"hello","v":1,"features":["tools"],"tools":["ompdeck_notify"]}"#,
    );
    assert_eq!(client.features(), ["tools"]);
    let rid = client.send(CtlCommand::Subscribe {
        snapshots: false,
        tools: true,
    });
    let mut line = String::new();
    BufReader::new(s.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line).unwrap(),
        serde_json::json!({"rid":rid,"t":"subscribe","snapshots":false,"tools":true})
    );
    say(&mut s, &format!(r#"{{"t":"reply","rid":{rid},"ok":true}}"#));
    say(
        &mut s,
        r#"{"t":"tool","id":9,"name":"notify","args":{"title":"Done"},"root":"/s/main.jsonl"}"#,
    );
    say(&mut s, r#"{"t":"tool_cancel","id":9}"#);
    let mut events = Vec::new();
    wait_for("tool events", || {
        events.extend(client.take_tool_requests());
        events.len() == 2
    });
    assert_eq!(
        events,
        [
            deck_core::ctl::ToolEvent::Request(deck_core::ctl::ToolRequest {
                id: 9,
                connection: 1,
                name: "notify".into(),
                args: serde_json::json!({"title":"Done"}),
                root: Some("/s/main.jsonl".into()),
            }),
            deck_core::ctl::ToolEvent::Cancel(9),
        ]
    );
    assert!(client.take_tool_requests().is_empty());
    drop(s);
    wait_for("disconnect", || !client.connected());
    assert!(client.features().is_empty());
    let mut s = srv.accept();
    s.write_all(
        br#"{"t":"hello","v":1,"features":["tools"]}
"#,
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(s.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line).unwrap(),
        serde_json::json!({"rid":0,"t":"subscribe","snapshots":false,"tools":true})
    );
}

#[test]
fn send_on_refuses_old_connections_even_when_tool_ids_restart() {
    use deck_core::ctl::ToolEvent;

    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_owned(), || {});
    let mut s = srv.accept();
    say(&mut s, HELLO);
    let take_request = || {
        let mut request = None;
        wait_for("a connection-stamped tool request", || {
            request = client.take_tool_requests().into_iter().find_map(|event| {
                if let ToolEvent::Request(request) = event {
                    Some(request)
                } else {
                    None
                }
            });
            request.is_some()
        });
        request.unwrap()
    };
    let tool = r#"{"t":"tool","id":1,"name":"notify","args":{},"root":null}"#;
    say(&mut s, tool);
    let first = take_request();
    assert_eq!(first.connection, 1);
    drop(s);
    wait_for("disconnect", || !client.connected());
    let offline = client.send_on(
        first.connection,
        CtlCommand::ToolResult {
            id: first.id,
            ok: true,
            text: "offline".into(),
            details: None,
        },
    );
    let mut replies = Vec::new();
    wait_for("offline refusal", || {
        replies.extend(client.take_replies());
        replies
            .iter()
            .any(|(id, reply)| *id == offline && !reply.ok)
    });
    let mut s = srv.accept();
    say(&mut s, HELLO);
    say(&mut s, tool);
    let second = take_request();
    assert_eq!(second.id, first.id);
    assert_eq!(second.connection, 2);
    let result = |text: &str| CtlCommand::ToolResult {
        id: 1,
        ok: true,
        text: text.into(),
        details: None,
    };
    let stale = client.send_on(first.connection, result("stale"));
    let current = client.send_on(second.connection, result("current"));
    let mut line = String::new();
    BufReader::new(s.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line).unwrap(),
        serde_json::json!({"t":"tool_result","rid":current,"id":1,"ok":true,"text":"current"})
    );
    say(
        &mut s,
        &format!(r#"{{"t":"reply","rid":{current},"ok":true}}"#),
    );
    wait_for("stale refusal and current acknowledgement", || {
        replies.extend(client.take_replies());
        replies.iter().any(|(id, reply)| {
            *id == stale && !reply.ok && reply.error.as_deref() == Some("connection changed")
        }) && replies.iter().any(|(id, reply)| *id == current && reply.ok)
    });
}

#[test]
fn commands_map_to_reply_ids() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    say(&mut s, HELLO);
    say(&mut s, &snapshot_line(1, AGENTS));
    snapshot(&client);

    let kill = client.send(CtlCommand::Kill {
        id: "0-A".into(),
        root: "/s/main.jsonl".into(),
    });
    let chat = client.send(CtlCommand::Chat {
        id: "1-B".into(),
        text: "hi \"there\"\nline2".into(),
        root: "/s/main.jsonl".into(),
    });
    let revive = client.send(CtlCommand::Revive {
        id: "nope".into(),
        root: "/s/main.jsonl".into(),
    });
    assert!(kill != chat && chat != revive && kill != revive);

    let mut rd = BufReader::new(s.try_clone().unwrap());
    let mut got = Vec::new();
    for _ in 0..3 {
        let mut l = String::new();
        rd.read_line(&mut l).unwrap();
        got.push(serde_json::from_str::<serde_json::Value>(&l).unwrap());
    }
    assert_eq!(got[0]["t"], "kill");
    assert_eq!(got[0]["id"], "0-A");
    assert_eq!(got[0]["rid"], kill);
    for g in &got {
        assert_eq!(
            g["root"], "/s/main.jsonl",
            "every command carries the expected root"
        );
    }
    assert_eq!(got[1]["t"], "chat");
    assert_eq!(got[1]["text"], "hi \"there\"\nline2");
    assert_eq!(got[1]["rid"], chat);
    assert_eq!(got[2]["t"], "revive");
    assert_eq!(got[2]["rid"], revive);

    // answered out of order, with an unknown rid thrown in
    say(
        &mut s,
        &format!(r#"{{"t":"reply","rid":{revive},"ok":false,"error":"no such subagent"}}"#),
    );
    say(&mut s, r#"{"t":"reply","rid":99999,"ok":true}"#);
    say(
        &mut s,
        &format!(r#"{{"t":"reply","rid":{kill},"ok":true,"released":true}}"#),
    );
    say(
        &mut s,
        &format!(r#"{{"t":"reply","rid":{chat},"ok":true}}"#),
    );

    let mut replies = Vec::new();
    wait_for("3 replies", || {
        replies.extend(client.take_replies());
        replies.len() >= 3
    });
    replies.sort_by_key(|(id, _)| *id);
    assert_eq!(
        replies,
        vec![
            (
                kill,
                CtlReply {
                    ok: true,
                    ..CtlReply::default()
                }
            ),
            (
                chat,
                CtlReply {
                    ok: true,
                    ..CtlReply::default()
                }
            ),
            (
                revive,
                CtlReply {
                    ok: false,
                    error: Some("no such subagent".into()),
                    ..CtlReply::default()
                }
            ),
        ]
    );
    assert!(client.take_replies().is_empty());
}

#[test]
fn fork_at_and_navigate_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    say(&mut s, HELLO);
    say(&mut s, &snapshot_line(1, ""));
    snapshot(&client);

    let fork = client.send(CtlCommand::ForkAt {
        root: "/s/main.jsonl".into(),
        entry_id: "a1".into(),
    });
    let nav = client.send(CtlCommand::Navigate {
        root: "/s/main.jsonl".into(),
        entry_id: "u2".into(),
        summary: deck_core::ctl::BranchSummary::Custom("focus on tests".into()),
        take_editor: false,
    });
    let mut rd = BufReader::new(s.try_clone().unwrap());
    let mut got = Vec::new();
    for _ in 0..2 {
        let mut l = String::new();
        rd.read_line(&mut l).unwrap();
        got.push(serde_json::from_str::<serde_json::Value>(&l).unwrap());
    }
    assert_eq!(got[0]["t"], "fork_at");
    assert_eq!(got[0]["entryId"], "a1");
    assert_eq!(got[0]["root"], "/s/main.jsonl");
    assert_eq!(got[0]["rid"], fork);
    assert_eq!(got[1]["t"], "navigate");
    assert_eq!(got[1]["entryId"], "u2");
    assert_eq!(got[1]["rid"], nav);
    assert_eq!(got[1]["summarize"], true);
    assert_eq!(got[1]["customInstructions"], "focus on tests");

    say(
        &mut s,
        &format!(r#"{{"t":"reply","rid":{fork},"ok":true,"newFile":"/s/new.jsonl"}}"#),
    );
    say(
        &mut s,
        &format!(r#"{{"t":"reply","rid":{nav},"ok":false,"error":"busy"}}"#),
    );
    let mut replies = Vec::new();
    wait_for("2 replies", || {
        replies.extend(client.take_replies());
        replies.len() >= 2
    });
    replies.sort_by_key(|(id, _)| *id);
    assert_eq!(
        replies[0].1.new_file.as_deref(),
        Some(Path::new("/s/new.jsonl"))
    );
    assert!(replies[0].1.ok);
    assert_eq!(replies[1].1.error.as_deref(), Some("busy"));
}

#[test]
fn abort_branch_summary_encodes_and_round_trips() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    say(&mut s, HELLO);
    say(&mut s, &snapshot_line(1, ""));
    snapshot(&client);

    let cmd = CtlCommand::AbortBranchSummary {
        root: "/s/main.jsonl".into(),
    };
    let back: CtlCommand = serde_json::from_str(&serde_json::to_string(&cmd).unwrap()).unwrap();
    assert_eq!(back, cmd);
    let rid = client.send(cmd);
    let mut line = String::new();
    BufReader::new(s.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line).unwrap(),
        serde_json::json!({"rid": rid, "t": "abort_branch_summary", "root": "/s/main.jsonl"})
    );
    say(&mut s, &format!(r#"{{"t":"reply","rid":{rid},"ok":true}}"#));
    let mut replies = Vec::new();
    wait_for("the abort reply", || {
        replies.extend(client.take_replies());
        !replies.is_empty()
    });
    assert_eq!(replies[0].0, rid);
    assert!(replies[0].1.ok);
}

#[test]
fn navigate_summary_and_new_commands_encode_and_replies_carry_value_and_message() {
    use deck_core::ctl::BranchSummary;
    use deck_core::omp::AdvisorScope;
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    say(&mut s, HELLO);
    say(&mut s, &snapshot_line(1, ""));
    snapshot(&client);

    let root = || std::path::PathBuf::from("/s/main.jsonl");
    let ids = [
        client.send(CtlCommand::Navigate {
            root: root(),
            entry_id: "a".into(),
            summary: BranchSummary::None,
            take_editor: false,
        }),
        client.send(CtlCommand::Navigate {
            root: root(),
            entry_id: "b".into(),
            summary: BranchSummary::Summarize,
            take_editor: false,
        }),
        client.send(CtlCommand::SetLabel {
            root: root(),
            entry_id: "c".into(),
            label: None,
        }),
        client.send(CtlCommand::ReanswerAsk {
            root: root(),
            entry_id: "d".into(),
        }),
        client.send(CtlCommand::AdvisorConfig {
            root: None,
            scope: AdvisorScope::User,
            doc: Some(serde_json::json!({"advisors": []})),
        }),
        client.send(CtlCommand::TaskModelOverride {
            root: None,
            model: Some("fake/fake-1".into()),
        }),
    ];
    let mut rd = BufReader::new(s.try_clone().unwrap());
    let mut got = Vec::new();
    for _ in 0..ids.len() {
        let mut l = String::new();
        rd.read_line(&mut l).unwrap();
        got.push(serde_json::from_str::<serde_json::Value>(&l).unwrap());
    }
    let (n0, n1) = (&got[0], &got[1]);
    assert_eq!(
        (n0["t"].as_str(), n0["summarize"].clone()),
        (Some("navigate"), false.into())
    );
    assert!(n0["customInstructions"].is_null());
    assert_eq!(n1["summarize"], true);
    assert!(
        n1["customInstructions"].is_null(),
        "the default prompt sends no instructions"
    );
    assert_eq!(got[2]["t"], "set_label");
    assert_eq!(got[2]["entryId"], "c");
    assert!(got[2]["label"].is_null(), "no label removes it");
    assert_eq!(
        (got[3]["t"].as_str(), got[3]["entryId"].as_str()),
        (Some("reanswer_ask"), Some("d"))
    );
    assert_eq!(got[4]["t"], "advisor_config");
    assert_eq!(got[4]["scope"], "user");
    assert_eq!(got[4]["doc"], serde_json::json!({"advisors": []}));
    assert!(got[4]["root"].is_null());
    assert_eq!(
        (got[5]["t"].as_str(), got[5]["model"].as_str()),
        (Some("task_model_override"), Some("fake/fake-1"))
    );

    say(
        &mut s,
        &format!(
            r#"{{"t":"reply","rid":{},"ok":true,"leaf":"x","message":"Already at this point"}}"#,
            ids[0]
        ),
    );
    say(
        &mut s,
        &format!(
            r#"{{"t":"reply","rid":{},"ok":true,"value":{{"path":"/w/WATCHDOG.yml"}},"message":"Saved user WATCHDOG.yml — 0 advisors active."}}"#,
            ids[4]
        ),
    );
    let mut replies = Vec::new();
    wait_for("2 replies", || {
        replies.extend(client.take_replies());
        replies.len() >= 2
    });
    replies.sort_by_key(|(id, _)| *id);
    assert_eq!(
        replies[0].1.message.as_deref(),
        Some("Already at this point")
    );
    assert_eq!(replies[0].1.leaf.as_deref(), Some("x"));
    assert_eq!(
        replies[1].1.value.as_ref().unwrap()["path"],
        "/w/WATCHDOG.yml"
    );
}

#[test]
fn unanswered_requests_fail_on_disconnect_and_when_offline() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    say(&mut s, HELLO);
    say(&mut s, &snapshot_line(1, AGENTS));
    snapshot(&client);

    let pending = client.send(CtlCommand::Kill {
        id: "0-A".into(),
        root: "/s/main.jsonl".into(),
    });
    let mut l = String::new();
    BufReader::new(s.try_clone().unwrap())
        .read_line(&mut l)
        .unwrap();
    drop(s);
    drop(srv);
    let mut replies = Vec::new();
    wait_for("failure reply", || {
        replies.extend(client.take_replies());
        !replies.is_empty()
    });
    assert_eq!(replies[0].0, pending);
    assert!(!replies[0].1.ok);

    wait_for("offline", || !client.connected());
    let offline = client.send(CtlCommand::Revive {
        id: "x".into(),
        root: "/s/main.jsonl".into(),
    });
    wait_for("offline reply", || {
        replies.extend(client.take_replies());
        replies.iter().any(|(id, r)| *id == offline && !r.ok)
    });
}

#[test]
fn oversized_and_malformed_lines_are_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    say(&mut s, HELLO);
    say(&mut s, "not json at all");
    say(&mut s, r#"{"t":"mystery","x":1}"#);
    say(&mut s, r#"{"t":"agents","pid":"wrong type"}"#);
    // 9 MiB line (over the 8 MiB bound), then a valid snapshot on the same connection
    let big = vec![b'x'; 9 * 1024 * 1024];
    s.write_all(&big).unwrap();
    s.write_all(b"\n").unwrap();
    // a huge line that never terminates before the next real one, split across writes
    s.write_all(&big).unwrap();
    s.write_all(b"tail\n").unwrap();
    say(&mut s, &snapshot_line(7, AGENTS));

    let snap = snapshot(&client);
    assert_eq!(snap.pid, 7);
    assert_eq!(snap.agents.len(), 3);
    assert!(client.connected());
}

#[test]
fn drop_is_prompt_connected_or_not() {
    let tmp = tempfile::tempdir().unwrap();

    // no server at all (backing off)
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    std::thread::sleep(Duration::from_millis(250));
    let t = Instant::now();
    drop(client);
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());

    // silent server holding the connection open
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    say(&mut s, HELLO);
    wait_for("connected", || client.connected());
    let t = Instant::now();
    drop(client);
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
}

#[test]
fn context_breakdown_is_parsed_and_absent_or_malformed_is_none() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    say(&mut s, HELLO);
    let with = |ctx: &str| {
        let ctx = ctx.replace('\n', "");
        format!(r#"{{"t":"agents","pid":9,"agents":[],"context":{ctx}}}"#)
    };

    say(
        &mut s,
        &with(
            r#"{"model":"Fake One","contextWindow":50000,"usedTokens":1234,"anchored":true,
                "categories":[{"id":"systemPrompt","label":"System prompt","tokens":2901},
                              {"id":"messages","tokens":0},{"label":"no id","tokens":1}],
                "autoCompactBuffer":16384,"freeTokens":32382,"thresholdTokens":33616,
                "snapcompactSaved":null,
                "tools":[{"name":"task","tokens":881},{"name":"eval","tokens":653},{"oops":1}],
                "skills":3,"computedAt":1790000000000,"futureField":{"x":1}}"#,
        ),
    );
    wait_for("context snapshot", || {
        client.latest().is_some_and(|s| s.context.is_some())
    });
    let ctx = client.latest().unwrap().context.clone().unwrap();
    assert_eq!(ctx.model.as_deref(), Some("Fake One"));
    assert_eq!(
        (ctx.context_window, ctx.used_tokens, ctx.anchored),
        (50000, 1234, true)
    );
    let cats: Vec<_> = ctx
        .categories
        .iter()
        .map(|c| (c.id.as_str(), c.label.as_str(), c.tokens))
        .collect();
    assert_eq!(
        cats,
        [
            ("systemPrompt", "System prompt", 2901),
            ("messages", "messages", 0)
        ],
        "label defaults to the id; a category without an id is skipped"
    );
    assert_eq!(
        (
            ctx.auto_compact_buffer,
            ctx.free_tokens,
            ctx.threshold_tokens,
            ctx.snapcompact_saved
        ),
        (16384, 32382, Some(33616), None)
    );
    assert_eq!(
        ctx.tools,
        [("task".to_string(), 881), ("eval".to_string(), 653)]
    );
    assert_eq!((ctx.skills, ctx.computed_at_ms), (3, 1_790_000_000_000));

    // threshold null (auto-compaction off) stays None
    say(
        &mut s,
        &with(r#"{"contextWindow":1000,"usedTokens":10,"thresholdTokens":null}"#),
    );
    wait_for("minimal context", || {
        client
            .latest()
            .and_then(|s| s.context.as_ref().map(|c| c.context_window))
            == Some(1000)
    });
    assert_eq!(
        client
            .latest()
            .unwrap()
            .context
            .as_ref()
            .unwrap()
            .threshold_tokens,
        None
    );

    // missing required numbers → no context, but the snapshot itself survives
    say(&mut s, &with(r#"{"model":"x"}"#));
    wait_for("malformed context", || {
        client.latest().is_some_and(|s| s.context.is_none())
    });
    assert_eq!(client.latest().unwrap().pid, 9);

    // an older extension sends no field at all; `null` means unavailable
    say(&mut s, &with(r#"{"contextWindow":5,"usedTokens":1}"#));
    wait_for("context again", || {
        client.latest().is_some_and(|s| s.context.is_some())
    });
    say(&mut s, &snapshot_line(9, ""));
    wait_for("older extension", || {
        client.latest().is_some_and(|s| s.context.is_none())
    });
    say(&mut s, &with("null"));
    say(&mut s, &with(r#"{"contextWindow":5,"usedTokens":1}"#));
    wait_for("context after null", || {
        client.latest().is_some_and(|s| s.context.is_some())
    });
    say(&mut s, &with("null"));
    wait_for("null context", || {
        client.latest().is_some_and(|s| s.context.is_none())
    });
}

#[test]
fn main_model_state_is_parsed_and_absent_or_malformed_is_none() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    say(&mut s, HELLO);
    let with = |m: &str| format!(r#"{{"t":"agents","pid":9,"agents":[],"model":{m}}}"#);
    let model = || client.latest().and_then(|s| s.model.clone());

    say(
        &mut s,
        &with(
            r#"{"selector":"anthropic/claude-sonnet-5-5","thinkingLevel":"high","configured":"high","alwaysThinks":true}"#,
        ),
    );
    wait_for("model state", || model().is_some());
    assert_eq!(
        model(),
        Some(LiveModel {
            selector: "anthropic/claude-sonnet-5-5".into(),
            thinking: "high".into(),
            thinking_configured: Some("high".into()),
            always_thinks: true,
        })
    );

    // No effective level is "off", as in the file's `thinking_level_change`.
    say(
        &mut s,
        &with(r#"{"selector":"p/m","thinkingLevel":null,"configured":"auto"}"#),
    );
    wait_for("level off", || model().is_some_and(|m| m.selector == "p/m"));
    let m = model().unwrap();
    assert_eq!(m.thinking, "off");
    assert_eq!(m.thinking_configured.as_deref(), Some("auto"));

    // malformed or empty → no model, but the snapshot itself survives
    say(&mut s, &with(r#"{"thinkingLevel":"high"}"#));
    wait_for("malformed model", || {
        client.latest().is_some_and(|s| s.model.is_none())
    });
    assert_eq!(client.latest().unwrap().pid, 9);
    say(&mut s, &with(r#"{"selector":"p/m"}"#));
    wait_for("model again", || model().is_some());
    say(&mut s, &with(r#"{"selector":""}"#));
    wait_for("empty selector", || model().is_none());

    // an older extension sends no field at all
    say(&mut s, &with(r#"{"selector":"p/m"}"#));
    wait_for("model again", || model().is_some());
    say(&mut s, &snapshot_line(9, ""));
    wait_for("older extension", || model().is_none());
}

#[test]
fn pending_ui_hook_and_answer_round_trip() {
    use deck_core::ctl::PendingUiKind;
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    // An older extension: no `ui_hook`, no `pendingUi`.
    say(&mut s, HELLO);
    say(&mut s, &snapshot_line(1, ""));
    assert!(snapshot(&client).pending_ui.is_empty());
    assert!(!client.ui_hook());

    drop(s);
    wait_for("disconnect", || !client.connected());
    let mut s = srv.accept();
    say(&mut s, r#"{"t":"hello","v":1,"pid":4242,"ui_hook":true}"#);
    wait_for("hook", || client.ui_hook());

    let pending = r#"[
      {"id":1,"kind":"select","title":"Pick","options":[{"label":"a","description":"first"},{"label":"b"}],"multi":true,"initial":1,"timeoutMs":5000},
      {"id":2,"kind":"confirm","title":"Sure?","message":"really"},
      {"id":3,"kind":"input","title":"Name","message":"your name"},
      {"id":4,"kind":"editor","title":"Edit","prefill":"draft"},
      {"id":5,"kind":"ask","title":"Ask","questions":[{"id":"q1","question":"Color?","header":"H","options":[{"label":"red"},{"label":"blue"}],"multi":false,"recommended":1}]},
      {"id":6,"kind":"approve","title":"Approval","approve":{"full":"Allow bash","command":"rm -rf *build*","compact":"bash","session":"for session","grants":[{"scope":"folder","label":"Dir","alwaysLabel":"Always dir"}]}},
      {"id":7,"kind":"teleport","title":"future kind"},
      {"kind":"select","title":"no id"}
    ]"#
    .replace('\n', "");
    say(
        &mut s,
        &format!(r#"{{"t":"agents","pid":9,"agents":[],"pendingUi":{pending}}}"#),
    );
    wait_for("pending", || {
        client.latest().is_some_and(|s| !s.pending_ui.is_empty())
    });
    let ui = client.latest().unwrap().pending_ui.clone();
    assert_eq!(
        ui.iter().map(|p| p.id).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5, 6],
        "unknown kinds and entries without an id are dropped"
    );
    assert_eq!(ui[0].kind, PendingUiKind::Select);
    assert_eq!(ui[0].options[0].description.as_deref(), Some("first"));
    assert!(ui[0].multi);
    assert_eq!((ui[0].initial, ui[0].timeout_ms), (Some(1), Some(5000)));
    assert_eq!(ui[1].message.as_deref(), Some("really"));
    assert_eq!(ui[2].kind, PendingUiKind::Input);
    assert_eq!(ui[3].prefill.as_deref(), Some("draft"));
    assert_eq!(ui[4].questions[0].options[1].label, "blue");
    assert_eq!(ui[4].questions[0].recommended, Some(1));
    let a = ui[5].approve.as_ref().unwrap();
    assert_eq!(a.session.as_deref(), Some("for session"));
    assert_eq!(a.command.as_deref(), Some("rm -rf *build*"));
    assert_eq!(a.grants[0].always_label, "Always dir");

    let rid = client.send(CtlCommand::AnswerUi {
        id: 5,
        value: serde_json::json!({"kind": "submit", "results": []}),
        root: "/s/main.jsonl".into(),
        pid: None,
    });
    let mut rd = BufReader::new(s.try_clone().unwrap());
    let mut l = String::new();
    rd.read_line(&mut l).unwrap();
    let got: serde_json::Value = serde_json::from_str(&l).unwrap();
    assert_eq!(got["t"], "answer_ui");
    assert_eq!(got["rid"], rid);
    assert_eq!(got["id"], 5);
    assert_eq!(got["value"]["kind"], "submit");
    assert_eq!(got["root"], "/s/main.jsonl");
    assert!(got.get("pid").is_none());
    say(
        &mut s,
        &format!(r#"{{"t":"reply","rid":{rid},"ok":false,"error":"no such request"}}"#),
    );
    wait_for("reply", || !client.take_replies().is_empty());
}

#[test]
fn session_account_is_parsed_and_absent_empty_or_malformed_is_none() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    say(&mut s, HELLO);
    let with = |a: &str| {
        let a = a.replace('\n', "");
        format!(r#"{{"t":"agents","pid":9,"agents":[],"account":{a}}}"#)
    };
    let account = || client.latest().and_then(|s| s.account.clone());

    say(
        &mut s,
        &with(
            r#"{"provider":"anthropic","activeCredentialId":"c1","pinned":true,
                "credentials":[{"credentialId":"c1","email":"me@x.test","orgId":"org-1"},
                               {"credentialId":"","email":"ghost@x.test"},{"email":"no-id@x.test"},
                               {"credentialId":"c2","accountId":"acc-2"}]}"#,
        ),
    );
    wait_for("account", || account().is_some());
    let me = OAuthIdentity {
        email: Some("me@x.test".into()),
        org_id: Some("org-1".into()),
        ..OAuthIdentity::default()
    };
    assert_eq!(
        account(),
        Some(LiveAccount {
            provider: "anthropic".into(),
            identity: Some(me.clone()),
            pinned: true,
            credentials: vec![
                LiveCredential {
                    id: "c1".into(),
                    identity: me
                },
                LiveCredential {
                    id: "c2".into(),
                    identity: OAuthIdentity {
                        account_id: Some("acc-2".into()),
                        ..OAuthIdentity::default()
                    },
                },
            ],
        }),
        "credentials without an id are skipped"
    );

    // An identity naming nobody, a missing provider, a wrong type → none; the snapshot survives.
    say(&mut s, &with(r#"{"provider":"anthropic","email":" "}"#));
    wait_for("blank identity", || {
        client.latest().is_some_and(|s| s.account.is_none())
    });
    // Older live extensions put their first stored login at the top level before selection.
    say(
        &mut s,
        &with(
            r#"{"provider":"p","projectId":"proj","credentials":[{"credentialId":"1","projectId":"proj"}]}"#,
        ),
    );
    wait_for("fresh session: pinnable but not selected", || {
        account().is_some_and(|a| {
            a.identity.is_none() && a.credentials[0].identity.project_id.as_deref() == Some("proj")
        })
    });
    say(&mut s, &with(r#"{"email":"me@x.test"}"#));
    wait_for("no provider", || account().is_none());
    assert_eq!(client.latest().unwrap().pid, 9);
    say(
        &mut s,
        &with(
            r#"{"provider":"p","activeCredentialId":"2","credentials":[{"credentialId":"1","email":"first@x.test"},{"credentialId":"2","accountId":"second"}]}"#,
        ),
    );
    wait_for("resolved to second stored account", || {
        account()
            .and_then(|a| a.identity)
            .is_some_and(|id| id.account_id.as_deref() == Some("second"))
    });
    say(&mut s, &with(r#"{"provider":"p","email":7}"#));
    wait_for("wrong type", || account().is_none());

    // null (api-key provider) and an older extension without the field
    let stored = with(r#"{"provider":"p","credentials":[{"credentialId":"1","accountId":"a"}]}"#);
    say(&mut s, &stored);
    wait_for("account again", || account().is_some());
    say(&mut s, &with("null"));
    wait_for("null account", || account().is_none());
    say(&mut s, &stored);
    wait_for("account again", || account().is_some());
    say(&mut s, &snapshot_line(9, ""));
    wait_for("no field", || account().is_none());
}

#[test]
fn delete_agents_wire_format_and_outcome() {
    let tmp = tempfile::tempdir().unwrap();
    let srv = fake(tmp.path());
    let client = CtlClient::spawn(tmp.path().to_path_buf(), || {});
    let mut s = srv.accept();
    say(&mut s, HELLO);
    say(&mut s, &snapshot_line(1, ""));
    snapshot(&client);

    let rid = client.send(CtlCommand::DeleteAgents {
        root: "/s/main.jsonl".into(),
        agents: vec![
            DeleteTarget {
                id: "0-A".into(),
                transcript: "/s/main/0-A.jsonl".into(),
            },
            DeleteTarget {
                id: "1-B".into(),
                transcript: "/s/main/0-A/1-B.jsonl".into(),
            },
        ],
        keep_running: true,
    });
    let mut line = String::new();
    BufReader::new(s.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line).unwrap(),
        serde_json::json!({
            "rid": rid,
            "t": "delete_agents",
            "root": "/s/main.jsonl",
            "agents": [
                {"id": "0-A", "file": "/s/main/0-A.jsonl"},
                {"id": "1-B", "file": "/s/main/0-A/1-B.jsonl"},
            ],
            "keepRunning": true,
        })
    );

    say(
        &mut s,
        &format!(
            r#"{{"t":"reply","rid":{rid},"ok":true,"value":{{"deleted":["0-A"],"skipped":[{{"id":"1-B","reason":"running"}}]}}}}"#
        ),
    );
    let mut replies = Vec::new();
    wait_for("the reply", || {
        replies.extend(client.take_replies());
        !replies.is_empty()
    });
    assert_eq!(replies[0].0, rid);
    assert_eq!(
        DeleteOutcome::of(&replies[0].1),
        Some(DeleteOutcome {
            deleted: vec!["0-A".into()],
            skipped: vec![SkippedAgent {
                id: "1-B".into(),
                reason: "running".into(),
            }],
        })
    );

    // a refused command (stale root, extension from before this release) carries no outcome
    for error in ["session changed", "unknown cmd"] {
        let refused = CtlReply {
            ok: false,
            error: Some(error.into()),
            ..CtlReply::default()
        };
        assert_eq!(DeleteOutcome::of(&refused), None);
    }
    // an all-empty outcome parses; a value of another shape does not
    let empty = CtlReply {
        ok: true,
        value: Some(serde_json::json!({"deleted": [], "skipped": []})),
        ..CtlReply::default()
    };
    assert_eq!(DeleteOutcome::of(&empty), Some(DeleteOutcome::default()));
    let other = CtlReply {
        ok: true,
        value: Some(serde_json::json!({"doc": 1})),
        ..CtlReply::default()
    };
    assert_eq!(DeleteOutcome::of(&other), None);
}
