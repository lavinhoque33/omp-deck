//! The user's own shells: real interactive shells beside a conversation, for checking a build,
//! running a server or trying something by hand.
//!
//! They run on the OmpDeck session host like omp sessions do, so they survive a closed panel, a
//! gateway restart and a quit app until they are ended or exit. They live in a host namespace of
//! their own ([`Shells::new`]): everything that lists, stops, restarts or controls omp sessions
//! enumerates the session namespace and can never meet one.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use deck_host::{HostInfo, Namespace, SessionSpec};
use sha2::{Digest, Sha256};

use crate::mux;
use crate::platform::{self, ShellJob, ShellProcess};
use crate::sessions::abbreviate_home;
use crate::worktree::{canonical, lies_inside};

/// The shells of one OmpDeck profile. Cheap to clone; every method that reaches a shell blocks
/// (run them on workers).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shells {
    ns: Namespace,
}

/// One running shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellInfo {
    pub name: String,
    /// The folder it was started in.
    pub dir: PathBuf,
    /// The folder it is in now, when that is another one (Linux only).
    pub now: Option<PathBuf>,
    /// The shell's program name (`bash`).
    pub program: String,
    pub started: SystemTime,
    /// What it is running.
    pub job: Option<ShellJob>,
}

/// How a shell stands to a folder that is to be removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inside {
    /// Started there and at its prompt.
    Idle,
    /// Started there and running this, or running this there.
    Runs(String),
    /// It does not answer, so nobody can tell.
    Silent,
}

impl Shells {
    /// The shells that belong to the sessions of host namespace `host_ns`:
    /// `sh-<24 hex of its sha256>`, within the host's name rule and never equal to a session
    /// or gateway namespace.
    pub fn new(host_ns: &str) -> deck_host::Result<Shells> {
        let digest = Sha256::digest(host_ns.as_bytes());
        let hex: String = digest[..12].iter().map(|b| format!("{b:02x}")).collect();
        Ok(Shells {
            ns: Namespace::new(&format!("sh-{hex}"))?,
        })
    }

    pub fn namespace(&self) -> &Namespace {
        &self.ns
    }

    /// Shell `name` now; `None` when it is gone. An error when its host does not answer: it may
    /// run something.
    pub fn get(&self, name: &str) -> deck_host::Result<Option<ShellInfo>> {
        let info = match self.ns.info(name) {
            Ok(info) => info,
            Err(deck_host::Error::NotRunning(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let job = platform::shell_jobs(&[process(&info)]).pop().flatten();
        Ok(Some(shell_info(info, job)))
    }

    /// Every running shell, oldest first. One whose host does not answer in time is listed
    /// without its facts: it is alive, so nobody may take it for gone.
    pub fn list(&self) -> deck_host::Result<Vec<(String, Option<ShellInfo>)>> {
        let infos = self.ns.infos(Duration::from_secs(1))?;
        let known = || infos.iter().filter_map(|(_, info)| info.as_ref().ok());
        let shells: Vec<ShellProcess<'_>> = known().map(process).collect();
        let mut jobs = platform::shell_jobs(&shells).into_iter();
        let mut out: Vec<(String, Option<ShellInfo>)> = infos
            .into_iter()
            .map(|(name, info)| {
                let info = info.ok();
                let info = info.map(|info| shell_info(info, jobs.next().flatten()));
                (name, info)
            })
            .collect();
        out.sort_by(|(an, a), (bn, b)| {
            let key = |i: &Option<ShellInfo>| i.as_ref().map(|i| i.started);
            key(a).cmp(&key(b)).then_with(|| an.cmp(bn))
        });
        Ok(out)
    }

    /// The shells `dir` cannot be removed under without a thought: started in it, running
    /// something in it, or not telling (asked patiently). An idle shell that only went there is
    /// none of them.
    pub fn inside(&self, dir: &Path) -> deck_host::Result<Vec<(String, Inside)>> {
        let root = canonical(dir);
        let stands = |info: &HostInfo| {
            let shell = process(info);
            // A command may be somewhere else than the shell that started it.
            if let Some(command) =
                platform::shell_command_in(&shell, &mut |dir| lies_inside(dir, &root))
            {
                return Some(Inside::Runs(command));
            }
            if !lies_inside(&info.cwd, &root) {
                return None;
            }
            let job = platform::shell_jobs(&[shell]).pop().flatten();
            Some(job.map_or(Inside::Idle, |job| Inside::Runs(job.command)))
        };
        let infos = self.ns.infos(Duration::from_secs(5))?.into_iter();
        Ok(infos
            .filter_map(|(name, info)| match info {
                Ok(info) => Some((name, stands(&info)?)),
                Err(e) => {
                    log::warn!("shell {name} does not answer: {e}");
                    Some((name, Inside::Silent))
                }
            })
            .collect())
    }

    /// Ends a shell and everything it runs. One that is already gone is not an error.
    pub fn end(&self, name: &str) -> deck_host::Result<()> {
        match self.ns.info(name) {
            Ok(info) => platform::end_with_jobs(info.child_pid, || self.ns.kill(name)),
            Err(_) => self.ns.kill(name),
        }
    }
}

fn process(info: &HostInfo) -> ShellProcess<'_> {
    ShellProcess {
        pid: info.child_pid,
        program: Path::new(info.argv.first().map_or("", String::as_str)),
    }
}

fn shell_info(info: HostInfo, job: Option<ShellJob>) -> ShellInfo {
    let now = platform::process_cwd(info.child_pid).filter(|now| *now != info.cwd);
    let program = info
        .argv
        .first()
        .and_then(|p| Path::new(p).file_stem())
        .map_or_else(|| "shell".to_owned(), |s| s.to_string_lossy().into_owned());
    ShellInfo {
        name: info.name,
        dir: info.cwd,
        now,
        program,
        started: UNIX_EPOCH + Duration::from_millis(info.child_started_unix_ms),
        job,
    }
}

/// A name for a new shell.
pub fn new_name(now: SystemTime) -> String {
    let ms = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    format!("shell-{ms}-{}", std::process::id())
}

/// How to start shell `name` in `dir`: the user's own shell, interactive, with this process's
/// environment as a plain terminal program. Fails when `dir` is not a folder (a shell in another
/// place than the one it is shown for would mislead). Blocking (reads the file system).
pub fn spec(name: &str, dir: &Path) -> io::Result<SessionSpec> {
    if !dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} does not exist any more", abbreviate_home(dir)),
        ));
    }
    let (env_set, env_remove) = shell_env(|k| std::env::var(k).ok());
    Ok(SessionSpec {
        name: name.to_owned(),
        program: platform::user_shell(),
        args: Vec::new(),
        cwd: dir.to_path_buf(),
        env_set,
        env_remove,
        tsp: false,
    })
}

