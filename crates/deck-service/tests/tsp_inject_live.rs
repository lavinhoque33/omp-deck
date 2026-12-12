//! Injected commands on a TSP (chat) session, with a real omp (18.15+) driven by a scripted model.
//!
//! Under TSP omp's composer is not on the terminal grid, so the injector reads it from the TSP
//! document and submits through the `send` event. On a TSP host session, owned the gateway's way
//! (a headless terminal joining the host, no view attached):
//! - a prompt reaches the model and the turn runs;
//! - a slash command (`/rename`) takes effect (omp shows the new title);
//! - an insert keeps omp's draft; a prompt over a draft asks first, and a "clear" answer sends only
//!   the prompt while declining leaves the draft alone;
//! - an idle-only command is refused while a turn runs, steering gets through, Stop interrupts a
//!   turn that already produced output;
//! - while an `ask` question holds the keys, commands that need the composer are refused;
//! - Stop (Esc) on a turn the model has not answered yet: omp ≥ 19.5.1 withdraws it (the prompt,
//!   its attachments and the queued and later-typed input return to the composer, the turn leaves
//!   the branch) and every later command asks about that draft; older omp only aborts the turn
//!   and the composer stays empty. A turn with reasoning or text already shown is an ordinary
//!   interrupt on every version.
//!
//! The model's replies are withheld by [`Gate`]s, so "no output yet" and "output shown" are
//! states the test creates and observes, never guessed from timing.
//!
//! Private HOME/XDG tree and own `omp-deck-test-*` namespace; skipped when omp is not installed.
//! `OMPDECK_TEST_OMP` selects the omp binary (otherwise `omp` on `PATH`).

mod support;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use deck_core::config::SessionView;
use deck_host::{Namespace, SessionSpec};
use deck_service::controller::{
    Command, Delivery, Refusal, Rejected, RequestId, RequestKey, SessionController, SessionKey,
    Submission,
};
use deck_service::gateway::client::Link;
use deck_service::gateway::protocol::{
    Answer, Done, LaunchSpec, Mutation, Query, SessionRole, Topic, TopicValue, ViewRole,
};
use deck_service::host_remote::HostRemote;
use deck_service::inject::{ComposeMode, Requires};
use deck_service::session_actions::Action;
use deck_service::statusfmt::Activity;
use deck_term::{RemoteEvent, TermOptions, Terminal};
use serde_json::{Value, json};
use support::device::{OMP_CONFIG, Sandbox, run};
use support::fake_model::{self as fm, Delta, FakeModel, Gate, Reply};

const STREAM_REPLY: &str = "Streamed answer: one two three four five six seven eight nine ten \
     eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty.";
const STREAM_TIME: Duration = Duration::from_secs(8);
const ASKED_REPLY: &str = "The question was answered.";
/// The first words of the reply a [`Gate`] holds back after them.
const LATE_FIRST: &str = "Longwinded start.";
const LATE_REST: &str = " The rest of this reply never arrives while the gate holds.";
/// How long omp may take to show a surface, reach a state or finish a turn.
const TURN: Duration = Duration::from_secs(60);
const SESSION: &str = "tspinj1";

fn script(late: Gate) -> impl FnMut(&Value) -> Reply + Send + 'static {
    move |req| {
        if !fm::has_tools(req) {
            // A side request (e.g. the session title).
            return Reply::text("Fake title");
        }
        let user = fm::last_user_text(req);
        if user.contains("STREAM-MARK") {
            return Reply::slow_text(STREAM_REPLY, STREAM_TIME);
        }
        if user.contains("LATE-MARK") {
            // Visible text first, the rest only when the test lets it through (never).
            return Reply::deltas(
                &[Delta::Text(LATE_FIRST), Delta::Text(LATE_REST)],
                Duration::ZERO,
            )
            .hold_before_text(1, &late);
        }
        if user.contains("ASK-MARK") {
            let fresh = !fm::after_last_user(req)
                .iter()
                .any(|m| fm::role(m) == "tool");
            return if fresh {
                // omp 18.18's `ask` takes one HTML `<form>`.
                Reply::tool_call(
                    "ask",
                    &json!({"html": concat!(
                        r#"<form><p>Which database?</p>"#,
                        r#"<label><input type="radio" name="storage" value="sqlite"> SQLite</label>"#,
                        r#"<label><input type="radio" name="storage" value="postgres"> Postgres</label>"#,
                        "</form>",
                    )}),
                )
            } else {
                Reply::text(ASKED_REPLY)
            };
        }
        Reply::text("unscripted")
    }
}

/// Keep the live sessions serial, but use a fresh process for each one's HOME, PATH and host.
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

fn wait_for<T>(what: &str, timeout: Duration, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + timeout;
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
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

/// What the composer holds, per the document.
fn draft(doc: &Value) -> Option<String> {
    Some(editor(doc)?["p"]["text"].as_str()?.to_owned())
}

/// Whether omp shows its session renamed to `title`: quoted in the composer's placeholder, or in
/// the rename's status toast. omp ≥ 19 shows its prediction of the next message as ghost text
/// in the placeholder's place, whenever one arrived.
fn renamed(doc: &Value, title: &str) -> bool {
    fn toast(n: &Value, title: &str) -> bool {
        (n["p"]["role"] == "omp.toast.status"
            && n["p"]["text"].as_str().is_some_and(|t| t.contains(title)))
            || n["c"]
                .as_array()
                .is_some_and(|c| c.iter().any(|c| toast(c, title)))
    }
    let placeholder = match editor(doc).map(|e| &e["p"]["placeholder"]) {
        Some(Value::String(s)) => s.contains(title),
        Some(Value::Array(spans)) => spans
            .iter()
            .filter_map(|s| s["t"].as_str())
            .collect::<String>()
            .contains(title),
        _ => false,
    };
    placeholder
        || doc["surfaces"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| toast(&s["root"], title)))
}

/// Whether the dock holds a node with `role`.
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

