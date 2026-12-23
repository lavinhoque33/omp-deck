//! Saved review comments through a real gateway: they outlive it, move with their lines, cover a
//! branch and a commit, and leave the list once a real omp (with a scripted model) has them.

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use deck_core::changes::Scope;
use deck_core::config::SessionView;
use deck_service::controller::Delivery;
use deck_service::gateway::client::{GatewayClient, Link};
use deck_service::gateway::protocol::{
    Answer, CompareWith, Compared, Done, LaunchSpec, Mutation, Query, SessionRole, Topic,
    TopicValue,
};
use deck_service::review::saved::{ReviewEdit, Saved};
use deck_service::review::{About, Loc, Place, Side, Span};
use support::device::{OMP_CONFIG, STEP, Sandbox, kill_process, run, wait_for};
use support::fake_model::{self as fm, FakeModel, Reply};

const TURN: Duration = Duration::from_secs(90);

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn write(path: &Path, lines: &[String]) {
    std::fs::write(path, lines.join("\n") + "\n").expect("write");
}

fn saved(client: &GatewayClient, root: &Path) -> Vec<Saved> {
    match client
        .query(Query::Topic(Topic::Review(root.to_path_buf())))
        .wait(STEP)
    {
        Some(Ok(Answer::Topic(v))) => match *v {
            TopicValue::Review(list) => list,
            other => panic!("{other:?}"),
        },
        other => panic!("review topic: {other:?}"),
    }
}

/// The gateway's value for a branch or commit; the topic is followed already.
fn compared(client: &GatewayClient, topic: &Topic) -> Compared {
    wait_for("compared changes", STEP, || {
        match client.state().topic(topic)? {
            TopicValue::Compared(v) => v?.ok(),
            other => panic!("{other:?}"),
        }
    })
}

fn add(client: &GatewayClient, root: &Path, loc: Option<Loc>, body: &str) {
    let done = run(
        client,
        Mutation::ReviewEdit {
            root: root.to_path_buf(),
            edit: ReviewEdit::Add {
                loc,
                body: body.into(),
            },
        },
    )
    .expect("save a comment");
    assert!(matches!(done, Done::Unit), "{done:?}");
}

fn on(line: u32, quote: &str, about: About) -> Option<Loc> {
    Some(Loc {
        path: "code.txt".into(),
        span: Span {
            side: Side::New,
            start: line,
            end: line,
            quote: vec![quote.into()],
            more: false,
        },
        about,
        place: Place::Exact,
    })
}

