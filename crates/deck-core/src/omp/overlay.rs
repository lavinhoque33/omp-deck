//! The settings overlay of the omp sessions OmpDeck launches: one YAML file, named last in each
//! session's `PI_CONFIG_FILES`. omp reads those files as settings layers after the user's own, so
//! a key set here wins for that process, and polls them (`fs.watchFile`, 500 ms, omp 19.2), so a
//! running session follows a rewrite.
//!
//! It carries what OmpDeck's settings decide for omp: while "Let sessions message each other" is
//! off, `task.crossInstance` (omp ≥ 19's agent messaging between omp instances, on by default
//! since 19.2; same-folder up to 19.2, across projects since 19.3)
//! is off too; otherwise the user's own messaging setting applies. While "Honor configured
//! subagent effort" is on, `task.capEffortAtParent` (omp ≥ 19.8.7) is off; otherwise the user's
//! own setting applies. Explicit memory profiles also set the idle lifetime and count limit for
//! newly spawned subagents.
//!
//! A profile that trims idle runtimes adds the comment line [`RUNTIME_TRIM`]`<seconds>`. omp
//! ignores it; OmpDeck's control extension (`assets/ompdeck-ctl.ts`) reads it from this file
//! after each quiet period, so a running session follows a rewrite and a session without the
//! line keeps a stock runtime.
//!
//! OmpDeck's headless `--mode rpc` helpers (forks, moves, deletes, logins, session commands) get
//! a second, static file instead ([`exclude_helper`]): omp ≥ 19.4 binds that messaging for rpc
//! runs too, and a short-lived helper is never a peer, whatever the toggle says.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::Omp;
use crate::config::{MemoryConfig, MemoryProfile};

/// The overlay's file name in the gateway's state directory.
pub const FILE_NAME: &str = "omp-overlay.yml";

/// The environment variable omp reads extra settings files from (path-list separated).
pub const CONFIG_FILES_ENV: &str = "PI_CONFIG_FILES";

/// Start of the comment line that opts a session's runtime into idle trimming, followed by the
/// quiet time in seconds.
pub const RUNTIME_TRIM: &str = "# ompdeck-runtime: trim=";

/// The helpers' file name in OmpDeck's data directory ([`data_file`]).
pub const HELPER_FILE_NAME: &str = "omp-helper-overlay.yml";

const HELPER: &str = concat!(
    "# Written by OmpDeck. Its headless omp helpers (forks, moves, deletes, logins) stay out\n",
    "# of omp's messaging between omp instances.\n",
    "task:\n",
    "  crossInstance: false\n",
);

/// Replace the whole layer together so changing one policy never drops the other.
pub fn write(
    path: &Path,
    allow_messages: bool,
    honor_subagent_effort: bool,
    handoff: &crate::config::HandoffConfig,
    memory: MemoryConfig,
    under_pressure: bool,
) -> io::Result<()> {
    let mut text = String::from("# Written by OmpDeck for its interactive sessions.\n");
    if handoff.enabled && !handoff.rules.is_empty() {
        if handoff.full_context {
            text.push_str("# ompdeck-handoff-full-context\n");
        }
        text.push_str("# ompdeck-handoff: ");
        text.push_str(&serde_json::to_string(&handoff.rules)?);
        text.push('\n');
    }
    let trim_secs = memory.policy(under_pressure).trim_secs;
    if memory.profile != MemoryProfile::Inherit && trim_secs != 0 {
        text.push_str(&format!("{RUNTIME_TRIM}{trim_secs}\n"));
    }
    let overrides = text.len();
    if !allow_messages {
        text.push_str("  crossInstance: false\n");
    }
    if honor_subagent_effort {
        text.push_str("  capEffortAtParent: false\n");
    }
    if memory.profile != MemoryProfile::Inherit {
        let policy = memory.policy(under_pressure);
        text.push_str(&format!(
            "  agentIdleTtlMs: {}\n  maxIdleAgents: {}\n",
            policy.agent_idle_secs * 1000,
            policy.max_idle_agents,
        ));
    }
    if text.len() == overrides {
        text.push_str("{}\n");
    } else {
        text.insert_str(overrides, "task:\n");
    }
    ensure(path, &text)
}

/// [`CONFIG_FILES_ENV`] for a session: the files this process inherited, then `overlay` last
/// (the last layer wins). `None` when the paths cannot be joined (a separator inside one).
pub fn config_files(overlay: &Path) -> Option<OsString> {
    let inherited = std::env::var_os(CONFIG_FILES_ENV).unwrap_or_default();
    let files = std::env::split_paths(&inherited)
        .filter(|p| !p.as_os_str().is_empty() && p != overlay)
        .chain(std::iter::once(overlay.to_path_buf()));
    std::env::join_paths(files).ok()
}

/// An OmpDeck-owned omp settings file (never `~/.omp`): `<data dir>/omp-deck/<name>`. The data
/// dir follows the environment `omp` is configured with ([`Omp::with_env`]) before the process
/// environment, so sandboxed runs stay sandboxed.
pub(crate) fn data_file(omp: &Omp, name: &str) -> PathBuf {
    let abs = |v: &OsString| Some(PathBuf::from(v)).filter(|p| p.is_absolute());
    let data = if cfg!(windows) {
        omp.env_value("APPDATA").and_then(abs)
    } else if cfg!(target_os = "macos") {
        omp.env_value("HOME")
            .and_then(abs)
            .map(|h| h.join("Library").join("Application Support"))
    } else {
        omp.env_value("XDG_DATA_HOME").and_then(abs).or_else(|| {
            omp.env_value("HOME")
                .and_then(abs)
                .map(|h| h.join(".local").join("share"))
        })
    };
    data.or_else(dirs::data_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("omp-deck")
        .join(name)
}

/// Writes `text` to `path` (private, creating its directory) unless it already says exactly that.
pub(crate) fn ensure(path: &Path, text: &str) -> io::Result<()> {
    if std::fs::read_to_string(path).is_ok_and(|t| t == text) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        crate::platform::create_private_dir_all(dir)?;
    }
    crate::platform::write_private(path, text.as_bytes())
}

