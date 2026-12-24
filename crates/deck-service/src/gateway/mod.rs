//! The per-user gateway: one headless owner of every session controller, settings writer,
//! notification pipeline and long job, reached by native clients over private local IPC.
//!
//! - [`protocol`]: versioned handshake, typed requests/results/events and binary terminal frames.
//! - [`server`]: the singleton owner (`omp-deck-gateway serve`): listener, connections, lifetime.
//! - [`client`]: [`client::GatewayClient`], the asynchronous native client, and per-session
//!   frontend links for `deck_term::Terminal::frontend`.
//! - [`jobs`]: the typed executors of every operation family over the real core/service code.
//! - [`journal`]: the private durable record of accepted mutations (never replayed).
//! - [`lifetime`]: modes, OS supervision (`omp-deck-gateway supervise`) and the maintenance barrier.
//! - `go_back`: going back to the release an update replaced.
//! - [`running`]: which backend sessions are alive and what they hold.
//! - [`desktop`]: the OS notification adapter (delivery and activation, never classification).
//! - [`remote`]: mobile access: the gateway key, relay settings, paired devices, the pairing
//!   window and the relay link thread.
//!
//! Identity: one owner per user and base host namespace ([`GatewayId`]). The profile (settings
//! file, sessions root) is part of the handshake, not of the identity: a client with another
//! profile is refused instead of starting a second owner that would displace the same backend
//! sessions.

pub mod activation;
pub mod cli;
pub mod client;
pub mod desktop;
mod engine;
mod go_back;
pub mod jobs;
pub mod journal;
pub mod lifetime;
pub mod login_env;
mod presence;
pub mod protocol;
pub mod push;
pub mod remote;
pub mod running;
pub mod server;
mod wire;

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Name of the gateway executable (without the Windows `.exe`).
pub const GATEWAY_BIN: &str = "omp-deck-gateway";
/// Name of the app executable (without the Windows `.exe`).
pub const APP_BIN: &str = "omp-deck";
/// First argument that makes the app (or the AppImage's `AppRun`) run the gateway command line
/// ([`cli::main`]) instead of the window.
pub const GATEWAY_FLAG: &str = "--gateway";
/// Environment override of the gateway executable (tests, sandboxes).
pub const GATEWAY_EXE_ENV: &str = "OMP_DECK_GATEWAY_EXE";
/// Version of this gateway build (handshakes compare it).
pub const GATEWAY_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Endpoint name of the owner inside the gateway namespace.
pub const OWNER_ENDPOINT: &str = "owner";
/// Endpoint name of the supervisor (its singleton lock) inside the gateway namespace.
pub const SUPERVISOR_ENDPOINT: &str = "supervisor";

/// The singleton identity: `gw-<24 hex of sha256(base host namespace)>`. Bounded (fits the host
/// namespace rule) and disjoint from every session-host namespace, so host enumeration never
/// probes the gateway and the gateway never shadows a session namespace.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GatewayId(String);

