//! The gateway side of OmpDeck's own session screens, with a real omp (18.15+) driven by a
//! scripted model, on a chat session of a real gateway:
//! - `ResumeHere` types `/resume <file>` while omp is idle, is turned away (`Busy`, nothing
//!   journaled) while a turn runs, and with `force` stops the turn, waits for idle and then
//!   resumes. Stop (Esc) on a turn that has shown output is an interrupt that leaves the composer
//!   empty. On a turn the model has not answered yet omp ≥ 19.5.1 withdraws the turn instead: its
//!   prompt returns to the composer, so the resume asks about that draft first (declining keeps
//!   the draft and resumes nothing, an explicit clear resumes), also when the forced resume races
//!   the prompt that starts the turn; older omp just aborts and the resume needs no answer;
//! - `SessionRename` of a running session is typed into it (like the status bar);
//! - `SessionLabel` of a running session goes through live control and lands in the file;
//! - `SessionPin` shows in `Query::SessionPins`.
//!
//! The model's replies are held by [`Gate`]s, so "no output yet" and "output shown" are states the
//! test creates and observes, never guessed from timing.
//!
//! Private HOME/XDG tree and own `omp-deck-test-*` namespace; skipped when omp is not installed.
//! `OMPDECK_TEST_OMP` selects the omp binary (otherwise `omp` on `PATH`).

mod support;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use deck_core::config::SessionView;
use deck_core::omp::PluginScope;
use deck_host::Namespace;
use deck_service::controller::{CommandKind, Delivery, Rejected, RequestRecord, SessionKey};
use deck_service::gateway::client::{GatewayClient, Link, Mutating};
use deck_service::gateway::protocol::{
    Answer, ControllerInfo, Done, GatewayError, LaunchSpec, Mutation, Outcome, Query, SessionRole,
    Topic, TopicValue,
};
use deck_service::statusfmt::Activity;
use serde_json::Value;
use support::device::{OMP_CONFIG, Sandbox, wait_for};
use support::fake_model::{self as fm, Delta, FakeModel, Gate, Reply};

const TURN: Duration = Duration::from_secs(60);
const STREAM_TIME: Duration = Duration::from_secs(12);
const SERIAL_NAME: &str = "scrn";

static SERIAL: Mutex<()> = Mutex::new(());

/// Kills every session of the namespace, also when the test panics.
struct Cleanup(Namespace);

impl Drop for Cleanup {
    fn drop(&mut self) {
        for name in self.0.list() {
            let _ = self.0.kill(&name);
        }
    }
}

fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(program))
        .find(|p| p.is_file())
}

const OUTPUT_PROMPT: &str = "OUTPUT-MARK two";
const OUTPUT_FIRST: &str = "Visible first words.";
const WITHHELD_THREE: &str = "EARLY-MARK three";
const WITHHELD_FOUR: &str = "EARLY-MARK four";

/// Where the scripted model holds its replies.
#[derive(Clone, Default)]
struct Gates {
    /// Before any output: the request is in flight, nothing came back (`EARLY-MARK` prompts).
    start: Gate,
    /// After the first words (`OUTPUT-MARK` prompts).
    output: Gate,
}

fn script(gates: Gates) -> impl FnMut(&Value) -> Reply + Send + 'static {
    move |req| {
        if !fm::has_tools(req) {
            return Reply::text("Fake title");
        }
        let user = fm::last_user_text(req);
        if user.contains("STREAM-MARK") {
            return Reply::slow_text("Streamed answer that takes a while to arrive.", STREAM_TIME);
        }
        if user.contains("OUTPUT-MARK") {
            return Reply::deltas(
                &[
                    Delta::Text(OUTPUT_FIRST),
                    Delta::Text(" The rest only arrives when it is released."),
                ],
                Duration::ZERO,
            )
            .hold_before_text(1, &gates.output);
        }
        if user.contains("EARLY-MARK") {
            return Reply::text("ok").hold_at_start(&gates.start);
        }
        Reply::text("ok")
    }
}

fn controller(
    client: &GatewayClient,
    session: &deck_service::controller::SessionKey,
) -> Option<ControllerInfo> {
    match client
        .query(Query::Topic(Topic::Controllers))
        .wait(Duration::from_secs(10))
    {
        Some(Ok(Answer::Topic(v))) => match *v {
            TopicValue::Controllers(c) => c.into_iter().find(|c| c.target.key == *session),
            _ => None,
        },
        _ => None,
    }
}

