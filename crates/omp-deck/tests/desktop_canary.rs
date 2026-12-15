//! Daily Linux gate: XTest → classic or GPUI chat → gateway → host → real omp → loopback model.
//! Xvfb allocates its own display. Never connect to the developer's display, even on setup failure.
#![cfg(target_os = "linux")]

#[path = "../../deck-core/tests/support/mod.rs"]
mod support;

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use serde_json::json;
use support::{FakeModel, Reply, TURN, fake_model, nodes, wait_for};
use x11rb::connection::Connection;
use x11rb::protocol::{xproto::*, xtest};

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "requires Xvfb, built host and gateway, and OMPDECK_TEST_OMP"]
fn native_window_edits_and_submits_a_multiline_prompt() {
    let omp = PathBuf::from(std::env::var_os("OMPDECK_TEST_OMP").expect("set OMPDECK_TEST_OMP"));
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let agent = home.join(".omp/agent");
    let project = home.join("project");
    let sessions = agent.join("sessions/project");
    let config = home.join(".config/omp-deck");
    for path in [&project, &sessions, &config] {
        fs::create_dir_all(path).unwrap();
    }
    let model = FakeModel::start(|_| Reply::text("desktop canary answered"));
    fs::write(agent.join("models.yml"), model.models_yml()).unwrap();
    fs::write(agent.join("config.yml"), "startup:\n  setupWizard: false\ncollab:\n  autoStart: off\nmodelRoles:\n  default: fake/fake-1\n").unwrap();
    fs::write(
        config.join("state.json"),
        r#"{"check_updates":false,"check_app_updates":false}"#,
    )
    .unwrap();
    let id = "01c00003-0000-4000-8000-000000000003";
    let file = sessions.join(format!("2026-01-01T10-00-00-000Z_{id}.jsonl"));
    let header = json!({"type":"session","version":3,"id":id,"timestamp":"2026-01-01T10:00:00.000Z","cwd":project});
    let msg = json!({"type":"message","id":"deadbeef","parentId":null,"message":{"role":"user","content":"sandbox conversation","timestamp":1}});
    fs::write(&file, format!("{header}\n{msg}\n")).unwrap();

    let mut xvfb = Process(
        Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "1440x960x24",
                "-nolisten",
                "tcp",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut number = String::new();
    BufReader::new(xvfb.0.stdout.take().unwrap())
        .read_line(&mut number)
        .unwrap();
    let display = format!(":{}", number.trim().parse::<u32>().expect("Xvfb display"));
    let (x, screen) = x11rb::connect(Some(&display)).unwrap();
    let setup = x.setup();
    let root = setup.roots[screen].root;
    let namespace = format!("omp-deck-test-{}", std::process::id());
    let ns = deck_host::Namespace::new(&namespace).unwrap();
    let name = deck_core::mux::session_name_for(id);
    let _strays = support::strays::Guard(home.to_owned());
    let gpui = std::env::var_os("OMPDECK_TEST_GPUI");
    let bin = gpui.as_ref().map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_omp-deck")),
        PathBuf::from,
    );
    let mut command = Command::new(&bin);
    command.env_clear();
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
        command.env("XDG_RUNTIME_DIR", runtime);
    }
    let mut app = Process(
        command
            .current_dir(&project)
            .env("HOME", home)
            .env("DISPLAY", display)
            .env("LANG", "C.UTF-8")
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}/no-bus", home.display()),
            )
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", omp.parent().unwrap().display()),
            )
            .env("OMP_DECK_HOST_NS", &namespace)
            .env("OMP_DECK_TMUX_SOCKET", &namespace)
            .env("OMP_DECK_HOST_EXE", bin.with_file_name("omp-deck-host"))
            .env("PI_CODING_AGENT_DIR", &agent)
            .arg("--sessions-root")
            .arg(agent.join("sessions"))
            .arg("--open")
            .arg(file)
            .spawn()
            .unwrap(),
    );
    let window = wait_for("the desktop window", TURN, || {
        assert!(app.0.try_wait().unwrap().is_none(), "desktop exited");
        query_tree(&x, root)
            .ok()?
            .reply()
            .ok()?
            .children
            .into_iter()
            .find(|&w| {
                get_window_attributes(&x, w)
                    .ok()
                    .and_then(|r| r.reply().ok())
                    .is_some_and(|a| a.map_state == MapState::VIEWABLE)
                    && get_geometry(&x, w)
                        .ok()
                        .and_then(|r| r.reply().ok())
                        .is_some_and(|g| g.width > 500)
            })
    });
    set_input_focus(&x, InputFocus::PARENT, window, x11rb::CURRENT_TIME)
        .unwrap()
        .check()
        .unwrap();
    let editor = || {
        let doc = deck_host::tsp_peek(&ns, &name).ok()?;
        nodes(&doc)
            .into_iter()
            .find(|(_, kind, p)| kind == "editor" && p["sendable"] == true)
            .map(|(_, _, p)| p["text"].as_str().unwrap_or_default().to_owned())
    };
    wait_for("the restored chat composer", TURN, editor);
    let first = setup.min_keycode;
    let mapping = get_keyboard_mapping(&x, first, setup.max_keycode - first + 1)
        .unwrap()
        .reply()
        .unwrap();
    let event = |symbol: u32, kind| {
        let offset = mapping
            .keysyms
            .chunks(mapping.keysyms_per_keycode as usize)
            .position(|group| group[0] == symbol)
            .expect("keysym in Xvfb layout");
        xtest::fake_input(&x, kind, first + offset as u8, 0, root, 0, 0, 0)
            .unwrap()
            .check()
            .unwrap();
    };
    let key = |sym| {
        event(sym, KEY_PRESS_EVENT);
        event(sym, KEY_RELEASE_EVENT);
    };
    if gpui.is_some() {
        // The GPUI launcher can fall back to classic after graphics initialization
        // fails. That must never satisfy the GPUI gate.
        let args = fs::read(format!("/proc/{}/cmdline", app.0.id())).unwrap();
        assert!(!args.split(|&b| b == 0).any(|arg| arg == b"--egui"));
        // Host readiness does not imply first paint. Only proceed when the
        // focused local field actually handled a selection and clipboard copy.
        let clipboard = intern_atom(&x, false, b"CLIPBOARD")
            .unwrap()
            .reply()
            .unwrap()
            .atom;
        let ctrl = |ch: char| {
            event(0xffe3, KEY_PRESS_EVENT);
            key(ch as u32);
            event(0xffe3, KEY_RELEASE_EVENT);
        };
        wait_for("GPUI composer owns the clipboard", TURN, || {
            if get_selection_owner(&x, clipboard).ok()?.reply().ok()?.owner != 0 {
                return Some(());
            }
            key('x' as u32);
            ctrl('a');
            ctrl('c');
            None
        });
        ctrl('a');
        // An ordinary local draft is not mirrored to omp until Insert. Exercise
        // a multiline paste-free handoff and replace the selected remote draft.
        for ch in "local".chars() {
            key(ch as u32);
        }
        event(0xffe1, KEY_PRESS_EVENT);
        key(0xff0d);
        event(0xffe1, KEY_RELEASE_EVENT);
        for ch in "draft".chars() {
            key(ch as u32);
        }
        event(0xffe3, KEY_PRESS_EVENT);
        event(0xffe1, KEY_PRESS_EVENT);
        key(0xff0d);
        event(0xffe1, KEY_RELEASE_EVENT);
        event(0xffe3, KEY_RELEASE_EVENT);
        wait_for("local draft inserted into omp", TURN, || {
            editor().filter(|s| s == "local\ndraft")
        });
        // The host publishes the text before the gateway releases Insert's
        // input hold. Wait for the remote editor to accept input, not a timer.
        wait_for("remote editor accepts input after Insert", TURN, || {
            if editor().is_some_and(|s| s.starts_with("local\ndraftx")) {
                return Some(());
            }
            key('x' as u32);
            None
        });
        ctrl('a');
    } else {
        // Host publication precedes the desktop's first paint. Send a harmless probe key until the
        // focused composer echoes it, then remove the probe before typing the assertion text.
        let mut sent = 0;
        let probe = wait_for("the attached desktop editor", TURN, || {
            if let Some(text) = editor().filter(|s| !s.is_empty()) {
                return Some(text);
            }
            key('x' as u32);
            sent += 1;
            None
        });
        assert!(probe.chars().all(|c| c == 'x'));
        // Count key presses, not just what was echoed so far: a slow frame can still have queued keys.
        for _ in 0..sent {
            key(0xff08); // BackSpace
        }
        wait_for("cleared editor", TURN, || editor().filter(String::is_empty));
    }
    for ch in "native".chars() {
        key(ch as u32);
    }
    wait_for("first line", TURN, || editor().filter(|s| s == "native"));
    event(0xffe1, KEY_PRESS_EVENT); // Shift_L
    key(0xff0d); // Return
    event(0xffe1, KEY_RELEASE_EVENT);
    for ch in "window".chars() {
        key(ch as u32);
    }
    wait_for("Shift+Enter inserted a newline", TURN, || {
        editor().filter(|s| s == "native\nwindow")
    });
    key(0xff0d);
    wait_for("the two lines together at the local model", TURN, || {
        model.find(0, |r| {
            fake_model::last_user_text(r).contains("native\nwindow")
        })
    });
    wait_for("the model reply in the session", TURN, || {
        let doc = deck_host::tsp_peek(&ns, &name).ok()?;
        nodes(&doc)
            .iter()
            .any(|(_, _, p)| p["text"] == "desktop canary answered")
            .then_some(())
    });
    assert!(app.0.try_wait().unwrap().is_none());
    ns.kill(&name).unwrap();
}
