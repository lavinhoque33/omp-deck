//! What the user's shells run, from `/proc`, and how it is ended with them (Linux).
//!
//! Everything a shell starts stays in its terminal session unless it makes one of its own. A shell
//! gives each command a process group. What sits in the shell's own group is a command only when
//! the shell does not do that (`set +m`); most of the time it is a helper of the prompt, which
//! never writes to the terminal.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{ShellJob, ShellProcess, process_cwd};

/// The job-control facts of a process (`/proc/<pid>/stat`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Process {
    parent: u32,
    /// Its process group.
    group: i32,
    session: i32,
    /// The process group in the foreground of its terminal.
    foreground: i32,
    /// Clock ticks since boot.
    started: u64,
}

impl Process {
    /// `None` when it is gone or only waits to be reaped.
    fn read(pid: u32) -> Option<Process> {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // Fields after the `)` closing the (arbitrary) comm: state ppid pgrp session tty tpgid …
        let mut fields = stat[stat.rfind(')')? + 1..].split_ascii_whitespace();
        if matches!(fields.next()?, "Z" | "X") {
            return None;
        }
        Some(Process {
            parent: fields.next()?.parse().ok()?,
            group: fields.next()?.parse().ok()?,
            session: fields.next()?.parse().ok()?,
            foreground: fields.nth(1)?.parse().ok()?,
            started: fields.nth(13)?.parse().ok()?,
        })
    }
}

fn processes() -> HashMap<u32, Process> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return HashMap::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let pid = e.file_name().to_str()?.parse().ok()?;
            Some((pid, Process::read(pid)?))
        })
        .collect()
}

/// The command line of `pid`, its program without the folder; the process name when the kernel
/// shows none.
fn command_line(pid: u32) -> Option<String> {
    /// Enough for any label; a command line may be megabytes.
    const MAX: usize = 300;
    let raw = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let raw = &raw[..raw.len().min(4 * MAX)];
    let mut args = raw.split(|b| *b == 0).filter(|a| !a.is_empty());
    let Some(program) = args.next() else {
        let comm = fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        return Some(comm.trim().to_owned()).filter(|c| !c.is_empty());
    };
    let program = String::from_utf8_lossy(program);
    // A process that writes its own title has it whole in the first argument.
    let mut line = match program.rsplit_once('/') {
        Some((_, name)) if !program.contains(' ') && !name.is_empty() => name.to_owned(),
        _ => program.trim().to_owned(),
    };
    for arg in args {
        line.push(' ');
        line.push_str(&String::from_utf8_lossy(arg));
    }
    let line: String = line
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX)
        .collect();
    Some(line)
}

/// Whether a program of this file name is an interactive shell (`bash`, `zsh-5.9`).
fn is_shell(name: &str) -> bool {
    let name = name.trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-'));
    let name = name
        .strip_prefix('r')
        .filter(|n| *n == "bash")
        .unwrap_or(name);
    matches!(
        name,
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "ash"
            | "ksh"
            | "mksh"
            | "oksh"
            | "yash"
            | "tcsh"
            | "csh"
            | "nu"
            | "elvish"
            | "xonsh"
            | "pwsh"
            | "osh"
            | "ysh"
            | "busybox"
            | "toybox"
    )
}

/// Whether the shell has become another program (`exec npm run dev`). Another shell in its place
/// is one still, and so is a script: its interpreter runs, with the script's path.
fn replaced(shell: &ShellProcess<'_>) -> bool {
    let exe = match fs::read_link(format!("/proc/{}/exe", shell.pid)) {
        Ok(exe) => exe,
        // One that runs as somebody else does not show its file.
        Err(e) => return e.kind() == io::ErrorKind::PermissionDenied,
    };
    // An update replaced the file under the running program.
    let exe = exe.to_string_lossy();
    let exe = Path::new(exe.strip_suffix(" (deleted)").unwrap_or(&exe));
    let script = || {
        fs::read(format!("/proc/{}/cmdline", shell.pid)).is_ok_and(|args| {
            args.split(|b| *b == 0)
                .any(|arg| arg == shell.program.as_os_str().as_bytes())
        })
    };
    exe != shell.program
        && fs::canonicalize(shell.program).is_ok_and(|program| program != exe)
        && !exe
            .file_name()
            .is_some_and(|name| is_shell(&name.to_string_lossy()))
        && !script()
}