/// Runs `op`: its accepted answer, then (when accepted) the outcome.
fn run(client: &GatewayClient, op: Mutation) -> Result<Outcome, GatewayError> {
    let m = client.mutate(op);
    match m.accepted.wait(Duration::from_secs(30)) {
        Some(Ok(_)) => {}
        Some(Err(e)) => return Err(e),
        None => panic!("the mutation was not answered"),
    }
    match m.outcome.wait(Duration::from_secs(60)) {
        Some(Ok(o)) => Ok(o),
        other => panic!("no outcome: {other:?}"),
    }
}

fn wait_idle(
    client: &GatewayClient,
    session: &deck_service::controller::SessionKey,
) -> ControllerInfo {
    wait_for("an idle controller", TURN, || {
        controller(client, session).filter(|c| c.activity == Activity::Idle)
    })
}

/// The sendable editor node of the open inline surface.
fn editor(doc: &Value) -> Option<&Value> {
    fn find(n: &Value) -> Option<&Value> {
        if n["k"] == "editor" && n["p"]["sendable"] == true {
            return Some(n);
        }
        n["c"].as_array()?.iter().find_map(find)
    }
    doc["surfaces"]
        .as_array()?
        .iter()
        .filter(|s| s["mode"] == "inline" && s["open"] == true)
        .find_map(|s| find(&s["root"]))
}

/// Whether any text of the open inline surfaces outside the composer's editors contains `needle`.
fn shown(doc: &Value, needle: &str) -> bool {
    fn text_in(v: &Value, needle: &str) -> bool {
        match v {
            Value::String(s) => s.contains(needle),
            Value::Array(a) => a.iter().any(|x| text_in(x, needle)),
            Value::Object(o) => o.values().any(|x| text_in(x, needle)),
            _ => false,
        }
    }
    fn walk(n: &Value, needle: &str) -> bool {
        if n["k"] == "editor" {
            return false;
        }
        text_in(&n["p"], needle)
            || n["c"]
                .as_array()
                .is_some_and(|c| c.iter().any(|c| walk(c, needle)))
    }
    doc["surfaces"].as_array().is_some_and(|s| {
        s.iter()
            .filter(|s| s["mode"] == "inline" && s["open"] == true)
            .any(|s| walk(&s["root"], needle))
    })
}

/// Whether the open inline surfaces hold a node with `role`.
fn has_role(doc: &Value, role: &str) -> bool {
    fn find(n: &Value, role: &str) -> bool {
        n["p"]["role"] == role
            || n["c"]
                .as_array()
                .is_some_and(|c| c.iter().any(|c| find(c, role)))
    }
    doc["surfaces"].as_array().is_some_and(|s| {
        s.iter()
            .filter(|s| s["mode"] == "inline" && s["open"] == true)
            .any(|s| find(&s["root"], role))
    })
}

/// A delivery for a diagnostic: a draft is private, only its size is named.
fn delivery_name(d: &Delivery) -> String {
    match d {
        Delivery::AwaitingConfirm { draft } => {
            format!("AwaitingConfirm(draft of {} chars)", draft.chars().count())
        }
        other => format!("{other:?}"),
    }
}

/// The delivery a finished submit-like mutation reports.
fn delivery_of(done: &Done) -> Option<&Delivery> {
    match done {
        Done::Submitted(r) => Some(&r.delivery),
        _ => None,
    }
}

/// One session of the gateway, observed from outside: its controller as the gateway reports it
/// and omp's own document.
struct Probe<'a> {
    client: &'a GatewayClient,
    key: &'a SessionKey,
    ns: &'a Namespace,
    name: &'a str,
    /// The session files the test moves between, named for diagnostics.
    files: [(&'a Path, &'a str); 2],
}

