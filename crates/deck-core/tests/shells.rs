//! The user's own shells on a real session host, in a namespace of this test: what runs in one is
//! known, it outlives the client that started it with everything it printed, and ending it ends
//! what it runs. Needs the `omp-deck-host` binary in the test profile dir (`cargo build -p
//! deck-host`); otherwise it returns early with a note.

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use deck_core::platform::ShellJob;
use deck_core::shell::{self, ShellInfo, Shells};
use deck_host::protocol::{AttachParams, Palette};
use deck_host::{AttachedRx, AttachedTx, HostEvent, Namespace};

struct Cleanup(Shells);

impl Drop for Cleanup {
    fn drop(&mut self) {
        for name in self.0.namespace().list() {
            let _ = self.0.end(&name);
        }
    }
}

/// `omp-deck-host` of this build: in the profile directory, an ancestor of the test executable.
fn host_exe() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    me.ancestors()
        .skip(1)
        .take(5)
        .map(|dir| dir.join("omp-deck-host"))
        .find(|exe| exe.is_file())
}

fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn attach(shells: &Shells, name: &str) -> (AttachedRx, AttachedTx) {
    let params = AttachParams {
        cols: 80,
        rows: 24,
        cell_width: 8,
        cell_height: 16,
        history_lines: 50_000,
        palette: Palette::default(),
    };
    deck_host::attach(shells.namespace(), name, params)
        .unwrap()
        .split()
}

/// Everything received until `text` is in it.
fn read_until(rx: &mut AttachedRx, text: &str) -> String {
    let mut seen = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_secs(15)).unwrap() {
            HostEvent::Snapshot(b) | HostEvent::Output(b) => seen.extend_from_slice(&b),
            other => panic!("waiting for {text:?}: {other:?}"),
        }
        let all = String::from_utf8_lossy(&seen);
        if all.contains(text) {
            return all.into_owned();
        }
    }
}

fn job(command: &str, background: bool) -> Option<ShellJob> {
    Some(ShellJob {
        command: command.to_owned(),
        background,
    })
}

fn children(pid: u32) -> Vec<u32> {
    std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
        .unwrap_or_default()
        .split_whitespace()
        .map(|p| p.parse().unwrap())
        .collect()
}

#[test]
fn a_shell_runs_on_until_it_is_ended() {
    let Some(exe) = host_exe() else {
        eprintln!("skipping: omp-deck-host not built next to the test profile");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    // SAFETY: this file holds a single test, so nothing else reads or writes the environment.
    unsafe {
        std::env::set_var("OMP_DECK_HOST_EXE", &exe);
        std::env::set_var("SHELL", "/bin/sh");
        // No start-up files of the user.
        std::env::set_var("HOME", &root);
        std::env::remove_var("ENV");
    }
    let (repo, tree) = (root.join("repo"), root.join("tree"));
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    std::fs::create_dir(&tree).unwrap();
    let sessions = format!("omp-deck-test-shells-{}", std::process::id());
    let shells = Shells::new(&sessions).unwrap();
    let _cleanup = Cleanup(shells.clone());
    let start = |dir: &Path| -> String {
        let name = shell::new_name(SystemTime::now());
        let spec = shell::spec(&name, dir).unwrap();
        deck_host::start(shells.namespace(), &spec, 80, 24).unwrap();
        name
    };
    let facts = |name: &str| -> ShellInfo { shells.get(name).expect("the shell answers") };

    let first = start(&repo);
    let info = facts(&first);
    assert_eq!((&info.dir, &info.now, &info.job), (&repo, &None, &None));
    assert_eq!(info.program, "sh");
    // Nothing that lists or controls sessions can meet it.
    assert!(Namespace::new(&sessions).unwrap().list().is_empty());

    // A command goes on after the client that typed it is gone.
    let (mut rx, tx) = attach(&shells, &first);
    tx.input(b"seq 1 3000; echo kept-$((40 + 2)); sleep 301\n")
        .unwrap();
    read_until(&mut rx, "kept-42");
    wait_for("the command in front", || {
        (facts(&first).job == job("sleep 301", false)).then_some(())
    });
    drop((rx, tx));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(facts(&first).job, job("sleep 301", false));

    // The next client gets the whole scrollback.
    let (mut rx, tx) = attach(&shells, &first);
    let replay = read_until(&mut rx, "kept-42");
    assert!(replay.contains("\n7\r") && replay.contains("\n2999\r"));
    tx.input(b"\x03").unwrap();
    wait_for("the interrupted command", || {
        facts(&first).job.is_none().then_some(())
    });
    tx.input(b"sleep 302 &\ncd sub\n").unwrap();
    wait_for("the background command", || {
        let info = facts(&first);
        (info.job == job("sleep 302", true) && info.now == Some(repo.join("sub"))).then_some(())
    });

    // A shell of another folder is in the way only while it works in this one.
    let second = start(&root);
    let (_rx, tx2) = attach(&shells, &second);
    tx2.input(format!("cd {}\n", tree.display()).as_bytes())
        .unwrap();
    wait_for("the other shell's folder", || {
        (facts(&second).now.as_ref() == Some(&tree)).then_some(())
    });
    assert!(shells.inside(&tree).is_empty());
    tx2.input(b"sleep 303\n").unwrap();
    let inside = wait_for("the busy shell", || shells.inside(&tree).pop());
    assert_eq!(inside.name, second);
    assert_eq!(shells.inside(&repo)[0].name, first);
    let names: Vec<String> = shells.list().into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, [first.clone(), second.clone()], "oldest first");

    // Ending one ends what it runs, in the background too, and leaves the other alone.
    let pid = shells.namespace().info(&first).unwrap().child_pid;
    let running = children(pid);
    assert_eq!(running.len(), 1);
    shells.end(&first).unwrap();
    wait_for("the background command to end", || {
        (!Path::new(&format!("/proc/{}", running[0])).exists()).then_some(())
    });
    assert!(shells.get(&first).is_none());
    assert!(shells.get(&second).is_some());
    shells.end(&first).expect("one that is gone is no error");

    // One that exits by itself is gone as well.
    tx2.input(b"\x03exit\n").unwrap();
    wait_for("the shell to exit", || {
        shells.list().is_empty().then_some(())
    });
}
