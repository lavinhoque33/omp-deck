//! The pages of a session's browser through a real gateway, with a scripted control extension:
//! what a page shows, what the user does with it, and who may.
#![cfg(unix)]

mod support;

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use deck_core::config::SessionView;
use deck_core::ctl::browser::{BrowserAct, BrowserFrame, BrowserGo, BrowserStep};
use deck_service::controller::SessionKey;
use deck_service::gateway::client::{GatewayClient, Link};
use deck_service::gateway::protocol::{
    BrowserView, Done, GatewayError, LaunchSpec, Mutation, SessionRole, Topic, TopicValue,
};
use serde_json::{Value, json};
use support::device::{OMP_CONFIG, STEP, Sandbox, edit_settings, run, wait_for};

const PAGE: &str = "main";

/// The browser of the scripted session.
#[derive(Default)]
struct Fake {
    /// Its one page, as a frame with its picture.
    page: Option<Value>,
    /// The extension is an earlier one.
    old: bool,
    acts: Vec<Value>,
    streams: Vec<UnixStream>,
    /// Connections that asked for pictures and are still open.
    viewers: usize,
}

type Shared = Arc<(Mutex<Fake>, Condvar)>;

impl Fake {
    fn snapshot(&self) -> Value {
        let pages: Vec<Value> = self
            .page
            .iter()
            .map(|p| {
                json!({"name": PAGE, "id": p["id"], "kind": "webkit", "url": p["url"],
                    "title": p["title"], "agent": null, "live": true})
            })
            .collect();
        json!({"t": "agents", "pid": std::process::id(), "agents": [], "mainIdle": true,
            "browserPages": pages})
    }
}

/// Changes the browser and tells everyone.
fn change(shared: &Shared, f: impl FnOnce(&mut Fake)) {
    let mut fake = shared.0.lock().unwrap();
    f(&mut fake);
    let line = fake.snapshot();
    fake.streams.retain_mut(|s| writeln!(s, "{line}").is_ok());
    shared.1.notify_all();
}

fn frame(id: u64, seq: u64, shot: u64, title: &str) -> Value {
    json!({"id": id, "seq": seq, "shot": shot, "url": "http://localhost:3000/", "title": title,
        "loading": false, "back": false, "forward": false, "width": 800, "height": 600,
        "busy": false, "error": "", "dialog": null, "popup": null,
        "picture": format!("picture {shot}")})
}

fn look(shared: &Shared, cmd: &Value) -> Value {
    let (lock, changed) = &**shared;
    let wait = Duration::from_millis(cmd["wait"].as_u64().unwrap());
    let same = |f: &mut Fake| {
        f.page
            .as_ref()
            .is_some_and(|p| p["id"] == cmd["id"] && p["seq"] == cmd["after"])
    };
    let fake = changed
        .wait_timeout_while(lock.lock().unwrap(), wait, same)
        .unwrap()
        .0;
    let Some(page) = fake.page.as_ref().filter(|_| cmd["page"] == PAGE) else {
        return json!({"gone": true});
    };
    let mut page = page.clone();
    if page["id"] == cmd["id"] && page["shot"] == cmd["shot"] {
        page.as_object_mut().unwrap().remove("picture");
    }
    page
}