/// What a shell works on.
struct Work {
    /// A command has the terminal; else the shell is at its prompt.
    front: bool,
    /// The processes, the oldest first; those of the command in front when there is one.
    pids: Vec<u32>,
}

impl Work {
    fn of(shell: &ShellProcess<'_>, table: &HashMap<u32, Process>) -> Option<Work> {
        let own = table.get(&shell.pid)?;
        if replaced(shell) {
            return Some(Work {
                front: true,
                pids: vec![shell.pid],
            });
        }
        let front = own.foreground > 0 && own.foreground != own.group;
        let pids = Self::all(shell, own, table)
            .into_iter()
            .filter(|pid| !front || table[pid].group == own.foreground)
            .collect();
        Some(Work { front, pids })
    }

    /// Everything the shell runs, in front and behind.
    fn all(shell: &ShellProcess<'_>, own: &Process, table: &HashMap<u32, Process>) -> Vec<u32> {
        let output = |pid| fs::read_link(format!("/proc/{pid}/fd/1")).ok();
        let terminal = fs::read_link(format!("/proc/{}/fd/0", shell.pid)).ok();
        let mut found: HashSet<u32> = table
            .iter()
            .filter(|&(&pid, p)| {
                pid != shell.pid
                    && p.session == own.session
                    && (p.group != own.group || terminal.is_some() && output(pid) == terminal)
            })
            .map(|(&pid, _)| pid)
            .collect();
        // What such a command started with a session of its own.
        loop {
            let more: Vec<u32> = table
                .iter()
                .filter(|(pid, p)| found.contains(&p.parent) && !found.contains(pid))
                .map(|(&pid, _)| pid)
                .collect();
            if more.is_empty() {
                break;
            }
            found.extend(more);
        }
        let mut pids: Vec<u32> = found.into_iter().collect();
        // The first of a group is the command itself, also when the numbers started over.
        pids.sort_by_key(|pid| (table[pid].started, *pid));
        pids
    }

    /// Named after the first process that is not just the shell's copy of itself.
    fn job(&self, shell: &ShellProcess<'_>) -> Option<ShellJob> {
        let itself = command_line(shell.pid).filter(|_| self.pids != [shell.pid]);
        let mut first = None;
        let mut lines = self.pids.iter().filter_map(|pid| command_line(*pid));
        let command = lines
            .find(|line| {
                let copy = Some(line) == itself.as_ref();
                if copy {
                    first.get_or_insert_with(|| line.clone());
                }
                !copy
            })
            .or(first)
            .or_else(|| self.front.then(|| "a command".to_owned()))?;
        Some(ShellJob {
            command,
            background: !self.front,
        })
    }
}

pub fn shell_jobs(shells: &[ShellProcess<'_>]) -> Vec<Option<ShellJob>> {
    let table = processes();
    shells
        .iter()
        .map(|shell| Work::of(shell, &table)?.job(shell))
        .collect()
}

pub fn shell_command_in(
    shell: &ShellProcess<'_>,
    inside: &mut dyn FnMut(&Path) -> bool,
) -> Option<String> {
    let table = processes();
    let own = table.get(&shell.pid)?;
    let mut pids = Work::all(shell, own, &table);
    if replaced(shell) {
        pids.push(shell.pid);
    }
    let mut known = HashMap::<PathBuf, bool>::new();
    pids.retain(|pid| {
        process_cwd(*pid).is_some_and(|dir| *known.entry(dir).or_insert_with_key(|dir| inside(dir)))
    });
    if pids.is_empty() {
        return None;
    }
    Some(Work { front: true, pids }.job(shell)?.command)
}

/// A process no signal can miss: its number may be given to another one, this may not.
fn hold(pid: u32) -> io::Result<OwnedFd> {
    // SAFETY: pidfd_open takes a pid and flags, and returns a new descriptor or -1.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a descriptor the kernel just returned, owned by nothing else. It fits an int.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
}

fn signal(process: &OwnedFd, signal: i32) {
    // SAFETY: a live pidfd, no siginfo, no flags. One that is over makes this fail, nothing else.
    unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            process.as_raw_fd(),
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        );
    }
}

