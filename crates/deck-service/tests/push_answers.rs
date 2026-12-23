//! Pushes of a real gateway to a paired phone, with a scripted omp: held back while the user is
//! at the computer, and answered from the notification's own buttons.
#![cfg(unix)]

mod support;

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use deck_remote::api::{
    self, ApiError, DoneView, Op, OutcomeView, PushAnswer, PushPrefs, ReplyResult, Resp,
};
use deck_service::gateway::client::Link;
use deck_service::gateway::protocol::{Mutation, Permissions, RelayLink, SecretText};
use serde_json::{Value, json};
use support::device::{Device, OMP_CONFIG, Relay, STEP, Sandbox, pair, run, wait_for, wait_mobile};
use web_push_native::p256::elliptic_curve::sec1::ToEncodedPoint as _;
use web_push_native::{Auth, p256};

const SEED: &str = "push-seed";
const QUIET: Duration = Duration::from_millis(700);
const FEATURES: [&str; 2] = [api::FEATURE_S4, api::FEATURE_PUSH_ANSWERS];

/// A push service and the browser that subscribed to it.
struct Browser {
    port: u16,
    got: mpsc::Receiver<Vec<u8>>,
    secret: p256::SecretKey,
    auth: [u8; 16],
}

impl Browser {
    fn start() -> Browser {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, got) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(l) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = l.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; len];
                reader.read_exact(&mut body).unwrap();
                let answer = "HTTP/1.1 201 X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                (&stream).write_all(answer.as_bytes()).unwrap();
                if tx.send(body).is_err() {
                    return;
                }
            }
        });
        Browser {
            port,
            got,
            secret: p256::SecretKey::from_slice(&[7; 32]).unwrap(),
            auth: [9; 16],
        }
    }

    fn subscription(&self) -> Op {
        let point = self.secret.public_key().to_encoded_point(false);
        Op::PushSubscribe {
            endpoint: format!("http://127.0.0.1:{}/push/a", self.port),
            p256dh: URL_SAFE_NO_PAD.encode(point.as_bytes()),
            auth: URL_SAFE_NO_PAD.encode(self.auth),
        }
    }

    fn notification(&self) -> Value {
        let body = self.got.recv_timeout(STEP).expect("a push");
        let auth = Auth::clone_from_slice(&self.auth);
        let plain = web_push_native::decrypt(body, &self.secret, &auth).unwrap();
        serde_json::from_slice::<Value>(&plain).unwrap()["notification"].take()
    }

    fn quiet(&self) {
        if self.got.recv_timeout(QUIET).is_ok() {
            panic!("an unexpected push");
        }
    }
}

/// The scripted omp: its title is `title` in the agent dir, its live control is [`Omp::serve`].
fn install_script(sb: &Sandbox) {
    let bin = sb.root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let omp = bin.join("omp");
    std::fs::write(
        &omp,
        r#"#!/bin/sh
case "$*" in
  *--version*) printf 'omp/19.8.9\n'; exit;;
  '--mode rpc'*) exit 1;;
esac
printf '%s\n' "$OMPDECK_CTL_DIR" > "$PI_CODING_AGENT_DIR/ctl-path"
while :; do
  read -r title < "$PI_CODING_AGENT_DIR/title"
  printf '\033]0;%s\007' "$title"
  sleep 0.05
done
"#,
    )
    .unwrap();
    std::fs::set_permissions(&omp, std::fs::Permissions::from_mode(0o700)).unwrap();
    let old = std::env::var_os("PATH").unwrap();
    let path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&old))).unwrap();
    // SAFETY: this case runs by itself, before any thread is started.
    unsafe {
        std::env::set_var("PATH", path);
        std::env::set_var("OMP_DECK_PUSH_TEST_LOOPBACK", "1");
        std::env::set_var("OMP_DECK_TEST_PRESENCE", sb.root.join("presence"));
    }
}

/// The scripted omp's dialogs, oldest first, and the answers it took.
#[derive(Default)]
struct Dialogs {
    open: VecDeque<Value>,
    answers: Vec<Value>,
    streams: Vec<UnixStream>,
}

struct Omp {
    title: PathBuf,
    file: PathBuf,
    dialogs: Arc<Mutex<Dialogs>>,
}

fn snapshot(file: &std::path::Path, d: &Dialogs) -> Value {
    json!({"t": "agents", "pid": std::process::id(), "agents": [], "mainIdle": true,
        "sessionFile": file, "pendingUi": d.open})
}

