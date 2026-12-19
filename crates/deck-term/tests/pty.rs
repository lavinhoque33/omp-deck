//! PTY tests with real `sh -c` children and native input. Every wait is bounded.
#![cfg(unix)]

mod common;

use std::time::{Duration, Instant};

use common::{contains, poll_until, sh_quote, spawn_sh, wait_file};
use deck_term::Terminal;
use deck_term::input::{Mods, MouseButton};
use deck_term::native::{Hit, KeyEvent, Keyboard, Pointer};

#[test]
fn osc_title_reported() {
    let mut t = spawn_sh(r"printf '\033]0;hi\007'; sleep 5", false);
    let title = poll_until(&mut t, "title", |ev, _| ev.title_changed.clone());
    assert_eq!(title, "hi");
    assert_eq!(t.title(), Some("hi"));
}

#[test]
fn exit_code_reported_once() {
    let mut t = spawn_sh("exit 3", false);
    let code = poll_until(&mut t, "exit", |ev, _| ev.exited);
    assert_eq!(code, 3);
    assert_eq!(t.exit_code(), Some(3));
    assert!(t.is_exited());
    for _ in 0..30 {
        assert_eq!(t.poll().exited, None, "exit reported twice");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn child_exit_clears_held_run_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let release = dir.path().join("exit");
    let script = format!(
        r"printf '\033]7501;state=working\007'; while test ! -e {}; do sleep 0.01; done; exit 0",
        sh_quote(&release.display().to_string())
    );
    let mut t = spawn_sh(&script, false);
    poll_until(&mut t, "working report", |_, t| t.run_state());
    std::fs::write(&release, []).expect("release child");
    poll_until(&mut t, "child exit", |ev, _| ev.exited);
    assert_eq!(t.run_state(), None);
}

#[test]
fn osc11_da1_dsr_replies() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("replies");
    // DA1 (5 bytes) + DSR 6 at 1;1 (6) + OSC 11 reply (24) = 35 bytes.
    let script = format!(
        r"stty raw -echo; printf '\033]11;?\007\033[c\033[6n'; dd bs=1 count=35 of={} 2>/dev/null; sleep 5",
        sh_quote(&out.display().to_string())
    );
    let mut t = spawn_sh(&script, false);
    let data = wait_file(&mut t, &out, "replies", |d| d.len() >= 35);
    assert!(
        contains(&data, b"\x1b]11;rgb:2323/2626/2727\x07"),
        "{:?}",
        String::from_utf8_lossy(&data)
    );
    assert!(
        contains(&data, b"\x1b[?6c"),
        "{:?}",
        String::from_utf8_lossy(&data)
    );
    assert!(
        contains(&data, b"\x1b[1;1R"),
        "{:?}",
        String::from_utf8_lossy(&data)
    );
}

fn key(name: &'static str, mods: Mods) -> KeyEvent<'static> {
    typed_key(name, mods, None)
}

fn typed_key(name: &'static str, mods: Mods, text: Option<&'static str>) -> KeyEvent<'static> {
    KeyEvent::Key {
        name,
        physical: Some(name),
        pressed: true,
        repeat: false,
        mods,
        text,
    }
}

#[test]
fn resize_delivers_sigwinch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let size_file = dir.path().join("size");
    let ready = dir.path().join("ready");
    let script = format!(
        "trap 'stty size > {s}' WINCH; : > {r}; while :; do sleep 0.05; done",
        s = sh_quote(&size_file.display().to_string()),
        r = sh_quote(&ready.display().to_string()),
    );
    let mut t = spawn_sh(&script, false);
    wait_file(&mut t, &ready, "trap installed", |_| ready.exists());

    t.native_resize(100, 37, 8, 16);
    let first = wait_file(&mut t, &size_file, "first SIGWINCH", |d| {
        !d.is_empty() && d.ends_with(b"\n")
    });
    let first = String::from_utf8(first).expect("utf8");
    let (rows, cols) = parse_size(&first);
    assert!(
        rows > 5 && cols > 20 && (rows, cols) != (24, 80),
        "size after resize: {first:?}"
    );

    t.native_resize(50, 18, 8, 16);
    let second = wait_file(&mut t, &size_file, "second SIGWINCH", |d| {
        let s = String::from_utf8_lossy(d);
        s.ends_with('\n') && s.trim() != first.trim()
    });
    let (rows2, cols2) = parse_size(&String::from_utf8(second).expect("utf8"));
    assert!(
        rows2 < rows && cols2 < cols,
        "{rows2}x{cols2} vs {rows}x{cols}"
    );
}