/// How many nodes of the open inline surfaces have a role `want` accepts.
fn count_roles(doc: &Value, want: &dyn Fn(&str) -> bool) -> usize {
    fn walk(n: &Value, want: &dyn Fn(&str) -> bool) -> usize {
        usize::from(n["p"]["role"].as_str().is_some_and(want))
            + n["c"]
                .as_array()
                .map_or(0, |c| c.iter().map(|c| walk(c, want)).sum())
    }
    doc["surfaces"].as_array().map_or(0, |s| {
        s.iter()
            .filter(|s| s["mode"] == "inline" && s["open"] == true)
            .map(|s| walk(&s["root"], want))
            .sum()
    })
}

/// The attachment chips the composer carries.
fn chips(doc: &Value) -> usize {
    count_roles(doc, &|r| r == "omp.composer.chip")
}

/// Whether omp shows reasoning (a live or finished `omp.thinking` section).
fn thinking(doc: &Value) -> bool {
    count_roles(doc, &|r| r.starts_with("omp.thinking")) > 0
}

/// Whether any text of the open inline surfaces outside the composer's editors contains `needle`
/// (the transcript, the queue of pending messages, toasts).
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

/// A composer's text the way the controller summarizes it for a confirmation: its non-blank rows
/// trimmed and joined by ` ↵ `, then the attachments.
fn summary(text: &str, chips: usize) -> String {
    let rows: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .collect();
    let mut out = rows.join(" ↵ ");
    if chips > 0 {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&format!("[{chips} attachment(s)]"));
    }
    out
}