impl GatewayId {
    pub fn for_host_namespace(host_ns: &str) -> GatewayId {
        let digest = Sha256::digest(host_ns.as_bytes());
        let hex: String = digest[..12].iter().map(|b| format!("{b:02x}")).collect();
        GatewayId(format!("gw-{hex}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The gateway's endpoint namespace.
    pub fn namespace(&self) -> deck_host::Result<deck_host::Namespace> {
        deck_host::Namespace::new(&self.0)
    }
}

/// Which settings and sessions an owner serves. Compared in every handshake: an owner never
/// silently serves another profile, and a client never falls back to a default root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// Base host namespace (the backend sessions this owner controls).
    pub host_namespace: String,
    /// The settings file (`state.json`).
    pub settings: PathBuf,
    /// omp's sessions directory.
    pub sessions_root: PathBuf,
}

impl Profile {
    /// The default profile of this user: the production host namespace (or the test override),
    /// the default settings file and omp's resolved sessions root.
    pub fn default_for_user() -> Profile {
        Profile {
            host_namespace: deck_core::mux::host_namespace(),
            settings: deck_core::config::config_dir().join("state.json"),
            sessions_root: deck_core::sessions::SessionsRoot::resolve().path,
        }
    }

    pub fn id(&self) -> GatewayId {
        GatewayId::for_host_namespace(&self.host_namespace)
    }

    /// The application root the settings file lives in (OmpDeck's config directory).
    pub fn app_root(&self) -> PathBuf {
        self.settings
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    }

    /// The gateway's private persistent directory for this identity:
    /// `<app root>/gateway/<gateway id>`.
    pub fn state_dir(&self) -> PathBuf {
        gateway_root(&self.app_root()).join(self.id().as_str())
    }

    /// Where the mobile secrets live (`remote.key`, `relay.json`, `devices.json`,
    /// `relay-epoch`): device-local, never in a roaming profile. Unix: [`Profile::state_dir`].
    /// Windows: the state dir moved from Roaming to Local AppData when the app root lies under
    /// `%APPDATA%` (the default profile: `%LOCALAPPDATA%\omp-deck\gateway\<id>`); a profile
    /// rooted elsewhere (tests, a custom settings path) keeps them in its own state dir.
    pub fn secrets_dir(&self) -> PathBuf {
        #[cfg(windows)]
        let (roaming, local) = (dirs::config_dir(), dirs::data_local_dir());
        #[cfg(not(windows))]
        let (roaming, local) = (None, None);
        gateway_root(&local_root(&self.app_root(), roaming, local)).join(self.id().as_str())
    }

    /// `true` when both name the same files (paths compared as given and canonicalized; a file
    /// that does not exist yet, like a fresh `state.json`, is compared through its directory).
    pub fn same_as(&self, other: &Profile) -> bool {
        fn resolved(p: &Path) -> Option<PathBuf> {
            std::fs::canonicalize(p).ok().or_else(|| {
                let name = p.file_name()?;
                let parent = p.parent().filter(|d| !d.as_os_str().is_empty())?;
                Some(std::fs::canonicalize(parent).ok()?.join(name))
            })
        }
        fn same(a: &Path, b: &Path) -> bool {
            a == b || matches!((resolved(a), resolved(b)), (Some(x), Some(y)) if x == y)
        }
        self.host_namespace == other.host_namespace
            && same(&self.settings, &other.settings)
            && same(&self.sessions_root, &other.sessions_root)
    }
}

/// `<app root>/gateway`: the parent of every identity's state directory and of the bundle-wide
/// maintenance marker.
pub fn gateway_root(app_root: &Path) -> PathBuf {
    app_root.join("gateway")
}

/// `app_root` moved from the `roaming` base to the `local` base when it lies under `roaming`;
/// otherwise (or without both bases) `app_root` itself.
fn local_root(app_root: &Path, roaming: Option<PathBuf>, local: Option<PathBuf>) -> PathBuf {
    match (roaming, local) {
        (Some(roaming), Some(local)) => app_root
            .strip_prefix(&roaming)
            .map_or_else(|_| app_root.to_path_buf(), |rest| local.join(rest)),
        _ => app_root.to_path_buf(),
    }
}

/// Creates `dir` (and parents) owner-only.
pub(crate) fn private_dir(dir: &Path) -> io::Result<()> {
    deck_core::platform::create_private_dir_all(dir)
}

/// Creates the secrets dir (and parents) with [`deck_core::platform::create_secret_dir_all`]:
/// owner-only on Unix, a protected user + SYSTEM access list on Windows.
pub(crate) fn secret_dir(dir: &Path) -> io::Result<()> {
    deck_core::platform::create_secret_dir_all(dir)
}

/// Writes `bytes` to `path` owner-only and atomically.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        private_dir(parent)?;
    }
    deck_core::platform::write_private(path, bytes)
}

