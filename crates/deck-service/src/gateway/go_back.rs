//! Going back to the release an update replaced (the kept copy is
//! [`deck_core::selfupdate::previous`]): what the kept release is asked first ([`check`], run by
//! the kept gateway itself), the replacement shared by the desktop's request
//! ([`super::protocol::Mutation::AppRollback`]) and the `rollback` command, and the commands
//! around it. The command is for a release whose window does not start.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use deck_core::selfupdate::previous::{Check, Kept, Store};
use deck_core::selfupdate::{self, Applied, InstallKind, UpdateError, is_newer};

use super::lifetime::{self, commit_setting, exit};
use super::remote::registry::{self, Registry};
use super::{
    GATEWAY_VERSION, MaintenancePurpose, Profile, StartupContext, engine, gateway_program,
};
use crate::settings::{Setting, SettingsService};

/// How long a session may take to answer which protocol it speaks.
const SESSION_PATIENCE: Duration = Duration::from_secs(2);

/// `profile` as the command-line flags every gateway command takes.
pub(super) fn profile_flags(profile: &Profile) -> Vec<OsString> {
    vec![
        "--settings".into(),
        profile.settings.clone().into(),
        "--sessions-root".into(),
        profile.sessions_root.clone().into(),
        "--ns".into(),
        profile.host_namespace.clone().into(),
    ]
}

/// What this release says about itself and `profile`. Only reads. A newer release asks this of
/// the release it replaced, so a file that must not be misread by an older build belongs here.
pub(super) fn check(profile: &Profile) -> Check {
    let me = format!("OmpDeck {GATEWAY_VERSION}");
    let mut problems = Vec::new();
    if let Err(e) = lifetime::read_mode(&profile.settings) {
        problems.push(format!(
            "{me} cannot read the current settings ({e}). Change that setting back first."
        ));
    }
    if let Err(e) = Registry::load(&profile.secrets_dir().join(registry::FILE)) {
        problems.push(format!("{me} cannot read the list of paired phones ({e})."));
    }
    let startup = StartupContext::path_in(&profile.state_dir());
    if let Err(e) = StartupContext::load(&startup)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        problems.push(format!("{me} cannot read {} ({e}).", startup.display()));
    }
    for (path, error) in engine::unreadable_state(profile) {
        problems.push(format!(
            "{me} cannot read {} ({error}). Move that file away to go back without it.",
            path.display()
        ));
    }
    let sessions = deck_host::Namespace::new(&profile.host_namespace)
        .and_then(|ns| ns.infos(SESSION_PATIENCE));
    match sessions {
        Ok(sessions) => problems.extend(session_problems(&me, &sessions)),
        Err(e) => problems.push(format!("{me} cannot list the running sessions ({e}).")),
    }
    Check {
        version: GATEWAY_VERSION.to_owned(),
        problems,
    }
}

/// What keeps the running sessions from working with `me`: those that speak another protocol,
/// and those that did not say which one (a session that is gone is not listed).
fn session_problems(
    me: &str,
    sessions: &[(String, deck_host::Result<deck_host::protocol::HostInfo>)],
) -> Vec<String> {
    let (foreign, silent): (Vec<_>, Vec<_>) = sessions
        .iter()
        .filter_map(|(_, info)| info.as_ref().err())
        .partition(|e| matches!(e, deck_host::Error::ProtocolMismatch { .. }));
    let them = |n: usize| match n {
        1 => ("a running session".to_owned(), "it"),
        n => (format!("{n} running sessions"), "them"),
    };
    let mut problems = Vec::new();
    if !foreign.is_empty() {
        let (sessions, them) = them(foreign.len());
        problems.push(format!(
            "{me} cannot connect to {sessions}. End {them} first."
        ));
    }
    if !silent.is_empty() {
        let (sessions, them) = them(silent.len());
        problems.push(format!(
            "{sessions} did not answer, so it is not known whether {me} can connect. Try again, \
             or end {them} first."
        ));
    }
    problems
}

/// The version to go back to from `installed`. An update that finished since the last look makes
/// the release it replaced that one.
pub(super) fn kept_version(kind: &InstallKind, installed: &str) -> Option<String> {
    Some(kept(&Store::of(kind)?, installed)?.version)
}

fn kept(store: &Store, installed: &str) -> Option<Kept> {
    if let Err(e) = store.settle(installed) {
        log::warn!("the replaced OmpDeck release is not kept: {e}");
    }
    store
        .kept()
        .filter(|kept| is_newer(installed, &kept.version))
}

/// A kept release that is intact and can work with what is there now.
struct Ready {
    store: Store,
    kept: Kept,
}

fn ready(kind: &InstallKind, installed: &str, profile: &Profile) -> Result<Ready, UpdateError> {
    let none = || UpdateError::Unsupported("no earlier release is kept on this computer".into());
    let store = Store::of(kind).ok_or_else(none)?;
    let kept = kept(&store, installed).ok_or_else(none)?;
    store.verify(&kept)?;
    store.fits(&kept, &profile_flags(profile))?;
    Ok(Ready { store, kept })
}

