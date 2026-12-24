//! Saved review comments and the changes of a branch or commit from a paired device, through a
//! real relay and gateway. The device's project is a folder inside a repository: it never sees
//! the files, comments or commits beside it.

mod support;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use deck_core::config::SessionView;
use deck_remote::api::{
    self, ApiError, CommentAbout, CommentAt, CompareWith, DeliveryView, DoneView, Event, Feed,
    FeedValue, LinePlace, LineSide, Op, OutcomeView, Record, ReplyResult, Resp, SavedComment,
};
use deck_service::gateway::client::Link;
use deck_service::gateway::protocol::{
    LaunchSpec, Mutation, Permissions, RelayLink, SecretText, SessionRole,
};
use deck_service::review::saved::ReviewEdit;
use deck_service::review::{About, Loc, Place, Side, Span};
use support::device::{
    Device, OMP_CONFIG, Relay, STEP, Sandbox, accepted, event, pair, run, wait_for, wait_mobile,
};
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

fn follow(d: &mut Device, feed: Feed) {
    let r = d.call(&mut [], None, Op::Subscribe { feed });
    assert_eq!(r, ReplyResult::Ok(Resp::Unit {}));
}

/// The saved comments once `f` accepts them.
fn comments(d: &mut Device, what: &str, f: impl Fn(&[SavedComment]) -> bool) -> Vec<SavedComment> {
    d.take(&mut [], what, STEP, |r| match event(r)? {
        Event::Feed {
            value:
                FeedValue::Review {
                    comments,
                    truncated: false,
                },
            ..
        } if f(&comments) => Some(comments),
        _ => None,
    })
}

/// The files with marks in `feed`, as `<path>` and whether they changed since, once `f` accepts them.
fn marked(d: &mut Device, feed: &Feed, what: &str, f: impl Fn(&[(&str, bool)]) -> bool) {
    d.take(&mut [], what, STEP, |r| match event(r)? {
        Event::Feed {
            feed: of,
            value: FeedValue::Marks { files, .. },
            ..
        } if of == *feed => {
            let files: Vec<_> = files.iter().map(|m| (&*m.path, m.changed)).collect();
            f(&files).then_some(())
        }
        _ => None,
    });
}

/// The files of a compared listing, with the base it names.
fn compared(d: &mut Device, project: &str, with: CompareWith) -> (Vec<String>, Option<String>) {
    let feed = Feed::Compared {
        project: project.to_owned(),
        with,
    };
    follow(d, feed.clone());
    d.take(&mut [], "compared changes", STEP, |r| match event(r)? {
        Event::Feed {
            feed: f,
            value:
                FeedValue::Compared {
                    files,
                    base,
                    error: None,
                    ..
                },
            ..
        } if f == feed => Some((files.into_iter().map(|f| f.path).collect(), base)),
        _ => None,
    })
}

struct Ops {
    seq: u64,
}

impl Ops {
    fn run(&mut self, d: &mut Device, op: Op) -> OutcomeView {
        let seq = self.seq;
        self.seq += 1;
        assert!(!accepted(d.call(&mut [], Some(seq), op)));
        d.outcome(&mut [], seq, STEP)
    }

    fn done(&mut self, d: &mut Device, op: Op) {
        let done = OutcomeView::Done {
            result: DoneView::Unit {},
        };
        assert_eq!(self.run(d, op), done);
    }

    /// The gateway's refusal of `op`.
    fn refused(&mut self, d: &mut Device, op: Op) -> ApiError {
        match d.call(&mut [], Some(self.seq), op) {
            ReplyResult::Err(e) => e,
            other => panic!("not refused: {other:?}"),
        }
    }
}