/// Environment variables a fresh-login owner needs to find the same omp and roots the GUI saw.
/// Values only, never credentials: tokens/API keys are not listed and stay in omp's own
/// credential store. Never the login-scoped display/bus variables ([`login_env::LOGIN_ENV`]):
/// those of the login that enabled the gateway go stale with the next one.
pub const STARTUP_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    "TMP",
    "TEMP",
    "SHELL",
    "PI_CONFIG_DIR",
    "PI_CODING_AGENT_DIR",
    "PI_CONFIG_FILES",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "XDG_DATA_DIRS",
    "XDG_CONFIG_DIRS",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "SYSTEMROOT",
    "PATHEXT",
    "COMSPEC",
    "OMP_DECK_TMUX_SOCKET",
    "OMP_DECK_HOST_NS",
    "OMP_DECK_HOST_EXE",
    GATEWAY_EXE_ENV,
    // Firebase file paths, never their contents.
    push::fcm::CREDENTIALS_ENV,
    push::ANDROID_CONFIG_ENV,
];

/// A program plus its leading arguments. AppImage: the stable image file and `--gateway` (its
/// `AppRun` dispatches to the bundled gateway inside a mount of its own), never a path inside
/// another process's ephemeral mount.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl Program {
    /// This program with `more` arguments after its own.
    pub fn command(&self, more: impl IntoIterator<Item = String>) -> (PathBuf, Vec<String>) {
        let mut args = self.args.clone();
        args.extend(more);
        (self.program.clone(), args)
    }
}

/// The running AppImage file, when this process runs from one (`$APPIMAGE` set by its runtime
/// and the executable inside `$APPDIR`).
fn appimage() -> Option<PathBuf> {
    let image = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty())?;
    let appdir = std::env::var_os("APPDIR").filter(|v| !v.is_empty())?;
    let me = std::env::current_exe().ok()?;
    me.starts_with(&appdir).then(|| PathBuf::from(image))
}

/// How to run the gateway from this process: `$OMP_DECK_GATEWAY_EXE`; inside an AppImage
/// `$APPIMAGE --gateway`; else this executable when it is the gateway, else its sibling, else
/// the `omp-deck` app (this executable or its sibling) with `--gateway`.
pub fn gateway_program() -> Option<Program> {
    if let Some(p) = std::env::var_os(GATEWAY_EXE_ENV).filter(|v| !v.is_empty()) {
        return Some(Program {
            program: PathBuf::from(p),
            args: Vec::new(),
        });
    }
    if let Some(image) = appimage() {
        return Some(Program {
            program: image,
            args: vec![GATEWAY_FLAG.into()],
        });
    }
    bundle_gateway(std::env::current_exe().ok()?)
}

/// The gateway of the install `me` belongs to: `me` when it is the gateway, else its sibling
/// gateway, else the `omp-deck` app (`me` or its sibling) with `--gateway`. An install updated by
/// an OmpDeck that predates the gateway has no gateway executable (that updater replaced only
/// the files it knew), so the app runs the same gateway itself.
fn bundle_gateway(me: PathBuf) -> Option<Program> {
    let stem = me.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if stem == GATEWAY_BIN {
        return Some(Program {
            program: me,
            args: Vec::new(),
        });
    }
    if let Some(program) = sibling(&me, GATEWAY_BIN) {
        return Some(Program {
            program,
            args: Vec::new(),
        });
    }
    let app = if stem == APP_BIN {
        me
    } else {
        sibling(&me, APP_BIN)?
    };
    Some(Program {
        program: app,
        args: vec![GATEWAY_FLAG.into()],
    })
}

/// How to open the native app from this process (notification activation without a window):
/// inside an AppImage the image itself, else the `omp-deck` next to this executable.
pub fn gui_program() -> Option<Program> {
    if let Some(image) = appimage() {
        return Some(Program {
            program: image,
            args: Vec::new(),
        });
    }
    let me = std::env::current_exe().ok()?;
    Some(Program {
        program: sibling(&me, APP_BIN)?,
        args: Vec::new(),
    })
}