impl Omp {
    fn start(sb: &Sandbox) -> Omp {
        let ctl = wait_for("the scripted session's control dir", STEP, || {
            let shown = std::fs::read_to_string(sb.agent().join("ctl-path")).ok()?;
            (!shown.trim().is_empty()).then(|| PathBuf::from(shown.trim()))
        });
        let omp = Omp {
            title: sb.agent().join("title"),
            file: sb
                .profile
                .sessions_root
                .join(format!("--proj--/{SEED}.jsonl")),
            dialogs: Arc::default(),
        };
        let listener = UnixListener::bind(ctl.join("ctl.sock")).unwrap();
        let (file, dialogs) = (omp.file.clone(), omp.dialogs.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let (file, dialogs) = (file.clone(), dialogs.clone());
                std::thread::spawn(move || serve(stream, &file, &dialogs));
            }
        });
        omp
    }

    fn title(&self, title: &str) {
        let tmp = self.title.with_extension("new");
        std::fs::write(&tmp, format!("{title}\n")).unwrap();
        std::fs::rename(tmp, &self.title).unwrap();
    }

    fn asks(&self, dialogs: &[Value]) {
        let mut d = self.dialogs.lock().unwrap();
        d.open = dialogs.iter().cloned().collect();
        let line = snapshot(&self.file, &d);
        for s in &mut d.streams {
            let _ = writeln!(s, "{line}");
        }
        drop(d);
        self.title(if dialogs.is_empty() {
            "π > proj"
        } else {
            "π ! proj"
        });
    }

    fn answers(&self) -> Vec<Value> {
        self.dialogs.lock().unwrap().answers.clone()
    }
}

fn serve(mut stream: UnixStream, file: &std::path::Path, dialogs: &Mutex<Dialogs>) {
    let hello = json!({"t": "hello", "v": 1, "pid": std::process::id(), "ui_hook": true});
    {
        let mut d = dialogs.lock().unwrap();
        if writeln!(stream, "{hello}\n{}", snapshot(file, &d)).is_err() {
            return;
        }
        d.streams.push(stream.try_clone().unwrap());
    }
    let lines = BufReader::new(stream.try_clone().unwrap()).lines();
    for line in lines.map_while(Result::ok) {
        let cmd: Value = serde_json::from_str(&line).unwrap();
        let mut reply = json!({"t": "reply", "rid": cmd["rid"], "ok": true});
        let mut d = dialogs.lock().unwrap();
        if cmd["t"] == "answer_ui" {
            assert_eq!(cmd["pid"], std::process::id());
            match d.open.iter().position(|ui| ui["id"] == cmd["id"]) {
                Some(at) => {
                    d.open.remove(at);
                    d.answers.push(json!([cmd["id"], cmd["value"]]));
                }
                None => {
                    reply["ok"] = json!(false);
                    reply["error"] = json!("no such request");
                }
            }
        }
        if writeln!(stream, "{reply}\n{}", snapshot(file, &d)).is_err() {
            return;
        }
    }
}

fn approval(id: u64, command: &str) -> Value {
    json!({"id": id, "kind": "approve",
        "approve": {"full": format!("Allow tool: bash\n{command}"), "command": command}})
}

fn unit(d: &mut Device, seq: &mut u64, op: Op) {
    let sent = op.journaled().then_some(*seq);
    let reply = d.call(&mut [], sent, op);
    assert!(matches!(reply, ReplyResult::Ok(_)), "{reply:?}");
    if sent.is_some() {
        d.outcome(&mut [], *seq, STEP);
        *seq += 1;
    }
}

