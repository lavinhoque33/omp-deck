//! A protocol canary for the native chat view. A real omp (`OMPDECK_TEST_OMP=<omp>`,
//! sandboxed HOME / `PI_*` / `XDG_*`, scripted model on loopback) is driven through the
//! session host. Each scripted step captures the TSP document from a fresh attach.
//!
//! **Interactive controls** are what a reader can operate: a node of an inherently interactive
//! kind (`editor`, `list`, `button`, ...), every gesture of its `actions` (click, hold, menu, ...)
//! with the action name, and every `collapsible` fold. A control is the string
//! `kind|role|channel`: the role is the node's own or its nearest ancestor's, an action's
//! argument is cut (`open:3` is `open:*`), node ids never take part, so generated ids and text
//! never matter. `native-canary.json` is the reviewed set. A control outside it fails the canary:
//! somebody must check how the chat view draws and operates it, then add it. Everything else
//! (new kinds, roles, props) is cosmetic: reported, never fatal. A control that a scenario
//! requires and omp no longer offers fails too (the capture would silently stop exercising it).
//!
//! `OMPDECK_CANARY_DIR=<dir>` writes `<dir>/native-canary/`: the sanitized documents
//! (`<scenario>.tsp.json`: sandbox, home and user names, user paths and token-like strings are
//! replaced), `report.txt`, and, when something drifted, `native-canary.contract.proposed.json`,
//! the reviewed contract extended by what was seen, for review and copying over
//! `native-canary.json`.

#[path = "../../../deck-core/tests/support/mod.rs"]
mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use std::time::Instant;

use deck_host::{AttachParams, HostEvent, Namespace, Palette};
use deck_tsp::wire::Event;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use support::fake_model::{self as fm, Reply};
use support::{Live, SESSION, TURN, wait_for};

/// Kinds a reader operates by themselves, whatever `actions` they declare.
const INTERACTIVE_KINDS: [&str; 9] = [
    "editor", "input", "list", "tabs", "picker", "seg", "button", "prefs", "tree",
];

/// Prompts the scripted model answers specially.
const REPLY: &str = "canary-reply";
const TOOLS: &str = "canary-tools";
const ASK: &str = "canary-ask";
const APPROVE: &str = "canary-approve";
/// Ends the turn when it is denied; it never runs.
const APPROVE_COMMAND: &str = "echo canary-approval";

// ---- classification -------------------------------------------------------------------------

/// What a set of documents offers, without ids or text.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Fingerprint {
    /// `kind|role|channel` of every interactive control.
    pub controls: BTreeSet<String>,
    pub kinds: BTreeSet<String>,
    pub roles: BTreeSet<String>,
    /// `kind|prop`.
    pub props: BTreeSet<String>,
}

impl Fingerprint {
    /// Of the open surfaces of `doc` (`deck_tsp::document::Document`'s JSON).
    pub fn of(doc: &Value) -> Fingerprint {
        let mut fp = Fingerprint::default();
        for surface in doc["surfaces"].as_array().into_iter().flatten() {
            if surface["open"] == true {
                fp.walk(&surface["root"], "");
            }
        }
        fp
    }

    pub fn merge(&mut self, other: &Fingerprint) {
        self.controls.extend(other.controls.iter().cloned());
        self.kinds.extend(other.kinds.iter().cloned());
        self.roles.extend(other.roles.iter().cloned());
        self.props.extend(other.props.iter().cloned());
    }

    fn walk(&mut self, node: &Value, inherited: &str) {
        let empty = serde_json::Map::new();
        let props = node["p"].as_object().unwrap_or(&empty);
        let kind = node["k"].as_str().unwrap_or_default();
        let own = props
            .get("role")
            .and_then(Value::as_str)
            .filter(|role| !role.is_empty());
        let role = own.unwrap_or(inherited);
        self.kinds.insert(kind.to_owned());
        if let Some(own) = own {
            self.roles.insert(own.to_owned());
        }
        for key in props.keys() {
            self.props.insert(format!("{kind}|{key}"));
        }
        let base = format!("{kind}|{}|", if role.is_empty() { "-" } else { role });
        if INTERACTIVE_KINDS.contains(&kind) {
            self.controls.insert(format!("{base}native"));
        }
        match props.get("actions") {
            Some(Value::Object(gestures)) => {
                for (gesture, value) in gestures {
                    let entries = match value {
                        Value::Array(entries) => entries.as_slice(),
                        single => std::slice::from_ref(single),
                    };
                    for entry in entries {
                        self.controls
                            .insert(format!("{base}{gesture}:{}", action_name(entry)));
                    }
                }
            }
            Some(Value::Array(entries)) => {
                for entry in entries {
                    self.controls
                        .insert(format!("{base}action:{}", action_name(entry)));
                }
            }
            _ => {}
        }
        if props.get("collapsible") == Some(&Value::Bool(true)) {
            self.controls.insert(format!("{base}toggle"));
        }
        if props.get("href").is_some_and(Value::is_string) {
            self.controls.insert(format!("{base}href"));
        }
        for child in node["c"].as_array().into_iter().flatten() {
            self.walk(child, role);
        }
    }
}