fn serve(mut stream: UnixStream, shared: &Shared) {
    {
        let mut fake = shared.0.lock().unwrap();
        let features: &[&str] = if fake.old { &[] } else { &["browser"] };
        let hello = json!({"t": "hello", "v": 1, "pid": std::process::id(), "features": features});
        if writeln!(stream, "{hello}\n{}", fake.snapshot()).is_err() {
            return;
        }
        fake.streams.push(stream.try_clone().unwrap());
    }
    let mut viewer = false;
    let lines = BufReader::new(stream.try_clone().unwrap()).lines();
    for line in lines.map_while(Result::ok) {
        let cmd: Value = serde_json::from_str(&line).unwrap();
        let mut reply = json!({"t": "reply", "rid": cmd["rid"], "ok": true});
        match cmd["t"].as_str().unwrap() {
            "browser_frame" => {
                if !viewer {
                    viewer = true;
                    shared.0.lock().unwrap().viewers += 1;
                }
                reply["value"] = look(shared, &cmd);
            }
            t if t.starts_with("browser_") => {
                let mut fake = shared.0.lock().unwrap();
                let here = fake.page.as_ref().is_some_and(|p| p["id"] == cmd["id"]);
                if !here {
                    reply["ok"] = json!(false);
                    reply["error"] = json!("the page was closed");
                } else if t == "browser_copy" {
                    reply["value"] = json!("copied text");
                }
                fake.acts.push(cmd);
            }
            _ => reply["snapshot"] = shared.0.lock().unwrap().snapshot(),
        }
        if writeln!(stream, "{reply}").is_err() {
            break;
        }
    }
    if viewer {
        shared.0.lock().unwrap().viewers -= 1;
    }
}

/// A session whose omp is a script that only says where its control endpoint is expected.
fn launch(sb: &Sandbox, client: &GatewayClient) -> (SessionKey, Shared) {
    let done = run(
        client,
        Mutation::Launch(LaunchSpec {
            agent_child: false,
            mux_name: Some("pages".into()),
            cwd: sb.proj(),
            session_path: None,
            label: "Pages".into(),
            argv: vec!["omp".into()],
            role: SessionRole::Session,
            copy_of: None,
            view: SessionView::Terminal,
        }),
    );
    let Ok(Done::Session(target, _)) = done else {
        panic!("{done:?}")
    };
    let ctl = wait_for("the control dir", STEP, || {
        let shown = std::fs::read_to_string(sb.agent().join("ctl-path")).ok()?;
        (!shown.trim().is_empty()).then(|| PathBuf::from(shown.trim()))
    });
    let shared = Shared::default();
    let listener = UnixListener::bind(ctl.join("ctl.sock")).unwrap();
    let served = shared.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            let shared = served.clone();
            std::thread::spawn(move || serve(stream, &shared));
        }
    });
    (target.key, shared)
}

fn install_script(sb: &Sandbox) {
    let bin = sb.root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let omp = bin.join("omp");
    std::fs::write(
        &omp,
        "#!/bin/sh\ncase \"$*\" in *--version*) echo omp/19.8.9; exit;; '--mode rpc'*) exit 1;; \
         esac\nprintf '%s\\n' \"$OMPDECK_CTL_DIR\" > \"$PI_CODING_AGENT_DIR/ctl-path\"\n\
         exec sleep 600\n",
    )
    .unwrap();
    std::fs::set_permissions(&omp, std::fs::Permissions::from_mode(0o700)).unwrap();
    let old = std::env::var_os("PATH").unwrap();
    let path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&old))).unwrap();
    // SAFETY: this case runs by itself, before any thread is started.
    unsafe { std::env::set_var("PATH", path) };
}