/// The token behind the button `title`.
fn button(notification: &Value, title: &str) -> String {
    let actions = notification["actions"].as_array().expect("buttons");
    let action = actions.iter().find(|a| a["title"] == title);
    action.expect("the button")["action"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn press(d: &mut Device, token: &str) -> Result<PushAnswer, ApiError> {
    let op = Op::AnswerPush {
        token: token.to_owned(),
    };
    match d.call(&mut [], None, op) {
        ReplyResult::Ok(Resp::PushAnswered { result }) => Ok(result),
        ReplyResult::Err(e) => Err(e),
        r => panic!("{r:?}"),
    }
}

#[test]
fn a_question_reaches_the_phone_when_the_user_left_and_is_answered_there() {
    if !support::isolated_device_test(
        "a_question_reaches_the_phone_when_the_user_left_and_is_answered_there",
    ) {
        return;
    }
    let sb = Sandbox::new("pa", OMP_CONFIG);
    sb.report_failures();
    install_script(&sb);
    sb.seed_session(SEED);
    let presence = |s: &str| std::fs::write(sb.root.join("presence"), s).unwrap();
    presence("away");
    std::fs::write(sb.agent().join("title"), "π > proj\n").unwrap();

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
        manage: false,
    };
    let phone = pair(&client, &relay, "Phone", permissions);
    let other = pair(&client, &relay, "Other", permissions);

    let mut d = Device::connect_with(&relay, &phone, "Phone", &FEATURES);
    let mut seq = d.welcome.next_seq;
    let sent = seq;
    seq += 1;
    let resume = Op::Resume {
        session: SEED.into(),
    };
    d.call(&mut [], Some(sent), resume);
    let resumed = d.outcome(&mut [], sent, STEP);
    assert!(
        matches!(
            resumed,
            OutcomeView::Done {
                result: DoneView::Session { .. }
            }
        ),
        "{resumed:?}"
    );
    let omp = Omp::start(&sb);
    let browser = Browser::start();
    unit(&mut d, &mut seq, browser.subscription());
    // A window in front of the user: this computer can tell them itself.
    let focused = |focused| {
        client.set_client_state(deck_service::gateway::protocol::ClientState {
            focused,
            ..Default::default()
        });
    };
    focused(true);

    // Nobody at the computer: at once, but nothing of the question without a word from the user.
    omp.asks(&[approval(1, "cargo test")]);
    let plain = browser.notification();
    assert_eq!(plain["body"], "A session needs your attention");
    assert_eq!(plain.get("actions"), None);
    omp.asks(&[]);

    let prefs = PushPrefs {
        answers: Some(true),
        ..PushPrefs::default()
    };
    unit(&mut d, &mut seq, Op::PushPrefs { prefs });
    std::thread::sleep(QUIET);
    omp.asks(&[approval(2, "cargo test"), approval(3, "rm -r target")]);
    let asked = browser.notification();
    assert_eq!(asked["body"], "A session wants to run:\ncargo test");
    let allow = button(&asked, "Allow");
    // Its own phone only, and only for the dialog it showed.
    let mut stranger = Device::connect_with(&relay, &other, "Other", &FEATURES);
    assert_eq!(press(&mut stranger, &allow), Err(ApiError::Expired {}));
    drop(stranger);
    // The notification dials beside the app, which stays connected, and can do nothing else.
    let beside = [
        api::FEATURE_S4,
        api::FEATURE_PUSH_ANSWERS,
        api::FEATURE_ANSWER_ONLY,
    ];
    let mut tap = Device::connect_with(&relay, &phone, "Phone", &beside);
    let models = tap.call(&mut [], None, Op::Models {});
    assert!(
        matches!(models, ReplyResult::Err(ApiError::Unsupported {})),
        "{models:?}"
    );
    assert_eq!(press(&mut tap, &allow), Ok(PushAnswer::Answered));
    drop(tap);
    assert_eq!(press(&mut d, &allow), Ok(PushAnswer::Answered), "a repeat");
    let deny = button(&asked, "Deny");
    assert_eq!(press(&mut d, &deny), Ok(PushAnswer::Gone));
    assert_eq!(omp.answers(), [json!([2, "once"])]);
    // The dialog behind it has no event of its own.
    let next = browser.notification();
    assert_eq!(next["body"], "A session wants to run:\nrm -r target");
    let stale = button(&next, "Allow");
    omp.asks(&[approval(3, "rm -rf /")]);
    wait_for("the changed dialog", STEP, || {
        (press(&mut d, &stale) == Ok(PushAnswer::Gone)).then_some(())
    });
    assert_eq!(omp.answers().len(), 1);
    omp.asks(&[]);
    std::thread::sleep(QUIET);

    // At the computer: the phone stays quiet until they leave, and says nothing they answered.
    presence("here");
    std::thread::sleep(QUIET);
    omp.asks(&[approval(4, "make a")]);
    browser.quiet();
    omp.asks(&[]);
    std::thread::sleep(QUIET);
    presence("away");
    browser.quiet();
    presence("here");
    std::thread::sleep(QUIET);
    omp.asks(&[approval(5, "make b")]);
    browser.quiet();
    presence("away");
    assert_eq!(
        browser.notification()["body"],
        "A session wants to run:\nmake b"
    );
    omp.asks(&[]);
    std::thread::sleep(QUIET);

    // With no window in front (and no pop-ups in this sandbox) the phone tells them.
    presence("here");
    focused(false);
    std::thread::sleep(QUIET);
    omp.asks(&[approval(6, "make c")]);
    assert_eq!(
        browser.notification()["body"],
        "A session wants to run:\nmake c"
    );
    focused(true);
    omp.asks(&[]);
    std::thread::sleep(QUIET);

    // Turned off: at once, whoever is there.
    let prefs = PushPrefs {
        quiet: Some(false),
        ..PushPrefs::default()
    };
    unit(&mut d, &mut seq, Op::PushPrefs { prefs });
    omp.asks(&[approval(7, "make d")]);
    let undisturbed = browser.notification();
    assert_eq!(
        undisturbed["body"], "A session wants to run:\nmake d",
        "the answers stay on"
    );
}