fn parse_size(s: &str) -> (usize, usize) {
    let mut it = s
        .split_whitespace()
        .map(|n| n.parse::<usize>().expect("number"));
    (it.next().expect("rows"), it.next().expect("cols"))
}

/// Routes native key events into a PTY running `cat -v`.
fn native_keys_into_cat(prefix: &str, keys: &[KeyEvent<'_>], expect: &[u8]) {
    let (dir, mut t) = focused_cat(prefix);
    let out = dir.path().join("cat");
    Keyboard::default().route(&mut t, keys, Mods::NONE);
    let data = wait_file(&mut t, &out, "cat -v output", |d| d.len() >= expect.len());
    assert_eq!(
        String::from_utf8_lossy(&data),
        String::from_utf8_lossy(expect)
    );
}

#[test]
fn native_shift_enter_ctrl_v_legacy() {
    native_keys_into_cat(
        "",
        &[
            key("enter", Mods::SHIFT),
            key("v", Mods::CTRL),
            key("c", Mods::CTRL),
            typed_key("a", Mods::NONE, Some("a")),
            typed_key("a", Mods::ALT, Some("a")),
        ],
        // raw mode: Ctrl+C is data, not SIGINT.
        b"^M^V^Ca^[a",
    );
}

#[test]
fn native_shift_enter_kitty() {
    // The child requests kitty disambiguate (CSI > 1 u): the Term mode drives the encoder.
    native_keys_into_cat(
        r"\033[>1u",
        &[
            key("enter", Mods::SHIFT),
            key("v", Mods::CTRL),
            key("escape", Mods::NONE),
            key("enter", Mods::NONE),
        ],
        b"^[[13;2u^[[118;5u^[[27u^M",
    );
}

fn release(name: &'static str, mods: Mods) -> KeyEvent<'static> {
    KeyEvent::Key {
        name,
        physical: Some(name),
        pressed: false,
        repeat: false,
        mods,
        text: None,
    }
}

#[test]
fn native_direct_modify_other_keys() {
    // alacritty ignores `CSI > 4 ; 2 m`; the PTY wrapper tracks it, so modified keys use
    // modifyOtherKeys (lone Escape stays a plain ESC outside tmux).
    native_keys_into_cat(
        r"\033[>4;2m",
        &[
            key("enter", Mods::SHIFT),
            key("escape", Mods::NONE),
            key("a", Mods::new(true, false, true)),
            key("a", Mods::CTRL),
            key("enter", Mods::NONE),
        ],
        b"^[[27;2;13~^[^[[27;6;97~^A^M",
    );
}

#[test]
fn native_modify_other_keys_reset() {
    native_keys_into_cat(
        r"\033[>4;2m\033[>4m",
        &[key("enter", Mods::SHIFT), key("enter", Mods::NONE)],
        b"^M^M",
    );
}

#[test]
fn native_clipboard_shortcut_releases_swallowed_kitty() {
    // Flags 3 (disambiguate + event types): releases are reported, except for the local
    // clipboard shortcuts — also when Shift was let go before the letter.
    let ctrl_shift = Mods::new(true, false, true);
    native_keys_into_cat(
        r"\033[>3u",
        &[
            typed_key("a", Mods::NONE, Some("a")),
            release("a", Mods::NONE),
            key("c", ctrl_shift),
            release("c", Mods::CTRL),
            release("insert", Mods::SHIFT),
            release("v", ctrl_shift),
            key("enter", Mods::NONE),
            release("enter", Mods::NONE),
            key("b", Mods::CTRL),
        ],
        b"a^[[97;1:3u^M^[[98;5u",
    );
}

#[test]
fn focus_reports_once_per_transition() {
    let (dir, mut t) = focused_cat(r"\033[?1004h");
    let out = dir.path().join("cat");
    t.set_focused(true);
    t.set_focused(false);
    t.set_focused(false);
    t.set_focused(true);
    t.set_focused(true);
    t.set_focused(false);
    t.write(b"Z");
    let expect = b"^[[I^[[O^[[I^[[OZ";
    let data = wait_file(&mut t, &out, "focus reports", |d| d.ends_with(b"Z"));
    assert_eq!(
        String::from_utf8_lossy(&data),
        String::from_utf8_lossy(expect)
    );
}

#[test]
fn bracketed_paste_and_ctrl_v_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("cat");
    let ready = dir.path().join("ready");
    let script = format!(
        r"stty raw -echo; printf '\033[?2004h'; : > {r}; cat -v > {o}",
        r = sh_quote(&ready.display().to_string()),
        o = sh_quote(&out.display().to_string()),
    );
    let mut t = spawn_sh(&script, false);
    wait_file(&mut t, &ready, "child ready", |_| ready.exists());
    poll_until(&mut t, "bracketed paste enabled", |_, t| {
        t.paste_bytes("").is_some().then_some(())
    });
    t.write(
        &t.paste_bytes("hi\nthere\x1b[201~")
            .expect("bracketed paste"),
    );
    Keyboard::default().route(&mut t, &[key("v", Mods::CTRL)], Mods::NONE);
    let expect = b"^[[200~hi\nthere^[[201~^V";
    let data = wait_file(&mut t, &out, "paste", |d| d.len() >= expect.len());
    assert_eq!(
        String::from_utf8_lossy(&data),
        String::from_utf8_lossy(expect)
    );
}

/// `cat -v` child in raw mode after `prefix`, with terminal focus.
fn focused_cat(prefix: &str) -> (tempfile::TempDir, Terminal) {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("cat");
    let ready = dir.path().join("ready");
    let script = format!(
        r"stty raw -echo; printf '{prefix}\033]0;ready\007'; : > {r}; cat -v > {o}",
        r = sh_quote(&ready.display().to_string()),
        o = sh_quote(&out.display().to_string()),
    );
    let mut t = spawn_sh(&script, false);
    wait_file(&mut t, &ready, "child ready", |_| ready.exists());
    poll_until(&mut t, "mode prefix processed", |_, t| {
        (t.title() == Some("ready")).then_some(())
    });
    t.set_focused(true);
    (dir, t)
}

#[test]
fn hold_input_drops_user_input_but_not_write() {
    // Kitty flags 3: Ctrl+C has no 0x03 byte and releases are reported.
    let (dir, mut t) = focused_cat(r"\033[>3u");
    let mut keyboard = Keyboard::default();
    let ctrl_shift = Mods::new(true, false, true);
    t.hold_input_until(Instant::now() + Duration::from_secs(30));
    keyboard.route(
        &mut t,
        &[
            typed_key("a", Mods::NONE, Some("a")),
            key("c", Mods::CTRL),
            typed_key("enter", Mods::NONE, Some("t")),
            key("copy", Mods::NONE),
            key("paste", Mods::NONE),
            KeyEvent::Commit("i"),
            key("v", ctrl_shift),
            key("insert", Mods::SHIFT),
        ],
        Mods::NONE,
    );
    // Injected bytes are never held.
    t.write(b"W");
    assert_eq!(t.last_ctrl_c(), None, "held kitty Ctrl+C must not count");
    t.hold_input_until(Instant::now());
    keyboard.route(
        &mut t,
        &[
            // Releases of presses dropped while held are swallowed.
            release("a", Mods::NONE),
            release("c", Mods::CTRL),
            typed_key("b", Mods::NONE, Some("b")),
            release("b", Mods::NONE),
            key("enter", Mods::NONE),
        ],
        Mods::NONE,
    );
    let out = dir.path().join("cat");
    let expect = b"Wb^[[98;1:3u^M";
    let data = wait_file(&mut t, &out, "input after hold", |d| d.ends_with(b"^M"));
    assert_eq!(
        String::from_utf8_lossy(&data),
        String::from_utf8_lossy(expect)
    );
}

#[test]
fn release_within_hold_ends_held_key_bookkeeping() {
    // Kitty flags 3: releases are reported.
    let (dir, mut t) = focused_cat(r"\033[>3u");
    let mut keyboard = Keyboard::default();
    t.hold_input_until(Instant::now() + Duration::from_secs(30));
    // Press and release both dropped while held.
    keyboard.route(
        &mut t,
        &[
            typed_key("a", Mods::NONE, Some("a")),
            release("a", Mods::NONE),
        ],
        Mods::NONE,
    );
    t.hold_input_until(Instant::now());
    // A later legit pair is delivered whole.
    keyboard.route(
        &mut t,
        &[
            typed_key("a", Mods::NONE, Some("a")),
            release("a", Mods::NONE),
            key("enter", Mods::NONE),
        ],
        Mods::NONE,
    );
    let out = dir.path().join("cat");
    let data = wait_file(&mut t, &out, "input after hold", |d| d.ends_with(b"^M"));
    assert_eq!(String::from_utf8_lossy(&data), "a^[[97;1:3u^M");
}

#[test]
fn repeat_within_hold_keeps_release_of_earlier_press() {
    // Kitty flags 3: releases are reported.
    let (dir, mut t) = focused_cat(r"\033[>3u");
    let mut keyboard = Keyboard::default();
    // Pressed before the hold: delivered.
    keyboard.route(&mut t, &[typed_key("a", Mods::NONE, Some("a"))], Mods::NONE);
    t.hold_input_until(Instant::now() + Duration::from_secs(30));
    // Its auto-repeat while held is dropped and leaves no bookkeeping behind.
    keyboard.route(
        &mut t,
        &[KeyEvent::Key {
            name: "a",
            physical: Some("a"),
            pressed: true,
            repeat: true,
            mods: Mods::NONE,
            text: Some("a"),
        }],
        Mods::NONE,
    );
    t.hold_input_until(Instant::now());
    // The release after the hold matches the delivered press, so the child gets it.
    keyboard.route(
        &mut t,
        &[release("a", Mods::NONE), key("enter", Mods::NONE)],
        Mods::NONE,
    );
    let out = dir.path().join("cat");
    let data = wait_file(&mut t, &out, "input after hold", |d| d.ends_with(b"^M"));
    assert_eq!(String::from_utf8_lossy(&data), "a^[[97;1:3u^M");
}

#[test]
fn focus_report_after_lone_esc_sent_after_next_write() {
    let (dir, mut t) = focused_cat(r"\033[?1004h");
    t.write(b"\x1b");
    // Within the quiet time: deferred, then sent right after bytes that end the ESC.
    t.set_focused(false);
    t.write(b"x");
    // An out/in pair inside one quiet time cancels out.
    t.write(b"\x1b");
    t.set_focused(true);
    t.set_focused(false);
    t.write(b"Z");
    let out = dir.path().join("cat");
    let expect = b"^[[I^[x^[[O^[Z";
    let data = wait_file(&mut t, &out, "focus reports", |d| d.ends_with(b"Z"));
    assert_eq!(
        String::from_utf8_lossy(&data),
        String::from_utf8_lossy(expect)
    );
}

/// Click on app chrome (out), injected lone ESC, re-focus (in) within 1 ms: the child sees
/// ESC, then ≥ 100 ms of silence, then `ESC[I`.
#[test]
fn focus_in_deferred_after_lone_esc() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut t, out) = byte_logger(dir.path(), r"printf '\033[?1004h';");
    t.set_focused(true);
    let lines = |d: &[u8]| String::from_utf8_lossy(d).lines().count();
    wait_file(&mut t, &out, "focus-in report", |d| lines(d) >= 3);

    t.set_focused(false);
    let esc_at = wall_clock_us();
    t.write(b"\x1b");
    t.set_focused(true);
    let deadline = Instant::now() + common::TIMEOUT;
    let data = loop {
        t.poll();
        let data = std::fs::read(&out).unwrap_or_default();
        if lines(&data) >= 10 {
            break String::from_utf8(data).expect("utf8");
        }
        assert!(Instant::now() < deadline, "bytes so far: {data:?}");
        std::thread::sleep(Duration::from_millis(10));
    };
    let rows: Vec<(u128, &str)> = data
        .lines()
        .map(|l| {
            let (ts, byte) = l.split_once(' ').expect("timestamp + byte");
            (ts.parse().expect("µs timestamp"), byte)
        })
        .collect();
    let bytes: Vec<&str> = rows.iter().map(|r| r.1).collect();
    assert_eq!(
        bytes,
        ["27", "91", "73", "27", "91", "79", "27", "27", "91", "73"],
        "{data}"
    );
    assert_quiet_time(esc_at, rows[7].0, &data);
}