#[test]
fn saved_comments_outlive_the_gateway_and_reach_omp() {
    if !support::isolated_device_test("saved_comments_outlive_the_gateway_and_reach_omp") {
        return;
    }
    support::build_host();
    let _override = support::test_omp_override();
    let config = format!("{OMP_CONFIG}modelRoles:\n  default: {}\n", fm::MODEL);
    let sb = Sandbox::new("review", &config);
    sb.report_failures();
    let model =
        FakeModel::start(|req| Reply::text(if fm::has_tools(req) { "Done." } else { "Title" }));
    std::fs::write(sb.agent().join("models.yml"), model.models_yml()).expect("models.yml");

    // A branch with one commit, off main.
    let proj = sb.proj();
    let mut lines: Vec<String> = (1..=12).map(|i| format!("line number {i}")).collect();
    let code = proj.join("code.txt");
    write(&code, &lines);
    git(&proj, &["init", "-q", "-b", "main"]);
    git(&proj, &["add", "."]);
    git(&proj, &["commit", "-qm", "Start"]);
    git(&proj, &["checkout", "-qb", "feature"]);
    lines[1] = "committed change".into();
    write(&code, &lines);
    git(&proj, &["commit", "-qam", "Change two"]);
    lines[7] = "uncommitted change".into();
    write(&code, &lines);
    let root = PathBuf::from(git(&proj, &["rev-parse", "--show-toplevel"]));
    let head = git(&proj, &["rev-parse", "HEAD"]);

    let client = sb.client();
    let up = || {
        wait_for("gateway link", STEP, || {
            matches!(client.link(), Link::Up(_)).then_some(())
        })
    };
    up();

    // The branch: both changes; the commit: only its own.
    let base = Topic::Compared {
        dir: proj.clone(),
        with: CompareWith::Base,
    };
    let commit = Topic::Compared {
        dir: proj.clone(),
        with: CompareWith::Commit(head.clone()),
    };
    let changes = Topic::Changes(proj.clone());
    for t in [&base, &commit, &changes] {
        client.subscribe(t.clone());
    }
    let branch = compared(&client, &base);
    assert_eq!(branch.root, root);
    let found = branch.base.as_ref().expect("a base");
    assert_eq!(
        (found.branch.as_deref(), found.base.as_str()),
        (Some("feature"), "main")
    );
    let diff = |c: &Compared| match client
        .query(Query::ScopedDiff {
            root: c.root.clone(),
            file: c.files[0].clone(),
            scope: c.scope.clone(),
        })
        .wait(STEP)
    {
        Some(Ok(Answer::Diff(d))) => d.text,
        other => panic!("diff: {other:?}"),
    };
    let text = diff(&branch);
    assert!(
        text.contains("+committed change") && text.contains("+uncommitted change"),
        "{text}"
    );
    let one = compared(&client, &commit);
    assert_eq!(one.scope, Scope::Commit(head.clone()));
    let text = diff(&one);
    assert!(
        text.contains("+committed change") && !text.contains("uncommitted"),
        "{text}"
    );
    match client
        .query(Query::History {
            dir: proj.clone(),
            below: false,
        })
        .wait(STEP)
    {
        Some(Ok(Answer::History(h))) => {
            let own: Vec<_> = h.commits.iter().map(|c| (&*c.subject, c.own)).collect();
            assert_eq!(own, [("Change two", true), ("Start", false)]);
        }
        other => panic!("history: {other:?}"),
    }

    // Comments survive the gateway.
    add(
        &client,
        &root,
        on(8, "uncommitted change", About::Uncommitted),
        "why this?",
    );
    add(
        &client,
        &root,
        on(
            2,
            "committed change",
            About::Commit {
                id: head.clone(),
                short: head[..7].into(),
                subject: "Change two".into(),
            },
        ),
        "and this?",
    );
    add(&client, &root, None, "Looks fine.");
    assert_eq!(saved(&client, &root).len(), 3);
    let pid = sb.owner_pid().expect("owner");
    kill_process(pid);
    wait_for("another gateway", STEP * 2, || {
        sb.owner_pid().filter(|p| *p != pid)
    });
    up();
    let list = saved(&client, &root);
    assert_eq!(
        list.iter().map(|c| &*c.body).collect::<Vec<_>>(),
        ["why this?", "and this?", "Looks fine."]
    );

    // The file moves: so does the comment on it, not the one on the commit.
    lines.insert(0, "new first line".into());
    write(&code, &lines);
    let review = Topic::Review(root.clone());
    client.subscribe(review.clone());
    let places = wait_for("the comment to move", STEP, || {
        let Some(TopicValue::Review(list)) = client.state().topic(&review) else {
            return None;
        };
        let at: Vec<_> = list
            .iter()
            .filter_map(|c| c.loc.as_ref())
            .map(|l| (l.span.start, l.place))
            .collect();
        (at.first()?.0 == 9).then_some(at)
    });
    assert_eq!(places, [(9, Place::Exact), (2, Place::Exact)]);

    // Rewording and refusals.
    let ids: Vec<u64> = saved(&client, &root).iter().map(|c| c.id).collect();
    let edit = |edit| {
        run(
            &client,
            Mutation::ReviewEdit {
                root: root.clone(),
                edit,
            },
        )
    };
    edit(ReviewEdit::Body {
        id: ids[0],
        body: "why this one?".into(),
    })
    .expect("reword");
    assert!(
        edit(ReviewEdit::Body {
            id: 1,
            body: "x".into()
        })
        .is_err()
    );
    let outside = on(1, "x", About::Uncommitted).map(|l| Loc {
        path: "../x".into(),
        ..l
    });
    assert!(
        edit(ReviewEdit::Add {
            loc: outside,
            body: "x".into()
        })
        .is_err()
    );

    // Into a real omp. Until it takes input nothing is sent and nothing is lost.
    if which("omp").is_none() {
        eprintln!("skipped: omp is not installed");
        return;
    }
    let done = run(
        &client,
        Mutation::Launch(LaunchSpec {
            agent_child: false,
            mux_name: Some("omp-review".into()),
            cwd: proj.clone(),
            session_path: None,
            label: "Review".into(),
            argv: vec!["omp".into(), "HELLO".into()],
            role: SessionRole::Session,
            copy_of: None,
            view: SessionView::Chat,
        }),
    )
    .expect("launch omp");
    let Done::Session(target, _) = done else {
        panic!("{done:?}")
    };
    let prompt = "why this one?";
    wait_for("the review to be sent", TURN, || {
        let sent = run(
            &client,
            Mutation::ReviewSend {
                target: target.clone(),
                root: root.clone(),
                ids: ids[..2].to_vec(),
                send: true,
            },
        );
        match sent {
            Ok(Done::Submitted(r)) if r.delivery == Delivery::Delivered => Some(()),
            other => {
                eprintln!("not yet: {other:?}");
                assert_eq!(saved(&client, &root).len(), 3, "kept while not delivered");
                std::thread::sleep(Duration::from_millis(500));
                None
            }
        }
    });
    let request = wait_for("the model to get the review", TURN, || {
        model.find(0, |r| fm::last_user_text(r).contains(prompt))
    });
    let text = fm::last_user_text(&request);
    assert!(
        text.contains("1. code.txt:9\n> uncommitted change\nwhy this one?"),
        "{text}"
    );
    assert!(
        text.contains(&format!("2. code.txt:2 (in commit {}", &head[..7])),
        "{text}"
    );
    let left = wait_for("sent comments to leave the list", STEP, || {
        let list = saved(&client, &root);
        (list.len() == 1).then_some(list)
    });
    assert_eq!(left[0].body, "Looks fine.");
}

fn which(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(format!("{program}{}", std::env::consts::EXE_SUFFIX)))
        .find(|p| p.is_file())
}