/// Private startup context of an identity, written to its state directory (`startup.json`,
/// 0600): what a supervisor-started owner needs to serve the same profile the GUI enabled. The
/// owner a GUI launches directly inherits the GUI's own environment instead.
///
/// Bundle paths are stored only as stable launchers ([`Program`]); the host executable is
/// derived at owner startup from that owner's own executable unless it was overridden.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupContext {
    pub profile: Profile,
    /// Allow-listed, non-secret environment ([`STARTUP_ENV`]).
    pub env: Vec<(String, String)>,
    /// Runs the gateway (`serve`, `supervise`).
    pub gateway: Program,
    /// Opens the native app.
    pub gui: Option<Program>,
    /// `$OMP_DECK_HOST_EXE` when it was set explicitly (kept across install repairs); `None` =
    /// the host next to the running gateway.
    pub host_override: Option<PathBuf>,
    /// omp as detected when the context was written; used only if omp is no longer found on the
    /// recorded `PATH`.
    pub omp: Option<PathBuf>,
}

impl StartupContext {
    pub const FILE: &'static str = "startup.json";

    /// The context of this process for `profile`.
    pub fn capture(profile: Profile) -> io::Result<StartupContext> {
        let env = STARTUP_ENV
            .iter()
            .filter(|k| **k != deck_host::HOST_EXE_ENV && **k != GATEWAY_EXE_ENV)
            .filter_map(|k| {
                let v = std::env::var(k).ok()?;
                (!v.is_empty()).then(|| ((*k).to_owned(), v))
            })
            .collect();
        let gateway = gateway_program().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "omp-deck-gateway executable not found",
            )
        })?;
        Ok(StartupContext {
            profile,
            env,
            gateway,
            gui: gui_program(),
            host_override: std::env::var_os(deck_host::HOST_EXE_ENV)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            omp: deck_core::omp::Omp::detect().map(|o| o.program().to_path_buf()),
        })
    }

    pub fn path_in(state_dir: &Path) -> PathBuf {
        state_dir.join(Self::FILE)
    }

    pub fn load(path: &Path) -> io::Result<StartupContext> {
        let bytes = std::fs::read(path)?;
        serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        write_private(path, &bytes)
    }

    /// Applies the context to this process before any thread starts (supervisor-started
    /// process): the recorded variables are set, nothing else is removed. Login-scoped variables
    /// an older context still records are skipped (the current login's reach each child through
    /// [`login_env::overrides`]). An explicit host override is restored; otherwise the host is
    /// the one next to this executable.
    ///
    /// # Safety
    /// Mutates the process environment: call only while the process is single-threaded.
    pub unsafe fn apply_env(&self) {
        for (k, v) in self.env.iter().filter(|(k, _)| !login_env::is_login_var(k)) {
            // SAFETY: the caller guarantees no other thread runs.
            unsafe { std::env::set_var(k, v) };
        }
        match &self.host_override {
            // SAFETY: as above.
            Some(host) => unsafe { std::env::set_var(deck_host::HOST_EXE_ENV, host) },
            // SAFETY: as above.
            None => unsafe { std::env::remove_var(deck_host::HOST_EXE_ENV) },
        }
    }

    /// Re-points the launchers at the installation this process belongs to (after an update or
    /// reinstall), keeping the profile, environment and explicit overrides.
    pub fn repair_for_install(&mut self, gateway: Program, gui: Option<Program>) {
        self.gateway = gateway;
        self.gui = gui;
        if let Some(omp) = deck_core::omp::Omp::detect() {
            self.omp = Some(omp.program().to_path_buf());
        }
    }

    /// The program and arguments an OS registration runs for this context.
    pub fn supervise_command(&self, context_file: &Path) -> (PathBuf, Vec<String>) {
        self.gateway.command([
            "supervise".to_owned(),
            "--startup".to_owned(),
            context_file.to_string_lossy().into_owned(),
        ])
    }

    /// The program and arguments that start the owner for this context.
    pub fn serve_command(&self, context_file: &Path) -> (PathBuf, Vec<String>) {
        self.gateway.command([
            "serve".to_owned(),
            "--startup".to_owned(),
            context_file.to_string_lossy().into_owned(),
        ])
    }
}