/// Wall-clock µs since the Unix epoch: the clock of bash's `EPOCHREALTIME` in [`byte_logger`].
fn wall_clock_us() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after 1970")
        .as_micros()
}

/// The lone-ESC quiet time (100 ms) is counted from the `write` call, so the first
/// terminal-generated byte must arrive ≥ 100 ms after `esc_at` (taken just before the
/// write). Measuring from the ESC's own arrival instead would subtract its delivery latency.
/// A missing deferral arrives within a few ms.
fn assert_quiet_time(esc_at: u128, reply_at: u128, data: &str) {
    let gap = reply_at.saturating_sub(esc_at);
    assert!(
        gap >= 100_000,
        "ESC write → first reply {gap} µs (< 100 ms)\n{data}"
    );
}

/// Spawns a fork-free bash loop logging every received byte as a `<µs timestamp> <byte value>`
/// line (reader-side timestamps track arrival closely); `before` runs after raw mode, before
/// the ready marker.
fn byte_logger(dir: &std::path::Path, before: &str) -> (deck_term::Terminal, std::path::PathBuf) {
    let out = dir.join("bytes");
    let ready = dir.join("ready");
    let script = format!(
        "LC_ALL=C; stty raw -echo; {before} : > {r}; \
         while IFS= read -r -n1 -d '' c; do \
         printf '%s %d\\n' \"${{EPOCHREALTIME/[.,]/}}\" \"'$c\" >> {o}; done",
        r = sh_quote(&ready.display().to_string()),
        o = sh_quote(&out.display().to_string()),
    );
    let mut t = common::spawn(deck_term::SpawnSpec {
        program: "bash".into(),
        args: vec!["-c".into(), script],
        cwd: std::env::temp_dir(),
        env: vec![("TERM".into(), "xterm-256color".into())],
        tmux_client: false,
    });
    wait_file(&mut t, &ready, "child ready", |_| ready.exists());
    std::thread::sleep(Duration::from_millis(200));
    (t, out)
}