/// The name of an action entry (`"copy"`, `{"id": "copy", ...}`) without its argument:
/// `focus:Parent` and `pick:1:2` are `focus:*` and `pick:*`.
fn action_name(entry: &Value) -> String {
    let raw = match entry {
        Value::String(name) => name.as_str(),
        Value::Object(fields) => {
            match ["id", "act"]
                .iter()
                .find_map(|key| fields.get(*key).and_then(Value::as_str))
            {
                Some(name) => name,
                None => return "?".to_owned(),
            }
        }
        _ => return "?".to_owned(),
    };
    match raw.find([':', '=']) {
        Some(at) => format!("{}:*", &raw[..at]),
        None => raw.to_owned(),
    }
}

/// What one scenario must keep offering.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Scenario {
    pub required: BTreeSet<String>,
}

/// The reviewed baseline (`native-canary.json`).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Contract {
    /// The omp the contract was last reviewed against (informational).
    pub reviewed_with: String,
    #[serde(default)]
    pub note: String,
    pub controls: BTreeSet<String>,
    pub kinds: BTreeSet<String>,
    pub roles: BTreeSet<String>,
    pub props: BTreeSet<String>,
    pub scenarios: BTreeMap<String, Scenario>,
}

/// The verdict on one scenario's document.
#[derive(Debug, Default, PartialEq, Eq)]
struct Verdict {
    /// Unreviewed controls and lost requirements: the canary fails.
    pub fatal: Vec<String>,
    /// New kinds, roles and props: reported only.
    pub cosmetic: Vec<String>,
}

impl Contract {
    pub fn reviewed() -> Contract {
        serde_json::from_str(include_str!("native-canary.json")).expect("native-canary.json")
    }

    pub fn judge(&self, scenario: &str, fp: &Fingerprint) -> Verdict {
        let mut verdict = Verdict::default();
        for control in fp.controls.difference(&self.controls) {
            verdict.fatal.push(format!(
                "scenario `{scenario}`: unreviewed interactive control `{control}` \
                 (kind|role|channel): check how the chat view draws and operates it, then add it \
                 to native-canary.json"
            ));
        }
        match self.scenarios.get(scenario) {
            Some(entry) => {
                for control in entry.required.difference(&fp.controls) {
                    verdict.fatal.push(format!(
                        "scenario `{scenario}`: required control `{control}` is not offered any \
                         more, so the capture no longer exercises it"
                    ));
                }
            }
            None => verdict.fatal.push(format!(
                "scenario `{scenario}` has no entry in native-canary.json"
            )),
        }
        for (what, seen, known) in [
            ("node kind", &fp.kinds, &self.kinds),
            ("role", &fp.roles, &self.roles),
            ("prop", &fp.props, &self.props),
        ] {
            for item in seen.difference(known) {
                verdict
                    .cosmetic
                    .push(format!("scenario `{scenario}`: new {what} `{item}`"));
            }
        }
        verdict
    }

    /// This contract extended by everything `seen` holds (scenario requirements stay).
    pub fn extended(&self, seen: &Fingerprint, reviewed_with: &str) -> Contract {
        let mut next = self.clone();
        next.reviewed_with = reviewed_with.to_owned();
        next.controls.extend(seen.controls.iter().cloned());
        next.kinds.extend(seen.kinds.iter().cloned());
        next.roles.extend(seen.roles.iter().cloned());
        next.props.extend(seen.props.iter().cloned());
        next
    }
}

// ---- sanitizing -----------------------------------------------------------------------------

/// Keys whose string values are never written out.
const SECRET_KEYS: [&str; 8] = [
    "token",
    "secret",
    "password",
    "passwd",
    "apikey",
    "api_key",
    "authorization",
    "cookie",
];

/// Removes what must not leave the sandbox from diagnostics: the sandbox location, the real home
/// directory and user name, any user path, secret-looking keys and tokens.
struct Scrub {
    literals: Vec<(String, &'static str)>,
}

impl Scrub {
    pub fn new(sandbox: &Path) -> Scrub {
        let mut homes: Vec<String> = ["HOME", "USERPROFILE"]
            .iter()
            .filter_map(|key| std::env::var(key).ok())
            .collect();
        if let Some(home) = dirs::home_dir() {
            homes.push(home.display().to_string());
        }
        let users: Vec<String> = ["USER", "USERNAME", "LOGNAME"]
            .iter()
            .filter_map(|key| std::env::var(key).ok())
            .collect();
        Scrub::from_parts(&sandbox.display().to_string(), &homes, &users)
    }