/// `<dir of exe>/<name>[.exe]` when it exists.
fn sibling(exe: &Path, name: &str) -> Option<PathBuf> {
    let p = exe
        .parent()?
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    p.is_file().then_some(p)
}

/// The omp to run: found on the current `PATH`, else the one a startup context recorded.
pub fn resolve_omp(recorded: Option<&Path>) -> Option<deck_core::omp::Omp> {
    deck_core::omp::Omp::detect().or_else(|| {
        recorded
            .filter(|p| deck_core::platform::is_executable(p))
            .map(deck_core::omp::Omp::at)
    })
}

/// The terminal colours for a UI theme and style: the one mapping the gateway (which answers
/// colour queries) and native renderers share.
pub fn terminal_theme(
    theme: deck_core::config::Theme,
    style: deck_core::config::UiStyle,
) -> deck_term::TermTheme {
    use deck_core::config::{Theme, UiStyle};
    use deck_term::TermTheme;
    let p = if deck_core::theme::NATIVE_THEMES {
        deck_core::theme::NativeTheme::resolve(style, theme).palette()
    } else {
        match (style, theme) {
            (UiStyle::Neutral, Theme::Dark) => return TermTheme::NeutralDark,
            (UiStyle::Neutral, Theme::Light) => return TermTheme::NeutralLight,
            (UiStyle::Neon, Theme::Dark) => return TermTheme::Dark,
            (UiStyle::Neon, Theme::Light) => return TermTheme::Light,
            (style, _) => deck_core::theme::palette(style, true),
        }
    };
    TermTheme::Custom(deck_term::TermColors {
        foreground: p.text.to_rgb(),
        background: p.bg.to_rgb(),
        cursor: p.text_strong.to_rgb(),
        selection_bg: deck_core::theme::mix(p.bg, p.accent, 0.35).to_rgb(),
    })
}

/// The bundle-wide maintenance marker: `<app root>/gateway/maintenance`. Persistent (not runtime
/// state), so a failed install or a reboot mid-update never auto-starts a mixed bundle.
pub fn maintenance_marker(app_root: &Path) -> PathBuf {
    gateway_root(app_root).join("maintenance")
}

/// Why the barrier is up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MaintenancePurpose {
    Update,
    Uninstall,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceMarker {
    pub purpose: MaintenancePurpose,
    pub since_unix_ms: u64,
    pub by_version: String,
}

/// The barrier, if up. No GUI, supervisor or client autostart may launch an owner meanwhile.
pub fn maintenance_active(app_root: &Path) -> Option<MaintenanceMarker> {
    let bytes = std::fs::read(maintenance_marker(app_root)).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(m) => Some(m),
        // An unreadable marker still blocks: it was written by someone.
        Err(_) => Some(MaintenanceMarker {
            purpose: MaintenancePurpose::Update,
            since_unix_ms: 0,
            by_version: String::new(),
        }),
    }
}