/// Query replies (CPR, DA1 from the PTY thread; OSC 11 answered by `poll`) generated right
/// after an injected lone ESC wait out the quiet time, then arrive in query order.
#[test]
fn replies_deferred_after_lone_esc_in_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let go = dir.path().join("go");
    let trigger = format!(
        r"( while [ ! -e {g} ]; do sleep 0.005; done; printf '\033[6n\033[c\033]11;?\007' ) &",
        g = sh_quote(&go.display().to_string()),
    );
    let (mut t, out) = byte_logger(dir.path(), &trigger);
    let esc_at = wall_clock_us();
    t.write(b"\x1b");
    std::fs::write(&go, b"").expect("go marker");
    let replies: &[u8] = b"\x1b[1;1R\x1b[?6c\x1b]11;rgb:2323/2626/2727\x07";
    let lines = |d: &[u8]| String::from_utf8_lossy(d).lines().count();
    let data = wait_file(&mut t, &out, "replies", |d| lines(d) > replies.len());
    let data = String::from_utf8(data).expect("utf8");
    let rows: Vec<(u128, u8)> = data
        .lines()
        .map(|l| {
            let (ts, byte) = l.split_once(' ').expect("timestamp + byte");
            (
                ts.parse().expect("µs timestamp"),
                byte.parse().expect("byte"),
            )
        })
        .collect();
    let bytes: Vec<u8> = rows.iter().map(|r| r.1).collect();
    let mut expect = vec![0x1b];
    expect.extend_from_slice(replies);
    assert_eq!(bytes, expect, "{data}");
    assert_quiet_time(esc_at, rows[1].0, &data);
}