    pub fn from_parts(sandbox: &str, homes: &[String], users: &[String]) -> Scrub {
        let mut literals: Vec<(String, &'static str)> = vec![
            (format!("{sandbox}/home"), "<sandbox-home>"),
            (format!("{sandbox}\\home"), "<sandbox-home>"),
            (sandbox.to_owned(), "<sandbox>"),
        ];
        literals.extend(
            homes
                .iter()
                .filter(|home| home.len() > 1)
                .map(|home| (home.clone(), "<home>")),
        );
        literals.extend(
            users
                .iter()
                .filter(|user| user.len() >= 3)
                .map(|user| (user.clone(), "<user>")),
        );
        literals.retain(|(literal, _)| !literal.is_empty());
        // Longest first: the sandbox's home before the sandbox, a home before its user name.
        literals.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
        Scrub { literals }
    }

    pub fn text(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for (literal, with) in &self.literals {
            if out.contains(literal.as_str()) {
                out = out.replace(literal.as_str(), with);
            }
        }
        redact_tokens(&scrub_paths(&out))
    }

    pub fn value(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.text(text)),
            Value::Array(items) => Value::Array(items.iter().map(|v| self.value(v)).collect()),
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, v)| {
                        let lower = key.to_ascii_lowercase();
                        let secret = SECRET_KEYS.iter().any(|s| lower.contains(s));
                        let v = if secret && v.is_string() {
                            Value::String("<redacted>".to_owned())
                        } else {
                            self.value(v)
                        };
                        (key.clone(), v)
                    })
                    .collect(),
            ),
            other => other.clone(),
        }
    }
}

/// Start of the first user path (`/home/..`, `/Users/..`, `/root/..`, `C:\Users\..`) at or after
/// `from` in `lower` (ASCII-lowercased text).
fn user_path_start(lower: &str, from: usize) -> Option<usize> {
    let rest = &lower[from..];
    let mut best: Option<usize> = None;
    for marker in ["/home/", "/users/", "/root/"] {
        if let Some(at) = rest.find(marker) {
            best = Some(best.map_or(at, |b| b.min(at)));
        }
    }
    for marker in [":\\users\\", ":/users/"] {
        if let Some(at) = rest.find(marker)
            && at > 0
            && lower.as_bytes()[from + at - 1].is_ascii_alphabetic()
        {
            best = Some(best.map_or(at - 1, |b| b.min(at - 1)));
        }
    }
    best.map(|at| from + at)
}

/// Replaces every user path (up to the next space or quote) with `<path>`.
fn scrub_paths(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(start) = user_path_start(&lower, at) {
        out.push_str(&text[at..start]);
        let end = text[start..]
            .find(|c: char| c.is_whitespace() || "\"'`<>|,;)]}".contains(c))
            .map_or(text.len(), |i| start + i);
        out.push_str("<path>");
        at = end;
    }
    out.push_str(&text[at..]);
    out
}

/// Replaces runs of token characters that look like credentials: 32 or more, or 16 or more behind
/// a well-known key prefix.
fn redact_tokens(text: &str) -> String {
    const PREFIXES: [&str; 6] = ["sk-", "ghp_", "gho_", "github_pat_", "xoxb-", "AKIA"];
    fn flush(out: &mut String, run: &mut String) {
        let secret = run.len() >= 32
            || (run.len() >= 16 && PREFIXES.iter().any(|prefix| run.starts_with(*prefix)));
        out.push_str(if secret { "<redacted>" } else { run.as_str() });
        run.clear();
    }
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            run.push(c);
        } else {
            flush(&mut out, &mut run);
            out.push(c);
        }
    }
    flush(&mut out, &mut run);
    out
}

// ---- capturing real omp ---------------------------------------------------------------------

/// One scripted step of real omp: the host's replay for a fresh chat view, and its document.
struct Capture {
    name: &'static str,
    /// The document those bytes build (`deck_tsp::document::Document`'s JSON).
    doc: Value,
}

/// Everything the live scenarios captured.
struct Canary {
    /// `omp --version` of the omp under test.
    omp_version: String,
    captures: Vec<Capture>,
    scrub: Scrub,
}