#[test]
fn a_device_reviews_a_folder_of_a_repository() {
    if !support::isolated_device_test("a_device_reviews_a_folder_of_a_repository") {
        return;
    }
    support::build_host();
    let _override = support::test_omp_override();
    let config = format!("{OMP_CONFIG}modelRoles:\n  default: {}\n", fm::MODEL);
    let sb = Sandbox::new("dreview", &config);
    sb.report_failures();
    let model =
        FakeModel::start(|req| Reply::text(if fm::has_tools(req) { "Done." } else { "Title" }));
    std::fs::write(sb.agent().join("models.yml"), model.models_yml()).expect("models.yml");

    // Two commits on a branch: one beside the project's folder, one in it.
    let repo = sb.proj();
    let app = repo.join("app");
    std::fs::create_dir_all(&app).expect("app");
    let mut lines: Vec<String> = (1..=9).map(|i| format!("line number {i}")).collect();
    let write = |lines: &[String]| {
        std::fs::write(app.join("code.txt"), lines.join("\n") + "\n").expect("write");
    };
    write(&lines);
    std::fs::write(repo.join("other.txt"), "beside\n").expect("write");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "Start"]);
    git(&repo, &["checkout", "-qb", "feature"]);
    std::fs::write(repo.join("other.txt"), "elsewhere\n").expect("write");
    git(&repo, &["commit", "-qam", "Beside the project"]);
    lines[1] = "committed change".into();
    write(&lines);
    git(&repo, &["commit", "-qam", "Change two"]);
    lines[6] = "uncommitted change".into();
    write(&lines);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let root = std::path::PathBuf::from(git(&repo, &["rev-parse", "--show-toplevel"]));
    sb.seed_session_in("review-test", &app);
    let project = api::project_id(app.to_string_lossy().as_bytes());

    let relay = Relay::start(sb.root.join("relay"));
    let client = sb.client();
    wait_for("gateway link", STEP, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    let relay_set = Mutation::RelaySet {
        url: relay.url(),
        room_key: SecretText::new(relay.key.encode()),
    };
    run(&client, relay_set).expect("relay");
    wait_mobile(&client, "relay", |m| m.link == RelayLink::Up);

    // A comment beside the project, written on the desktop.
    let beside = Loc {
        path: "other.txt".into(),
        span: Span {
            side: Side::New,
            start: 1,
            end: 1,
            quote: vec!["elsewhere".into()],
            more: false,
        },
        about: About::Branch {
            base: "main".into(),
        },
        place: Place::Exact,
    };
    let desktop = |edit| {
        let root = root.clone();
        run(&client, Mutation::ReviewEdit { root, edit }).expect("a desktop comment");
    };
    desktop(ReviewEdit::Add {
        loc: Some(beside),
        body: "not for the phone".into(),
    });

    let control = |control| Permissions {
        control,
        manage: false,
    };
    let features = &[
        api::FEATURE_S4,
        api::FEATURE_REVIEW,
        api::FEATURE_REVIEW_MARKS,
    ];
    let marks = |with: Option<CompareWith>| Feed::Marks {
        project: project.clone(),
        with,
    };
    let review = Feed::Review {
        project: project.clone(),
    };
    let general = Op::ReviewAdd {
        project: project.clone(),
        at: None,
        text: "Looks fine.".into(),
    };
    let phone = pair(&client, &relay, "Phone", control(true));

    // A phone that does not know the feature, and one that may only look.
    let mut old = Device::connect(&relay, &phone, "Phone", true);
    for (seq, op) in [
        (
            None,
            Op::Subscribe {
                feed: review.clone(),
            },
        ),
        (
            None,
            Op::ReviewHistory {
                project: project.clone(),
            },
        ),
        (Some(old.welcome.next_seq), general.clone()),
        (None, Op::Subscribe { feed: marks(None) }),
    ] {
        assert_eq!(
            old.call(&mut [], seq, op),
            ReplyResult::Err(ApiError::Unsupported {})
        );
    }
    drop(old);
    let viewer = pair(&client, &relay, "Viewer", control(false));
    let mut v = Device::connect_with(&relay, &viewer, "Viewer", features);
    follow(&mut v, review.clone());
    comments(&mut v, "an empty list", <[_]>::is_empty);
    assert_eq!(
        v.call(&mut [], Some(v.welcome.next_seq), general.clone()),
        ReplyResult::Err(ApiError::NotAllowed {
            need: api::Class::Control
        })
    );
    drop(v);

    let mut d = Device::connect_with(&relay, &phone, "Phone", features);
    let mut ops = Ops {
        seq: d.welcome.next_seq,
    };

    // What the branch and one commit changed, below the project's folder only.
    let commit = CompareWith::Commit { id: head.clone() };
    let diff = |d: &mut Device, file: &str, with: &CompareWith| {
        let op = Op::ComparedDiff {
            project: project.clone(),
            file: file.into(),
            with: with.clone(),
        };
        match d.call(&mut [], None, op) {
            ReplyResult::Ok(Resp::Diff { diff }) => Ok(diff.text),
            ReplyResult::Err(e) => Err(e),
            other => panic!("diff: {other:?}"),
        }
    };
    let branch = CompareWith::Branch {};
    assert!(matches!(
        diff(&mut d, "app/code.txt", &branch),
        Err(ApiError::BadRequest { .. })
    ));
    let (files, base) = compared(&mut d, &project, branch.clone());
    assert_eq!(
        (files, base),
        (vec!["app/code.txt".into()], Some("main".into()))
    );
    let text = diff(&mut d, "app/code.txt", &branch).expect("branch diff");
    assert!(
        text.contains("+committed change") && text.contains("+uncommitted change"),
        "{text}"
    );
    assert_eq!(
        diff(&mut d, "other.txt", &branch),
        Err(ApiError::NotFound {
            what: "changed file".into()
        })
    );
    let (files, base) = compared(&mut d, &project, commit.clone());
    assert_eq!((files, base), (vec!["app/code.txt".into()], None));
    let text = diff(&mut d, "app/code.txt", &commit).expect("commit diff");
    assert!(
        text.contains("+committed change") && !text.contains("uncommitted"),
        "{text}"
    );
    let history = Op::ReviewHistory {
        project: project.clone(),
    };
    let ReplyResult::Ok(Resp::History { base, commits }) = d.call(&mut [], None, history) else {
        panic!("no history")
    };
    assert_eq!(base.as_deref(), Some("main"));
    let listed: Vec<_> = commits.iter().map(|c| (&*c.subject, c.own)).collect();
    assert_eq!(listed, [("Change two", true), ("Start", false)]);
    assert!(commits[0].id == head && commits[0].at_unix_ms > 1_700_000_000_000);

    // Comments: on uncommitted lines, on the commit, on the whole change.
    follow(&mut d, review.clone());
    comments(&mut d, "an empty list", <[_]>::is_empty);
    let at = |file: &str, line: u32, quote: &str, about: CommentAbout| {
        Some(CommentAt {
            file: file.into(),
            side: LineSide::New,
            start: line,
            end: line,
            quote: vec![quote.into()],
            more: false,
            about,
        })
    };
    let on_commit = CommentAbout::Commit {
        id: head.clone(),
        short: head[..7].into(),
        subject: "Change two".into(),
    };
    let add = |at: Option<CommentAt>, text: &str| Op::ReviewAdd {
        project: project.clone(),
        at,
        text: text.into(),
    };
    let working = CommentAbout::Uncommitted {};
    let placed = at("app/code.txt", 7, "uncommitted change", working.clone());
    ops.done(&mut d, add(placed.clone(), "why this?"));
    let placed_commit = at("app/code.txt", 2, "committed change", on_commit.clone());
    ops.done(&mut d, add(placed_commit.clone(), "and this?"));
    ops.done(&mut d, general);
    assert!(matches!(
        ops.refused(&mut d, add(at("other.txt", 1, "elsewhere", working), "x")),
        ApiError::NotFound { .. }
    ));
    let list = comments(&mut d, "three comments", |c| c.len() == 3);
    let seen: Vec<_> = list.iter().map(|c| (&c.at, &*c.text, c.place)).collect();
    let exact = LinePlace::Exact;
    assert_eq!(
        seen,
        [
            (&placed, "why this?", exact),
            (&placed_commit, "and this?", exact),
            (&None, "Looks fine.", exact),
        ]
    );
    let ids: Vec<u64> = list.iter().map(|c| c.id).collect();

    // The file changes on the desktop: the comment on it moves, the commit's stays.
    lines.insert(0, "new first line".into());
    write(&lines);
    let list = comments(&mut d, "the comment to move", |c| {
        c[0].at.as_ref().is_some_and(|a| a.start == 8)
    });
    assert_eq!(list[1].at, placed_commit);
    lines[7] = "something else entirely".into();
    write(&lines);
    comments(&mut d, "the edited line", |c| {
        c[0].place == LinePlace::Edited
    });

    // Rewording and removing; not what the phone cannot see.
    ops.done(
        &mut d,
        Op::ReviewText {
            project: project.clone(),
            comment: ids[0],
            text: "why this one?".into(),
        },
    );
    ops.done(
        &mut d,
        Op::ReviewRemove {
            project: project.clone(),
            comments: vec![ids[1]],
        },
    );
    comments(&mut d, "the reworded comment and the general one", |c| {
        c.len() == 2 && c[0].text == "why this one?" && c[1].at.is_none()
    });
    let hidden = ids[0] - 1_000_000..ids[0];
    let desktop_id = {
        use deck_service::gateway::protocol::{Answer, Query, Topic, TopicValue};
        let topic = Query::Topic(Topic::Review(root.clone()));
        match client.query(topic).wait(STEP) {
            Some(Ok(Answer::Topic(v))) => match *v {
                TopicValue::Review(list) => list[0].id,
                other => panic!("{other:?}"),
            },
            other => panic!("review topic: {other:?}"),
        }
    };
    assert!(hidden.contains(&desktop_id), "{desktop_id} {ids:?}");
    let not_found = ApiError::NotFound {
        what: "comment".into(),
    };
    for op in [
        Op::ReviewRemove {
            project: project.clone(),
            comments: vec![ids[0], desktop_id],
        },
        Op::ReviewText {
            project: project.clone(),
            comment: desktop_id,
            text: "x".into(),
        },
    ] {
        assert_eq!(ops.refused(&mut d, op), not_found);
    }

    // Marking the file as reviewed: the change that was on screen, and only as long as it is that.
    let (working, whole) = (marks(None), marks(Some(branch.clone())));
    for feed in [&working, &whole] {
        follow(&mut d, feed.clone());
        marked(&mut d, feed, "no marks", |m| m.is_empty());
    }
    let change = |d: &mut Device| {
        let op = Op::Diff {
            project: project.clone(),
            file: "app/code.txt".into(),
            side: api::DiffSide::Unstaged,
        };
        match d.call(&mut [], None, op) {
            ReplyResult::Ok(Resp::Diff { diff }) => diff.change.expect("which change it is"),
            other => panic!("diff: {other:?}"),
        }
    };
    let mark = |file: &str, seen: Option<&str>, reviewed| Op::ReviewMark {
        project: project.clone(),
        with: None,
        files: vec![api::MarkFile {
            file: file.into(),
            side: api::DiffSide::Unstaged,
            seen: seen.map(str::to_owned),
        }],
        reviewed,
    };
    let first = change(&mut d);
    ops.done(&mut d, mark("app/code.txt", Some(&first), true));
    marked(&mut d, &working, "the mark", |m| {
        m == [("app/code.txt", false)]
    });
    lines.push("one more line".into());
    write(&lines);
    marked(&mut d, &working, "the mark to stop counting", |m| {
        m == [("app/code.txt", true)]
    });
    // The phone still shows the change from before: not what is there now.
    assert!(matches!(
        ops.run(&mut d, mark("app/code.txt", Some(&first), true)),
        OutcomeView::Failed { .. }
    ));
    assert_ne!(change(&mut d), first);
    ops.done(&mut d, mark("app/code.txt", None, true));
    marked(&mut d, &working, "the new mark", |m| {
        m == [("app/code.txt", false)]
    });
    assert_eq!(
        ops.refused(&mut d, mark("other.txt", None, true)),
        ApiError::NotFound {
            what: "changed file".into()
        }
    );
    ops.done(&mut d, mark("app/code.txt", None, false));
    marked(&mut d, &working, "the mark to go", |m| m.is_empty());

    // Into a real omp. Until it takes input nothing is sent and nothing is lost.
    let omp = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .any(|dir| dir.join("omp").is_file());
    if !omp {
        eprintln!("skipped: omp is not installed");
        return;
    }
    let launch = Mutation::Launch(LaunchSpec {
        agent_child: false,
        mux_name: Some("omp-dreview".into()),
        cwd: app.clone(),
        session_path: None,
        label: "Review".into(),
        argv: vec!["omp".into(), "HELLO".into()],
        role: SessionRole::Session,
        copy_of: None,
        view: SessionView::Chat,
    });
    run(&client, launch).expect("launch omp");
    follow(&mut d, Feed::Live {});
    let live = d.live(&mut [], "the live session", TURN, |s| {
        s.iter().any(|s| s.project.as_deref() == Some(&project))
    });
    let live = live
        .into_iter()
        .find(|s| s.project.as_deref() == Some(&project));
    let live = live.expect("live").live;
    let send = |ids: &[u64]| Op::ReviewSend {
        live: live.clone(),
        comments: ids.to_vec(),
        send: true,
    };
    assert_eq!(ops.refused(&mut d, send(&[ids[0], desktop_id])), not_found);
    wait_for("the review to be sent", TURN, || {
        match ops.run(&mut d, send(&[ids[0], ids[2]])) {
            OutcomeView::Done {
                result:
                    DoneView::Submitted {
                        delivery: DeliveryView::Delivered {},
                        ..
                    },
            } => Some(()),
            other => {
                eprintln!("not yet: {other:?}");
                std::thread::sleep(Duration::from_millis(500));
                None
            }
        }
    });
    let request = wait_for("the model to get the review", TURN, || {
        model.find(0, |r| fm::last_user_text(r).contains("why this one?"))
    });
    let text = fm::last_user_text(&request);
    assert!(
        text.contains("Looks fine.") && !text.contains("not for the phone"),
        "{text}"
    );
    comments(&mut d, "sent comments to leave the list", <[_]>::is_empty);

    let home = sb.root.to_string_lossy().into_owned();
    for r in &d.records {
        if let Record::Event(b) | Record::Reply(b) = r {
            let s = String::from_utf8_lossy(b);
            assert!(!s.contains(&home), "absolute path sent to a device: {s}");
        }
    }
}