#[test]
fn a_page_is_shown_and_driven_only_by_who_looks_at_it() {
    if !support::isolated_device_test("a_page_is_shown_and_driven_only_by_who_looks_at_it") {
        return;
    }
    let sb = Sandbox::new("bp", OMP_CONFIG);
    sb.report_failures();
    install_script(&sb);
    let client = sb.client();
    wait_for("the gateway link", STEP, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    let (session, fake) = launch(&sb, &client);
    let pages = || {
        let list = client.state().controllers.get()?;
        let info = list.iter().find(|c| c.target.key == session)?;
        Some(info.browser_pages.clone())
    };
    let topic = Topic::Browser {
        session: session.clone(),
        page: PAGE.into(),
    };
    let view = || match client.state().topic(&topic)? {
        TopicValue::Browser(view) => Some(view),
        other => panic!("{other:?}"),
    };
    let shown = |what: &str, ok: &dyn Fn(&BrowserFrame) -> bool| {
        wait_for(what, STEP, || match view()? {
            BrowserView::Shown(frame) if ok(&frame) => Some(frame),
            _ => None,
        })
    };
    let act = |id, act| {
        client
            .browser(session.clone(), PAGE.into(), id, act)
            .wait(STEP)
            .expect("an answer")
    };
    let text = |text: &str| BrowserAct::Input {
        steps: vec![BrowserStep::Text { text: text.into() }],
    };
    let refused =
        |r: Result<_, GatewayError>| assert!(matches!(r, Err(GatewayError::Refused(_))), "{r:?}");

    // The agent opens a page: every client hears of it, none sees or touches it unasked.
    change(&fake, |f| f.page = Some(frame(7, 1, 1, "Start")));
    let list = wait_for("the page list", STEP, || pages().filter(|p| !p.is_empty()));
    assert_eq!(
        (list[0].name.as_str(), list[0].id, list[0].live),
        (PAGE, 7, true)
    );
    refused(act(7, text("too early")));
    assert_eq!(fake.0.lock().unwrap().viewers, 0);

    client.subscribe(topic.clone());
    let first = shown("the first picture", &|f| f.picture.is_some());
    assert_eq!(
        (first.id, first.width, first.picture.as_deref()),
        (7, 800., Some("picture 1"))
    );
    // A change that is not of the picture arrives with the last one.
    change(&fake, |f| f.page = Some(frame(7, 2, 1, "Loaded")));
    let next = shown("the new title", &|f| f.title == "Loaded");
    assert_eq!(next.picture.as_deref(), Some("picture 1"));

    // What the user does arrives in its order, with the page it was meant for.
    assert_eq!(act(7, text("a")).unwrap(), None);
    act(
        7,
        BrowserAct::Go {
            go: BrowserGo::Back,
        },
    )
    .unwrap();
    let copied = act(7, BrowserAct::Copy { cut: false }).unwrap();
    assert_eq!(copied.as_deref(), Some("copied text"));
    let acts: Vec<_> = std::mem::take(&mut fake.0.lock().unwrap().acts)
        .iter()
        .map(|a| (a["t"].clone(), a["page"].clone(), a["id"].clone()))
        .collect();
    let wanted = ["browser_input", "browser_go", "browser_copy"];
    assert_eq!(acts, wanted.map(|t| (json!(t), json!(PAGE), json!(7))));

    // Closed, and opened again under the same name: another page.
    change(&fake, |f| f.page = None);
    wait_for("the page to close", STEP, || {
        (view()? == BrowserView::Closed && pages()?.is_empty()).then_some(())
    });
    change(&fake, |f| f.page = Some(frame(8, 3, 3, "Again")));
    let again = shown("the new page", &|f| f.id == 8);
    assert_eq!(again.picture.as_deref(), Some("picture 3"));
    let stale = act(7, text("for the old one"));
    assert!(
        matches!(&stale, Err(GatewayError::Failed(e)) if e == "the page was closed"),
        "{stale:?}"
    );

    // Switched off, nothing is looked at or passed on, whoever asks.
    edit_settings(&client, |c| c.browser_view = false);
    wait_for("the view to end", STEP, || {
        (view()? == BrowserView::Closed && pages()?.is_empty()).then_some(())
    });
    wait_for("the view's connection to end", STEP, || {
        (fake.0.lock().unwrap().viewers == 0).then_some(())
    });
    refused(act(8, text("off")));
    edit_settings(&client, |c| c.browser_view = true);
    shown("the page again", &|f| f.id == 8);
    assert_eq!(pages().unwrap().len(), 1);

    // An earlier extension has no pictures; the user is told what helps.
    change(&fake, |f| {
        f.old = true;
        for s in f.streams.drain(..) {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    });
    let why = wait_for("the earlier extension", STEP, || match view()? {
        BrowserView::Unavailable(why) => Some(why),
        _ => None,
    });
    assert!(why.contains("Restart this session"), "{why}");

    client.unsubscribe(&topic);
    refused(act(8, text("not looking")));
    assert!(
        !fake
            .0
            .lock()
            .unwrap()
            .acts
            .iter()
            .any(|a| a["t"] == "browser_input" && a["id"] == 8)
    );
}