pub(crate) fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Every identity state directory under `app_root` with a startup context (bundle-wide drain).
pub fn known_contexts(app_root: &Path) -> Vec<(PathBuf, StartupContext)> {
    let Ok(dir) = std::fs::read_dir(gateway_root(app_root)) else {
        return Vec::new();
    };
    let mut out: Vec<(PathBuf, StartupContext)> = dir
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("gw-"))
        .filter_map(|e| {
            let file = StartupContext::path_in(&e.path());
            StartupContext::load(&file).ok().map(|c| (file, c))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Arguments that start the owner for `profile` without a startup file (the GUI-launched owner
/// inherits the GUI's environment).
pub(crate) fn serve_args(profile: &Profile) -> Vec<String> {
    vec![
        "serve".into(),
        "--ns".into(),
        profile.host_namespace.clone(),
        "--settings".into(),
        profile.settings.to_string_lossy().into_owned(),
        "--sessions-root".into(),
        profile.sessions_root.to_string_lossy().into_owned(),
    ]
}

/// Binds `endpoint` in a test that dropped its previous listener of it moments ago. The instance
/// lock is an flock of the open file description, which a child forked by a parallel test (fd
/// table copied between fork and exec; `O_CLOEXEC` closes it at exec) can briefly share, so the
/// release may lag the drop. A later owner in production is another process, which never meets
/// this; a lock that is really kept still fails after 5 s.
#[cfg(test)]
pub(crate) fn rebind_released(
    endpoint: &deck_host::transport::Endpoint,
) -> deck_host::Result<deck_host::transport::Listener> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match deck_host::transport::Listener::bind(endpoint) {
            Err(deck_host::Error::AlreadyRunning(_)) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            r => return r,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_install_without_the_gateway_executable_runs_the_gateway_through_the_app() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = |name: &str| {
            dir.path()
                .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
        };
        for name in [APP_BIN, "omp-deck-host"] {
            std::fs::write(exe(name), b"").expect("write");
        }
        let via_app = Some(Program {
            program: exe(APP_BIN),
            args: vec![GATEWAY_FLAG.into()],
        });
        // A self-update by an OmpDeck older than the gateway left only these two.
        assert_eq!(bundle_gateway(exe(APP_BIN)), via_app);
        assert_eq!(bundle_gateway(exe("omp-deck-host")), via_app);

        // A complete install runs its gateway executable, from the app and from itself.
        std::fs::write(exe(GATEWAY_BIN), b"").expect("write");
        let direct = Some(Program {
            program: exe(GATEWAY_BIN),
            args: Vec::new(),
        });
        assert_eq!(bundle_gateway(exe(APP_BIN)), direct);
        assert_eq!(bundle_gateway(exe(GATEWAY_BIN)), direct);

        // Neither executable: nothing to run.
        let empty = tempfile::tempdir().expect("tempdir");
        assert_eq!(bundle_gateway(empty.path().join("omp-deck-host")), None);
    }

    #[test]
    fn identity_is_bounded_and_depends_only_on_the_host_namespace() {
        let a = GatewayId::for_host_namespace("omp-deck");
        assert_eq!(a.as_str().len(), 27);
        assert!(deck_host::valid_namespace(a.as_str()));
        let long = "omp-deck-test-0123456789012345678901234";
        assert!(deck_host::valid_namespace(
            GatewayId::for_host_namespace(long).as_str()
        ));
        assert_ne!(a, GatewayId::for_host_namespace("omp-deck-test-1"));
        let p = |settings: &str| Profile {
            host_namespace: "omp-deck".into(),
            settings: PathBuf::from(settings),
            sessions_root: PathBuf::from("/r"),
        };
        // Another profile on the same backend namespace is the same singleton: it is refused
        // at the handshake rather than becoming a second owner.
        assert_eq!(p("/a/state.json").id(), p("/b/state.json").id());
        assert!(!p("/a/state.json").same_as(&p("/b/state.json")));
        assert_eq!(
            p("/a/state.json").state_dir(),
            PathBuf::from("/a/gateway").join(a.as_str())
        );
    }

    #[test]
    fn secrets_leave_the_roaming_profile_but_injected_roots_keep_them() {
        let roaming = PathBuf::from("/u/AppData/Roaming");
        let local = PathBuf::from("/u/AppData/Local");
        let bases = || (Some(roaming.clone()), Some(local.clone()));
        // The default profile: `%APPDATA%\omp-deck` → `%LOCALAPPDATA%\omp-deck`.
        let (r, l) = bases();
        assert_eq!(
            local_root(&roaming.join("omp-deck"), r, l),
            local.join("omp-deck")
        );
        // A profile rooted elsewhere (a test sandbox) never reaches the real Local AppData.
        let (r, l) = bases();
        assert_eq!(
            local_root(Path::new("/tmp/sandbox/config/omp-deck"), r, l),
            PathBuf::from("/tmp/sandbox/config/omp-deck")
        );
        // A sibling that merely shares the textual prefix is not under Roaming.
        let (r, l) = bases();
        assert_eq!(
            local_root(Path::new("/u/AppData/RoamingX/omp-deck"), r, l),
            PathBuf::from("/u/AppData/RoamingX/omp-deck")
        );
        assert_eq!(
            local_root(&roaming.join("omp-deck"), None, Some(local.clone())),
            roaming.join("omp-deck")
        );
        // Tests' profiles find the secrets in the state dir on every platform.
        let p = Profile {
            host_namespace: "omp-deck".into(),
            settings: PathBuf::from("/tmp/sandbox/config/omp-deck/state.json"),
            sessions_root: PathBuf::from("/r"),
        };
        assert_eq!(p.secrets_dir(), p.state_dir());
    }

    #[test]
    fn a_settings_file_that_does_not_exist_yet_matches_through_its_directory() {
        let dir = tempfile::tempdir().expect("temp dir");
        let sessions = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions).expect("sessions");
        std::fs::create_dir_all(dir.path().join("cfg")).expect("cfg");
        let at = |settings: PathBuf| Profile {
            host_namespace: "omp-deck".into(),
            settings,
            sessions_root: sessions.clone(),
        };
        let plain = at(dir.path().join("cfg/state.json"));
        // The same not-yet-written file, spelled through `.` and `..`.
        let spelled = at(dir.path().join("cfg/../cfg/./state.json"));
        assert!(plain.same_as(&spelled));
        assert!(!plain.same_as(&at(dir.path().join("other/state.json"))));
        assert!(!plain.same_as(&at(dir.path().join("cfg/settings.json"))));
    }

    #[test]
    fn startup_context_round_trips_and_install_repair_keeps_overrides_and_profile() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut ctx = StartupContext {
            profile: Profile {
                host_namespace: "omp-deck-test-ctx".into(),
                settings: dir.path().join("state.json"),
                sessions_root: dir.path().join("sessions"),
            },
            env: vec![("PATH".into(), "/bin".into())],
            gateway: Program {
                program: PathBuf::from("/old/omp-deck.AppImage"),
                args: vec!["--gateway".into()],
            },
            gui: None,
            host_override: Some(PathBuf::from("/custom/host")),
            omp: None,
        };
        let file = dir.path().join("startup.json");
        ctx.save(&file).expect("save");
        assert_eq!(StartupContext::load(&file).expect("load"), ctx);
        let (prog, args) = ctx.supervise_command(&file);
        assert_eq!(prog, PathBuf::from("/old/omp-deck.AppImage"));
        assert_eq!(args[..2], ["--gateway".to_owned(), "supervise".to_owned()]);
        let profile = ctx.profile.clone();
        ctx.repair_for_install(
            Program {
                program: PathBuf::from("/new/omp-deck-gateway"),
                args: Vec::new(),
            },
            None,
        );
        assert_eq!(ctx.gateway.program, PathBuf::from("/new/omp-deck-gateway"));
        assert_eq!(ctx.host_override, Some(PathBuf::from("/custom/host")));
        assert_eq!(ctx.profile, profile);
        assert!(
            STARTUP_ENV
                .iter()
                .all(|k| !k.contains("TOKEN") && !k.contains("KEY"))
        );
    }
}