#[test]
fn marks_of_one_repository_end_in_the_order_they_were_made() {
    use deck_core::changes::{self, DiffSide};
    use deck_service::gateway::protocol::{Topic, TopicValue};
    use deck_service::review::saved::marks::{MarkFile, Standing};

    if !support::isolated_device_test("marks_of_one_repository_end_in_the_order_they_were_made") {
        return;
    }
    let _override = support::test_omp_override();
    let sb = Sandbox::new("dmarks", OMP_CONFIG);
    sb.report_failures();
    let repo = sb.proj();
    std::fs::write(repo.join("a.txt"), "one\n").expect("write");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "Start"]);
    std::fs::write(repo.join("a.txt"), "two\n").expect("write");
    // Reading this takes far longer than all of the rest.
    std::fs::create_dir(repo.join("data")).expect("data");
    for n in 0..3 {
        let file = std::fs::File::create(repo.join(format!("data/{n}"))).expect("create");
        file.set_len(100 << 20).expect("set_len");
    }
    let listed = changes::list(&repo).expect("list").expect("a repository");
    let files = |paths: &[&str]| -> Vec<MarkFile> {
        let of = |p: &&str| {
            let file = listed.files.iter().find(|f| f.path == **p).expect("listed");
            let side = match file.untracked {
                true => DiffSide::Untracked,
                false => DiffSide::Unstaged,
            };
            MarkFile {
                file: file.clone(),
                side,
                seen: None,
            }
        };
        paths.iter().map(of).collect()
    };

    let client = sb.client();
    wait_for("gateway link", STEP, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    let mark = |paths: &[&str], reviewed| {
        client.mutate(Mutation::MarkReviewed {
            root: listed.root.clone(),
            scope: None,
            files: files(paths),
            reviewed,
        })
    };
    let made = [
        mark(&["data/", "a.txt"], true),
        mark(&["a.txt"], false),
        mark(&["data/"], true),
    ];
    for m in made {
        let done = m.outcome.wait(STEP);
        assert!(
            matches!(
                &done,
                Some(Ok(deck_service::gateway::protocol::Outcome::Done(_)))
            ),
            "{done:?}"
        );
    }
    let topic = Topic::Marks {
        dir: listed.root.clone(),
        with: None,
    };
    client.subscribe(Topic::Changes(listed.root.clone()));
    client.subscribe(topic.clone());
    let marks = wait_for("the marks", STEP, || {
        match client.state().topic(&topic)? {
            TopicValue::Marks(marks) if !marks.is_empty() => Some(marks),
            _ => None,
        }
    });
    let marks: Vec<_> = marks.iter().map(|m| (&*m.path, m.standing)).collect();
    assert_eq!(marks, [("data/", Standing::Reviewed)]);
}
