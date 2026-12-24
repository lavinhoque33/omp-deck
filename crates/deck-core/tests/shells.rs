//! The user's own shells on a real session host, in a namespace of this test: what runs in one is
//! known, it outlives the client that started it with everything it printed, and ending it ends
//! what it runs. Needs the `omp-deck-host` binary in the test profile dir (`cargo build -p
//! deck-host`); otherwise it returns early with a note.

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant, SystemTime};

use deck_core::platform::ShellJob;
use deck_core::shell::{self, Inside, ShellInfo, Shells};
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

/// The host of this build, and an environment without start-up files of the user. Every test
/// calls this first: nothing writes the environment after it.
fn ready() -> bool {
    static READY: LazyLock<bool> = LazyLock::new(|| {
        let Some(exe) = host_exe() else {
            eprintln!("skipping: omp-deck-host not built next to the test profile");
            return false;
        };
        // SAFETY: every test waits here before it reads the environment or starts a thread.
        unsafe {
            std::env::set_var("OMP_DECK_HOST_EXE", &exe);
            std::env::set_var("SHELL", "/bin/sh");
            std::env::set_var("HOME", "/nonexistent-omp-deck-test");
            std::env::remove_var("ENV");
        }
        true
    });
    *READY
}

/// The shells of one test and the folder it works in.
struct Bench {
    shells: Shells,
    sessions: String,
    root: PathBuf,
    _cleanup: Cleanup,
    _dir: tempfile::TempDir,
}

impl Bench {
    fn new(test: &str) -> Bench {
        let dir = tempfile::tempdir().unwrap();
        let sessions = format!("omp-deck-test-{test}-{}", std::process::id());
        let shells = Shells::new(&sessions).unwrap();
        Bench {
            root: std::fs::canonicalize(dir.path()).unwrap(),
            _dir: dir,
            _cleanup: Cleanup(shells.clone()),
            shells,
            sessions,
        }
    }

    fn start(&self, name: &str, dir: &Path) -> String {
        let name = format!("{}-{name}", shell::new_name(SystemTime::now()));
        let spec = shell::spec(&name, dir).unwrap();
        deck_host::start(self.shells.namespace(), &spec, 80, 24).unwrap();
        name
    }

    fn facts(&self, name: &str) -> ShellInfo {
        let answer = self.shells.get(name).expect("the shell answers");
        answer.expect("the shell runs")
    }

    fn inside(&self, dir: &Path) -> Vec<(String, Inside)> {
        self.shells.inside(dir).unwrap()
    }

    fn wait_for_job(&self, name: &str, wanted: Option<ShellJob>) {
        wait_for(&format!("{wanted:?}"), || {
            (self.facts(name).job == wanted).then_some(())
        });
    }
}

fn runs(name: &str, command: &str) -> (String, Inside) {
    (name.to_owned(), Inside::Runs(command.to_owned()))
}

#[test]
fn a_shell_runs_on_until_it_is_ended() {
    if !ready() {
        return;
    }
    let bench = Bench::new("shells");
    let (shells, root) = (&bench.shells, &bench.root);
    let (repo, tree) = (root.join("repo"), root.join("tree"));
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    std::fs::create_dir(&tree).unwrap();

    let first = bench.start("a", &repo);
    let info = bench.facts(&first);
    assert_eq!((&info.dir, &info.now, &info.job), (&repo, &None, &None));
    assert_eq!(info.program, "sh");
    // Nothing that lists or controls sessions can meet it.
    let sessions = Namespace::new(&bench.sessions).unwrap();
    assert!(sessions.list().is_empty());

    // A command goes on after the client that typed it is gone.
    let (mut rx, tx) = attach(shells, &first);
    tx.input(b"seq 1 3000; echo kept-$((40 + 2)); sleep 301\n")
        .unwrap();
    read_until(&mut rx, "kept-42");
    bench.wait_for_job(&first, job("sleep 301", false));
    drop((rx, tx));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(bench.facts(&first).job, job("sleep 301", false));

    // The next client gets the whole scrollback.
    let (mut rx, tx) = attach(shells, &first);
    let replay = read_until(&mut rx, "kept-42");
    assert!(replay.contains("\n7\r") && replay.contains("\n2999\r"));
    tx.input(b"\x03").unwrap();
    bench.wait_for_job(&first, None);
    tx.input(b"sleep 302 &\n(trap '' HUP; exec sleep 304) &\ncd sub\n")
        .unwrap();
    // One would end at a hang-up, if its shell passes that on. The other ignores it.
    let pid = shells.namespace().info(&first).unwrap().child_pid;
    let running = wait_for("both background commands", || {
        let mut found: Vec<(String, u32)> = children(pid)
            .into_iter()
            .filter_map(|child| {
                let line = std::fs::read(format!("/proc/{child}/cmdline")).ok()?;
                Some((String::from_utf8_lossy(&line).replace('\0', " "), child))
            })
            .collect();
        found.sort();
        let lines: Vec<&str> = found.iter().map(|(line, _)| line.trim()).collect();
        (lines == ["sleep 302", "sleep 304"]).then_some(found)
    });
    wait_for("the shell's folder", || {
        (bench.facts(&first).now == Some(repo.join("sub"))).then_some(())
    });
    // Which of them it is named after depends on which started first.
    let named = bench.facts(&first).job.expect("busy in the background");
    assert!(named.background, "{named:?}");
    assert!(["sleep 302", "sleep 304"].contains(&&*named.command));

    // A shell of another folder is in the way only while it works in this one.
    let second = bench.start("b", root);
    let (_rx, tx2) = attach(shells, &second);
    tx2.input(format!("cd {}\n", tree.display()).as_bytes())
        .unwrap();
    wait_for("the other shell's folder", || {
        (bench.facts(&second).now.as_ref() == Some(&tree)).then_some(())
    });
    assert!(bench.inside(&tree).is_empty());
    tx2.input(b"sleep 303\n").unwrap();
    wait_for("the busy shell", || {
        (bench.inside(&tree) == [runs(&second, "sleep 303")]).then_some(())
    });
    assert_eq!(bench.inside(&repo)[0].0, first);
    let list = shells.list().unwrap();
    let names: Vec<String> = list.into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, [first.clone(), second.clone()], "oldest first");

    // Ending one ends what it runs, in the background too, and leaves the other alone.
    shells.end(&first).unwrap();
    wait_for("the background commands to end", || {
        let gone = |(_, pid): &(String, u32)| !Path::new(&format!("/proc/{pid}")).exists();
        running.iter().all(gone).then_some(())
    });
    assert_eq!(shells.get(&first).unwrap(), None);
    assert_eq!(bench.facts(&second).job, job("sleep 303", false));
    shells.end(&first).expect("one that is gone is no error");

    // One that exits by itself is gone as well.
    tx2.input(b"\x03exit\n").unwrap();
    wait_for("the shell to exit", || {
        shells.list().unwrap().is_empty().then_some(())
    });
}