impl Canary {
    /// Classifies every capture against `contract`; prints the cosmetic drift and writes the
    /// diagnostics when `OMPDECK_CANARY_DIR` is set. Returns the fatal findings.
    pub fn check_contract(&self, contract: &Contract) -> Vec<String> {
        let mut fatal = Vec::new();
        let mut cosmetic = Vec::new();
        let mut seen = Fingerprint::default();
        let mut report = format!("omp: {}\n", self.omp_version);
        for capture in &self.captures {
            let fp = Fingerprint::of(&capture.doc);
            let verdict = contract.judge(capture.name, &fp);
            report.push_str(&format!(
                "scenario {}: {} controls, {} kinds, {} roles, {} props; {} fatal, {} cosmetic\n",
                capture.name,
                fp.controls.len(),
                fp.kinds.len(),
                fp.roles.len(),
                fp.props.len(),
                verdict.fatal.len(),
                verdict.cosmetic.len()
            ));
            fatal.extend(verdict.fatal);
            cosmetic.extend(verdict.cosmetic);
            seen.merge(&fp);
        }
        for line in &cosmetic {
            eprintln!("native_canary: cosmetic drift (not fatal): {line}");
        }
        for line in &fatal {
            eprintln!("native_canary: FATAL: {line}");
        }
        if let Some(dir) = diagnostics_dir() {
            for capture in &self.captures {
                let doc = self.scrub.value(&capture.doc);
                write(
                    &dir,
                    &format!("{}.tsp.json", capture.name),
                    &serde_json::to_string_pretty(&doc).expect("document JSON"),
                );
            }
            report.push_str("\nfatal:\n");
            report.extend(fatal.iter().map(|l| format!("  {l}\n")));
            report.push_str("\ncosmetic (not fatal):\n");
            report.extend(cosmetic.iter().map(|l| format!("  {l}\n")));
            write(&dir, "report.txt", &self.scrub.text(&report));
            if !fatal.is_empty() || !cosmetic.is_empty() {
                let proposed = contract.extended(&seen, &self.omp_version);
                write(
                    &dir,
                    "native-canary.contract.proposed.json",
                    &self
                        .scrub
                        .text(&serde_json::to_string_pretty(&proposed).expect("contract JSON")),
                );
            }
        }
        fatal
    }
}

/// `<OMPDECK_CANARY_DIR>/native-canary`, when asked for.
fn diagnostics_dir() -> Option<PathBuf> {
    std::env::var_os("OMPDECK_CANARY_DIR")
        .filter(|dir| !dir.is_empty())
        .map(|dir| PathBuf::from(dir).join("native-canary"))
}

fn write(dir: &Path, name: &str, body: &str) {
    std::fs::create_dir_all(dir).expect("create OMPDECK_CANARY_DIR");
    std::fs::write(dir.join(name), body).unwrap_or_else(|e| panic!("write {name}: {e}"));
}

/// The user's own text: omp prefixes the first message of a turn with a system reminder.
fn prompt_of(request: &Value) -> String {
    fm::last_user_text(request)
        .rsplit("</system-reminder>")
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// Answers every side request (titles, summaries: no tools offered) with a word, and the
/// canary's prompts as scripted: a markdown reply, a `read` tool call, the real `ask` form.
fn script(form: String) -> impl FnMut(&Value) -> Reply + Send + 'static {
    move |request| {
        if !fm::has_tools(request) {
            return Reply::text("Side request");
        }
        let results = fm::after_last_user(request)
            .iter()
            .filter(|message| fm::role(message) == "tool")
            .count();
        match (prompt_of(request).as_str(), results) {
            (REPLY, _) => Reply::text(
                "# Canary heading\n\nA paragraph with `inline code` and a \
                 [link](https://example.invalid/canary).\n\n- first item\n- second item\n\n\
                 ```rust\nfn canary() -> u32 { 7 }\n```\n",
            ),
            (TOOLS, 0) => Reply::tool_call("read", &json!({"path": "canary.txt"})),
            (TOOLS, _) => Reply::text("Tools finished."),
            (APPROVE, 0) => Reply::tool_call("bash", &json!({"command": APPROVE_COMMAND})),
            (APPROVE, _) => Reply::text("Approval finished."),
            (ASK, 0) => Reply::tool_call("ask", &json!({"html": form.as_str()})),
            (ASK, _) => Reply::text("Ask finished."),
            (other, _) => Reply::text(&format!("Reply to {other}")),
        }
    }
}