/// The processes still in the terminal session that `shell`, started at `born`, made; without the
/// shell itself. The number of a session is not given away while one is in it. A process of that
/// number that started at another time made a session of its own: then none is left of this one.
fn session(shell: u32, born: u64) -> Vec<OwnedFd> {
    let table = processes();
    if table.get(&shell).is_some_and(|p| p.started != born) {
        return Vec::new();
    }
    table
        .iter()
        .filter(|&(&pid, p)| pid != shell && u32::try_from(p.session) == Ok(shell))
        .filter_map(|(&pid, p)| {
            let held = hold(pid)
                .inspect_err(|e| {
                    if e.raw_os_error() != Some(libc::ESRCH) {
                        log::warn!("a command of a shell cannot be ended: {e}");
                    }
                })
                .ok()?;
            // Still the one from the table.
            Process::read(pid)
                .is_some_and(|now| (now.session, now.started) == (p.session, p.started))
                .then_some(held)
        })
        .collect()
}

pub fn end_with_jobs<E>(shell: u32, end: impl FnOnce() -> Result<(), E>) -> Result<(), E> {
    /// What the commands get to finish after the hang-up.
    const GRACE: Duration = Duration::from_secs(2);
    const LOOK: Duration = Duration::from_millis(30);
    /// How often what is left is ended by force: it may be starting more meanwhile.
    const ROUNDS: usize = 5;
    let leads = |p: &Process| u32::try_from(p.session) == Ok(shell);
    let own = Process::read(shell).filter(leads);
    end()?;
    let Some(own) = own else {
        return Ok(());
    };
    for job in session(shell, own.started) {
        signal(&job, libc::SIGHUP);
        // A suspended one only notices once it goes on.
        signal(&job, libc::SIGCONT);
    }
    let deadline = Instant::now() + GRACE;
    loop {
        if session(shell, own.started).is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(LOOK);
    }
    for _ in 0..ROUNDS {
        let left = session(shell, own.started);
        if left.is_empty() {
            break;
        }
        for job in &left {
            signal(job, libc::SIGKILL);
        }
        std::thread::sleep(LOOK);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    use super::*;

    #[test]
    fn shells_are_told_by_name() {
        for name in ["bash", "rbash", "zsh-5.9", "ksh93", "fish", "nu", "sh"] {
            assert!(is_shell(name), "{name}");
        }
        for name in ["node", "python3.13", "ssh", "tmux", "rush", "make"] {
            assert!(!is_shell(name), "{name}");
        }
    }

    /// A signal meant for what a shell left behind never reaches a session that got its number.
    #[test]
    fn a_session_is_told_by_when_its_shell_started() {
        let mut leader = Command::new("/bin/sh");
        leader
            .args(["-c", "sleep 60 & echo; wait"])
            .stdout(Stdio::piped());
        // SAFETY: setsid is async-signal-safe and touches no memory.
        unsafe {
            leader.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut leader = leader.spawn().unwrap();
        // The child is there once the line is.
        let mut line = [0; 1];
        std::io::Read::read_exact(leader.stdout.as_mut().unwrap(), &mut line).unwrap();
        let born = Process::read(leader.id()).unwrap().started;
        let others = session(leader.id(), born + 1);
        let own = session(leader.id(), born);
        assert!(others.is_empty());
        assert_eq!(own.len(), 1);

        let id = leader.id();
        let reaper = std::thread::spawn(move || {
            leader.kill().unwrap();
            leader.wait().unwrap();
        });
        end_with_jobs(id, || reaper.join()).unwrap();
        assert!(session(id, born).is_empty());
    }
}