/// Bytes written in the same frame the terminal is dropped (more than the PTY buffer holds,
/// ending in `\r`) all reach the child before the hang-up.
#[test]
fn drop_right_after_write_delivers_input() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("cat");
    let ready = dir.path().join("ready");
    let script = format!(
        "stty raw -echo; : > {r}; cat > {o}",
        r = sh_quote(&ready.display().to_string()),
        o = sh_quote(&out.display().to_string()),
    );
    let mut t = spawn_sh(&script, false);
    wait_file(&mut t, &ready, "child ready", |_| ready.exists());
    std::thread::sleep(Duration::from_millis(200));
    let mut payload: Vec<u8> = b"0123456789abcdef".repeat(4096);
    payload.push(b'\r');
    t.write(&payload);
    drop(t);
    let deadline = Instant::now() + common::TIMEOUT;
    loop {
        let data = std::fs::read(&out).unwrap_or_default();
        if data.len() >= payload.len() {
            assert!(data == payload, "received {} bytes, differs", data.len());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "child got {} of {} bytes",
            data.len(),
            payload.len()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// [`deck_term::wait_detached`] returns once the detach worker of a terminal dropped with
/// input in flight has delivered it: the child holds every byte with no further waiting.
#[test]
fn wait_detached_joins_flush_worker() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("cat");
    let ready = dir.path().join("ready");
    let script = format!(
        "stty raw -echo; : > {r}; cat > {o}",
        r = sh_quote(&ready.display().to_string()),
        o = sh_quote(&out.display().to_string()),
    );
    let mut t = spawn_sh(&script, false);
    wait_file(&mut t, &ready, "child ready", |_| ready.exists());
    std::thread::sleep(Duration::from_millis(200));
    let payload: Vec<u8> = b"0123456789abcdef".repeat(4096);
    t.write(&payload);
    drop(t);
    let start = Instant::now();
    deck_term::wait_detached(common::TIMEOUT);
    assert!(start.elapsed() < common::TIMEOUT, "worker not joined");
    let data = std::fs::read(&out).unwrap_or_default();
    assert!(
        data == payload,
        "child got {} of {} bytes",
        data.len(),
        payload.len()
    );
}

/// With mouse reporting on (as under tmux), Ctrl+click on a plain URL opens it and a right click
/// only arms the context menu: neither reaches the child as a mouse report.
#[test]
fn ctrl_click_opens_plain_url_and_right_click_stays_local() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("cat");
    let ready = dir.path().join("ready");
    let script = format!(
        r"stty raw -echo; printf '\033[?1000hhttps://ex.io/a(b) tail'; : > {r}; cat -v > {o}",
        r = sh_quote(&ready.display().to_string()),
        o = sh_quote(&out.display().to_string()),
    );
    let mut t = spawn_sh(&script, false);
    wait_file(&mut t, &ready, "child ready", |_| ready.exists());
    poll_until(&mut t, "url on screen", |_, t| {
        t.screen_text().lines[0]
            .starts_with("https://")
            .then_some(())
    });
    let (cols, rows) = t.native_resize(80, 25, 8, 16);
    let at = Hit::at(20., 12., 8., 16., cols, rows);
    let mut pointer = Pointer::default();
    let opened = pointer.press(&mut t, MouseButton::Left, Mods::CTRL, at, 1);
    pointer.release(&mut t, MouseButton::Left, Mods::CTRL, at);
    assert_eq!(opened.as_deref(), Some("https://ex.io/a(b)"));
    pointer.press(&mut t, MouseButton::Right, Mods::NONE, at, 1);
    pointer.release(&mut t, MouseButton::Right, Mods::NONE, at);
    assert_eq!(pointer.menu_link(), Some("https://ex.io/a(b)"));
    Keyboard::default().route(
        &mut t,
        &[
            typed_key("z", Mods::NONE, Some("z")),
            key("enter", Mods::NONE),
        ],
        Mods::NONE,
    );
    let data = wait_file(&mut t, &out, "typed input", |d| d.ends_with(b"^M"));
    assert_eq!(String::from_utf8_lossy(&data), "z^M");
}