/// What a fresh attach receives of `live`'s session: the VT replay and the replay of its TSP
/// surfaces, as the chat view's terminal feeds them.
fn replay(live: &Live) -> Vec<u8> {
    let namespace = Namespace::new(&live.ns).expect("namespace");
    let params = AttachParams {
        cols: 100,
        rows: 30,
        cell_width: 8,
        cell_height: 16,
        history_lines: 0,
        palette: Palette::default(),
    };
    let (mut rx, tx) = deck_host::attach(&namespace, SESSION, params)
        .expect("attach")
        .split();
    let snapshot = match rx.recv().expect("the attach snapshot") {
        HostEvent::Snapshot(bytes) => bytes,
        other => panic!("an attach starts with its snapshot, got {other:?}"),
    };
    tx.detach().expect("detach");
    while let Ok(event) = rx.recv() {
        if matches!(event, HostEvent::Closed | HostEvent::Exited(_)) {
            break;
        }
    }
    snapshot
}

/// The document `wire` builds, as a passive mirror reads it.
fn document_of(wire: &[u8]) -> Value {
    let mut mirror = deck_tsp::mirror::Mirror::new();
    mirror.feed(wire, Instant::now());
    serde_json::to_value(mirror.document()).expect("document JSON")
}

fn capture(live: &Live, name: &'static str) -> Capture {
    let wire = replay(live);
    let doc = document_of(&wire);
    let capture = Capture { name, doc };
    assert!(
        support::nodes(&capture.doc)
            .iter()
            .any(|(_, kind, props)| kind == "editor" && props["sendable"] == true),
        "{name}: the replay holds no session surface with a composer"
    );
    capture
}

/// The node a click on `act` addresses, with its click action.
fn button(doc: &Value, act: &str) -> Option<(String, String)> {
    support::nodes(doc)
        .into_iter()
        .find(|(_, _, p)| {
            p["actions"]["click"]
                .as_str()
                .or_else(|| p["actions"]["click"]["id"].as_str())
                == Some(act)
        })
        .map(|(id, kind, _)| (kind, id))
}

/// Waits until the document shows `needle` and omp finished the turn (no working row).
fn wait_for_turn(live: &Live, needle: &str) {
    wait_for(needle, TURN, || {
        let doc = live.peek().to_string();
        (doc.contains(needle)
            && !doc.contains("omp.working")
            && !doc.contains("omp.composer.stop")
            && live.main_idle())
        .then_some(())
    });
}