/// The environment of a shell: `(set, remove)`. Only the terminal identity is set. An omp the
/// user types there is not one OmpDeck started, so what OmpDeck gives its own sessions must not
/// leak in when OmpDeck itself was started from inside one of them.
fn shell_env(var: impl Fn(&str) -> Option<String>) -> (Vec<(String, String)>, Vec<String>) {
    let mut set = vec![
        ("TERM".to_owned(), "xterm-256color".to_owned()),
        ("COLORTERM".to_owned(), "truecolor".to_owned()),
        ("TERM_PROGRAM".to_owned(), "omp-deck".to_owned()),
    ];
    let mut remove: Vec<String> = mux::HOST_ENV_REMOVE
        .iter()
        .copied()
        .chain([
            "TERM_SESSION_ID",
            "OMPDECK_CTL_DIR",
            "OMPDECK_CTL_PIPE",
            "OMPDECK_CTL_TOKEN",
            "OMPDECK_TOOLS",
            "OMPDECK_CHECKPOINTS",
        ])
        .map(str::to_owned)
        .collect();
    if var("OMPDECK_CTL_DIR").is_some() || var("OMPDECK_CTL_PIPE").is_some() {
        remove.push(crate::omp::overlay::CONFIG_FILES_ENV.to_owned());
        remove.extend(mux::OMP_ENV.iter().map(|(k, _)| (*k).to_owned()));
    }
    // An AppImage's own launcher variables (zsh renames every command it runs after `ARGV0`) and
    // the bundle's folder on PATH mean nothing outside the bundle.
    if let Some(bundle) = var("APPDIR").filter(|d| !d.is_empty()) {
        remove.extend(["APPIMAGE", "APPDIR", "ARGV0", "OWD"].map(str::to_owned));
        if let Some(path) = var("PATH") {
            let kept = std::env::split_paths(&path).filter(|p| !p.starts_with(&bundle));
            if let Some(path) = std::env::join_paths(kept)
                .ok()
                .and_then(|p| p.into_string().ok())
            {
                set.push(("PATH".to_owned(), path));
            }
        }
    }
    (set, remove)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_namespace_is_apart_from_the_sessions_and_fits_the_host_rule() {
        let app = Shells::new(mux::HOST_NAMESPACE).unwrap();
        let longest = Shells::new(&"x".repeat(40)).unwrap();
        assert_eq!(app.namespace().as_str().len(), 27);
        assert!(app.namespace().as_str().starts_with("sh-"));
        assert_ne!(app.namespace(), longest.namespace());
    }

    #[test]
    fn a_shell_gets_no_omp_settings_from_the_session_ompdeck_was_started_in() {
        let (set, remove) = shell_env(|_| None);
        assert!(set.iter().all(|(k, _)| !k.starts_with("PI_")));
        assert!(remove.iter().any(|k| k == "TMUX"));
        // The user's own omp environment stays theirs.
        assert!(remove.iter().all(|k| !k.starts_with("PI_")));

        let nested = |k: &str| (k == "OMPDECK_CTL_DIR").then(|| "/run/d".to_owned());
        let (_, remove) = shell_env(nested);
        for k in ["PI_CONFIG_FILES", "PI_NOTIFICATIONS", "OMPDECK_CTL_DIR"] {
            assert!(remove.iter().any(|r| r == k), "{k}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_bundle_does_not_reach_into_the_shell() {
        let (set, remove) = shell_env(|k| match k {
            "APPDIR" => Some("/tmp/.mount_omp".to_owned()),
            "PATH" => Some("/tmp/.mount_omp/usr/bin:/usr/bin:/home/u/bin".to_owned()),
            _ => None,
        });
        assert!(remove.iter().any(|k| k == "ARGV0"));
        assert_eq!(
            set.iter().find(|(k, _)| k == "PATH").map(|(_, v)| &**v),
            Some("/usr/bin:/home/u/bin")
        );
    }

    #[test]
    fn a_missing_folder_starts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        let error = spec("shell-1", &gone).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        let spec = spec("shell-1", dir.path()).unwrap();
        assert_eq!(spec.cwd, dir.path());
        assert!(spec.program.is_absolute(), "{:?}", spec.program);
    }
}