impl Probe<'_> {
    fn info(&self) -> Option<ControllerInfo> {
        controller(self.client, self.key)
    }

    fn peek(&self) -> Option<Value> {
        deck_host::tsp_peek(self.ns, self.name).ok()
    }

    fn editor_text(&self) -> String {
        self.peek().and_then(|d| draft(&d)).unwrap_or_default()
    }

    /// The session's state without any text: where it is, what it does, the newest requests and
    /// the composer's size.
    fn diagnostics(&self) -> String {
        let document = match self.peek() {
            Some(doc) => format!(
                "composer: {} chars; working row: {}",
                draft(&doc).map_or_else(|| "none".to_owned(), |d| d.chars().count().to_string()),
                has_role(&doc, "omp.working")
            ),
            None => "no document".to_owned(),
        };
        let Some(info) = self.info() else {
            return format!("no controller; {document}");
        };
        let place = info
            .session_path
            .as_deref()
            .and_then(|p| self.files.iter().find(|(f, _)| *f == p).map(|(_, n)| *n))
            .unwrap_or("elsewhere");
        let newest: Vec<String> = info.requests[info.requests.len().saturating_sub(6)..]
            .iter()
            .map(|r| {
                format!(
                    "#{} {:?} from {} {}",
                    r.id.0,
                    r.kind,
                    r.key.client,
                    delivery_name(&r.delivery)
                )
            })
            .collect();
        format!(
            "on the {place} session file; activity: {:?}; newest requests: [{}]; {document}",
            info.activity,
            newest.join(", ")
        )
    }

    /// Polls `f` until it has a result; a timeout names what was waited for and the session's state.
    fn wait<T>(&self, what: &str, mut f: impl FnMut() -> Option<T>) -> T {
        let end = Instant::now() + TURN;
        loop {
            if let Some(v) = f() {
                return v;
            }
            if Instant::now() >= end {
                panic!("timed out waiting for {what}; {}", self.diagnostics());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn idle(&self) -> ControllerInfo {
        self.wait("an idle controller", || {
            self.info().filter(|c| c.activity == Activity::Idle)
        })
    }

    fn busy(&self) {
        self.wait("a running turn", || {
            self.info()
                .filter(|c| c.activity == Activity::Busy)
                .map(|_| ())
        });
    }

    fn held(&self, gate: &Gate, base: usize, what: &str) {
        self.wait(what, || (gate.arrivals() > base).then_some(()));
    }

    /// The outcome of `m`. Meanwhile every draft confirmation the session's controller raises is
    /// answered by `policy` (the request that asks and the draft's text: `Some(true)` clears the
    /// draft and goes on, `Some(false)` declines). `None` is a confirmation nobody expected and
    /// fails the test at once: it is never answered on the test's behalf.
    fn drive(
        &self,
        what: &str,
        m: Mutating,
        mut policy: impl FnMut(&RequestRecord, &str) -> Option<bool>,
    ) -> Result<Outcome, GatewayError> {
        match m.accepted.wait(Duration::from_secs(30)) {
            Some(Ok(_)) => {}
            Some(Err(e)) => return Err(e),
            None => panic!("{what}: not accepted in time; {}", self.diagnostics()),
        }
        let mut answered = HashSet::new();
        let end = Instant::now() + TURN;
        loop {
            if let Some(outcome) = m.outcome.try_take() {
                return outcome;
            }
            if let Some(info) = self.info() {
                for r in &info.requests {
                    let Delivery::AwaitingConfirm { draft } = &r.delivery else {
                        continue;
                    };
                    if !answered.insert(r.id) {
                        continue;
                    }
                    let Some(clear) = policy(r, draft) else {
                        panic!(
                            "{what}: unexpected draft confirmation for the {:?} request #{} of \
                             {} (the composer holds {} chars); {}",
                            r.kind,
                            r.id.0,
                            r.key.client,
                            draft.chars().count(),
                            self.diagnostics()
                        );
                    };
                    let answer = run(
                        self.client,
                        Mutation::Answer {
                            target: info.target.clone(),
                            id: r.id,
                            clear,
                        },
                    );
                    assert!(
                        matches!(&answer, Ok(Outcome::Done(d)) if matches!(**d, Done::Answered(true))),
                        "{what}: the answer ({}) did not apply to the confirmation",
                        if clear { "clear" } else { "decline" }
                    );
                }
            }
            if Instant::now() >= end {
                panic!("timed out waiting for {what}; {}", self.diagnostics());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn entry_id(file: &Path, kind: &str) -> String {
    std::fs::read_to_string(file)
        .expect("session file")
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["type"] == kind && v["id"].is_string())
        .and_then(|v| v["id"].as_str().map(str::to_owned))
        .unwrap_or_else(|| panic!("no {kind} entry in {}", file.display()))
}

#[test]
fn the_screens_mutations_reach_a_running_session() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    if !support::isolated_device_test("the_screens_mutations_reach_a_running_session") {
        return;
    }
    support::build_host();
    let _omp_override = support::test_omp_override();
    let Some(omp) = which(if cfg!(windows) { "omp.exe" } else { "omp" }) else {
        eprintln!("skipped: omp is not installed");
        return;
    };
    let withdraws = fm::omp_withdraws_unstarted_turns(&omp);
    let config = format!("{OMP_CONFIG}modelRoles:\n  default: {}\n", fm::MODEL);
    let sb = Sandbox::new(SERIAL_NAME, &config);
    sb.report_failures();
    let gates = Gates::default();
    let model = FakeModel::start(script(gates.clone()));
    std::fs::write(sb.agent().join("models.yml"), model.models_yml()).expect("models.yml");
    let ns = Namespace::new(&sb.ns).expect("namespace");
    let _cleanup = Cleanup(Namespace::new(&sb.ns).expect("namespace"));

    let client = sb.client();
    wait_for("the gateway link", Duration::from_secs(30), || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    let Ok(Outcome::Done(done)) = run(
        &client,
        Mutation::Launch(LaunchSpec {
            agent_child: false,
            mux_name: Some("omp-screens".to_owned()),
            cwd: sb.proj(),
            session_path: None,
            label: "Chat".into(),
            argv: vec!["omp".into()],
            role: SessionRole::Session,
            copy_of: None,
            view: SessionView::Chat,
        }),
    ) else {
        panic!("launch")
    };
    let Done::Session(target, _) = *done else {
        panic!("launch result")
    };
    let name = wait_for("the host session", TURN, || ns.list().into_iter().next());
    wait_for("a sendable composer", TURN, || {
        deck_host::tsp_peek(&ns, &name)
            .ok()
            .filter(|doc| editor(doc).is_some())
            .map(|_| ())
    });
    wait_idle(&client, &target.key);

    // A prompt makes omp write the session file (and gives an entry to label).
    let Ok(Outcome::Done(done)) = run(
        &client,
        Mutation::Submit {
            target: target.clone(),
            command: deck_service::controller::Command::Prompt {
                text: "Reply with ok. first".to_owned(),
            },
        },
    ) else {
        panic!("prompt")
    };
    assert!(
        matches!(&*done, Done::Submitted(r) if r.delivery == Delivery::Delivered),
        "{done:?}"
    );
    let info = wait_for("the session file", TURN, || {
        controller(&client, &target.key).filter(|c| {
            c.activity == Activity::Idle && c.session_path.as_ref().is_some_and(|p| p.is_file())
        })
    });
    let file = info.session_path.clone().expect("session file");

    // Pins: the id of the session, in omp's own pins file.
    let id = file
        .file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.rsplit('_').next())
        .expect("session id")
        .to_owned();
    let pins = |client: &GatewayClient| match client
        .query(Query::SessionPins)
        .wait(Duration::from_secs(20))
    {
        Some(Ok(Answer::SessionPins(p))) => p,
        other => panic!("pins: {other:?}"),
    };
    assert!(pins(&client).is_empty());
    let Ok(Outcome::Done(_)) = run(
        &client,
        Mutation::SessionPin {
            id: id.clone(),
            pinned: true,
        },
    ) else {
        panic!("pin")
    };
    assert!(pins(&client).contains(&id));
    let Ok(Outcome::Done(_)) = run(
        &client,
        Mutation::SessionPin {
            id: id.clone(),
            pinned: false,
        },
    ) else {
        panic!("unpin")
    };
    assert!(pins(&client).is_empty());

    // A running session's label goes through live control and lands in its file.
    let entry = entry_id(&file, "message");
    let Ok(Outcome::Done(done)) = run(
        &client,
        Mutation::SessionLabel {
            file: file.clone(),
            entry_id: entry.clone(),
            label: Some("Checkpoint".to_owned()),
        },
    ) else {
        panic!("label")
    };
    assert!(matches!(&*done, Done::Ctl(r) if r.ok), "{done:?}");
    wait_for("the label in the file", TURN, || {
        std::fs::read_to_string(&file)
            .ok()
            .filter(|t| t.contains("Checkpoint"))
            .map(|_| ())
    });
    // An entry omp does not know is omp's own refusal.
    let refused = run(
        &client,
        Mutation::SessionLabel {
            file: file.clone(),
            entry_id: "nosuchent".to_owned(),
            label: Some("x".to_owned()),
        },
    );
    assert!(
        matches!(refused, Ok(Outcome::Failed(_))) || refused.is_err(),
        "an unknown entry fails: {refused:?}"
    );

    // A blank title is turned away before anything runs; a real one is typed into the session.
    assert!(matches!(
        run(
            &client,
            Mutation::SessionRename {
                file: file.clone(),
                title: "  ".to_owned()
            }
        ),
        Err(GatewayError::Refused(_))
    ));
    let Ok(Outcome::Done(done)) = run(
        &client,
        Mutation::SessionRename {
            file: file.clone(),
            title: "Screens Renamed".to_owned(),
        },
    ) else {
        panic!("rename")
    };
    assert!(
        matches!(&*done, Done::Submitted(r) if r.delivery == Delivery::Delivered),
        "{done:?}"
    );

    // A second session file to resume into: this one with another id.
    let other = file.with_file_name("2026-01-01T00-00-00-000Z_resumedst.jsonl");
    let copy: Vec<String> = std::fs::read_to_string(&file)
        .expect("session file")
        .lines()
        .map(|l| match serde_json::from_str::<Value>(l) {
            Ok(mut v) if v["type"] == "session" => {
                v["id"] = Value::from("resumedst");
                v.to_string()
            }
            _ => l.to_owned(),
        })
        .collect();
    std::fs::write(&other, copy.join("\n") + "\n").expect("second session file");

    // A turn runs: resume is turned away before it is journaled, nothing was typed.
    let Ok(Outcome::Done(_)) = run(
        &client,
        Mutation::Submit {
            target: target.clone(),
            command: deck_service::controller::Command::Prompt {
                text: "STREAM-MARK one".to_owned(),
            },
        },
    ) else {
        panic!("stream prompt")
    };
    wait_for("a running turn", TURN, || {
        controller(&client, &target.key).filter(|c| c.activity == Activity::Busy)
    });
    let busy = run(
        &client,
        Mutation::ResumeHere {
            target: target.clone(),
            file: other.clone(),
            force: false,
        },
    );
    assert!(
        matches!(busy, Err(GatewayError::Rejected(Rejected::Busy))),
        "{busy:?}"
    );
    assert_eq!(
        controller(&client, &target.key).and_then(|c| c.session_path),
        Some(file.clone()),
        "nothing resumed while the turn runs"
    );
    // A plugin change while the turn runs: the change is made at once, omp's reload command is
    // typed only once omp is idle.
    let plug = sb.root.join("plugin-src");
    std::fs::create_dir_all(plug.join("tools")).expect("plugin dir");
    std::fs::write(
        plug.join("package.json"),
        r#"{"name":"fakeplug","version":"1.0.0","omp":{"tools":"tools"}}"#,
    )
    .expect("plugin manifest");
    let omp_in_sandbox = |args: &[&str]| {
        std::process::Command::new(
            which(if cfg!(windows) { "omp.exe" } else { "omp" }).expect("omp"),
        )
        .args(args)
        .current_dir(sb.proj())
        .env("HOME", sb.root.join("home"))
        .env("PI_CODING_AGENT_DIR", sb.agent())
        .output()
        .expect("run omp")
    };
    let linked = omp_in_sandbox(&["plugin", "link", &plug.to_string_lossy()]);
    assert!(linked.status.success(), "{linked:?}");
    let reloads = |client: &GatewayClient| {
        controller(client, &target.key)
            .map(|c| {
                c.requests
                    .into_iter()
                    .filter(|r| r.kind == CommandKind::ReloadPlugins)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let Ok(Outcome::Done(_)) = run(
        &client,
        Mutation::PluginEnable {
            name: "fakeplug".to_owned(),
            enabled: false,
            scope: PluginScope::User,
            cwd: None,
            reload: Some(target.clone()),
        },
    ) else {
        panic!("plugin disable")
    };
    let listed = omp_in_sandbox(&["plugin", "list", "--json"]);
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains("\"enabled\": false"),
        "the plugin is disabled now: {listed:?}"
    );
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        controller(&client, &target.key).map(|c| c.activity),
        Some(Activity::Busy)
    );
    assert!(
        reloads(&client).is_empty(),
        "nothing is typed over a running turn"
    );
    let reload = wait_for("the reload once omp is idle", TURN, || {
        reloads(&client).into_iter().find(|r| r.delivery.is_final())
    });
    assert_eq!(reload.delivery, Delivery::Delivered, "{reload:?}");
    wait_idle(&client, &target.key);
    let probe = Probe {
        client: &client,
        key: &target.key,
        ns: &ns,
        name: &name,
        files: [(file.as_path(), "first"), (other.as_path(), "second")],
    };
    let prompt_of =
        |target: &deck_service::controller::SessionTarget, text: &str| Mutation::Submit {
            target: target.clone(),
            command: deck_service::controller::Command::Prompt {
                text: text.to_owned(),
            },
        };
    let resume_of =
        |target: &deck_service::controller::SessionTarget, to: &Path| Mutation::ResumeHere {
            target: target.clone(),
            file: to.to_path_buf(),
            force: true,
        };

    // A forced resume of a turn that has shown output: Stop interrupts it (the first words are on
    // screen, the rest is withheld, so only the Stop can end it) and nothing is left in the
    // composer: no confirmation, on any omp.
    let base = gates.output.arrivals();
    let Ok(Outcome::Done(_)) = run(&client, prompt_of(&target, OUTPUT_PROMPT)) else {
        panic!("output prompt")
    };
    probe.held(
        &gates.output,
        base,
        "the model to hold its reply after the first words",
    );
    probe.wait("the first words on screen", || {
        probe.peek().filter(|d| shown(d, OUTPUT_FIRST)).map(|_| ())
    });
    probe.busy();
    let m = client.mutate(resume_of(&target, &other));
    let outcome = probe.drive("the forced resume of an interrupted turn", m, |_, _| None);
    let Ok(Outcome::Done(done)) = outcome else {
        panic!("forced resume: {outcome:?}")
    };
    assert_eq!(
        delivery_of(&done),
        Some(&Delivery::Delivered),
        "the forced resume was typed"
    );
    assert_eq!(gates.output.passed(), 0, "the turn ended through the Stop");
    let moved = probe.wait("the tab on the other session", || {
        probe
            .info()
            .filter(|c| c.session_path.as_deref() == Some(other.as_path()))
    });
    probe.wait("an empty composer on the other session", || {
        (probe.editor_text() == "").then_some(())
    });

    // A forced resume of a turn the model has not answered yet. omp ≥ 19.5.1 withdraws that turn
    // when the resume stops it: the prompt is in the composer, the resume asks about it, and
    // declining keeps the draft and resumes nothing. Older omp only aborts: no draft, no question.
    probe.idle();
    let now = moved.target.clone();
    let base = gates.start.arrivals();
    let Ok(Outcome::Done(_)) = run(&client, prompt_of(&now, WITHHELD_THREE)) else {
        panic!("withheld prompt")
    };
    probe.held(&gates.start, base, "the request held before any output");
    probe.busy();
    let back = if withdraws {
        let m = client.mutate(resume_of(&now, &file));
        let outcome = probe.drive("the forced resume over a withdrawn prompt", m, |r, d| {
            (r.kind == CommandKind::Resume && d == WITHHELD_THREE).then_some(false)
        });
        let Ok(Outcome::Done(done)) = outcome else {
            panic!("declined resume: {outcome:?}")
        };
        assert_eq!(
            delivery_of(&done),
            Some(&Delivery::Declined),
            "declining ends the resume without typing it"
        );
        let info = probe.info().expect("the controller");
        assert_eq!(
            info.session_path.as_deref(),
            Some(other.as_path()),
            "nothing was resumed"
        );
        assert_eq!(info.target, now, "the session is the same generation");
        assert_eq!(info.activity, Activity::Idle);
        assert_eq!(
            probe.editor_text(),
            WITHHELD_THREE,
            "the withdrawn prompt is still in the composer"
        );
        // An explicit clear resumes: the draft goes, the session file changes.
        let m = client.mutate(resume_of(&now, &file));
        let outcome = probe.drive("the resume that clears the withdrawn prompt", m, |r, d| {
            (r.kind == CommandKind::Resume && d == WITHHELD_THREE).then_some(true)
        });
        let Ok(Outcome::Done(done)) = outcome else {
            panic!("cleared resume: {outcome:?}")
        };
        assert_eq!(delivery_of(&done), Some(&Delivery::Delivered));
        probe.wait("the tab back on the first session", || {
            probe
                .info()
                .filter(|c| c.session_path.as_deref() == Some(file.as_path()))
        })
    } else {
        let m = client.mutate(resume_of(&now, &file));
        let outcome = probe.drive("the forced resume over an aborted turn", m, |_, _| None);
        let Ok(Outcome::Done(done)) = outcome else {
            panic!("forced resume: {outcome:?}")
        };
        assert_eq!(delivery_of(&done), Some(&Delivery::Delivered));
        probe.wait("the tab back on the first session", || {
            probe
                .info()
                .filter(|c| c.session_path.as_deref() == Some(file.as_path()))
        })
    };
    assert_ne!(back.target, now, "the resumed session is a new generation");
    probe.wait("an empty composer on the first session", || {
        (probe.editor_text() == "").then_some(())
    });

    // A forced resume that arrives while an earlier prompt is still being delivered stops the turn
    // that prompt starts (the reply is withheld, so the turn cannot end on its own before the
    // Stop, whenever it lands), and a later command of the same client (a higher sequence number
    // than the resume's) does not make the accepted resume expire. omp ≥ 19.5.1 withdraws the
    // prompt: the resume, and the rename if it got far enough to run, ask about it; the policy
    // clears for the resume and declines the rename.
    probe.idle();
    let now = back.target.clone();
    let prompt = client.mutate(prompt_of(&now, WITHHELD_FOUR));
    let resume = client.mutate(resume_of(&now, &other));
    let rename = client.mutate(Mutation::Submit {
        target: now.clone(),
        command: deck_service::controller::Command::Action(
            deck_service::session_actions::Action::Rename("After Resume".to_owned()),
        ),
    });
    let policy = |r: &RequestRecord, d: &str| -> Option<bool> {
        if !withdraws || d != WITHHELD_FOUR {
            return None;
        }
        match r.kind {
            CommandKind::Resume => Some(true),
            CommandKind::Action => Some(false),
            _ => None,
        }
    };
    let outcome = probe.drive("the forced resume racing an earlier prompt", resume, policy);
    let Ok(Outcome::Done(done)) = outcome else {
        panic!("racing resume: {outcome:?}")
    };
    assert_eq!(
        delivery_of(&done),
        Some(&Delivery::Delivered),
        "the accepted resume did not expire"
    );
    probe.wait("the tab on the second session again", || {
        probe
            .info()
            .filter(|c| c.session_path.as_deref() == Some(other.as_path()))
    });
    // The earlier prompt was typed in full; the rename ended one way or the other (turned away
    // while the turn ran, declined, cancelled by the session change), never left waiting.
    let outcome = probe.drive("the earlier prompt", prompt, policy);
    let Ok(Outcome::Done(done)) = outcome else {
        panic!("earlier prompt: {outcome:?}")
    };
    assert_eq!(delivery_of(&done), Some(&Delivery::Delivered));
    let outcome = probe.drive("the later rename", rename, policy);
    assert!(
        !matches!(
            &outcome,
            Ok(Outcome::Done(d)) if delivery_of(d).is_some_and(|d| !d.is_final())
        ),
        "the rename settled"
    );
    probe.wait("every request of the session settled", || {
        probe
            .info()
            .filter(|c| c.requests.iter().all(|r| r.delivery.is_final()))
            .map(|_| ())
    });
    probe.wait("an empty composer", || {
        (probe.editor_text() == "").then_some(())
    });
    assert_eq!(
        gates.start.passed(),
        0,
        "no withheld reply was ever let through"
    );
    gates.start.open();
    gates.output.open();
}

/// What the composer holds, per the document.
fn draft(doc: &Value) -> Option<String> {
    Some(editor(doc)?["p"]["text"].as_str()?.to_owned())
}

/// The `model_change` and `thinking_level_change` entries of a session file, in order.
fn changes(file: &Path) -> Vec<Value> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["type"] == "model_change" || v["type"] == "thinking_level_change")
        .collect()
}

/// A model and an effort change from the picker, with a draft in omp's composer, go over live
/// control: no confirmation, nothing typed, the draft untouched, and omp's own entries in the
/// session file. An unknown model is omp's error, not typed text.
#[test]
fn model_and_effort_changes_leave_the_composer_draft_alone() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    if !support::isolated_device_test("model_and_effort_changes_leave_the_composer_draft_alone") {
        return;
    }
    support::build_host();
    let _omp_override = support::test_omp_override();
    if which(if cfg!(windows) { "omp.exe" } else { "omp" }).is_none() {
        eprintln!("skipped: omp is not installed");
        return;
    }
    let config = format!("{OMP_CONFIG}modelRoles:\n  default: {}\n", fm::MODEL);
    let sb = Sandbox::new("scrm", &config);
    sb.report_failures();
    let model = FakeModel::start(script(Gates::default()));
    // A second model that can think, to switch to.
    let models = model.models_yml()
        + "      - id: fake-2\n        name: Fake Two\n        reasoning: true\n        \
           contextWindow: 200000\n        maxTokens: 4096\n        input: [text, image]\n";
    std::fs::write(sb.agent().join("models.yml"), models).expect("models.yml");
    let ns = Namespace::new(&sb.ns).expect("namespace");
    let _cleanup = Cleanup(Namespace::new(&sb.ns).expect("namespace"));

    let client = sb.client();
    wait_for("the gateway link", Duration::from_secs(30), || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    let Ok(Outcome::Done(done)) = run(
        &client,
        Mutation::Launch(LaunchSpec {
            agent_child: false,
            mux_name: Some("omp-modelsw".to_owned()),
            cwd: sb.proj(),
            session_path: None,
            label: "Chat".into(),
            argv: vec!["omp".into()],
            role: SessionRole::Session,
            copy_of: None,
            view: SessionView::Chat,
        }),
    ) else {
        panic!("launch")
    };
    let Done::Session(target, _) = *done else {
        panic!("launch result")
    };
    let name = wait_for("the host session", TURN, || ns.list().into_iter().next());
    let peek = || deck_host::tsp_peek(&ns, &name).expect("tsp_peek");
    wait_for("a sendable composer", TURN, || editor(&peek()).map(|_| ()));
    wait_idle(&client, &target.key);
    let command = |c| Mutation::Submit {
        target: target.clone(),
        command: c,
    };
    // A prompt makes omp write the session file.
    let Ok(Outcome::Done(_)) = run(
        &client,
        command(deck_service::controller::Command::Prompt {
            text: "Reply with ok. model".to_owned(),
        }),
    ) else {
        panic!("prompt")
    };
    let info = wait_for("the session file", TURN, || {
        controller(&client, &target.key).filter(|c| {
            c.activity == Activity::Idle && c.session_path.as_ref().is_some_and(|p| p.is_file())
        })
    });
    let file = info.session_path.expect("session file");
    let before = changes(&file).len();

    // A draft in the composer.
    let Ok(Outcome::Done(_)) = run(
        &client,
        command(deck_service::controller::Command::Review {
            text: "my half-typed draft".to_owned(),
            send: false,
        }),
    ) else {
        panic!("insert the draft")
    };
    wait_for("the draft in the composer", TURN, || {
        (draft(&peek()).as_deref() == Some("my half-typed draft")).then_some(())
    });
    let requests = |client: &GatewayClient| {
        controller(client, &target.key)
            .map(|c| c.requests.len())
            .unwrap_or_default()
    };
    let typed_before = requests(&client);

    // The picker's model change: omp's own answer, no confirmation, nothing typed.
    let switched = run(
        &client,
        command(deck_service::controller::Command::SwitchModel {
            selector: "fake/fake-2".to_owned(),
            level: None,
        }),
    );
    let Ok(Outcome::Done(done)) = switched else {
        panic!("model switch: {switched:?}")
    };
    assert!(
        matches!(&*done, Done::Message(m) if m.contains("fake/fake-2")),
        "{done:?}"
    );
    assert_eq!(
        requests(&client),
        typed_before,
        "nothing was typed into omp"
    );
    assert_eq!(draft(&peek()).as_deref(), Some("my half-typed draft"));

    // The thinking level (`model:level`, as the picker's level chips send it): the same.
    let effort = run(
        &client,
        command(deck_service::controller::Command::SwitchModel {
            selector: "fake/fake-2".to_owned(),
            level: Some("low".to_owned()),
        }),
    );
    let Ok(Outcome::Done(done)) = effort else {
        panic!("effort: {effort:?}")
    };
    // A confirmed live model takes the existing thinking-only route; before its
    // snapshot arrives, the combined model/level route reports the selector.
    assert!(
        matches!(&*done, Done::Message(m) if m.contains("fake/fake-2") || m == "Thinking set to low."),
        "{done:?}"
    );
    assert_eq!(
        requests(&client),
        typed_before,
        "nothing was typed into omp"
    );
    assert_eq!(draft(&peek()).as_deref(), Some("my half-typed draft"));
    let entries = wait_for("omp's entries", TURN, || {
        let all = changes(&file);
        (all.len() >= before + 2).then_some(all)
    });
    let new = &entries[before..];
    assert!(
        new.iter().any(|e| e["type"] == "model_change"
            && e["model"] == "fake/fake-2"
            && e["role"] == "temporary"),
        "{new:?}"
    );
    assert!(
        new.iter()
            .any(|e| e["type"] == "thinking_level_change" && e["thinkingLevel"] == "low"),
        "{new:?}"
    );

    // omp's refusal is the error, and nothing is typed instead.
    let unknown = run(
        &client,
        command(deck_service::controller::Command::SwitchModel {
            selector: "fake/nope-9".to_owned(),
            level: None,
        }),
    );
    assert!(
        matches!(&unknown, Ok(Outcome::Failed(t)) if t.contains("Unknown model"))
            || unknown.is_err(),
        "{unknown:?}"
    );
    assert_eq!(requests(&client), typed_before);
    assert_eq!(draft(&peek()).as_deref(), Some("my half-typed draft"));
}