/// Starts the sandboxed omp and walks it through the scenarios: the idle composer, the slash
/// menu, a markdown reply, a tool call, a denied approval, the real `ask` form.
fn capture_scenarios() -> Option<Canary> {
    let form: Value = serde_json::from_str(include_str!("ask-card.json")).expect("ask fixture");
    let form = form["form"].as_str().expect("the ask form").to_owned();
    let live = Live::start(
        "canary",
        script(form),
        |live| {
            std::fs::write(
                live.proj.join("canary.txt"),
                "canary line one\ncanary line two\n",
            )
            .expect("seed file");
            let config = live.agent.join("config.yml");
            let mut text = std::fs::read_to_string(&config).expect("omp config");
            text.push_str("tools:\n  approval:\n    bash: prompt\n");
            std::fs::write(&config, text).expect("approval policy");
        },
        |_| None,
    )?;
    let mut captures = Vec::new();

    wait_for("the model on the composer", TURN, || {
        live.peek().to_string().contains("Fake One").then_some(())
    });
    captures.push(capture(&live, "idle"));

    let (sf, id) = wait_for("the composer", TURN, || live.composer());
    live.events(&[Event::Edit {
        sf: sf.clone(),
        id: id.clone(),
        from: 0,
        to: 0,
        text: "/".to_owned(),
        cursor: 1,
        len: 0,
    }]);
    wait_for("omp's slash menu", TURN, || {
        live.peek()
            .to_string()
            .contains("omp.autocomplete")
            .then_some(())
    });
    captures.push(capture(&live, "slash"));
    live.events(&[Event::Edit {
        sf,
        id,
        from: 0,
        to: 1,
        text: String::new(),
        cursor: 0,
        len: 1,
    }]);
    wait_for("the slash menu to close", TURN, || {
        (!live.peek().to_string().contains("omp.autocomplete")).then_some(())
    });

    live.send(REPLY);
    wait_for_turn(&live, "Canary heading");
    captures.push(capture(&live, "reply"));

    live.send(TOOLS);
    wait_for_turn(&live, "Tools finished.");
    captures.push(capture(&live, "tools"));

    // An approval stands over the composer (`omp.dock.dialog` since 19.7): denied, never run.
    live.send(APPROVE);
    let deny = wait_for("the approval", TURN, || {
        let (_, id) = button(&live.peek(), "deny")?;
        Some(id)
    });
    let approval = capture(&live, "approval");
    assert!(
        approval.doc.to_string().contains(APPROVE_COMMAND),
        "the approval shows its command"
    );
    captures.push(approval);
    let (sf, _) = live.composer().expect("approval surface");
    live.events(&[super::events::action(&sf, &deny, "deny")]);
    wait_for_turn(&live, "Approval finished.");

    // The ask stays pending: omp waits for an answer nobody gives, the card is on the surface.
    live.send(ASK);
    wait_for("the ask card", TURN, || {
        let doc = live.peek().to_string();
        (doc.contains("omp.ask.card") && doc.contains("omp.actions")).then_some(())
    });
    let ask = capture(&live, "ask");
    // Before 19.7 the same menu opened a separate dialog with a Note button.
    // Newer omp puts a multiline editor beneath the targeted answer instead.
    if !Fingerprint::of(&ask.doc)
        .controls
        .contains("button|omp.btn|click:note")
    {
        let (sf, _) = live.composer().expect("ask surface");
        let (option, _, _) = support::nodes(&ask.doc)
            .into_iter()
            .find(|(_, _, p)| {
                p["role"] == "omp.ask.option"
                    && p["tone"] != "accent"
                    && p["actions"]["menu"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v == "note"))
            })
            .expect("unselected answer with a note action");
        live.events(&[super::events::action(&sf, &option, "note")]);
        let input = wait_for("inline answer note", TURN, || {
            support::nodes(&live.peek())
                .into_iter()
                .find(|(_, _, p)| p["role"] == "omp.ask.note.editor")
                .map(|(id, _, _)| id)
        });
        captures.push(capture(&live, "ask-note"));
        let text = "first\nsecond";
        live.events(&[Event::Edit {
            sf: sf.clone(),
            id: input.clone(),
            from: 0,
            to: 0,
            text: text.into(),
            cursor: text.len() as u32,
            len: 0,
        }]);
        wait_for("multiline note text", TURN, || {
            support::nodes(&live.peek())
                .iter()
                .any(|(id, _, p)| id == &input && p["text"] == text)
                .then_some(())
        });
        live.events(&[super::events::action(&sf, &input, "save-note")]);
        wait_for("note saved without selecting its answer", TURN, || {
            support::nodes(&live.peek())
                .iter()
                .any(|(id, _, p)| {
                    id == &option && p["tone"] != "accent" && p["detail"][0]["t"] == text
                })
                .then_some(())
        });
    }
    captures.push(ask);

    let omp_version = std::process::Command::new(
        std::env::var_os("OMPDECK_TEST_OMP").expect("OMPDECK_TEST_OMP, set for Live"),
    )
    .arg("--version")
    .envs(live.env.clone())
    .output()
    .ok()
    .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    .filter(|version| !version.is_empty())
    .unwrap_or_else(|| "unknown".to_owned());
    let scrub = Scrub::new(&live.root);
    Some(Canary {
        omp_version,
        captures,
        scrub,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_canary_real_omp_documents_match_the_reviewed_contract() {
        let Some(canary) = capture_scenarios() else {
            eprintln!("skipping: OMPDECK_TEST_OMP is not set");
            return;
        };
        let fatal = canary.check_contract(&Contract::reviewed());
        assert!(
            fatal.is_empty(),
            "the native renderer meets unreviewed omp ({}):\n{}",
            canary.omp_version,
            fatal.join("\n")
        );
    }

    /// A contract that has reviewed exactly what `reviewed` offers.
    fn contract(reviewed: &Value, required: &[&str]) -> Contract {
        let fp = Fingerprint::of(reviewed);
        Contract {
            reviewed_with: "test".into(),
            controls: fp.controls,
            kinds: fp.kinds,
            roles: fp.roles,
            props: fp.props,
            scenarios: BTreeMap::from([(
                "s".to_owned(),
                Scenario {
                    required: required.iter().map(|c| (*c).to_owned()).collect(),
                },
            )]),
            ..Contract::default()
        }
    }

    fn doc(root: Value) -> Value {
        json!({"surfaces": [{"id": "s:1", "mode": "inline", "open": true, "root": root}]})
    }

    /// A transcript card with a hold menu, and a composer line with an editor.
    fn baseline(card_id: &str) -> Value {
        doc(json!({"id": "s:1", "k": "col", "c": [
            {"id": "main", "k": "col", "c": [
                {"id": card_id, "k": "col", "p": {"role": "omp.a",
                    "actions": {"hold": [{"id": "copy", "label": "Copy"}]}}}]},
            {"id": "dock", "k": "col", "c": [
                {"id": "line", "k": "col", "p": {"role": "omp.line"}, "c": [
                    {"id": "ed", "k": "editor", "p": {"text": ""}}]}]}]}))
    }

    const KNOWN: [&str; 2] = ["col|omp.a|hold:copy", "editor|omp.line|native"];

    #[test]
    fn native_canary_ids_text_and_action_arguments_are_not_part_of_the_contract() {
        let a = Fingerprint::of(&baseline("card-1"));
        let b = Fingerprint::of(&baseline("a-completely-different-generated-id"));
        assert_eq!(a, b);
        assert_eq!(
            a.controls.iter().map(String::as_str).collect::<Vec<_>>(),
            KNOWN
        );
        // `open:3` and `open:9` are one control; `focus=x` too; a bare name keeps its name.
        let mut fp = Fingerprint::default();
        fp.walk(
            &json!({"id": "n", "k": "col", "p": {"role": "r", "actions": {
                "click": "open:3", "menu": ["copy", {"id": "focus=x"}, 7]}}}),
            "",
        );
        assert_eq!(
            fp.controls.iter().map(String::as_str).collect::<Vec<_>>(),
            [
                "col|r|click:open:*",
                "col|r|menu:?",
                "col|r|menu:copy",
                "col|r|menu:focus:*"
            ]
        );
        let known = contract(&baseline("card-1"), &KNOWN);
        assert_eq!(
            known.judge("s", &a),
            Verdict::default(),
            "the reviewed baseline passes untouched"
        );
    }

    #[test]
    fn native_canary_cosmetic_drift_is_reported_and_never_fatal() {
        let known = contract(&baseline("card"), &KNOWN);
        let drifted = doc(json!({"id": "s:1", "k": "col", "c": [
            {"id": "main", "k": "col", "c": [
                // A new kind, a new role and a new prop, none of them operable.
                {"id": "x", "k": "badge", "p": {"role": "omp.new.pill", "tone": "accent",
                    "glow": true, "actions": {}}},
                {"id": "card", "k": "col", "p": {"role": "omp.a", "tone": "warn",
                    "actions": {"hold": [{"id": "copy", "label": "Duplicate"}]}}}]},
            {"id": "dock", "k": "col", "c": [
                {"id": "line", "k": "col", "p": {"role": "omp.line"}, "c": [
                    {"id": "ed", "k": "editor", "p": {"text": "", "ghost": "hint"}}]}]}]}));
        let verdict = known.judge("s", &Fingerprint::of(&drifted));
        assert!(verdict.fatal.is_empty(), "{:?}", verdict.fatal);
        for want in [
            "new node kind `badge`",
            "new role `omp.new.pill`",
            "new prop `badge|glow`",
            "new prop `col|tone`",
            "new prop `editor|ghost`",
        ] {
            assert!(
                verdict.cosmetic.iter().any(|line| line.contains(want)),
                "{want}: {:?}",
                verdict.cosmetic
            );
        }
    }

    #[test]
    fn native_canary_new_interactive_roles_actions_and_kinds_are_fatal() {
        let known = contract(&baseline("card"), &KNOWN);
        let new = |node: Value| {
            let verdict = known.judge("s", &Fingerprint::of(&baseline_with(node)));
            assert_eq!(verdict.fatal.len(), 1, "{:?}", verdict.fatal);
            verdict.fatal[0].clone()
        };
        // A new click action on a new role.
        let line = new(
            json!({"id": "n", "k": "text", "p": {"role": "omp.brand.new",
            "actions": {"click": "launch:rocket"}}}),
        );
        assert!(
            line.contains("`text|omp.brand.new|click:launch:*`"),
            "{line}"
        );
        // A new gesture on a known role.
        let line = new(json!({"id": "n", "k": "col", "p": {"role": "omp.a",
            "actions": {"menu": ["copy"]}}}));
        assert!(line.contains("`col|omp.a|menu:copy`"), "{line}");
        // Omp's array form of actions (pickers, overlays).
        let line = new(json!({"id": "n", "k": "col", "p": {"role": "omp.a",
            "actions": [{"id": "close", "keys": ["esc"]}]}}));
        assert!(line.contains("`col|omp.a|action:close`"), "{line}");
        // A fold, inheriting its role from the nearest ancestor that has one.
        let line = new(json!({"id": "n", "k": "col", "p": {"collapsible": true}, "c": []}));
        assert!(line.contains("`col|omp.a|toggle`"), "{line}");
        // An interactive kind that nobody reviewed, even without any action.
        let line = new(json!({"id": "n", "k": "button", "p": {"text": "Go"}}));
        assert!(line.contains("`button|omp.a|native`"), "{line}");
        // A link target.
        let line = new(json!({"id": "n", "k": "tool", "p": {"role": "omp.tool", "href": "x"}}));
        assert!(line.contains("`tool|omp.tool|href`"), "{line}");
    }

    /// `baseline` with `node` added under `main` (below the role-bearing `omp.a` card).
    fn baseline_with(node: Value) -> Value {
        let mut doc = baseline("card");
        let card = &mut doc["surfaces"][0]["root"]["c"][0]["c"][0];
        card["c"] = json!([node]);
        doc
    }

    #[test]
    fn native_canary_a_required_control_that_vanished_is_fatal() {
        let known = contract(&baseline("card"), &KNOWN);
        let without_editor = doc(json!({"id": "s:1", "k": "col", "c": [
            {"id": "card", "k": "col", "p": {"role": "omp.a",
                "actions": {"hold": [{"id": "copy"}]}}}]}));
        let verdict = known.judge("s", &Fingerprint::of(&without_editor));
        assert_eq!(verdict.fatal.len(), 1, "{:?}", verdict.fatal);
        assert!(verdict.fatal[0].contains("`editor|omp.line|native`"));
        let unknown = known.judge("elsewhere", &Fingerprint::of(&baseline("c")));
        assert_eq!(unknown.fatal.len(), 1, "{:?}", unknown.fatal);
        assert!(unknown.fatal[0].contains("no entry"));
        // Closed surfaces offer nothing.
        let mut closed = baseline("c");
        closed["surfaces"][0]["open"] = json!(false);
        assert_eq!(Fingerprint::of(&closed), Fingerprint::default());
    }

    #[test]
    fn native_canary_the_reviewed_contract_is_consistent() {
        let contract = Contract::reviewed();
        assert!(!contract.controls.is_empty() && !contract.scenarios.is_empty());
        for control in &contract.controls {
            assert_eq!(control.split('|').count(), 3, "{control}");
        }
        for (name, scenario) in &contract.scenarios {
            for required in &scenario.required {
                assert!(
                    contract.controls.contains(required),
                    "{name} requires {required}, which is not reviewed"
                );
            }
        }
        // The scenarios the live capture takes.
        for name in ["idle", "slash", "reply", "tools", "approval", "ask"] {
            assert!(contract.scenarios.contains_key(name), "{name}");
        }
        // Proposing a contract from what was seen keeps every review and adds the rest.
        let mut seen = Fingerprint::default();
        seen.controls.insert("text|omp.x|click:y".to_owned());
        let next = contract.extended(&seen, "omp 99");
        assert!(next.controls.is_superset(&contract.controls));
        assert!(next.controls.contains("text|omp.x|click:y"));
        assert_eq!(next.scenarios.len(), contract.scenarios.len());
        assert_eq!(next.reviewed_with, "omp 99");
    }

    #[test]
    fn native_canary_sanitizer_removes_sandbox_home_users_paths_and_tokens() {
        let scrub = Scrub::from_parts(
            "/tmp/omp-deck-test-canary-1",
            &["/home/alice".to_owned(), "C:\\Users\\Alice".to_owned()],
            &["alice".to_owned(), "al".to_owned()],
        );
        let sandbox_home = "/tmp/omp-deck-test-canary-1/home/proj/file.rs";
        assert_eq!(scrub.text(sandbox_home), "<sandbox-home>/proj/file.rs");
        for (input, forbidden) in [
            ("open /home/alice/.ssh/id_rsa now", "alice"),
            ("see C:\\Users\\Alice\\notes.txt", "Alice"),
            ("file:///Users/bob/work/x.rs", "bob"),
            ("/root/.config/omp", "/root/"),
            ("d:/users/carol/x", "carol"),
            ("token ghp_0123456789abcdefghij!", "ghp_0123"),
            (
                "hash 0123456789abcdef0123456789abcdef0123 end",
                "0123456789abcdef0123",
            ),
            ("hello alice", "alice"),
        ] {
            let out = scrub.text(input);
            assert!(!out.contains(forbidden), "{input:?} -> {out:?}");
        }
        // Ordinary text and short identifiers survive; "al" is too short to be a user name.
        assert_eq!(
            scrub.text("main/3/tools al-0 sk-fake"),
            "main/3/tools al-0 sk-fake"
        );
        let doc = json!({"p": {"text": "/home/alice/x", "apiKey": "hunter2", "n": 3,
            "c": [{"password": "p", "text": "ok"}]}});
        let out = scrub.value(&doc);
        assert_eq!(out["p"]["text"], "<home>/x");
        assert_eq!(out["p"]["apiKey"], "<redacted>");
        assert_eq!(out["p"]["n"], 3);
        assert_eq!(
            out["p"]["c"][0],
            json!({"password": "<redacted>", "text": "ok"})
        );
    }
}