/// Keeps the headless helper `cmd` (an `omp --mode rpc` spawned for `omp`) out of omp's messaging
/// between omp instances: names the helper file last in its [`CONFIG_FILES_ENV`] (the value `cmd`
/// already sets, else the inherited one). When the file cannot be written `cmd` stays as it is
/// (logged; the helper then follows the user's own setting).
pub(crate) fn exclude_helper(omp: &Omp, cmd: &mut Command) {
    let path = data_file(omp, HELPER_FILE_NAME);
    if let Err(e) = ensure(&path, HELPER) {
        log::warn!("cannot write {}: {e}", path.display());
        return;
    }
    let current = cmd
        .get_envs()
        .find(|(k, _)| *k == OsStr::new(CONFIG_FILES_ENV))
        .map(|(_, v)| v.map(OsStr::to_os_string))
        .unwrap_or_else(|| std::env::var_os(CONFIG_FILES_ENV))
        .unwrap_or_default();
    let files = std::env::split_paths(&current)
        .filter(|p| !p.as_os_str().is_empty() && *p != path)
        .chain(std::iter::once(path.clone()));
    match std::env::join_paths(files) {
        Ok(joined) => {
            cmd.env(CONFIG_FILES_ENV, joined);
        }
        Err(e) => log::warn!("cannot name {} for omp: {e}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_handoff_rules_get_full_context_until_opted_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let mut cfg: crate::config::HandoffConfig = serde_json::from_str(
            r#"{"enabled":true,"rules":{"p/a":{"targets":[{"model":"p/b","effort":null}],"session_fallback":false}}}"#,
        ).unwrap();
        let layer = |cfg: &crate::config::HandoffConfig| {
            write(&path, false, true, cfg, Default::default(), false).unwrap();
            std::fs::read_to_string(&path).unwrap()
        };
        assert!(layer(&cfg).contains("# ompdeck-handoff-full-context\n"));
        cfg.full_context = false;
        let reduced = layer(&cfg);
        assert!(!reduced.contains("handoff-full-context"));
        assert!(reduced.contains("p/b"));
        cfg.enabled = false;
        cfg.full_context = true;
        assert!(!layer(&cfg).contains("ompdeck-handoff"));
    }

    #[test]
    fn profile_changes_and_low_memory_do_not_override_messaging_or_leak_limits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let mut cfg = MemoryConfig {
            profile: MemoryProfile::Balanced,
            ..Default::default()
        };
        let trim = std::cell::Cell::new(None);
        let layer = |memory, enabled, low| {
            write(&path, enabled, false, &Default::default(), memory, low).unwrap();
            let yaml = std::fs::read_to_string(&path).unwrap();
            trim.set(
                yaml.lines()
                    .find_map(|line| line.strip_prefix(RUNTIME_TRIM))
                    .map(|secs| secs.parse::<u32>().unwrap()),
            );
            yaml.lines()
                .filter(|line| !line.starts_with('#'))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(
            layer(cfg, false, false),
            "task:\n  crossInstance: false\n  agentIdleTtlMs: 60000\n  maxIdleAgents: 3"
        );
        assert_eq!(trim.get(), Some(90));
        assert_eq!(
            layer(cfg, true, true),
            "task:\n  agentIdleTtlMs: 15000\n  maxIdleAgents: 1"
        );
        assert_eq!(trim.get(), Some(20), "low memory shortens the quiet time");
        assert_eq!(
            layer(cfg, true, false),
            "task:\n  agentIdleTtlMs: 60000\n  maxIdleAgents: 3"
        );
        cfg.profile = MemoryProfile::Custom;
        cfg.custom.agent_idle_secs = 0;
        cfg.custom.max_idle_agents = 0;
        cfg.custom.trim_secs = 0;
        assert_eq!(
            layer(cfg, true, true),
            "task:\n  agentIdleTtlMs: 0\n  maxIdleAgents: 0"
        );
        assert_eq!(
            trim.get(),
            None,
            "a disabled trim stays off under low memory"
        );
        cfg.profile = MemoryProfile::Performance;
        layer(cfg, true, false);
        assert_eq!(trim.get(), None);
        cfg.profile = MemoryProfile::Inherit;
        cfg.custom.trim_secs = 600;
        assert_eq!(layer(cfg, false, false), "task:\n  crossInstance: false");
        assert_eq!(trim.get(), None, "Use omp settings never trims");
        assert_eq!(layer(cfg, true, false), "{}");
    }

    #[test]
    fn honoring_subagent_effort_lifts_omps_cap_without_touching_other_policies() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let layer = |messages, honor| {
            write(
                &path,
                messages,
                honor,
                &Default::default(),
                Default::default(),
                false,
            )
            .unwrap();
            let yaml = std::fs::read_to_string(&path).unwrap();
            yaml.split_once('\n').unwrap().1.to_owned()
        };
        assert_eq!(layer(true, true), "task:\n  capEffortAtParent: false\n");
        assert_eq!(
            layer(false, true),
            "task:\n  crossInstance: false\n  capEffortAtParent: false\n"
        );
        assert_eq!(layer(true, false), "{}\n", "the user's omp setting applies");
    }
}