/// Installs the kept release over `installed` and stops offering `installed`. The caller keeps
/// new work out meanwhile (a maintenance barrier): what [`check`] saw has to stay true. Returns what
/// was installed and its version. Nothing was replaced when it fails; with
/// [`UpdateError::NeedsManual`] the user's command replaces it.
pub(super) fn run(
    kind: &InstallKind,
    installed: &str,
    profile: &Profile,
    settings: &SettingsService,
    progress: &dyn Fn(u64, Option<u64>),
) -> Result<(Applied, String), UpdateError> {
    let Ready { store, kept } = ready(kind, installed, profile)?;
    let result = store.restore(&kept, &profile_flags(profile), progress);
    if matches!(result, Ok(_) | Err(UpdateError::NeedsManual { .. })) {
        skip(settings, installed);
    }
    Ok((result?, kept.version))
}

/// The release the user left is not offered again until they check for updates, unless they
/// already skip a newer one.
fn skip(settings: &SettingsService, version: &str) {
    let newer = settings
        .snapshot()
        .config
        .skipped_app_version
        .as_deref()
        .is_some_and(|skipped| is_newer(skipped, version));
    if !newer
        && let Err(e) = commit_setting(settings, Setting::SkippedAppVersion(Some(version.into())))
    {
        log::warn!("OmpDeck {version} may be offered again: {e}");
    }
}

/// `check [--json]`.
pub(super) fn print_check(profile: &Profile, json: bool) -> i32 {
    let check = check(profile);
    if json {
        match serde_json::to_string(&check) {
            Ok(line) => println!("{line}"),
            Err(e) => {
                eprintln!("{e}");
                return exit::FAILED;
            }
        }
    } else if check.problems.is_empty() {
        println!("OmpDeck {} can work with this profile", check.version);
    } else {
        for problem in &check.problems {
            println!("{problem}");
        }
    }
    exit::OK
}

/// `keep <dir>`, run by an installer from its own bundle: copies the release installed in `dir`,
/// which that bundle is about to replace. It becomes the one to go back to when the installed
/// gateway starts ([`kept_version`]), so an installation that is given up changes nothing.
pub(super) fn keep(dir: &Path, profile: &Profile) -> i32 {
    let dir = dir.to_path_buf();
    let kind = if cfg!(windows) {
        InstallKind::WindowsDir { dir }
    } else {
        InstallKind::UserDir { dir }
    };
    let Some(store) = Store::of(&kind) else {
        eprintln!("this user has no data folder");
        return exit::FAILED;
    };
    match store.keep(GATEWAY_VERSION, &profile_flags(profile)) {
        Ok(Some(version)) => {
            println!(
                "OmpDeck {version} is copied; once {GATEWAY_VERSION} is installed, \
                 Settings > Updates can go back to it"
            );
            exit::OK
        }
        Ok(None) => exit::OK,
        Err(e) => {
            eprintln!("the installed release is not kept: {e}");
            exit::FAILED
        }
    }
}

/// Deletes the release kept for this installation (part of `uninstall`).
pub(super) fn forget() {
    if let Some(store) = Store::of(&selfupdate::detect())
        && let Err(e) = store.clear()
    {
        eprintln!("removing the kept release: {e}");
    }
}

/// `rollback`: goes back without the window. Drains the owner like an installer, replaces the
/// files and lets the restored gateway resume. Sessions keep running.
pub(super) fn rollback(profile: &Profile, timeout: Duration) -> i32 {
    let kind = selfupdate::detect();
    let Some(gateway) = gateway_program() else {
        eprintln!("cannot determine this gateway's program");
        return exit::FAILED;
    };
    // Before anything stops: a refusal changes nothing.
    let version = match ready(&kind, GATEWAY_VERSION, profile) {
        Ok(ready) => ready.kept.version,
        Err(e) => {
            eprintln!("cannot go back to the previous release: {e}");
            return exit::FAILED;
        }
    };
    eprintln!("going back from OmpDeck {GATEWAY_VERSION} to {version}");
    let drained = lifetime::drain(profile, MaintenancePurpose::Update, timeout);
    if drained != exit::OK {
        eprintln!("nothing was replaced");
        lifetime::resume(profile);
        return drained;
    }
    let settings = SettingsService::open(profile.settings.clone());
    if let Err(e) = run(&kind, GATEWAY_VERSION, profile, &settings, &|_, _| {}) {
        eprintln!("going back to OmpDeck {version} failed: {e}");
        lifetime::resume(profile);
        return exit::FAILED;
    }
    // The restored gateway repairs its own startup files and supervision.
    let (program, args) = gateway.command(["resume".to_owned()]);
    let resumed = std::process::Command::new(&program)
        .args(&args)
        .args(profile_flags(profile))
        .status();
    if !resumed.as_ref().is_ok_and(|status| status.success()) {
        eprintln!(
            "OmpDeck {version} is installed, but its gateway did not resume ({}). Run '{} {}'.",
            resumed.map_or_else(|e| e.to_string(), |status| status.to_string()),
            program.display(),
            args.join(" ")
        );
        return exit::FAILED;
    }
    println!("OmpDeck {version} is installed. Restart OmpDeck to use it.");
    exit::OK
}