/// Whether `parts` occur in `text` in this order.
fn in_order(text: &str, parts: &[&str]) -> bool {
    let mut at = 0;
    for part in parts {
        match text[at..].find(part) {
            Some(i) => at += i + part.len(),
            None => return false,
        }
    }
    true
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

/// A command for a diagnostic: its kind, never its text.
fn command_name(c: &Command) -> String {
    match c {
        Command::Action(Action::Stop) => "Action(Stop)".to_owned(),
        Command::Action(Action::Rename(_)) => "Action(Rename)".to_owned(),
        Command::Action(_) => "Action".to_owned(),
        Command::SwitchModel { .. } => "SwitchModel".to_owned(),
        Command::SetEffort { .. } => "SetEffort".to_owned(),
        Command::Review { send, .. } => format!("Review(send={send})"),
        Command::Prompt { .. } => "Prompt".to_owned(),
        Command::WorktreeMove { .. } => "WorktreeMove".to_owned(),
        Command::WorktreeFinish { .. } => "WorktreeFinish".to_owned(),
        Command::MoveTo { .. } => "MoveTo".to_owned(),
        Command::Resume { .. } => "Resume".to_owned(),
        Command::ReloadPlugins => "ReloadPlugins".to_owned(),
        Command::Steer { follow_up, .. } => format!("Steer(follow_up={follow_up})"),
        Command::Compose {
            mode, attachments, ..
        } => {
            format!("Compose({mode:?}, {} attachment(s))", attachments.len())
        }
    }
}

/// What a composer-reading diagnostic says about `doc`: sizes and flags, never text.
fn describe_document(doc: &Value) -> String {
    format!(
        "composer: {} chars, {} chip(s); working row: {}; thinking shown: {}; ask card: {}",
        draft(doc).map_or_else(|| "none".to_owned(), |d| d.chars().count().to_string()),
        chips(doc),
        has_role(doc, "omp.working"),
        thinking(doc),
        has_role(doc, "omp.ask.card") || has_role(doc, "omp.editor.ask"),
    )
}

/// `actual` is `expected`; a mismatch names the sizes only.
fn same_text(what: &str, actual: &str, expected: &str) {
    assert!(
        actual == expected,
        "{what}: {} chars, expected {} chars",
        actual.chars().count(),
        expected.chars().count()
    );
}

struct Rig {
    ctl: SessionController,
    ns: Namespace,
    seq: u64,
    /// The kind of the command submitted last, for diagnostics.
    last: String,
}

impl Rig {
    fn peek(&self) -> Value {
        deck_host::tsp_peek(&self.ns, SESSION).expect("tsp_peek")
    }

    fn editor_text(&self) -> String {
        draft(&self.peek()).unwrap_or_default()
    }

    /// Where the session stands, without any text: the last command, omp's activity, the newest
    /// requests and the composer.
    fn diagnostics(&mut self) -> String {
        self.ctl.tick(Instant::now());
        let requests: Vec<String> = {
            let all: Vec<_> = self.ctl.requests().collect();
            all[all.len().saturating_sub(6)..]
                .iter()
                .map(|r| format!("#{} {:?} {}", r.id.0, r.kind, delivery_name(&r.delivery)))
                .collect()
        };
        let document = match deck_host::tsp_peek(&self.ns, SESSION) {
            Ok(doc) => describe_document(&doc),
            Err(e) => format!("no document ({e})"),
        };
        format!(
            "last command: {}; activity: {:?}; injecting: {}; newest requests: [{}]; {document}",
            self.last,
            self.ctl.activity(),
            self.ctl.is_busy(),
            requests.join(", "),
        )
    }

    /// Pumps the controller until `f` has a result; a timeout names what was waited for and the
    /// state of the session (see [`Rig::diagnostics`]).
    fn wait_until<T>(&mut self, what: &str, mut f: impl FnMut(&mut Rig) -> Option<T>) -> T {
        let end = Instant::now() + TURN;
        loop {
            self.ctl.tick(Instant::now());
            if let Some(v) = f(self) {
                return v;
            }
            if Instant::now() >= end {
                let state = self.diagnostics();
                panic!("timed out waiting for {what}; {state}");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn try_submit(&mut self, command: Command) -> Result<RequestId, Rejected> {
        self.seq += 1;
        self.last = command_name(&command);
        let target = self.ctl.target().clone();
        self.ctl
            .submit(Submission {
                key: RequestKey {
                    client: "inject-live".to_owned(),
                    seq: self.seq,
                },
                target,
                command,
            })
            .map(|s| s.id)
    }

    fn submit(&mut self, command: Command) -> RequestId {
        self.try_submit(command)
            .expect("the controller accepts the command")
    }

    fn delivery(&self, id: RequestId) -> Delivery {
        self.ctl
            .request(id)
            .expect("known request")
            .delivery
            .clone()
    }

    /// Pumps until the request reached `stop` (or any final state).
    fn pump_until(
        &mut self,
        id: RequestId,
        what: &str,
        stop: impl Fn(&Delivery) -> bool,
    ) -> Delivery {
        self.wait_until(what, |r| {
            let d = r.delivery(id);
            (stop(&d) || d.is_final()).then_some(d)
        })
    }

    /// Pumps until the request settled for good. A draft confirmation is a failure here: the
    /// composer is not supposed to hold anything this command could clear.
    fn settled(&mut self, id: RequestId) -> Delivery {
        let d = self.pump_until(id, "the command to settle", |d| {
            matches!(d, Delivery::AwaitingConfirm { .. })
        });
        if let Delivery::AwaitingConfirm { draft } = &d {
            let state = self.diagnostics();
            panic!(
                "unexpected draft confirmation (the composer holds {} chars); {state}",
                draft.chars().count()
            );
        }
        d
    }

    /// Submits and pumps until the request settled for good.
    fn run(&mut self, command: Command) -> Delivery {
        let id = self.submit(command);
        self.settled(id)
    }

    /// Submits `command` where omp's composer holds a draft: the controller must ask first, and
    /// its summary of the draft must satisfy `ok` (`what`). Nothing is written meanwhile.
    fn submit_over_draft(
        &mut self,
        command: Command,
        what: &str,
        ok: impl Fn(&str) -> bool,
    ) -> RequestId {
        let id = self.submit(command);
        let d = self.pump_until(id, "the draft confirmation", |d| {
            matches!(d, Delivery::AwaitingConfirm { .. })
        });
        match d {
            Delivery::AwaitingConfirm { draft } => assert!(
                ok(&draft),
                "the confirmed draft ({} chars) is not {what}",
                draft.chars().count()
            ),
            other => {
                let state = self.diagnostics();
                panic!(
                    "expected a draft confirmation, the command ended {}; {state}",
                    delivery_name(&other)
                );
            }
        }
        id
    }

    /// Answers a confirmation: `false` declines (nothing is written, the request ends
    /// [`Delivery::Declined`]), `true` clears the draft and goes on.
    fn answer(&mut self, id: RequestId, clear: bool) {
        let target = self.ctl.target().clone();
        assert!(
            self.ctl.answer(&target, id, clear),
            "the answer applied to the outstanding confirmation"
        );
    }

    fn decline(&mut self, id: RequestId) {
        self.answer(id, false);
        assert_eq!(self.delivery(id), Delivery::Declined);
    }

    fn clear(&mut self, id: RequestId) -> Delivery {
        self.answer(id, true);
        self.settled(id)
    }

    fn wait_activity(&mut self, want: Activity) {
        self.wait_until(&format!("activity {want:?}"), |r| {
            (r.ctl.activity() == want).then_some(())
        });
    }

    /// Waits until a request reached `gate` beyond the first `base`: omp waits on the model there.
    fn wait_held(&mut self, gate: &Gate, base: usize, what: &str) {
        self.wait_until(what, |_| (gate.arrivals() > base).then_some(()));
    }

    /// Pastes `text` into omp's composer the way the user does, and waits until the document shows it.
    fn type_draft(&mut self, text: &str) {
        let bytes = self
            .ctl
            .terminal()
            .paste_bytes(text)
            .expect("omp enabled bracketed paste");
        self.ctl.terminal().write(&bytes);
        let want = text.to_owned();
        self.wait_until("the draft in the document", |r| {
            (draft(&r.peek()).as_deref() == Some(want.as_str())).then_some(())
        });
    }

    /// Sends `prompt` (nothing may be in the composer), waits for its request and for the turn to
    /// end, and returns the request.
    fn ask(&mut self, model: &FakeModel, prompt: &str) -> Value {
        let n = model.count();
        assert_eq!(
            self.run(Command::Prompt {
                text: prompt.to_owned()
            }),
            Delivery::Delivered
        );
        let request = self.wait_until("the model to see the prompt", |_| {
            model.find(n, |r| {
                fm::has_tools(r) && fm::last_user_text(r).contains(prompt)
            })
        });
        self.wait_activity(Activity::Idle);
        request
    }
}

/// The composer's text once it differs from `before` (`None`: it did not change for a while, as
/// at the end of the recall history).
fn wait_for_change(rig: &mut Rig, before: &str) -> Option<String> {
    let end = Instant::now() + Duration::from_millis(2500);
    while Instant::now() < end {
        rig.ctl.tick(Instant::now());
        if let Some(text) = draft(&rig.peek())
            && text != before
        {
            return Some(text);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    None
}

/// The conversation a request carries, without the system prompt.
fn context(request: &Value) -> String {
    fm::messages(request)
        .iter()
        .filter(|m| fm::role(m) != "system")
        .map(fm::text)
        .collect::<Vec<_>>()
        .join("\n")
}

/// A running omp on a TSP host session with the controller of a headless terminal, as the
/// gateway owns it.
struct Fixture {
    sb: Sandbox,
    model: FakeModel,
    rig: Rig,
    _cleanup: Cleanup,
}

impl Fixture {
    fn boot(
        omp: PathBuf,
        tag: &str,
        extra_config: &str,
        script: impl FnMut(&Value) -> Reply + Send + 'static,
    ) -> Fixture {
        let config = format!(
            "{OMP_CONFIG}{extra_config}modelRoles:\n  default: {}\n",
            fm::MODEL
        );
        support::build_host();
        let sb = Sandbox::new(tag, &config);
        let model = FakeModel::start(script);
        std::fs::write(sb.agent().join("models.yml"), model.models_yml()).expect("models.yml");
        let ns = Namespace::new(&sb.ns).expect("namespace");
        let cleanup = Cleanup(Namespace::new(&sb.ns).expect("namespace"));

        let (mut env_set, env_remove) = deck_core::mux::host_env(SESSION, &[], false);
        env_set.retain(|(k, _)| k != "PI_NOTIFICATIONS");
        env_set.push(("PI_NOTIFICATIONS".to_owned(), "off".to_owned()));
        let spec = SessionSpec {
            name: SESSION.to_owned(),
            program: omp,
            args: Vec::new(),
            cwd: sb.proj(),
            env_set,
            env_remove,
            tsp: true,
        };
        deck_host::start(&ns, &spec, 100, 30).expect("start omp");
        wait_for("a sendable composer", TURN, || {
            editor(&deck_host::tsp_peek(&ns, SESSION).expect("tsp_peek")).map(|_| ())
        });

        // The gateway's way of owning a session's terminal: joining late, no view attached.
        let term = Terminal::connect_headless(
            Box::new(HostRemote::new(
                Namespace::new(&sb.ns).expect("namespace"),
                spec,
            )),
            TermOptions::default(),
            Arc::new(|_| {}),
        );
        let ctl = SessionController::new(SessionKey::host(&sb.ns, SESSION), term, None);
        let mut rig = Rig {
            ctl,
            ns,
            seq: 0,
            last: "none yet".to_owned(),
        };
        rig.wait_until("the replayed document", |r| {
            r.ctl.terminal().tsp().live().then_some(())
        });
        rig.wait_activity(Activity::Idle);
        Fixture {
            sb,
            model,
            rig,
            _cleanup: cleanup,
        }
    }

    fn finish(self) {
        let Fixture {
            sb: _sb,
            model: _model,
            rig,
            _cleanup,
        } = self;
        let _ = rig.ns.kill(SESSION);
        drop(rig);
        deck_term::wait_detached(Duration::from_secs(10));
    }
}

#[test]
fn injected_commands_reach_a_tsp_session() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    if !support::isolated_device_test("injected_commands_reach_a_tsp_session") {
        return;
    }
    let _omp_override = support::test_omp_override();
    let Some(omp) = which(if cfg!(windows) { "omp.exe" } else { "omp" }) else {
        eprintln!("skipped: omp is not installed");
        return;
    };
    let late = Gate::default();
    // omp recalls drafts cleared with Ctrl+C by default (`composer.recallClearedDrafts`, true);
    // off, only a draft a `send` displaces would be in the recall history.
    let mut fx = Fixture::boot(
        omp,
        "tspinj",
        "composer:\n  recallClearedDrafts: false\n",
        script(late.clone()),
    );
    let model = &fx.model;
    let rig = &mut fx.rig;

    // (a) A prompt: a request at the model carrying the text (omp prepends its own reminder to the
    // first message); the turn runs and ends.
    let before = model.count();
    let d = rig.run(Command::Prompt {
        text: "Reply with ok. STREAM-MARK first".to_owned(),
    });
    assert_eq!(d, Delivery::Delivered, "the prompt was delivered");
    rig.wait_until("the model to see the prompt", |_| {
        model.find(before, |r| {
            fm::last_user_text(r).ends_with("Reply with ok. STREAM-MARK first")
        })
    });
    rig.wait_activity(Activity::Busy);

    // (b) While the turn runs: an idle-only command is turned away without a byte; steering gets
    // through into the running turn.
    let n = model.count();
    let rejected = rig.try_submit(Command::Prompt {
        text: "second prompt".to_owned(),
    });
    assert_eq!(
        rejected,
        Err(Rejected::Busy),
        "a prompt is idle-only: the controller turns it away for a working omp"
    );
    assert!(
        has_role(&rig.peek(), "omp.working"),
        "the turn still runs after the refusal"
    );
    let steered = rig.run(Command::Steer {
        text: "steer: also say hello".to_owned(),
        follow_up: false,
    });
    assert_eq!(steered, Delivery::Delivered);
    rig.wait_until("the steering text at the model", |_| {
        model.find(n, |r| {
            fm::last_user_text(r).contains("steer: also say hello")
        })
    });
    rig.wait_activity(Activity::Idle);

    // (c) Stop interrupts a turn that already produced output: its first words are on screen and
    // the rest is withheld by the gate, so the turn can only end through the Stop. Nothing is
    // withdrawn: the composer stays empty on every omp.
    let base = late.arrivals();
    rig.run(Command::Prompt {
        text: "LATE-MARK long one".to_owned(),
    });
    rig.wait_held(
        &late,
        base,
        "the model to hold its reply after the first words",
    );
    rig.wait_until("the first words of the reply on screen", |r| {
        shown(&r.peek(), LATE_FIRST).then_some(())
    });
    rig.wait_activity(Activity::Busy);
    let stop = rig.run(Command::Action(Action::Stop));
    assert_eq!(stop, Delivery::Delivered);
    rig.wait_activity(Activity::Idle);
    assert_eq!(late.passed(), 0, "the turn ended through the Stop");
    assert!(!has_role(&rig.peek(), "omp.working"));
    assert_eq!(
        rig.editor_text(),
        "",
        "an interrupt after output restores nothing"
    );

    // (d) A slash command takes effect: omp shows the new session title.
    let d = rig.run(Command::Action(Action::Rename("Renamed Chat".to_owned())));
    assert_eq!(d, Delivery::Delivered, "the rename was delivered");
    rig.wait_until("the new title on screen", |r| {
        renamed(&r.peek(), "Renamed Chat").then_some(())
    });
    assert_eq!(draft(&rig.peek()).as_deref(), Some(""));

    // (e) Insert pastes at the cursor and keeps what omp already holds.
    rig.type_draft("my draft ");
    let d = rig.run(Command::Review {
        text: "added".to_owned(),
        send: false,
    });
    assert_eq!(d, Delivery::Delivered);
    rig.wait_until("the inserted text after the draft", |r| {
        (draft(&r.peek()).as_deref() == Some("my draft added")).then_some(())
    });

    // (f) A prompt over that draft asks first; declining writes nothing and leaves the draft.
    let n = model.count();
    let id = rig.submit(Command::Prompt {
        text: "clean prompt".to_owned(),
    });
    let d = rig.pump_until(id, "the draft confirmation", |d| {
        matches!(d, Delivery::AwaitingConfirm { .. })
    });
    assert_eq!(
        d,
        Delivery::AwaitingConfirm {
            draft: "my draft added".to_owned()
        }
    );
    let target = rig.ctl.target().clone();
    assert!(rig.ctl.answer(&target, id, false));
    assert_eq!(rig.delivery(id), Delivery::Declined);
    assert_eq!(draft(&rig.peek()).as_deref(), Some("my draft added"));
    assert!(
        model.find(n, fm::has_tools).is_none(),
        "no new agent turn reached the model"
    );

    // Confirming clears the draft with Ctrl+C (the editor reads empty before the `send`, and the
    // draft is not displaced into omp's recall history) and sends only the prompt.
    let id = rig.submit(Command::Prompt {
        text: "clean prompt".to_owned(),
    });
    rig.pump_until(id, "the draft confirmation", |d| {
        matches!(d, Delivery::AwaitingConfirm { .. })
    });
    assert!(rig.ctl.answer(&target, id, true));
    let d = rig.pump_until(id, "the prompt to be delivered", |_| false);
    assert_eq!(d, Delivery::Delivered);
    rig.wait_until("exactly the prompt at the model", |_| {
        model.find(n, |r| fm::last_user_text(r) == "clean prompt")
    });
    rig.wait_activity(Activity::Idle);
    assert_eq!(draft(&rig.peek()).as_deref(), Some(""));
    // Walk omp's recall history with Up in the empty composer: the prompt just sent is the
    // newest entry, older prompts follow, the cleared draft is nowhere in it.
    let mut recalled: Vec<String> = Vec::new();
    for _ in 0..12 {
        let before = draft(&rig.peek()).unwrap_or_default();
        rig.ctl.terminal().write(b"\x1b[A");
        let next = wait_for_change(rig, &before);
        match next {
            Some(text) => recalled.push(text),
            None => break,
        }
    }
    assert_eq!(
        recalled.first().map(String::as_str),
        Some("clean prompt"),
        "Up recalls the newest entry: {recalled:?}"
    );
    assert!(
        recalled.len() >= 3,
        "older prompts are in recall too: {recalled:?}"
    );
    assert!(
        !recalled.iter().any(|t| t.contains("my draft added")),
        "the cleared draft must not be in recall: {recalled:?}"
    );
    // Ctrl+C leaves the recalled text: back to an empty composer for what follows.
    rig.ctl.terminal().write(b"\x03");
    rig.wait_until("an empty composer", |r| {
        (draft(&r.peek()).as_deref() == Some("")).then_some(())
    });

    // (g) An `ask` holds the keys: the question is an attention state, a prompt is refused for
    // it, and an insert (which needs the composer, not an idle omp) as a dialog. omp ≥ 19 shows
    // the questions as a card at the transcript's end and keeps its composer, without the focus;
    // before, the ask stood in the composer's place.
    rig.run(Command::Prompt {
        text: "ASK-MARK ask me".to_owned(),
    });
    rig.wait_activity(Activity::Attention);
    rig.wait_until("the ask on screen", |r| {
        let doc = r.peek();
        (has_role(&doc, "omp.ask.card") || has_role(&doc, "omp.editor.ask")).then_some(())
    });
    let n = model.count();
    assert_eq!(
        rig.run(Command::Prompt {
            text: "during the ask".to_owned()
        }),
        Delivery::Refused(Refusal::Precondition(Requires::Idle))
    );
    assert_eq!(
        rig.run(Command::Review {
            text: "during the ask".to_owned(),
            send: false
        }),
        Delivery::Refused(Refusal::DialogOpen)
    );
    assert!(
        model.find(n, fm::has_tools).is_none(),
        "no agent turn reached the model during the ask"
    );
    // Answering resumes the turn and finishes it: Enter picks the first option and moves to
    // Submit, the next Enter submits.
    rig.ctl.terminal().write(b"\r");
    std::thread::sleep(Duration::from_millis(300));
    rig.ctl.terminal().write(b"\r");
    rig.wait_until("the model to see the answer", |_| {
        model
            .since(0)
            .iter()
            .any(|r| fm::after_last_user(r).iter().any(|m| fm::role(m) == "tool"))
            .then_some(())
    });
    rig.wait_activity(Activity::Idle);
    // Commands work again afterwards.
    assert_eq!(
        rig.run(Command::Prompt {
            text: "after the ask".to_owned()
        }),
        Delivery::Delivered
    );

    late.open();
    fx.finish();
}

// ---- Esc on a turn that has / has not produced output ---------------------------------------------

const BASE_PROMPT: &str = "BASE-MARK one";
/// Withheld before any output: the model's request is in flight and nothing came back.
const WITHHELD_PROMPT: &str = "WITHHELD-MARK alpha";
const REASONING_PROMPT: &str = "REASONING-MARK beta";
const REASONING_TEXT: &str = "Weighing the request carefully before answering.";
const PARTIAL_PROMPT: &str = "PARTIAL-MARK gamma";
const PARTIAL_FIRST: &str = "Visible beginning of the answer.";
const QUEUED_PROMPT: &str = "QUEUED-MARK delta";
const STEER_TEXT: &str = "steer-text-one";
const FOLLOW_UP_TEXT: &str = "follow-up-text-two";
const LATER_DRAFT: &str = "later-draft-text";
const IMAGE_PROMPT: &str = "IMAGE-MARK epsilon";

/// Where the scripted model holds its replies.
#[derive(Clone, Default)]
struct Gates {
    /// Before any output (the withheld, queued and image prompts).
    start: Gate,
    /// After the reasoning, before the first text.
    reasoning: Gate,
    /// After the first text chunk.
    partial: Gate,
}

impl Gates {
    fn open_all(&self) {
        self.start.open();
        self.reasoning.open();
        self.partial.open();
    }
}

fn withdrawal_script(gates: Gates) -> impl FnMut(&Value) -> Reply + Send + 'static {
    move |req| {
        if !fm::has_tools(req) {
            return Reply::text("Fake title");
        }
        let user = fm::last_user_text(req);
        if user.contains(REASONING_PROMPT) {
            return Reply::deltas(
                &[
                    Delta::Reasoning(REASONING_TEXT),
                    Delta::Text("The answer after thinking."),
                ],
                Duration::ZERO,
            )
            .hold_before_text(0, &gates.reasoning);
        }
        if user.contains(PARTIAL_PROMPT) {
            return Reply::deltas(
                &[
                    Delta::Text(PARTIAL_FIRST),
                    Delta::Text(" The rest of the answer."),
                ],
                Duration::ZERO,
            )
            .hold_before_text(1, &gates.partial);
        }
        if [WITHHELD_PROMPT, QUEUED_PROMPT, IMAGE_PROMPT]
            .iter()
            .any(|m| user.contains(m))
        {
            return Reply::text("ok").hold_at_start(&gates.start);
        }
        Reply::text("ok")
    }
}

/// Stop (Esc) on a turn the model has not answered yet is a withdrawal on omp ≥ 19.5.1 and a plain
/// abort before; on a turn that already produced output, reasoning included, it is an interrupt on
/// every version. After a withdrawal omp's composer holds what the turn took, so every command
/// that needs the composer asks first (declining keeps the draft, clearing goes on), and the
/// withdrawn turn is gone from the conversation the next request carries. Each scenario states
/// both versions' outcome; an unexpected confirmation fails at once.
#[test]
fn escape_withdraws_a_turn_before_any_output_and_interrupts_one_after_it() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    if !support::isolated_device_test(
        "escape_withdraws_a_turn_before_any_output_and_interrupts_one_after_it",
    ) {
        return;
    }
    let _omp_override = support::test_omp_override();
    let Some(omp) = which(if cfg!(windows) { "omp.exe" } else { "omp" }) else {
        eprintln!("skipped: omp is not installed");
        return;
    };
    let withdraws = fm::omp_withdraws_unstarted_turns(&omp);
    let gates = Gates::default();
    let mut fx = Fixture::boot(omp, "tspwd", "", withdrawal_script(gates.clone()));
    let model = &fx.model;
    let rig = &mut fx.rig;

    // A first turn that completes: the conversation a withdrawal must leave intact.
    rig.ask(model, BASE_PROMPT);

    // ---- (1) Before any output: withdrawn (≥ 19.5.1) / aborted -------------------------------
    let base = gates.start.arrivals();
    assert_eq!(
        rig.run(Command::Prompt {
            text: WITHHELD_PROMPT.to_owned()
        }),
        Delivery::Delivered
    );
    rig.wait_held(&gates.start, base, "the request held before any output");
    rig.wait_activity(Activity::Busy);
    assert_eq!(
        rig.run(Command::Action(Action::Stop)),
        Delivery::Delivered,
        "Stop was typed"
    );
    rig.wait_activity(Activity::Idle);
    assert_eq!(gates.start.passed(), 0, "the model never answered");
    if withdraws {
        rig.wait_until("the withdrawn prompt back in the composer", |r| {
            (r.editor_text() == WITHHELD_PROMPT).then_some(())
        });

        // A prompt over it asks first; declining writes nothing and keeps the draft.
        let n = model.count();
        let ask = |rig: &mut Rig| {
            rig.submit_over_draft(
                Command::Prompt {
                    text: "AFTER-MARK one".to_owned(),
                },
                "the withdrawn prompt",
                |d| d == WITHHELD_PROMPT,
            )
        };
        let id = ask(rig);
        rig.decline(id);
        assert_eq!(rig.editor_text(), WITHHELD_PROMPT, "the draft is untouched");
        assert!(
            model.find(n, fm::has_tools).is_none(),
            "no new agent turn reached the model"
        );
        // Clearing sends only the new prompt, on a branch without the withdrawn turn.
        let id = ask(rig);
        assert_eq!(rig.clear(id), Delivery::Delivered);
        let request = rig.wait_until("the model to see the new prompt", |_| {
            model.find(n, |r| {
                fm::has_tools(r) && fm::last_user_text(r).contains("AFTER-MARK one")
            })
        });
        rig.wait_activity(Activity::Idle);
        let seen = context(&request);
        assert!(
            !seen.contains(WITHHELD_PROMPT),
            "the withdrawn turn left the branch"
        );
        assert!(
            seen.contains(BASE_PROMPT),
            "the turns before it are still there (one turn withdrawn, not two)"
        );
        assert_eq!(rig.editor_text(), "");
    } else {
        // Plain abort: nothing restored, nothing to confirm, the prompt stays in the conversation.
        assert_eq!(rig.editor_text(), "");
        let request = rig.ask(model, "AFTER-MARK one");
        assert!(context(&request).contains(WITHHELD_PROMPT));
    }

    // ---- (2) Reasoning shown, no text yet: already output -> an interrupt on every omp -----
    let base = gates.reasoning.arrivals();
    assert_eq!(
        rig.run(Command::Prompt {
            text: REASONING_PROMPT.to_owned()
        }),
        Delivery::Delivered
    );
    rig.wait_held(
        &gates.reasoning,
        base,
        "the request held after its reasoning",
    );
    rig.wait_until("omp to show the reasoning", |r| {
        let doc = r.peek();
        (thinking(&doc) || shown(&doc, REASONING_TEXT)).then_some(())
    });
    rig.wait_activity(Activity::Busy);
    assert_eq!(rig.run(Command::Action(Action::Stop)), Delivery::Delivered);
    rig.wait_activity(Activity::Idle);
    assert_eq!(
        gates.reasoning.passed(),
        0,
        "the turn ended through the Stop"
    );
    assert_eq!(rig.editor_text(), "", "nothing is withdrawn after output");
    // No confirmation (`run` fails on one), and the interrupted prompt stays in the conversation.
    let request = rig.ask(model, "AFTER-MARK two");
    assert!(context(&request).contains(REASONING_PROMPT));

    // ---- (3) Text shown -> an interrupt on every omp --------------------------------------
    let base = gates.partial.arrivals();
    assert_eq!(
        rig.run(Command::Prompt {
            text: PARTIAL_PROMPT.to_owned()
        }),
        Delivery::Delivered
    );
    rig.wait_held(
        &gates.partial,
        base,
        "the request held after its first text",
    );
    rig.wait_until("the first text on screen", |r| {
        shown(&r.peek(), PARTIAL_FIRST).then_some(())
    });
    rig.wait_activity(Activity::Busy);
    assert_eq!(rig.run(Command::Action(Action::Stop)), Delivery::Delivered);
    rig.wait_activity(Activity::Idle);
    assert_eq!(gates.partial.passed(), 0, "the turn ended through the Stop");
    assert_eq!(rig.editor_text(), "");
    let request = rig.ask(model, "AFTER-MARK three");
    assert!(context(&request).contains(PARTIAL_PROMPT));

    // ---- (4) Queued steering and follow-up and a later draft come back with the prompt --------
    let base = gates.start.arrivals();
    assert_eq!(
        rig.run(Command::Prompt {
            text: QUEUED_PROMPT.to_owned()
        }),
        Delivery::Delivered
    );
    rig.wait_held(&gates.start, base, "the request held before any output");
    rig.wait_activity(Activity::Busy);
    assert_eq!(
        rig.run(Command::Steer {
            text: STEER_TEXT.to_owned(),
            follow_up: false
        }),
        Delivery::Delivered
    );
    assert_eq!(
        rig.run(Command::Steer {
            text: FOLLOW_UP_TEXT.to_owned(),
            follow_up: true
        }),
        Delivery::Delivered
    );
    rig.wait_until("both queued messages shown as queued", |r| {
        let doc = r.peek();
        (shown(&doc, STEER_TEXT) && shown(&doc, FOLLOW_UP_TEXT)).then_some(())
    });
    rig.type_draft(LATER_DRAFT);
    assert_eq!(rig.run(Command::Action(Action::Stop)), Delivery::Delivered);
    rig.wait_activity(Activity::Idle);
    assert_eq!(gates.start.passed(), 0, "the model never answered");
    // Withdrawn: the prompt, then the steering, the follow-up and the later draft. Aborted: the
    // queued messages and the later draft (omp's own Esc behavior), without the prompt.
    let held = rig.wait_until("the composer to hold the returned input", |r| {
        let text = r.editor_text();
        let queued = in_order(&text, &[STEER_TEXT, FOLLOW_UP_TEXT, LATER_DRAFT]);
        let ok = if withdraws {
            in_order(
                &text,
                &[QUEUED_PROMPT, STEER_TEXT, FOLLOW_UP_TEXT, LATER_DRAFT],
            )
        } else {
            queued && !text.contains(QUEUED_PROMPT)
        };
        ok.then_some(text)
    });
    let title = "Queue Renamed";
    let n = model.count();
    // The rename needs the composer: it asks about all of it (the draft is the composer's rows).
    let expected = summary(&held, 0);
    let id = rig.submit_over_draft(
        Command::Action(Action::Rename(title.to_owned())),
        "the returned input",
        |d| d == expected,
    );
    rig.decline(id);
    assert_eq!(rig.editor_text(), held, "declining keeps every part");
    assert!(
        !renamed(&rig.peek(), title),
        "a declined rename is not typed"
    );
    let id = rig.submit_over_draft(
        Command::Action(Action::Rename(title.to_owned())),
        "the returned input",
        |d| d == expected,
    );
    assert_eq!(rig.clear(id), Delivery::Delivered);
    rig.wait_until("the new title on screen", |r| {
        renamed(&r.peek(), title).then_some(())
    });
    rig.wait_until("the cleared composer", |r| {
        (r.editor_text() == "").then_some(())
    });
    assert!(
        model.find(n, fm::has_tools).is_none(),
        "no new agent turn reached the model"
    );
    let request = rig.ask(model, "AFTER-MARK four");
    let seen = context(&request);
    for gone in [STEER_TEXT, FOLLOW_UP_TEXT, LATER_DRAFT] {
        assert!(!seen.contains(gone), "cleared input is not sent");
    }
    assert_eq!(
        seen.contains(QUEUED_PROMPT),
        !withdraws,
        "the queued turn is on the branch only when it was merely aborted"
    );

    // ---- (5) An attached image returns with the prompt -------------------------------------
    let png_path = fx.sb.root.join("withdrawn.png");
    std::fs::write(&png_path, fm::gradient_png(200)).expect("write the image");
    let base = gates.start.arrivals();
    let n = model.count();
    let id = rig.submit(Command::Compose {
        attachments: vec![png_path],
        text: IMAGE_PROMPT.to_owned(),
        mode: ComposeMode::Send,
    });
    assert_eq!(rig.settled(id), Delivery::Delivered);
    rig.wait_held(&gates.start, base, "the request held before any output");
    let request = rig.wait_until("the model to see the prompt", |_| {
        model.find(n, |r| {
            fm::has_tools(r) && fm::last_user_text(r).contains(IMAGE_PROMPT)
        })
    });
    assert_eq!(
        fm::images(fm::last_user(&request).expect("user message")).len(),
        1,
        "the image went with the prompt"
    );
    rig.wait_activity(Activity::Busy);
    assert_eq!(rig.run(Command::Action(Action::Stop)), Delivery::Delivered);
    rig.wait_activity(Activity::Idle);
    assert_eq!(gates.start.passed(), 0, "the model never answered");
    let title = "Image Renamed";
    if withdraws {
        let held = rig.wait_until("the prompt and its image back in the composer", |r| {
            let doc = r.peek();
            let text = draft(&doc).unwrap_or_default();
            (text.contains(IMAGE_PROMPT) && chips(&doc) == 1).then_some(text)
        });
        // The confirmation names the text and the attachment.
        let id = rig.submit_over_draft(
            Command::Action(Action::Rename(title.to_owned())),
            "the prompt with one attachment",
            |d| d.contains(IMAGE_PROMPT) && d.ends_with("[1 attachment(s)]"),
        );
        rig.decline(id);
        let doc = rig.peek();
        same_text(
            "the draft after declining",
            &draft(&doc).unwrap_or_default(),
            &held,
        );
        assert_eq!(chips(&doc), 1, "declining keeps the image");
        assert!(!renamed(&doc, title));
        let id = rig.submit_over_draft(
            Command::Action(Action::Rename(title.to_owned())),
            "the prompt with one attachment",
            |d| d.contains(IMAGE_PROMPT) && d.ends_with("[1 attachment(s)]"),
        );
        assert_eq!(rig.clear(id), Delivery::Delivered);
    } else {
        // Plain abort: no draft, no attachment, so the rename goes straight in.
        let doc = rig.peek();
        assert_eq!(draft(&doc).as_deref(), Some(""));
        assert_eq!(chips(&doc), 0);
        assert_eq!(
            rig.run(Command::Action(Action::Rename(title.to_owned()))),
            Delivery::Delivered
        );
    }
    rig.wait_until("the new title on screen", |r| {
        renamed(&r.peek(), title).then_some(())
    });
    rig.wait_until("the cleared composer", |r| {
        let doc = r.peek();
        (draft(&doc).as_deref() == Some("") && chips(&doc) == 0).then_some(())
    });
    // The next prompt carries neither the cleared image nor (withdrawn) the turn it belonged to.
    let request = rig.ask(model, "AFTER-MARK five");
    assert!(
        fm::images(fm::last_user(&request).expect("user message")).is_empty(),
        "a cleared image is not sent with the next prompt"
    );
    assert_eq!(
        context(&request).contains(IMAGE_PROMPT),
        !withdraws,
        "the image turn is on the branch only when it was merely aborted"
    );

    gates.open_all();
    fx.finish();
}

/// The gateway's controllers, as a query says now: the activity of `key`'s session.
fn gateway_activity(
    client: &deck_service::gateway::client::GatewayClient,
    key: &deck_service::controller::SessionKey,
) -> Option<Activity> {
    match client
        .query(Query::Topic(Topic::Controllers))
        .wait(Duration::from_secs(10))
    {
        Some(Ok(Answer::Topic(v))) => match *v {
            TopicValue::Controllers(c) => {
                c.iter().find(|c| c.target.key == *key).map(|c| c.activity)
            }
            _ => None,
        },
        _ => None,
    }
}

/// The same commands through a real gateway, on a chat session whose view is attached: the
/// owner's controller injects, the view receives the document updates the commands cause.
#[test]
fn gateway_commands_reach_a_chat_session_that_has_a_view_attached() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    if !support::isolated_device_test(
        "gateway_commands_reach_a_chat_session_that_has_a_view_attached",
    ) {
        return;
    }
    let _omp_override = support::test_omp_override();
    let Some(_omp) = which(if cfg!(windows) { "omp.exe" } else { "omp" }) else {
        eprintln!("skipped: omp is not installed");
        return;
    };
    let config = format!("{OMP_CONFIG}modelRoles:\n  default: {}\n", fm::MODEL);
    support::build_host();
    let sb = Sandbox::new("tspinjg", &config);
    sb.report_failures();
    let model = FakeModel::start(script(Gate::default()));
    std::fs::write(sb.agent().join("models.yml"), model.models_yml()).expect("models.yml");
    let ns = Namespace::new(&sb.ns).expect("namespace");
    let _cleanup = Cleanup(Namespace::new(&sb.ns).expect("namespace"));

    let client = sb.client();
    wait_for("the gateway link", Duration::from_secs(30), || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    let mux_name = "omp-chat-inj";
    let Done::Session(target, view) = run(
        &client,
        Mutation::Launch(LaunchSpec {
            agent_child: false,
            mux_name: Some(mux_name.to_owned()),
            cwd: sb.proj(),
            session_path: None,
            label: "Chat".into(),
            argv: vec!["omp".into()],
            role: SessionRole::Session,
            copy_of: None,
            view: SessionView::Chat,
        }),
    )
    .expect("launch") else {
        panic!("launch result");
    };
    assert_eq!(view, SessionView::Chat);

    // The view: a controlling frontend of the session, drained into a byte log.
    let (mut rx, _tx) = client
        .frontend(target.clone(), ViewRole::Controlling)
        .split();
    let log = Arc::new(Mutex::new(Vec::<u8>::new()));
    let sink = log.clone();
    std::thread::spawn(move || {
        while let Ok(ev) = rx.recv() {
            match ev {
                RemoteEvent::Snapshot(b) | RemoteEvent::Output(b) => sink
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .extend_from_slice(&b),
                RemoteEvent::Closed => return,
                _ => {}
            }
        }
    });
    let seen = |needle: &str| {
        let log = log.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&log).contains(needle)
    };
    let name = wait_for("the host session", TURN, || ns.list().into_iter().next());
    let peek = || deck_host::tsp_peek(&ns, &name).expect("tsp_peek");
    wait_for("a sendable composer", TURN, || editor(&peek()).map(|_| ()));
    wait_for("an idle controller", TURN, || {
        (gateway_activity(&client, &target.key) == Some(Activity::Idle)).then_some(())
    });

    let submit = |command: Command| match run(
        &client,
        Mutation::Submit {
            target: target.clone(),
            command,
        },
    )
    .expect("the command ran")
    {
        Done::Submitted(rec) => rec.delivery,
        other => panic!("submit result: {other:?}"),
    };

    // A prompt: the model gets it and the attached view receives the user's card.
    let d = submit(Command::Prompt {
        text: "Reply with ok. view prompt".to_owned(),
    });
    assert_eq!(d, Delivery::Delivered);
    wait_for("the model to see the prompt", TURN, || {
        model
            .find(0, |r| {
                fm::last_user_text(r).ends_with("Reply with ok. view prompt")
            })
            .map(|_| ())
    });
    wait_for("the view to receive the prompt", TURN, || {
        seen("Reply with ok. view prompt").then_some(())
    });
    wait_for("an idle controller", TURN, || {
        (gateway_activity(&client, &target.key) == Some(Activity::Idle)).then_some(())
    });

    // A slash command: omp shows the new title.
    let d = submit(Command::Action(Action::Rename("View Renamed".to_owned())));
    assert_eq!(d, Delivery::Delivered);
    wait_for("the new title on screen", TURN, || {
        renamed(&peek(), "View Renamed").then_some(())
    });
    wait_for("the view to receive the new title", TURN, || {
        seen("View Renamed").then_some(())
    });
}