/// A command may be somewhere else than its shell, in no process group of its own, or in the
/// shell's place.
#[test]
fn whatever_a_shell_runs_is_seen_where_it_runs() {
    if !ready() {
        return;
    }
    let bench = Bench::new("where");
    let (home, tree) = (bench.root.join("home"), bench.root.join("tree"));
    for dir in [&home, &tree] {
        std::fs::create_dir(dir).unwrap();
    }
    let name = bench.start("a", &home);
    let (_rx, tx) = attach(&bench.shells, &name);
    let there = |command: &str| {
        wait_for(command, || {
            (bench.inside(&tree) == [runs(&name, command)]).then_some(())
        });
    };
    let go = tree.display();

    // In front, under a copy of the shell.
    tx.input(format!("(cd {go} && sleep 311; :)\n").as_bytes())
        .unwrap();
    there("sleep 311");
    tx.input(b"\x03").unwrap();
    bench.wait_for_job(&name, None);
    assert!(bench.inside(&tree).is_empty());
    // It was started in the other folder, so that one knows it as idle now.
    assert_eq!(bench.inside(&home), [(name.clone(), Inside::Idle)]);

    // In the background, behind a command that runs elsewhere.
    tx.input(format!("(cd {go} && sleep 312; :) &\nsleep 313\n").as_bytes())
        .unwrap();
    bench.wait_for_job(&name, job("sleep 313", false));
    there("sleep 312");
    tx.input(b"\x03kill %1\n").unwrap();
    bench.wait_for_job(&name, None);

    // Without a process group of its own.
    tx.input(b"set +m; sleep 314 &\n").unwrap();
    bench.wait_for_job(&name, job("sleep 314", true));
    tx.input(b"kill $!; set -m\n").unwrap();
    bench.wait_for_job(&name, None);
    // What writes elsewhere from there is a helper of the prompt.
    tx.input(b"set +m; sleep 315 >/dev/null 2>&1 &\ncd /\n")
        .unwrap();
    wait_for("the next command", || {
        (bench.facts(&name).now == Some("/".into())).then_some(())
    });
    assert_eq!(bench.facts(&name).job, None);
    tx.input(b"kill $!; set -m\n").unwrap();

    // Another shell in its place is one still, a command is not.
    tx.input(format!("exec {}\n", "/bin/bash --norc").as_bytes())
        .unwrap();
    tx.input(b"cd /tmp\n").unwrap();
    wait_for("the new shell", || {
        (bench.facts(&name).now == Some("/tmp".into())).then_some(())
    });
    assert_eq!(bench.facts(&name).job, None);
    tx.input(format!("cd {go} && exec sleep 316\n").as_bytes())
        .unwrap();
    there("sleep 316");
    assert_eq!(bench.facts(&name).job, job("sleep 316", false));
}

/// A stopped daemon, going on when this is dropped.
struct Stopped(libc::pid_t);

impl Stopped {
    fn new(pid: u32) -> Stopped {
        let pid = libc::pid_t::try_from(pid).unwrap();
        // SAFETY: a plain signal to a process this test started.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
        Stopped(pid)
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        // SAFETY: as above; it is stopped, so it still has its number.
        unsafe { libc::kill(self.0, libc::SIGCONT) };
    }
}

#[test]
fn a_shell_that_does_not_answer_is_neither_gone_nor_idle() {
    if !ready() {
        return;
    }
    let bench = Bench::new("silent");
    let (home, tree) = (bench.root.join("home"), bench.root.join("tree"));
    for dir in [&home, &tree] {
        std::fs::create_dir(dir).unwrap();
    }
    let name = bench.start("a", &home);
    let shells = &bench.shells;
    let stopped = Stopped::new(shells.namespace().info(&name).unwrap().daemon_pid);
    // Each of them gives up only after a while.
    std::thread::scope(|scope| {
        scope.spawn(|| shells.get(&name).expect_err("no answer is not gone"));
        scope.spawn(|| assert_eq!(shells.list().unwrap(), [(name.clone(), None)]));
        // It may have gone anywhere since.
        scope.spawn(|| assert_eq!(bench.inside(&tree), [(name.clone(), Inside::Silent)]));
    });
    drop(stopped);
    assert_eq!(bench.facts(&name).job, None);
}
