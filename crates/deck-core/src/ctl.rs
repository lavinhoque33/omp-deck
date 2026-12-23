//! Live subagent control: the in-process omp extension (`assets/ompdeck-ctl.ts`) serves NDJSON on a
//! unix socket (Unix) or a named pipe (Windows); [`CtlClient`] connects to it on its own thread.
//! A tab's endpoint is a [`ctl_dir`]: a private directory holding `ctl.sock` on Unix, the pipe
//! name `\\.\pipe\ompdeck-ctl.<user>.<namespace>.<leaf>` on Windows. Protocol facts:
//! `docs/notes/omp-control-ext.md`.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Deserialize;
use sha2::{Digest, Sha256};

pub mod browser;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as os;
#[cfg(windows)]
use windows as os;

#[cfg(unix)]
pub use unix::{ctl_dir, prepare_ctl_dir, proc_start_time, prune_ctl_dirs};
#[cfg(windows)]
pub use windows::{ctl_dir, prepare_ctl_dir, prune_ctl_dirs};

/// The raw extension source. [`install_extension`] stamps its build identity before it is loaded
/// with `omp -e <file>`. The extension is inert unless `OMPDECK_CTL_DIR` (Unix) or
/// `OMPDECK_CTL_PIPE` (Windows) is set.
pub const EXTENSION_SOURCE: &str = include_str!("../assets/ompdeck-ctl.ts");

const HANDOFF_MODULE_SOURCE: &str = include_str!("../assets/ompdeck-handoff.ts");

const BROWSER_MODULE_SOURCE: &str = include_str!("../assets/ompdeck-browser.ts");

/// Lowercase SHA-256 of the embedded control code and its modules, before stamping.
pub fn extension_revision() -> &'static str {
    static REVISION: LazyLock<String> = LazyLock::new(|| {
        let digest = Sha256::new()
            .chain_update(EXTENSION_SOURCE)
            .chain_update(HANDOFF_MODULE_SOURCE)
            .chain_update(BROWSER_MODULE_SOURCE);
        format!("{:x}", digest.finalize())
    });
    REVISION.as_str()
}

/// Comma-separated short names of agent tools enabled at session launch.
pub const OMPDECK_TOOLS_ENV: &str = "OMPDECK_TOOLS";

/// The session-delete extension (see [`crate::omp::Omp::delete_sessions`]): inert unless
/// `OMPDECK_DEL_TARGETS` and `OMPDECK_DEL_OUT` are set.
pub const DELETE_EXTENSION_SOURCE: &str = include_str!("../assets/ompdeck-del.ts");

/// The session-store helper (see [`crate::omp::Omp::set_pinned`] and friends): inert unless
/// `OMPDECK_SESS_REQ` and `OMPDECK_SESS_OUT` are set.
pub const SESS_EXTENSION_SOURCE: &str = include_str!("../assets/ompdeck-sess.ts");

/// The model-limits helper (see [`crate::omp::Omp::set_model_window`]): inert unless
/// `OMPDECK_LIMITS_OUT` is set.
pub const LIMITS_EXTENSION_SOURCE: &str = include_str!("../assets/ompdeck-limits.ts");

/// Registers the model [`crate::omp`] names for a headless run on a session whose own model omp
/// cannot restore.
pub const NOMODEL_EXTENSION_SOURCE: &str = include_str!("../assets/ompdeck-nomodel.ts");

/// Provider login/list/logout helper: inert unless all `OMPDECK_AUTH_*` variables are set.
pub const AUTH_EXTENSION_SOURCE: &str = include_str!("../assets/ompdeck-auth.ts");

/// `WATCHDOG.yml` load/save/discovery (omp's `advisor/config` is not importable from an
/// extension, so it is ported), imported by both the control and the session helper extensions
/// from the directory they are installed in.
pub const ADVISOR_MODULE_SOURCE: &str = include_str!("../assets/ompdeck-advisor.ts");

const EXTENSION_FILE: &str = "ompdeck-ctl.ts";
const DELETE_EXTENSION_FILE: &str = "ompdeck-del.ts";
const SESS_EXTENSION_FILE: &str = "ompdeck-sess.ts";
const ADVISOR_MODULE_FILE: &str = "ompdeck-advisor.ts";
const AUTH_EXTENSION_FILE: &str = "ompdeck-auth.ts";
const LIMITS_EXTENSION_FILE: &str = "ompdeck-limits.ts";
const NOMODEL_EXTENSION_FILE: &str = "ompdeck-nomodel.ts";
/// Longest accepted protocol line; longer ones are dropped.
const MAX_LINE: usize = 8 * 1024 * 1024;
const PROTOCOL_VERSION: u32 = 1;
const BACKOFF_START: Duration = Duration::from_millis(100);
const BACKOFF_MAX: Duration = Duration::from_secs(2);
/// Read/poll granularity: bounds how long the thread takes to notice shutdown or queued commands.
const POLL: Duration = Duration::from_millis(50);

/// Writes the extension to `<dir>/ompdeck-ctl.ts` (and its `ompdeck-advisor.ts` module beside it)
/// if missing, different, or not a private (0600, euid-owned) regular non-symlink file; returns
/// the extension's path. Anything else at the path (a symlink, a foreign-owned or wrongly-moded
/// file) is atomically replaced; a directory is an error.
pub fn install_extension(dir: &Path) -> io::Result<PathBuf> {
    static STAMPED_SOURCE: LazyLock<String> = LazyLock::new(|| {
        EXTENSION_SOURCE.replacen(
            "undefined /* ompdeck-revision */",
            &format!("\"{}\"", extension_revision()),
            1,
        )
    });
    install_asset(dir, ADVISOR_MODULE_FILE, ADVISOR_MODULE_SOURCE)?;
    install_asset(dir, "ompdeck-handoff.ts", HANDOFF_MODULE_SOURCE)?;
    install_asset(dir, "ompdeck-browser.ts", BROWSER_MODULE_SOURCE)?;
    install_asset(dir, EXTENSION_FILE, STAMPED_SOURCE.as_str())
}

/// [`install_extension`] for the session-delete extension (`<dir>/ompdeck-del.ts`), same hardening.
pub fn install_delete_extension(dir: &Path) -> io::Result<PathBuf> {
    install_asset(dir, DELETE_EXTENSION_FILE, DELETE_EXTENSION_SOURCE)
}

/// [`install_extension`] for the session helper (`<dir>/ompdeck-sess.ts` + its advisor module).
pub fn install_sess_extension(dir: &Path) -> io::Result<PathBuf> {
    install_asset(dir, ADVISOR_MODULE_FILE, ADVISOR_MODULE_SOURCE)?;
    install_asset(dir, SESS_EXTENSION_FILE, SESS_EXTENSION_SOURCE)
}

/// [`install_extension`] for the provider-authentication helper, with the same hardening.
pub fn install_auth_extension(dir: &Path) -> io::Result<PathBuf> {
    install_asset(dir, AUTH_EXTENSION_FILE, AUTH_EXTENSION_SOURCE)
}

/// [`install_extension`] for the model-limits helper, with the same hardening.
pub fn install_limits_extension(dir: &Path) -> io::Result<PathBuf> {
    install_asset(dir, LIMITS_EXTENSION_FILE, LIMITS_EXTENSION_SOURCE)
}

/// [`install_extension`] for the placeholder model, with the same hardening.
pub fn install_nomodel_extension(dir: &Path) -> io::Result<PathBuf> {
    install_asset(dir, NOMODEL_EXTENSION_FILE, NOMODEL_EXTENSION_SOURCE)
}

fn install_asset(dir: &Path, file: &str, source: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let path = dir.join(file);
    if os::asset_is_current(&path, source)? {
        return Ok(path);
    }
    let mut tmp = tempfile::Builder::new()
        .prefix(".ompdeck-ext")
        .tempfile_in(dir)?;
    tmp.write_all(source.as_bytes())?;
    os::seal_asset(tmp.path())?;
    tmp.persist(&path).map_err(|e| e.error)?;
    Ok(path)
}

/// Stable 64-bit FNV-1a: ctl leaf names must not change across builds or runs.
fn key_hash(key: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn leaf_name(key: &str) -> String {
    format!("{:016x}", key_hash(key))
}

/// Directory component for a tmux socket name (or `direct`): ASCII alnum/`.`/`_`/`-` kept, anything
/// else becomes `_`. Short clean names pass through unchanged; a name that is longer than 32 chars,
/// was altered by sanitizing, or is dots-only/empty becomes `<≤32-char prefix>-<8 hex of the hash
/// of the full name>` so distinct names never collide. Never empty, `.` or `..`.
fn namespace_component(ns: &str) -> String {
    let mut changed = false;
    let clean: String = ns
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                changed = true;
                '_'
            }
        })
        .collect();
    if !changed && clean.len() <= 32 && !clean.bytes().all(|b| b == b'.') {
        return clean;
    }
    let h = key_hash(ns);
    let fold = (h as u32) ^ ((h >> 32) as u32);
    let prefix: String = clean.chars().take(32).collect();
    if prefix.is_empty() || prefix.bytes().all(|b| b == b'.') {
        return format!("_-{fold:08x}");
    }
    format!("{prefix}-{fold:08x}")
}

/// `\\.\pipe\ompdeck-ctl.<user>.<namespace>.<leaf>` for a tab: `user` separates users of one
/// machine (pipe names are global), the rest mirrors the Unix `<namespace>/<leaf>` layout.
#[cfg(any(windows, test))]
fn pipe_name(user: &str, namespace: &str, key: &str) -> String {
    format!(
        r"\\.\pipe\ompdeck-ctl.{user}.{}.{}",
        namespace_component(namespace),
        leaf_name(key)
    )
}

/// `["omp", "-e", <ext>, <rest of omp args…>]`: omp loaded with the control extension. The
/// extension finds its endpoint through [`ctl_env`], set on the process (not argv).
pub fn with_ctl(omp_argv: &[String], ext: &Path) -> Vec<String> {
    let mut out = Vec::with_capacity(omp_argv.len() + 2);
    if let Some((program, rest)) = omp_argv.split_first() {
        out.push(program.clone());
        out.push("-e".to_string());
        out.push(ext.display().to_string());
        out.extend(rest.iter().cloned());
    }
    out
}

/// The environment that points the extension at `dir` (a [`ctl_dir`]) and, on Windows, lets it
/// authenticate clients: Unix `OMPDECK_CTL_DIR`; Windows `OMPDECK_CTL_PIPE` (the pipe name) and
/// `OMPDECK_CTL_TOKEN` (see [`pipe_token`]). An error (the secret file cannot be read or created)
/// means: launch without control.
pub fn ctl_env(dir: &Path) -> io::Result<Vec<(&'static str, OsString)>> {
    ctl_env_with_key(dir, &default_key_file())
}

/// [`ctl_env`] with the per-user secret read from (or created at) `key_file` instead of
/// [`default_key_file`]. Only Windows uses a secret; elsewhere `key_file` is ignored.
pub fn ctl_env_with_key(dir: &Path, key_file: &Path) -> io::Result<Vec<(&'static str, OsString)>> {
    os::env(dir, key_file)
}

/// Where the per-user ctl secret lives by default: `<config dir>/ctl.key`.
pub fn default_key_file() -> PathBuf {
    crate::config::config_dir().join("ctl.key")
}

/// Read the endpoint's hello without subscribing or sending a command. `None` means the
/// endpoint did not establish a compatible connection, not that it lacks the feature.
pub fn probe_feature(dir: &Path, feature: &str) -> Option<bool> {
    Some(probe_hello(dir)?.features.iter().any(|f| f == feature))
}

/// Read the loaded extension's revision and dialog-hook status without subscribing or sending
/// a command. A compatible legacy hello still succeeds, with no revision.
pub fn probe_control(dir: &Path) -> Option<(Option<String>, bool)> {
    let hello = probe_hello(dir)?;
    Some((hello.extension_revision, hello.ui_hook))
}

fn probe_hello(dir: &Path) -> Option<WireHello> {
    let mut stream = os::connect(dir, &default_key_file()).ok()?;
    let deadline = Instant::now() + POLL;
    let mut line = [0; 4096];
    let mut len = 0;
    while len < line.len() && Instant::now() < deadline {
        let count = stream.read(&mut line[len..]).ok()?;
        if count == 0 {
            break;
        }
        if let Some(end) = memchr::memchr(b'\n', &line[len..len + count]) {
            return match serde_json::from_slice(&line[..len + end]).ok()? {
                WireMsg::Hello(hello) if hello.v == PROTOCOL_VERSION => Some(hello),
                _ => None,
            };
        }
        len += count;
    }
    None
}

/// Capability token of one pipe: `hex(sha256(secret || pipe name))`. A pipe has no owner or mode
/// check, so the extension serves nothing to a connection that does not send this first (see
/// [`auth_line`]); the secret is per user and stable, so a restarted app can reconnect to live tabs.
#[cfg(any(windows, test))]
fn pipe_token(secret: &[u8], pipe: &str) -> String {
    let mut h = Sha256::new();
    h.update(secret);
    h.update(pipe.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The first line a client sends on a pipe: `{"t":"auth","token":"<token>"}\n`.
#[cfg(any(windows, test))]
fn auth_line(token: &str) -> Vec<u8> {
    let mut line = serde_json::json!({"t": "auth", "token": token})
        .to_string()
        .into_bytes();
    line.push(b'\n');
    line
}

/// The 32-byte per-user secret at `path`, created (private, atomically) when missing or of the
/// wrong size.
#[cfg(any(windows, test))]
fn load_or_create_secret(path: &Path) -> io::Result<[u8; 32]> {
    let read = || -> Option<[u8; 32]> { fs::read(path).ok()?.try_into().ok() };
    if let Some(secret) = read() {
        return Ok(secret);
    }
    let mut fresh = [0u8; 32];
    getrandom::fill(&mut fresh).map_err(|e| io::Error::other(format!("no randomness: {e}")))?;
    crate::platform::write_private(path, &fresh)?;
    // Another instance may have created it in the same instant: whatever is on disk now wins.
    read().ok_or_else(|| io::Error::other("ctl.key is unreadable"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LiveStatus {
    Running,
    Idle,
    Parked,
    Aborted,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LiveAgent {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub status: LiveStatus,
    pub activity: Option<String>,
    pub live: bool,
    pub streaming: Option<bool>,
    pub session_file: Option<PathBuf>,
    pub model: Option<String>,
    /// Live-only IRC unread count (`IrcBus.unreadCount`); `None` from older extensions or on
    /// any failure.
    #[serde(default)]
    pub unread: Option<u32>,
}

/// Bounded live todo and goal state from the main omp session.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct Progress {
    pub phases: Vec<TodoPhase>,
    pub goal: Option<GoalInfo>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct TodoPhase {
    pub name: String,
    pub tasks: Vec<TodoTask>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct TodoTask {
    pub content: String,
    pub status: TodoStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
    Abandoned,
    Blocked,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct GoalInfo {
    pub objective: String,
    pub status: GoalStatus,
    pub tokens_used: u64,
    pub token_budget: Option<u64>,
    pub time_used_seconds: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    #[default]
    Active,
    Paused,
    BudgetLimited,
    Complete,
    Dropped,
    #[serde(other)]
    Unknown,
}

impl Progress {
    /// Completed tasks and total tasks, excluding abandoned ones.
    pub fn counts(&self) -> (usize, usize) {
        self.phases.iter().flat_map(|p| &p.tasks).fold(
            (0, 0),
            |(completed, total), task| match task.status {
                TodoStatus::Abandoned => (completed, total),
                TodoStatus::Completed => (completed + 1, total + 1),
                _ => (completed, total + 1),
            },
        )
    }

    /// First in-progress task, otherwise the first pending task.
    pub fn current(&self) -> Option<&TodoTask> {
        let mut pending = None;
        for task in self.phases.iter().flat_map(|p| &p.tasks) {
            match task.status {
                TodoStatus::InProgress => return Some(task),
                TodoStatus::Pending if pending.is_none() => pending = Some(task),
                _ => {}
            }
        }
        pending
    }

    pub fn is_empty(&self) -> bool {
        self.goal.is_none() && self.phases.iter().all(|p| p.tasks.is_empty())
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LiveSnapshot {
    pub pid: u32,
    pub session_file: Option<PathBuf>,
    pub main_idle: Option<bool>,
    /// The main session's in-memory leaf entry id (`sessionManager.getLeafId()`).
    pub leaf: Option<String>,
    /// Last entry in journal order; `None` from older extensions or before any entry.
    #[serde(default)]
    pub tail: Option<String>,
    pub agents: Vec<LiveAgent>,
    /// The main session's `/context` breakdown; `None` from older extensions or on any failure.
    pub context: Option<ContextBreakdown>,
    /// The main session's in-memory model state; `None` from older extensions or on any failure.
    pub model: Option<LiveModel>,
    /// Dialogs the session is waiting on, oldest first. Empty from older extensions and when
    /// [`CtlClient::ui_hook`] is false. Unknown kinds are dropped.
    pub pending_ui: Vec<PendingUi>,
    /// The OAuth account the main session uses for its current model's provider (omp's
    /// `authStorage.oauth.identity`); `None` from older extensions, for api-key providers, or on
    /// any failure.
    pub account: Option<LiveAccount>,
    /// Main session todo/goal state; `None` from older extensions or on malformed progress.
    #[serde(default)]
    pub progress: Option<Progress>,
    /// omp's `steeringTarget: aside` (19.8.2): a message typed while it works is answered in a side
    /// conversation instead of steering the run. [`CtlCommand::Steer`] steers it regardless.
    #[serde(default)]
    pub steer_aside: bool,
    /// The pages omp's browser tool has open, subagents' included.
    #[serde(default)]
    pub browser_pages: Vec<browser::BrowserPage>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PendingUiKind {
    Select,
    Confirm,
    Input,
    Editor,
    Ask,
    Approve,
    /// omp 18.18's HTML form `ask` ([`PendingUi::form`]).
    Form,
}

#[derive(Clone, Debug, PartialEq, Deserialize, serde::Serialize)]
pub struct UiOption {
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, serde::Serialize)]
pub struct UiQuestion {
    pub id: String,
    pub question: String,
    #[serde(default)]
    pub header: Option<String>,
    #[serde(default)]
    pub options: Vec<UiOption>,
    #[serde(default)]
    pub multi: bool,
    /// Index of the recommended option.
    #[serde(default)]
    pub recommended: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiGrant {
    /// `folder` or `target`.
    pub scope: String,
    pub label: String,
    pub always_label: String,
}

/// omp's tool-approval prompt.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, serde::Serialize)]
pub struct UiApprove {
    pub full: String,
    /// A shell call's command, whole (`full` shortens a long one); omp ≥ 19.7.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub compact: String,
    /// Label of the "approve for this session" choice; absent when every call must be approved.
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub grants: Vec<UiGrant>,
}

/// A dialog the main session is waiting on (the extension's `pendingUi`).
#[derive(Clone, Debug, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingUi {
    pub id: u64,
    pub kind: PendingUiKind,
    #[serde(default)]
    pub title: String,
    /// `confirm`: the question body; `input`: the placeholder.
    #[serde(default)]
    pub message: Option<String>,
    /// `select`.
    #[serde(default)]
    pub options: Vec<UiOption>,
    /// `select` with checkboxes.
    #[serde(default)]
    pub multi: bool,
    /// `select`: initially highlighted index.
    #[serde(default)]
    pub initial: Option<u32>,
    /// `editor`: initial text.
    #[serde(default)]
    pub prefill: Option<String>,
    /// `ask`.
    #[serde(default)]
    pub questions: Vec<UiQuestion>,
    /// `approve`.
    #[serde(default)]
    pub approve: Option<UiApprove>,
    /// `form`: omp 18.18's HTML form `ask` (`ctx.ui.formDialog`), parsed by omp's own
    /// `parseHtmlForm` in the extension.
    #[serde(default)]
    pub form: Option<UiForm>,
    /// omp answers by itself (default option) after this long.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// omp opened it on its TUI by itself, not through `ctx.ui` (a `cfg://` approval, tool
    /// feedback, a slash command's prompt): the user's to answer, never forwarded to an agent.
    #[serde(default)]
    pub internal: bool,
    /// `form` from `declinableFormDialog` (omp ≥ 19.4.1, an MCP elicitation): besides an answer
    /// or a cancel, it can be refused (`"decline"`).
    #[serde(default)]
    pub declinable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension: Option<UiExtension>,
}

/// Optional data for richer clients. Search and plan requests have no generic answer.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UiExtension {
    RichForm,
    Search {
        query: String,
        revision: u32,
        more: bool,
        error: Option<String>,
        placeholder: String,
        loading: bool,
    },
    Plan {
        revision: u32,
        refine: Option<u32>,
    },
}

/// A run of inline text of a form; `\n` inside `text` is a hard line break.
#[derive(Clone, Debug, PartialEq, Deserialize, serde::Serialize)]
pub struct UiSpan {
    pub text: String,
    /// `code`, `strong` or `em` (omp's `FormSpanStyle`); anything else is plain.
    #[serde(default)]
    pub style: Option<String>,
}

/// omp's `HtmlForm` as the extension lists it (capped: 20 sections, 60 blocks each, 40 fields,
/// 100 options per field, 16 KiB per string).
#[derive(Clone, Debug, Default, PartialEq, Deserialize, serde::Serialize)]
pub struct UiForm {
    #[serde(default)]
    pub sections: Vec<UiFormSection>,
    /// In document order; a [`UiFormBlock::Field`] and an answer refer to an index here.
    #[serde(default)]
    pub fields: Vec<UiFormField>,
    /// The yes/no cards of the form's `<booldeck>` decks (omp ≥ 19.4), in order (capped at 40).
    /// omp draws a form with cards as a swipe deck of only its cards.
    #[serde(default)]
    pub cards: Vec<UiFormCard>,
}

/// One yes/no question of a `<booldeck>` deck: answered `true` (its `yes` side), `false` (`no`)
/// or skipped (no value).
#[derive(Clone, Debug, Default, PartialEq, Deserialize, serde::Serialize)]
pub struct UiFormCard {
    /// The name its answer is submitted under; empty when it has none (its answer is dropped).
    #[serde(default)]
    pub name: String,
    /// omp's `cardQuestion`: the card as one line of text.
    #[serde(default)]
    pub question: String,
    /// Its content in document order (never fields).
    #[serde(default)]
    pub blocks: Vec<UiFormBlock>,
    /// What answering `true` means (`Yes` unless the deck or card says otherwise).
    #[serde(default)]
    pub yes: String,
    /// What answering `false` means.
    #[serde(default)]
    pub no: String,
}

/// A `<fieldset>` (titled by its legend) or loose content between fieldsets (untitled).
#[derive(Clone, Debug, Default, PartialEq, Deserialize, serde::Serialize)]
pub struct UiFormSection {
    #[serde(default)]
    pub title: Vec<UiSpan>,
    #[serde(default)]
    pub blocks: Vec<UiFormBlock>,
}

/// One unit of a section, in document order.
#[derive(Clone, Debug, PartialEq, Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiFormBlock {
    Text {
        #[serde(default)]
        spans: Vec<UiSpan>,
        #[serde(default)]
        heading: bool,
    },
    List {
        #[serde(default)]
        items: Vec<Vec<UiSpan>>,
        #[serde(default)]
        ordered: bool,
    },
    Pre {
        #[serde(default)]
        text: String,
    },
    Table {
        /// Rows of cells of spans.
        #[serde(default)]
        rows: Vec<Vec<Vec<UiSpan>>>,
        #[serde(default, rename = "headerRows")]
        header_rows: u32,
    },
    /// An `<img>` or inline `<svg>`: only its alt text travels.
    Image {
        #[serde(default)]
        alt: String,
    },
    /// The field at this index of [`UiForm::fields`].
    Field { field: u32 },
    /// A block kind this build does not know (dropped by readers).
    #[serde(other)]
    Other,
}

/// One answerable control of a form.
#[derive(Clone, Debug, PartialEq, Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiFormField {
    /// A radio group (`multi: false`), checkbox group (`multi: true`) or `<select>`.
    #[serde(rename_all = "camelCase")]
    Choice {
        #[serde(default)]
        name: String,
        /// omp's `fieldQuestions`: the question this field answers, one line.
        #[serde(default)]
        question: String,
        #[serde(default)]
        label: Vec<UiSpan>,
        #[serde(default)]
        multi: bool,
        /// From a `<select>` (a single one draws as a dropdown).
        #[serde(default)]
        select: bool,
        /// omp adds a free-text "Other" answer.
        #[serde(default)]
        other: bool,
        #[serde(default)]
        required: bool,
        #[serde(default)]
        options: Vec<UiFormOption>,
    },
    /// A single-line `<input>` or a `<textarea>` (`multiline`).
    #[serde(rename_all = "camelCase")]
    Text {
        #[serde(default)]
        name: String,
        #[serde(default)]
        question: String,
        #[serde(default)]
        label: Vec<UiSpan>,
        /// The `<input type>` (`text`, `number`, `email`, `url`, …); `textarea` for textareas.
        #[serde(default, rename = "type")]
        input_type: String,
        #[serde(default)]
        multiline: bool,
        /// The prefilled text.
        #[serde(default)]
        value: String,
        #[serde(default)]
        placeholder: String,
        #[serde(default)]
        required: bool,
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
        #[serde(default)]
        pattern: Option<String>,
        #[serde(default)]
        min_length: Option<u32>,
        #[serde(default)]
        max_length: Option<u32>,
        /// Visible rows (1 for inputs).
        #[serde(default)]
        rows: u32,
    },
}

/// One answer of a [`UiFormField::Choice`] (its value stays in the extension).
#[derive(Clone, Debug, PartialEq, Deserialize, serde::Serialize)]
pub struct UiFormOption {
    #[serde(default)]
    pub label: Vec<UiSpan>,
    #[serde(default)]
    pub checked: bool,
    #[serde(default)]
    pub disabled: bool,
}

/// An omp session's OAuth account for one provider, and the provider's stored accounts it can be
/// pinned to.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LiveAccount {
    /// omp's provider id (`anthropic`).
    pub provider: String,
    /// None until omp selects a credential. A stored login is not evidence of usage.
    pub identity: Option<crate::usage::OAuthIdentity>,
    /// Chosen with `/session pin` (or [`CtlCommand::PinAccount`]): omp no longer re-ranks it.
    pub pinned: bool,
    /// The provider's stored OAuth accounts (`authStorage.oauth.accounts`), in omp's order.
    pub credentials: Vec<LiveCredential>,
}

/// One stored OAuth account of a provider.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LiveCredential {
    /// omp's credential id: what [`CtlCommand::PinAccount`] names.
    pub id: String,
    pub identity: crate::usage::OAuthIdentity,
}

/// What the main session runs right now. Unlike the session file (written from the first message
/// on) this is known for a fresh session too.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LiveModel {
    /// `provider/id`.
    pub selector: String,
    /// Effective level, as the file's `thinking_level_change` (no level → "off").
    pub thinking: String,
    /// What the user picked (`auto`, a level), when omp reports it.
    pub thinking_configured: Option<String>,
    /// Thinking cannot be turned off for this model.
    #[serde(default)]
    pub always_thinks: bool,
}

/// One row of the `/context` category meter.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ContextCategory {
    /// omp's id: `systemPrompt`, `systemTools`, `systemContext`, `skills`, `messages`.
    pub id: String,
    pub label: String,
    pub tokens: u64,
}

/// omp's `computeSessionContextBreakdown` (what `/context` shows) plus per-tool schema tokens.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ContextBreakdown {
    /// Model display name.
    pub model: Option<String>,
    pub context_window: u64,
    /// Provider-anchored total; not the sum of the categories.
    pub used_tokens: u64,
    /// True when `used_tokens` comes from the last assistant message's reported usage.
    pub anchored: bool,
    pub categories: Vec<ContextCategory>,
    pub auto_compact_buffer: u64,
    pub free_tokens: u64,
    /// Absolute token count at which auto-compaction triggers; `None` when it is off.
    pub threshold_tokens: Option<u64>,
    pub snapcompact_saved: Option<u64>,
    /// Per-tool schema tokens, descending.
    pub tools: Vec<(String, u64)>,
    pub skills: u32,
    pub computed_at_ms: i64,
}

fn default_trigger_turn() -> bool {
    true
}

/// Presentation label for a delivered custom message; omitted kinds retain the wait label.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliverKind {
    #[default]
    Wait,
    Watch,
    Message,
}

impl DeliverKind {
    fn custom_type(self) -> &'static str {
        match self {
            Self::Wait => "ompdeck-wait",
            Self::Watch => "ompdeck-watch",
            Self::Message => "ompdeck-message",
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CtlCommand {
    /// Select pushed feeds for this connection. Remembered and re-sent after reconnect.
    Subscribe {
        snapshots: bool,
        tools: bool,
    },
    /// Let omp verify quiescence and shut down through its normal session teardown.
    ParkIdle {
        root: PathBuf,
        expires_at: u64,
    },
    /// Complete an extension tool request. `details`, when present, must be a JSON object.
    ToolResult {
        id: u64,
        ok: bool,
        text: String,
        details: Option<serde_json::Value>,
    },
    /// Inject a main-session custom message at a step boundary, or start a turn if idle.
    /// With `trigger_turn: false`, retain it for the next user-started turn without waking.
    /// Accepted on any authenticated, root-fenced connection; `details` must be an object.
    Deliver {
        root: PathBuf,
        title: String,
        text: String,
        details: Option<serde_json::Value>,
        #[serde(default)]
        kind: DeliverKind,
        /// Start a turn when idle; false queues the message for the next user-started turn.
        #[serde(default = "default_trigger_turn")]
        trigger_turn: bool,
    },
    Kill {
        id: String,
        root: PathBuf,
    },
    Revive {
        id: String,
        root: PathBuf,
    },
    Chat {
        id: String,
        text: String,
        root: PathBuf,
    },
    /// Branch the session file at `entry_id` into a new file (live tab untouched). Reply: `new_file`.
    ForkAt {
        root: PathBuf,
        entry_id: String,
    },
    /// Move the live tab's leaf to `entry_id` (idle only), optionally summarising the branch
    /// being left (omp's `navigateTree` with `summarize`). Reply: `leaf`; `message` carries omp's
    /// own status ("Already at this point" when `entry_id` is the current leaf).
    Navigate {
        root: PathBuf,
        entry_id: String,
        /// Absent in payloads of older senders: no summary.
        #[serde(default)]
        summary: BranchSummary,
        /// Move a restored prompt to the caller instead of leaving a draft in omp.
        #[serde(default)]
        take_editor: bool,
    },
    /// Cancel a running branch summary started by [`CtlCommand::Navigate`] (omp's Esc in the
    /// `/tree` selector → `session.abortBranchSummary()`): the pending navigate answers
    /// `{ok:false,error:"summarization cancelled"}` and the leaf is unchanged. No-op (`ok:true`)
    /// when nothing is summarising. Refused (`session changed`) when `root` is no longer the
    /// tab's session, or `cancelling unavailable` on an omp without the abort method.
    AbortBranchSummary {
        root: PathBuf,
    },
    /// Set (or, with `None`/blank, remove) the label of `entry_id` in the live tab's session
    /// (`sessionManager.appendLabelChange`; any state, an append). Unknown entry → `ok: false`.
    SetLabel {
        root: PathBuf,
        entry_id: String,
        label: Option<String>,
    },
    /// omp's "re-answer ask" on the `ask` result node `entry_id` (idle only): omp shows its own
    /// ask dialog in the tab, the user answers it there, omp appends the new result and resumes
    /// the turn. The reply arrives once that finished (or was cancelled: `ok: false`,
    /// `error: "cancelled"`), which can take as long as the user needs.
    ReanswerAsk {
        root: PathBuf,
        entry_id: String,
    },
    /// Read (`doc: None`; reply `value` = omp's document `{path, doc}`) or save (`doc: Some`: the
    /// `WATCHDOG.yml` document of `scope`, an empty one deletes the file) the advisor configuration
    /// for the live tab's project, then apply the merged roster to the running session
    /// (`applyAdvisorConfigs`; reply `message` says how many advisors are active). `root`, when
    /// given, must still be the tab's session.
    AdvisorConfig {
        root: Option<PathBuf>,
        scope: crate::omp::AdvisorScope,
        doc: Option<serde_json::Value>,
    },
    /// Set (`Some("provider/id")`) or clear (`None`) the session-only task-agent model override
    /// (omp's task mode, `task.agentModelOverrides`). Reply `value` = the model now in effect.
    TaskModelOverride {
        root: Option<PathBuf>,
        model: Option<String>,
    },
    /// Session-effective role assignments and display metadata of available models.
    PickerInfo,
    /// omp's TUI `/switch <selector>` on the main session, minus the UI notice (never gated on
    /// idle, like the slash command): the session-only model change. Reply `value`
    /// `{model: "provider/id", thinking}`, `message` `Session-only model: provider/id` (plus the
    /// resolver's warning). `Unknown model: <selector>` when nothing matches; error
    /// `needs_compact` (nothing changed) when an older omp requires compaction before switching.
    SwitchModel {
        selector: String,
    },
    /// omp's TUI `/effort <level>` on the main session: reply `value` `{thinking}`, `message`
    /// `Thinking set to <level>.`; omp's own text (`Unknown thinking level: … Available: …`) on a
    /// refused level.
    SetEffort {
        level: String,
    },
    /// Steer the main session's running turn with `text`, whatever omp's `steeringTarget` says
    /// ([`LiveSnapshot::steer_aside`]); refused when omp is idle. `attachments`: image files are
    /// attached as images, others go in as their path.
    Steer {
        root: PathBuf,
        text: String,
        #[serde(default)]
        attachments: Vec<PathBuf>,
    },
    /// omp's check for secrets in a pasted text, for `text` that reaches it another way. A found
    /// value is protected in the session unless the user calls it harmless, so the reply can take
    /// as long as they do. Refused when `text` must not be sent.
    CheckSecrets {
        text: String,
    },
    /// Answer the pending UI request `id` ([`PendingUi::id`]) with `value`, the dialog
    /// function's own result: a label (`select`), `true`/`false` (`confirm`), text
    /// (`input`/`editor`), omp's `{kind:"submit",results:[…]}` (`ask`), or `"once"` / `"session"`
    /// / `"deny"` / `{grant,always}` (`approve`). `null` cancels. Replies `no such request` when
    /// the request is gone (the terminal answered first) or the extension has no UI hook.
    /// When set, `pid` must match the current omp process or the answer is refused as gone.
    AnswerUi {
        id: u64,
        value: serde_json::Value,
        root: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
    },
    /// Refresh the provider's online catalog after another omp logged in or out.
    RefreshProvider {
        provider: String,
    },
    /// Re-read omp's settings and `models.yml`: the session's model gets its compaction point and
    /// context window from there.
    RefreshLimits,
    /// Pin the main session to the stored OAuth account `credential` of `provider`, the provider
    /// of its current model (`None`: unpin, omp picks again). Refused while streaming, and when
    /// `root` (if given) or the model's provider no longer match.
    PinAccount {
        root: Option<PathBuf>,
        provider: String,
        credential: Option<String>,
    },
    /// Delete subagents of the live tab's session for good: each target (and every agent nested
    /// under it) is aborted if running, released and unregistered from omp's registry, then its
    /// files are removed (`<id>.jsonl`, `.jsonl.tombstone`, `.md`, `.patch`, `.nested-*.patch`
    /// and the `<id>/` directory of nested agents and artifacts). With `keep_running`, a target
    /// that is running in omp — or has a running nested agent — is skipped instead. Advisor
    /// transcripts are never deleted. Reply `value` = [`DeleteOutcome`]; `ok: false` only when
    /// the whole command is refused (`session changed`, older extension: `unknown cmd`).
    DeleteAgents {
        root: PathBuf,
        agents: Vec<DeleteTarget>,
        keep_running: bool,
    },
    /// Whether the main session's editor buffer is empty, straight from omp (`ctx.ui.
    /// getEditorText()`): a terminal grid shows omp's ghost prediction (omp ≥ 19) over an empty
    /// buffer exactly like a one-row draft with the cursor at its start. Answer:
    /// [`CtlReply::editor_empty`]; an older extension replies `unknown cmd`.
    EditorState,
    /// Private read, not a snapshot field: copy only this session's idle composer.
    EditorDraft {
        root: Option<PathBuf>,
    },
}

/// How much of the branch left behind by [`CtlCommand::Navigate`] omp summarises into the new
/// position (omp's "Summarize branch?" choice).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BranchSummary {
    /// "No summary".
    #[default]
    None,
    /// "Summarize", with omp's default prompt.
    Summarize,
    /// "Summarize with custom prompt": these instructions steer the summary.
    Custom(String),
}

/// One subagent [`CtlCommand::DeleteAgents`] removes: its id and transcript, as scanned
/// (`AgentSummary::{id, path}`). The extension refuses a transcript outside the root session's
/// artifact directory or whose file stem is not `id`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeleteTarget {
    pub id: String,
    pub transcript: PathBuf,
}

/// What [`CtlCommand::DeleteAgents`] did, from the reply's `value`.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeleteOutcome {
    /// Requested ids whose agent and files are gone.
    pub deleted: Vec<String>,
    /// Requested ids left alone, with why (`running`, `not found`, `advisor`, `outside session`,
    /// or the error that stopped it).
    pub skipped: Vec<SkippedAgent>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SkippedAgent {
    pub id: String,
    pub reason: String,
}

impl DeleteOutcome {
    /// The outcome carried by a successful reply; `None` when the reply has none (refused).
    pub fn of(reply: &CtlReply) -> Option<DeleteOutcome> {
        serde_json::from_value(reply.value.clone()?).ok()
    }
}

/// Prompt taken from omp by [`CtlCommand::Navigate`], if the extension supplied it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NavigateOutcome {
    pub editor_text: Option<String>,
    pub editor_images: u32,
    pub editor_blobs: Vec<Vec<String>>,
}

impl NavigateOutcome {
    pub fn of(reply: &CtlReply) -> NavigateOutcome {
        let Some(value) = &reply.value else {
            return Self::default();
        };
        Self {
            editor_text: value
                .get("editorText")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
            editor_images: value
                .get("editorImages")
                .and_then(|v| v.as_u64())
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or_default(),
            editor_blobs: value
                .get("editorBlobs")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .take(8)
                .filter_map(|row| {
                    let ids = row
                        .as_array()?
                        .iter()
                        .take(2)
                        .filter_map(|id| id.as_str())
                        .filter(|id| {
                            id.len() == 16
                                && id
                                    .bytes()
                                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                        })
                        .map(str::to_owned)
                        .collect::<Vec<_>>();
                    (!ids.is_empty()).then_some(ids)
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CtlReply {
    pub ok: bool,
    pub error: Option<String>,
    /// Machine-readable refusal, e.g. `root_mismatch` when the conversation changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// `ForkAt`: the new session file.
    pub new_file: Option<PathBuf>,
    /// `Navigate`: the leaf after the move.
    pub leaf: Option<String>,
    /// `Navigate` / `ReanswerAsk`: journal tail observed with `leaf`, absent on older extensions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<String>,
    /// Result payload of commands that return data (`AdvisorConfig`, `TaskModelOverride`).
    #[serde(default)]
    pub value: Option<serde_json::Value>,
    /// omp's own status text for the user ("Already at this point", "Saved … — 2 advisors active.").
    #[serde(default)]
    pub message: Option<String>,
}

impl CtlReply {
    /// [`CtlCommand::EditorState`]'s answer; `None` when the extension could not say (refused,
    /// not connected, older extension).
    pub fn editor_empty(&self) -> Option<bool> {
        self.value
            .as_ref()
            .filter(|_| self.ok)?
            .get("empty")?
            .as_bool()
    }
}

/// An agent's request for OmpDeck, attributed to its session file at execution time.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ToolRequest {
    pub id: u64,
    /// Client connection serial at receipt; first accepted hello is connection 1.
    pub connection: u64,
    /// Short name, without the `ompdeck_` prefix.
    pub name: String,
    pub args: serde_json::Value,
    pub root: Option<PathBuf>,
}

/// Ordered tool pushes from the extension; cancellation refers to the request's id.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ToolEvent {
    Request(ToolRequest),
    Cancel(u64),
}

// ---- wire format -------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(tag = "t")]
enum WireMsg {
    #[serde(rename = "hello")]
    Hello(WireHello),
    #[serde(rename = "agents")]
    Agents(Box<WireSnapshot>),
    #[serde(rename = "tool")]
    Tool {
        id: u64,
        name: String,
        args: serde_json::Value,
        root: Option<PathBuf>,
    },
    #[serde(rename = "tool_cancel")]
    ToolCancel { id: u64 },
    #[serde(rename = "reply")]
    Reply {
        rid: u64,
        ok: bool,
        #[serde(default)]
        error: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        #[serde(default, rename = "newFile")]
        new_file: Option<PathBuf>,
        #[serde(default)]
        leaf: Option<String>,
        #[serde(default)]
        tail: Option<String>,
        #[serde(default)]
        value: Option<serde_json::Value>,
        #[serde(default)]
        message: Option<String>,
    },
}

#[derive(Deserialize)]
struct WireHello {
    v: u32,
    #[serde(default)]
    ui_hook: bool,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default)]
    tools: Vec<String>,
    #[serde(default)]
    extension_revision: Option<String>,
    #[serde(default)]
    omp: Option<String>,
}

#[derive(Deserialize)]
struct WireSnapshot {
    #[serde(default)]
    pid: u32,
    #[serde(default, rename = "sessionFile")]
    session_file: Option<PathBuf>,
    #[serde(default, rename = "mainIdle")]
    main_idle: Option<bool>,
    #[serde(default)]
    leaf: Option<String>,
    #[serde(default)]
    tail: Option<String>,
    #[serde(default)]
    agents: Vec<Lenient<WireAgent>>,
    #[serde(default)]
    context: Option<Lenient<WireContext>>,
    #[serde(default)]
    model: Option<Lenient<WireModel>>,
    #[serde(default, rename = "pendingUi")]
    pending_ui: Vec<Lenient<PendingUi>>,
    #[serde(default)]
    account: Option<Lenient<WireAccount>>,
    #[serde(default)]
    progress: Option<Lenient<WireProgress>>,
    #[serde(default, rename = "steerAside")]
    steer_aside: bool,
    #[serde(default, rename = "browserPages")]
    browser_pages: Vec<Lenient<browser::BrowserPage>>,
}

#[derive(Deserialize)]
struct WireProgress {
    phases: Vec<TodoPhase>,
    goal: Option<WireGoalInfo>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireGoalInfo {
    objective: String,
    status: WireGoalStatus,
    tokens_used: u64,
    token_budget: Option<u64>,
    time_used_seconds: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum WireGoalStatus {
    Active,
    Paused,
    BudgetLimited,
    Complete,
    Dropped,
    #[serde(other)]
    Unknown,
}

impl From<WireProgress> for Progress {
    fn from(w: WireProgress) -> Self {
        Self {
            phases: w.phases,
            goal: w.goal.map(|g| GoalInfo {
                objective: g.objective,
                status: match g.status {
                    WireGoalStatus::Active => GoalStatus::Active,
                    WireGoalStatus::Paused => GoalStatus::Paused,
                    WireGoalStatus::BudgetLimited => GoalStatus::BudgetLimited,
                    WireGoalStatus::Complete => GoalStatus::Complete,
                    WireGoalStatus::Dropped => GoalStatus::Dropped,
                    WireGoalStatus::Unknown => GoalStatus::Unknown,
                },
                tokens_used: g.tokens_used,
                token_budget: g.token_budget,
                time_used_seconds: g.time_used_seconds,
            }),
            truncated: w.truncated,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireAccount {
    provider: String,
    #[serde(default)]
    active_credential_id: Option<String>,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    credentials: Vec<Lenient<WireCredential>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCredential {
    credential_id: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    org_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireModel {
    selector: String,
    #[serde(default)]
    thinking_level: Option<String>,
    #[serde(default)]
    configured: Option<String>,
    #[serde(default)]
    always_thinks: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireContext {
    #[serde(default)]
    model: Option<String>,
    context_window: u64,
    used_tokens: u64,
    #[serde(default)]
    anchored: bool,
    #[serde(default)]
    categories: Vec<Lenient<WireCategory>>,
    #[serde(default)]
    auto_compact_buffer: u64,
    #[serde(default)]
    free_tokens: u64,
    #[serde(default)]
    threshold_tokens: Option<u64>,
    #[serde(default)]
    snapcompact_saved: Option<u64>,
    #[serde(default)]
    tools: Vec<Lenient<WireTool>>,
    #[serde(default)]
    skills: u32,
    #[serde(default)]
    computed_at: i64,
}

#[derive(Deserialize)]
struct WireCategory {
    id: String,
    #[serde(default)]
    label: Option<String>,
    tokens: u64,
}

#[derive(Deserialize)]
struct WireTool {
    name: String,
    tokens: u64,
}

impl From<WireContext> for ContextBreakdown {
    fn from(w: WireContext) -> Self {
        ContextBreakdown {
            model: w.model,
            context_window: w.context_window,
            used_tokens: w.used_tokens,
            anchored: w.anchored,
            categories: w
                .categories
                .into_iter()
                .filter_map(|c| match c {
                    Lenient::Ok(c) => Some(ContextCategory {
                        label: c.label.unwrap_or_else(|| c.id.clone()),
                        id: c.id,
                        tokens: c.tokens,
                    }),
                    Lenient::Bad(_) => None,
                })
                .collect(),
            auto_compact_buffer: w.auto_compact_buffer,
            free_tokens: w.free_tokens,
            threshold_tokens: w.threshold_tokens,
            snapcompact_saved: w.snapcompact_saved,
            tools: w
                .tools
                .into_iter()
                .filter_map(|t| match t {
                    Lenient::Ok(t) => Some((t.name, t.tokens)),
                    Lenient::Bad(_) => None,
                })
                .collect(),
            skills: w.skills,
            computed_at_ms: w.computed_at,
        }
    }
}

/// An element that failed to parse is skipped instead of failing the whole snapshot.
#[derive(Deserialize)]
#[serde(untagged)]
enum Lenient<T> {
    Ok(T),
    Bad(serde::de::IgnoredAny),
}

#[derive(Deserialize)]
struct WireAgent {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    parent: Option<String>,
    status: LiveStatus,
    #[serde(default)]
    activity: Option<String>,
    #[serde(default)]
    live: bool,
    #[serde(default)]
    streaming: Option<bool>,
    #[serde(default, rename = "sessionFile")]
    session_file: Option<PathBuf>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    unread: Option<u32>,
}

impl From<WireSnapshot> for LiveSnapshot {
    fn from(w: WireSnapshot) -> Self {
        let agents = w
            .agents
            .into_iter()
            .filter_map(|a| match a {
                Lenient::Ok(a) => Some(LiveAgent {
                    name: a.name.unwrap_or_else(|| a.id.clone()),
                    id: a.id,
                    parent: a.parent,
                    status: a.status,
                    activity: a.activity,
                    live: a.live,
                    streaming: a.streaming,
                    session_file: a.session_file,
                    model: a.model,
                    unread: a.unread,
                }),
                Lenient::Bad(_) => {
                    log::debug!("ctl: skipped malformed agent entry");
                    None
                }
            })
            .collect();
        let pending_ui = w
            .pending_ui
            .into_iter()
            .filter_map(|p| match p {
                Lenient::Ok(p) => Some(p),
                Lenient::Bad(_) => {
                    log::debug!("ctl: skipped unknown or malformed pending UI request");
                    None
                }
            })
            .collect();
        LiveSnapshot {
            pending_ui,
            pid: w.pid,
            session_file: w.session_file,
            steer_aside: w.steer_aside,
            browser_pages: w
                .browser_pages
                .into_iter()
                .filter_map(|p| match p {
                    Lenient::Ok(p) => Some(p),
                    Lenient::Bad(_) => None,
                })
                .collect(),
            main_idle: w.main_idle,
            leaf: w.leaf,
            tail: w.tail,
            agents,
            progress: match w.progress {
                Some(Lenient::Ok(p)) => Some(p.into()),
                Some(Lenient::Bad(_)) => {
                    log::debug!("ctl: ignored malformed progress");
                    None
                }
                None => None,
            },
            context: match w.context {
                Some(Lenient::Ok(c)) => Some(c.into()),
                Some(Lenient::Bad(_)) => {
                    log::debug!("ctl: ignored malformed context breakdown");
                    None
                }
                None => None,
            },
            model: match w.model {
                Some(Lenient::Ok(m)) if !m.selector.is_empty() => Some(LiveModel {
                    selector: m.selector,
                    thinking: m.thinking_level.unwrap_or_else(|| "off".to_owned()),
                    thinking_configured: m.configured,
                    always_thinks: m.always_thinks,
                }),
                Some(Lenient::Ok(_)) | None => None,
                Some(Lenient::Bad(_)) => {
                    log::debug!("ctl: ignored malformed model state");
                    None
                }
            },
            account: match w.account {
                Some(Lenient::Ok(a)) if !a.provider.is_empty() => {
                    let credentials: Vec<_> = a
                        .credentials
                        .into_iter()
                        .filter_map(|c| {
                            let Lenient::Ok(c) = c else { return None };
                            if c.credential_id.is_empty() {
                                return None;
                            }
                            let identity = crate::usage::OAuthIdentity::new(
                                c.email.as_deref(),
                                c.account_id.as_deref(),
                                c.project_id.as_deref(),
                                c.org_id.as_deref(),
                            )?;
                            Some(LiveCredential {
                                id: c.credential_id,
                                identity,
                            })
                        })
                        .collect();
                    let active = a.active_credential_id.and_then(|id| {
                        credentials
                            .iter()
                            .find(|c| c.id == id)
                            .map(|c| c.identity.clone())
                    });
                    (!credentials.is_empty()).then_some(LiveAccount {
                        provider: a.provider,
                        pinned: active.is_some() && a.pinned,
                        identity: active,
                        credentials,
                    })
                }
                Some(Lenient::Ok(_)) => None,
                None => None,
                Some(Lenient::Bad(_)) => {
                    log::debug!("ctl: ignored malformed account");
                    None
                }
            },
        }
    }
}

fn encode(rid: u64, cmd: &CtlCommand) -> Vec<u8> {
    let v = match cmd {
        CtlCommand::Subscribe { snapshots, tools } => {
            serde_json::json!({"rid": rid, "t": "subscribe", "snapshots": snapshots, "tools": tools})
        }
        CtlCommand::ParkIdle { root, expires_at } => {
            serde_json::json!({"rid": rid, "t": "park_idle", "root": root, "expiresAt": expires_at})
        }
        CtlCommand::ToolResult {
            id,
            ok,
            text,
            details,
        } => {
            let mut value = serde_json::json!({"rid": rid, "t": "tool_result", "id": id, "ok": ok, "text": text});
            if let Some(details) = details {
                value["details"] = details.clone();
            }
            value
        }
        CtlCommand::Deliver {
            root,
            title,
            text,
            details,
            trigger_turn,
            kind,
        } => {
            let mut value = serde_json::json!({"rid": rid, "t": "deliver", "root": root, "title": title, "text": text, "customType": kind.custom_type()});
            if let Some(details) = details {
                value["details"] = details.clone();
            }
            if !trigger_turn {
                value["triggerTurn"] = serde_json::json!(false);
            }
            value
        }
        CtlCommand::Kill { id, root } => {
            serde_json::json!({"rid": rid, "t": "kill", "id": id, "root": root})
        }
        CtlCommand::Revive { id, root } => {
            serde_json::json!({"rid": rid, "t": "revive", "id": id, "root": root})
        }
        CtlCommand::Chat { id, text, root } => {
            serde_json::json!({"rid": rid, "t": "chat", "id": id, "text": text, "root": root})
        }
        CtlCommand::ForkAt { root, entry_id } => {
            serde_json::json!({"rid": rid, "t": "fork_at", "entryId": entry_id, "root": root})
        }
        CtlCommand::AnswerUi {
            id,
            value,
            root,
            pid,
        } => {
            let mut command = serde_json::json!({"rid": rid, "t": "answer_ui", "id": id, "value": value, "root": root});
            if let Some(pid) = pid {
                command["pid"] = serde_json::json!(pid);
            }
            command
        }
        CtlCommand::Navigate {
            root,
            entry_id,
            summary,
            take_editor,
        } => {
            let (summarize, instructions) = match summary {
                BranchSummary::None => (false, None),
                BranchSummary::Summarize => (true, None),
                BranchSummary::Custom(text) => (true, Some(text)),
            };
            let mut value = serde_json::json!({"rid": rid, "t": "navigate", "entryId": entry_id, "root": root,
                "summarize": summarize, "customInstructions": instructions});
            if *take_editor {
                value["takeEditor"] = true.into();
            }
            value
        }
        CtlCommand::AbortBranchSummary { root } => {
            serde_json::json!({"rid": rid, "t": "abort_branch_summary", "root": root})
        }
        CtlCommand::SetLabel {
            root,
            entry_id,
            label,
        } => {
            serde_json::json!({"rid": rid, "t": "set_label", "entryId": entry_id, "root": root, "label": label})
        }
        CtlCommand::ReanswerAsk { root, entry_id } => {
            serde_json::json!({"rid": rid, "t": "reanswer_ask", "entryId": entry_id, "root": root})
        }
        CtlCommand::AdvisorConfig { root, scope, doc } => {
            serde_json::json!({"rid": rid, "t": "advisor_config", "root": root, "scope": scope.as_str(), "doc": doc})
        }
        CtlCommand::TaskModelOverride { root, model } => {
            serde_json::json!({"rid": rid, "t": "task_model_override", "root": root, "model": model})
        }
        CtlCommand::PickerInfo => serde_json::json!({"rid": rid, "t": "picker_info"}),
        CtlCommand::SwitchModel { selector } => {
            serde_json::json!({"rid": rid, "t": "switch_model", "selector": selector})
        }
        CtlCommand::SetEffort { level } => {
            serde_json::json!({"rid": rid, "t": "set_effort", "level": level})
        }
        CtlCommand::Steer {
            root,
            text,
            attachments,
        } => {
            serde_json::json!({"rid": rid, "t": "steer", "root": root, "text": text, "attachments": attachments})
        }
        CtlCommand::CheckSecrets { text } => {
            serde_json::json!({"rid": rid, "t": "check_secrets", "text": text})
        }
        CtlCommand::RefreshProvider { provider } => {
            serde_json::json!({"rid": rid, "t": "refresh_provider", "provider": provider})
        }
        CtlCommand::RefreshLimits => serde_json::json!({"rid": rid, "t": "refresh_limits"}),
        CtlCommand::PinAccount {
            root,
            provider,
            credential,
        } => {
            serde_json::json!({"rid": rid, "t": "pin_account", "root": root, "provider": provider, "credentialId": credential})
        }
        CtlCommand::DeleteAgents {
            root,
            agents,
            keep_running,
        } => {
            let agents: Vec<_> = agents
                .iter()
                .map(|a| serde_json::json!({"id": a.id, "file": a.transcript}))
                .collect();
            serde_json::json!({"rid": rid, "t": "delete_agents", "root": root,
                "agents": agents, "keepRunning": keep_running})
        }
        CtlCommand::EditorState => serde_json::json!({"rid": rid, "t": "editor_state"}),
        CtlCommand::EditorDraft { root } => {
            serde_json::json!({"rid": rid, "t": "editor_draft", "root": root})
        }
    };
    let mut line = v.to_string().into_bytes();
    line.push(b'\n');
    line
}

// ---- client ------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Subscription {
    snapshots: bool,
    tools: bool,
}

impl Default for Subscription {
    fn default() -> Self {
        Self {
            snapshots: true,
            tools: false,
        }
    }
}

#[derive(Default)]
struct Shared {
    connected: AtomicBool,
    connection: AtomicU64,
    ui_hook: AtomicBool,
    shutdown: AtomicBool,
    next_id: AtomicU64,
    next_arrival: AtomicU64,
    latest: Mutex<Option<(u64, Arc<LiveSnapshot>)>>,
    replies: Mutex<Vec<(u64, (u64, CtlReply))>>,
    extension_revision: Mutex<Option<String>>,
    omp_version: Mutex<Option<String>>,
    features: Mutex<Vec<String>>,
    tools: Mutex<Vec<String>>,
    tool_requests: Mutex<Vec<ToolEvent>>,
    subscription: Mutex<Subscription>,
}

impl Shared {
    fn push_reply(&self, id: u64, reply: CtlReply) {
        let mut replies = lock(&self.replies);
        replies.push((
            self.next_arrival.fetch_add(1, Ordering::Relaxed),
            (id, reply),
        ));
    }

    fn publish_snapshot(&self, snapshot: LiveSnapshot) -> bool {
        let mut latest = lock(&self.latest);
        let arrival = self.next_arrival.fetch_add(1, Ordering::Relaxed);
        if let Some((at, previous)) = &mut *latest
            && **previous == snapshot
        {
            *at = arrival;
            false
        } else {
            *latest = Some((arrival, Arc::new(snapshot)));
            true
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

enum WorkerMessage {
    Command(u64, Option<u64>, CtlCommand),
    /// Ends the pause between two attempts to connect.
    Connect,
    Shutdown,
}

/// One thread per client: connects to the endpoint of `dir` (`<dir>/ctl.sock` on Unix), reconnects with backoff (≤ 2 s) when the
/// socket is absent or closed; never blocks the caller. Dropping closes the socket and joins the thread.
pub struct CtlClient {
    shared: Arc<Shared>,
    commands: Sender<WorkerMessage>,
    thread: Option<JoinHandle<()>>,
}

/// The latest snapshot and drained replies, with wire order preserved between the two kinds.
pub struct LiveUpdates {
    /// The same snapshot [`CtlClient::latest`] would return at the time of the read.
    pub snapshot: Option<Arc<LiveSnapshot>>,
    /// Arrival number of that snapshot, even when its content did not change.
    pub snapshot_arrival: Option<u64>,
    /// Replies drained in arrival order.
    pub replies: Vec<(u64, CtlReply)>,
    /// How many replies arrived before `snapshot`; 0 when there is no snapshot.
    pub replies_before_snapshot: usize,
    /// Connection serial of the client; 0 until the first accepted hello.
    pub connection: u64,
}

impl CtlClient {
    /// `on_update` runs on the client thread whenever the snapshot changes, the connection state
    /// changes, or a reply arrives.
    pub fn spawn(dir: PathBuf, on_update: impl Fn() + Send + 'static) -> CtlClient {
        Self::spawn_with_key(dir, default_key_file(), on_update)
    }

    /// [`spawn`](Self::spawn) authenticating with the secret at `key_file` (it must be the one
    /// [`ctl_env_with_key`] used for the extension). Ignored where no secret is used.
    pub fn spawn_with_key(
        dir: PathBuf,
        key_file: PathBuf,
        on_update: impl Fn() + Send + 'static,
    ) -> CtlClient {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel();
        let worker = Worker {
            shared: Arc::clone(&shared),
            commands: rx,
            dir,
            key_file,
            on_update: Box::new(on_update),
            pending: HashSet::new(),
        };
        let thread = thread::Builder::new()
            .name("omp-deck-ctl".into())
            .spawn(move || worker.run())
            .map_err(|e| log::warn!("ctl: cannot start client thread: {e}"))
            .ok();
        CtlClient {
            shared,
            commands: tx,
            thread,
        }
    }

    /// True while a socket is open and the server's `hello` (protocol v1) was received.
    pub fn connected(&self) -> bool {
        self.shared.connected.load(Ordering::Acquire)
    }

    /// While not connected: try again now instead of after the pause between attempts.
    pub fn connect_now(&self) {
        let _ = self.commands.send(WorkerMessage::Connect);
    }

    /// The connected extension wrapped omp's dialog functions, so [`LiveSnapshot::pending_ui`] is
    /// complete and [`CtlCommand::AnswerUi`] can answer. `false` when offline or for an older or
    /// drifted extension.
    pub fn ui_hook(&self) -> bool {
        self.shared.ui_hook.load(Ordering::Acquire)
    }

    /// Revision of the loaded extension from its hello, absent when offline or on a legacy hello.
    pub fn extension_revision(&self) -> Option<String> {
        let revision = lock(&self.shared.extension_revision);
        if self.connected() {
            revision.clone()
        } else {
            None
        }
    }

    /// The omp version this session runs, from the last hello (the process cannot change it, so it
    /// is kept while offline); `None` from older extensions.
    pub fn omp_version(&self) -> Option<String> {
        lock(&self.shared.omp_version).clone()
    }

    /// Features advertised by the connected extension; empty while offline.
    /// `deliver_no_wake` is required before sending `Deliver { trigger_turn: false, .. }`;
    /// legacy `deliver` alone only guarantees waking delivery.
    pub fn features(&self) -> Vec<String> {
        lock(&self.shared.features).clone()
    }

    /// The serial of the connection that advertised `feature`, for use with `send_on`.
    pub fn connection_with_feature(&self, feature: &str) -> Option<u64> {
        let features = lock(&self.shared.features);
        (self.connected() && features.iter().any(|f| f == feature))
            .then(|| self.shared.connection.load(Ordering::Relaxed))
    }

    /// Serial of the current (or, while offline, the last) connection: 0 before the first hello,
    /// one more for every later one. The same value as [`LiveUpdates::connection`]; facts learned
    /// on one connection are stale once it differs.
    pub fn connection_serial(&self) -> u64 {
        self.shared.connection.load(Ordering::Acquire)
    }

    /// Registered full tool names advertised by the extension; empty while offline.
    pub fn tools(&self) -> Vec<String> {
        lock(&self.shared.tools).clone()
    }

    /// Drain tool requests/cancellations in arrival order.
    pub fn take_tool_requests(&self) -> Vec<ToolEvent> {
        std::mem::take(&mut *lock(&self.shared.tool_requests))
    }

    /// `None` until the first snapshot and after a disconnect.
    pub fn latest(&self) -> Option<Arc<LiveSnapshot>> {
        lock(&self.shared.latest)
            .as_ref()
            .map(|(_, snapshot)| Arc::clone(snapshot))
    }

    /// Arrival number of the latest snapshot, or `None` until one arrives or after disconnect.
    pub fn snapshot_arrival(&self) -> Option<u64> {
        lock(&self.shared.latest).as_ref().map(|(at, _)| *at)
    }

    /// Queued; the reply arrives via [`take_replies`](Self::take_replies) (and `on_update` fires).
    /// Not connected → the reply is `ok: false`. Returns the request id.
    pub fn send(&self, cmd: CtlCommand) -> u64 {
        self.queue(None, cmd)
    }

    /// Queue only for the connection that produced a [`ToolRequest`]. A different connection
    /// receives no bytes and yields an `ok: false` reply with "connection changed".
    pub fn send_on(&self, connection: u64, cmd: CtlCommand) -> u64 {
        self.queue(Some(connection), cmd)
    }

    fn queue(&self, connection: Option<u64>, cmd: CtlCommand) -> u64 {
        if let CtlCommand::Subscribe { snapshots, tools } = &cmd
            && connection.is_none()
        {
            *lock(&self.shared.subscription) = Subscription {
                snapshots: *snapshots,
                tools: *tools,
            };
        }
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        if self
            .commands
            .send(WorkerMessage::Command(id, connection, cmd))
            .is_err()
        {
            self.shared
                .push_reply(id, failure("control client stopped"));
        }
        id
    }

    pub fn take_replies(&self) -> Vec<(u64, CtlReply)> {
        std::mem::take(&mut *lock(&self.shared.replies))
            .into_iter()
            .map(|(_, reply)| reply)
            .collect()
    }

    /// Drain replies and locate the latest snapshot in their arrival order.
    ///
    /// A reply is never drained by a later call than a snapshot received after it. Process
    /// `replies[..replies_before_snapshot]`, the snapshot if new, then the rest of `replies`.
    pub fn take_updates(&self) -> LiveUpdates {
        // Hold the replies lock through the snapshot read so no reply can arrive between the
        // drain and a newer snapshot. Neither publisher ever holds both locks.
        let mut pending = lock(&self.shared.replies);
        let replies = std::mem::take(&mut *pending);
        let latest = lock(&self.shared.latest);
        let (snapshot, snapshot_arrival, replies_before_snapshot) =
            latest.as_ref().map_or((None, None, 0), |(at, snapshot)| {
                (
                    Some(Arc::clone(snapshot)),
                    Some(*at),
                    replies.partition_point(|(seq, _)| seq < at),
                )
            });
        let connection = self.shared.connection.load(Ordering::Relaxed);
        drop(latest);
        drop(pending);
        LiveUpdates {
            snapshot,
            snapshot_arrival,
            replies: replies.into_iter().map(|(_, reply)| reply).collect(),
            replies_before_snapshot,
            connection,
        }
    }
}

impl Drop for CtlClient {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        // recv_timeout is not woken by Thread::unpark: wake reconnect backoff on its own channel.
        let _ = self.commands.send(WorkerMessage::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn failure(msg: &str) -> CtlReply {
    CtlReply {
        ok: false,
        error: Some(msg.to_string()),
        ..CtlReply::default()
    }
}

struct Worker {
    shared: Arc<Shared>,
    commands: Receiver<WorkerMessage>,
    dir: PathBuf,
    key_file: PathBuf,
    on_update: Box<dyn Fn() + Send>,
    /// Request ids written to the current connection and not yet answered.
    pending: HashSet<u64>,
}

enum Exit {
    Shutdown,
    Disconnected,
}

impl Worker {
    fn stopping(&self) -> bool {
        self.shared.shutdown.load(Ordering::Acquire)
    }

    fn run(mut self) {
        let mut backoff = BACKOFF_START;
        while !self.stopping() {
            match os::connect(&self.dir, &self.key_file) {
                Ok(stream) => {
                    backoff = BACKOFF_START;
                    let exit = self.session(stream);
                    self.reset();
                    if matches!(exit, Exit::Shutdown) {
                        return;
                    }
                }
                Err(e) => log::trace!("ctl: connect {}: {e}", self.dir.display()),
            }
            if !self.wait(backoff) {
                return;
            }
            backoff = (backoff * 2).min(BACKOFF_MAX);
        }
    }

    /// Sleeps up to `d` while rejecting commands (nothing is connected). False = shutdown.
    fn wait(&mut self, d: Duration) -> bool {
        match self.commands.recv_timeout(d) {
            Ok(WorkerMessage::Command(id, _, _)) => {
                self.shared.push_reply(id, failure("not connected"));
                (self.on_update)();
                !self.stopping()
            }
            Ok(WorkerMessage::Shutdown) => false,
            Ok(WorkerMessage::Connect) | Err(RecvTimeoutError::Timeout) => !self.stopping(),
            Err(RecvTimeoutError::Disconnected) => false,
        }
    }

    /// Connection ended: drop the snapshot, fail unanswered requests, tell the UI.
    fn reset(&mut self) {
        let was_connected = self.shared.connected.swap(false, Ordering::AcqRel);
        self.shared.ui_hook.store(false, Ordering::Release);
        *lock(&self.shared.extension_revision) = None;
        lock(&self.shared.features).clear();
        lock(&self.shared.tools).clear();
        lock(&self.shared.tool_requests).clear();
        let had_snapshot = lock(&self.shared.latest).take().is_some();
        let mut changed = was_connected || had_snapshot;
        if !self.pending.is_empty() {
            for id in self.pending.drain() {
                self.shared.push_reply(id, failure("connection closed"));
            }
            changed = true;
        }
        if changed && !self.stopping() {
            (self.on_update)();
        }
    }

    fn session(&mut self, mut stream: os::Conn) -> Exit {
        let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
        let mut chunk = vec![0u8; 64 * 1024];
        let mut discarding = false;
        let mut hello = false;
        loop {
            if self.stopping() {
                return Exit::Shutdown;
            }
            while let Ok(message) = self.commands.try_recv() {
                let (id, connection, cmd) = match message {
                    WorkerMessage::Command(id, connection, cmd) => (id, connection, cmd),
                    WorkerMessage::Connect => continue,
                    WorkerMessage::Shutdown => return Exit::Shutdown,
                };
                if !hello {
                    self.shared.push_reply(id, failure("not connected"));
                    (self.on_update)();
                } else if connection
                    .is_some_and(|serial| serial != self.shared.connection.load(Ordering::Relaxed))
                {
                    self.shared.push_reply(id, failure("connection changed"));
                    (self.on_update)();
                } else if stream.write_all(&encode(id, &cmd)).is_ok() {
                    self.pending.insert(id);
                    if let CtlCommand::Subscribe { snapshots, tools } = cmd
                        && connection.is_some()
                    {
                        *lock(&self.shared.subscription) = Subscription { snapshots, tools };
                    }
                } else {
                    self.shared.push_reply(id, failure("write failed"));
                    return Exit::Disconnected;
                }
            }
            match stream.read(&mut chunk) {
                Ok(0) => return Exit::Disconnected,
                Ok(n) => {
                    let had_hello = hello;
                    if !self.feed(&chunk[..n], &mut buf, &mut discarding, &mut hello) {
                        return Exit::Disconnected;
                    }
                    if hello && !had_hello {
                        let desired = *lock(&self.shared.subscription);
                        let subscribe = CtlCommand::Subscribe {
                            snapshots: desired.snapshots,
                            tools: desired.tools,
                        };
                        // rid 0 is reserved for this internal subscription; its reply is ignored.
                        if stream.write_all(&encode(0, &subscribe)).is_err() {
                            return Exit::Disconnected;
                        }
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => return Exit::Disconnected,
            }
        }
    }

    /// Splits `data` into lines (bounded by [`MAX_LINE`]) and handles each. False = protocol mismatch.
    fn feed(
        &mut self,
        mut data: &[u8],
        buf: &mut Vec<u8>,
        discarding: &mut bool,
        hello: &mut bool,
    ) -> bool {
        while !data.is_empty() {
            let Some(nl) = memchr::memchr(b'\n', data) else {
                if !*discarding {
                    if buf.len() + data.len() > MAX_LINE {
                        log::warn!("ctl: oversized line dropped");
                        buf.clear();
                        *discarding = true;
                    } else {
                        buf.extend_from_slice(data);
                    }
                }
                return true;
            };
            let (head, rest) = data.split_at(nl);
            data = &rest[1..];
            if *discarding {
                *discarding = false;
                continue;
            }
            if buf.len() + head.len() > MAX_LINE {
                log::warn!("ctl: oversized line dropped");
                buf.clear();
                continue;
            }
            let ok = if buf.is_empty() {
                self.line(head, hello)
            } else {
                buf.extend_from_slice(head);
                let ok = self.line(buf, hello);
                buf.clear();
                ok
            };
            if !ok {
                return false;
            }
        }
        true
    }

    fn line(&mut self, line: &[u8], hello: &mut bool) -> bool {
        if line.iter().all(u8::is_ascii_whitespace) {
            return true;
        }
        let msg = match serde_json::from_slice::<WireMsg>(line) {
            Ok(m) => m,
            Err(e) => {
                log::debug!("ctl: ignoring malformed line: {e}");
                return true;
            }
        };
        match msg {
            WireMsg::Hello(WireHello {
                v,
                ui_hook,
                features,
                tools,
                extension_revision,
                omp,
            }) => {
                if v != PROTOCOL_VERSION {
                    log::warn!("ctl: unsupported protocol version {v}");
                    return false;
                }
                self.shared.connection.fetch_add(1, Ordering::Relaxed);
                self.shared.ui_hook.store(ui_hook, Ordering::Release);
                *lock(&self.shared.extension_revision) = extension_revision;
                *lock(&self.shared.omp_version) = omp;
                *lock(&self.shared.features) = features;
                *lock(&self.shared.tools) = tools;
                *hello = true;
                if !self.shared.connected.swap(true, Ordering::AcqRel) {
                    (self.on_update)();
                }
            }
            WireMsg::Agents(s) if *hello => {
                if self.shared.publish_snapshot(LiveSnapshot::from(*s)) {
                    (self.on_update)();
                }
            }
            WireMsg::Agents(_) => {}
            WireMsg::Tool {
                id,
                name,
                args,
                root,
            } if *hello => {
                lock(&self.shared.tool_requests).push(ToolEvent::Request(ToolRequest {
                    id,
                    connection: self.shared.connection.load(Ordering::Relaxed),
                    name,
                    args,
                    root,
                }));
                (self.on_update)();
            }
            WireMsg::ToolCancel { id } if *hello => {
                lock(&self.shared.tool_requests).push(ToolEvent::Cancel(id));
                (self.on_update)();
            }
            WireMsg::Tool { .. } | WireMsg::ToolCancel { .. } => {}
            WireMsg::Reply {
                rid,
                ok,
                error,
                code,
                new_file,
                leaf,
                tail,
                value,
                message,
            } => {
                if self.pending.remove(&rid) {
                    let reply = CtlReply {
                        ok,
                        error,
                        code,
                        new_file,
                        leaf,
                        tail,
                        value,
                        message,
                    };
                    self.shared.push_reply(rid, reply);
                    (self.on_update)();
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_deliver_commands_still_start_a_turn_by_default() {
        let command: CtlCommand = serde_json::from_value(serde_json::json!({
            "Deliver": {"root":"/s/opener.jsonl","title":"Background","text":"Done","details":null}
        }))
        .unwrap();
        assert!(matches!(
            command,
            CtlCommand::Deliver {
                trigger_turn: true,
                kind: DeliverKind::Wait,
                ..
            }
        ));
    }

    #[test]
    fn dropping_a_disconnected_client_wakes_maximum_reconnect_backoff() {
        let temp = tempfile::tempdir().unwrap();
        let shared = Arc::new(Shared::default());
        let (commands, receiver) = mpsc::channel();
        let (waiting, ready) = mpsc::channel();
        let (stopped, result) = mpsc::channel();
        let mut worker = Worker {
            shared: Arc::clone(&shared),
            commands: receiver,
            dir: temp.path().join("dead-socket"),
            key_file: temp.path().join("ctl.key"),
            on_update: Box::new(|| panic!("shutdown must not publish a command failure")),
            pending: HashSet::new(),
        };
        let thread = thread::spawn(move || {
            assert!(os::connect(&worker.dir, &worker.key_file).is_err());
            // Enter the production backoff directly, without timing the earlier short retries.
            waiting.send(()).unwrap();
            stopped.send(worker.wait(BACKOFF_MAX)).unwrap();
        });
        let client = CtlClient {
            shared,
            commands,
            thread: Some(thread),
        };
        ready.recv_timeout(Duration::from_secs(1)).unwrap();
        let start = std::time::Instant::now();
        drop(client);
        assert!(
            start.elapsed() < Duration::from_millis(300),
            "dropping waited for reconnect backoff: {:?}",
            start.elapsed()
        );
        assert!(!result.recv_timeout(Duration::from_secs(1)).unwrap());
    }

    #[test]
    fn connect_now_ends_the_pause_before_the_next_attempt() {
        let temp = tempfile::tempdir().unwrap();
        let (commands, receiver) = mpsc::channel();
        let mut worker = Worker {
            shared: Arc::default(),
            commands: receiver,
            dir: temp.path().to_path_buf(),
            key_file: temp.path().join("ctl.key"),
            on_update: Box::new(|| panic!("nothing changed")),
            pending: HashSet::new(),
        };
        commands.send(WorkerMessage::Connect).unwrap();
        let start = std::time::Instant::now();
        assert!(worker.wait(BACKOFF_MAX), "the client goes on");
        assert!(start.elapsed() < BACKOFF_MAX / 2, "{:?}", start.elapsed());
    }

    #[test]
    fn progress_maps_omp_goal_wire_keys_to_public_snake_case() {
        let wire: WireSnapshot = serde_json::from_value(serde_json::json!({
            "pid": 42,
            "progress": {
                "phases": [{"name": "Build", "tasks": [
                    {"content": "Implement", "status": "in_progress"},
                    {"content": "Verify", "status": "pending"}
                ]}],
                "goal": {
                    "objective": "Ship the feature",
                    "status": "budget-limited",
                    "tokensUsed": 1200,
                    "tokenBudget": 2000,
                    "timeUsedSeconds": 90
                },
                "truncated": true
            }
        }))
        .unwrap();
        let snapshot = LiveSnapshot::from(wire);
        assert_eq!(snapshot.pid, 42);
        let progress = snapshot.progress.unwrap();
        assert!(progress.truncated);
        assert_eq!(progress.current().unwrap().status, TodoStatus::InProgress);
        let goal = progress.goal.as_ref().unwrap();
        assert_eq!(
            goal,
            &GoalInfo {
                objective: "Ship the feature".into(),
                status: GoalStatus::BudgetLimited,
                tokens_used: 1200,
                token_budget: Some(2000),
                time_used_seconds: 90,
            }
        );
        let value = serde_json::to_value(&progress).unwrap();
        assert_eq!(value["goal"]["status"], "budget_limited");
        assert_eq!(value["goal"]["tokens_used"], 1200);
        assert_eq!(value["goal"]["token_budget"], 2000);
        assert_eq!(value["goal"]["time_used_seconds"], 90);
        assert!(value["goal"].get("tokensUsed").is_none());
        assert_eq!(serde_json::from_value::<Progress>(value).unwrap(), progress);
    }

    #[test]
    fn malformed_progress_never_drops_the_snapshot() {
        for progress in [
            serde_json::json!("bad"),
            serde_json::json!({"phases": "bad"}),
            serde_json::json!({"phases": [{"name": "Build", "tasks": [{}]}]}),
            serde_json::json!({"phases": [], "goal": {
                "objective": "Build", "status": "active", "tokensUsed": -1,
                "timeUsedSeconds": 0
            }}),
            serde_json::json!({"phases": [], "goal": {
                "objective": "Build", "status": 42, "tokensUsed": 0,
                "timeUsedSeconds": 0
            }}),
            serde_json::Value::Null,
        ] {
            let message: WireMsg = serde_json::from_value(serde_json::json!({
                "t": "agents", "pid": 73, "mainIdle": true, "leaf": "live",
                "progress": progress
            }))
            .unwrap();
            let WireMsg::Agents(wire) = message else {
                panic!("expected snapshot");
            };
            let snapshot = LiveSnapshot::from(*wire);
            assert_eq!(snapshot.pid, 73);
            assert_eq!(snapshot.main_idle, Some(true));
            assert_eq!(snapshot.leaf.as_deref(), Some("live"));
            assert_eq!(snapshot.progress, None);
        }
        let old: WireSnapshot = serde_json::from_str(r#"{"pid":73}"#).unwrap();
        assert_eq!(LiveSnapshot::from(old).progress, None);
    }

    #[test]
    fn progress_preserves_unknown_statuses_and_optional_goal_budget() {
        let wire: WireSnapshot = serde_json::from_value(serde_json::json!({
            "progress": {
                "phases": [{"name": "Build", "tasks": [
                    {"content": "Future task", "status": "new_status"}
                ]}],
                "goal": {
                    "objective": "Future goal", "status": "new-status",
                    "tokensUsed": 0, "timeUsedSeconds": 0
                }
            }
        }))
        .unwrap();
        let progress = LiveSnapshot::from(wire).progress.unwrap();
        assert_eq!(progress.phases[0].tasks[0].status, TodoStatus::Unknown);
        assert_eq!(progress.counts(), (0, 1));
        assert_eq!(progress.current(), None);
        assert!(!progress.truncated);
        let goal = progress.goal.unwrap();
        assert_eq!(goal.status, GoalStatus::Unknown);
        assert_eq!(goal.token_budget, None);
        assert_eq!(TodoStatus::default(), TodoStatus::Pending);
        assert_eq!(GoalStatus::default(), GoalStatus::Active);
    }

    #[test]
    fn progress_counts_and_current_span_phases_and_ignore_abandoned_tasks() {
        let mut progress = Progress::default();
        assert!(progress.is_empty());
        assert_eq!(progress.counts(), (0, 0));
        assert_eq!(progress.current(), None);
        progress.phases.push(TodoPhase::default());
        assert!(progress.is_empty());
        progress.goal = Some(GoalInfo::default());
        assert!(!progress.is_empty());
        progress.goal = None;
        progress.phases = vec![
            TodoPhase {
                name: "First".into(),
                tasks: vec![
                    TodoTask {
                        content: "Pending".into(),
                        status: TodoStatus::Pending,
                    },
                    TodoTask {
                        content: "Done".into(),
                        status: TodoStatus::Completed,
                    },
                    TodoTask {
                        content: "Abandoned".into(),
                        status: TodoStatus::Abandoned,
                    },
                ],
            },
            TodoPhase {
                name: "Second".into(),
                tasks: vec![
                    TodoTask {
                        content: "Working".into(),
                        status: TodoStatus::InProgress,
                    },
                    TodoTask {
                        content: "Blocked".into(),
                        status: TodoStatus::Blocked,
                    },
                    TodoTask {
                        content: "Future".into(),
                        status: TodoStatus::Unknown,
                    },
                    TodoTask {
                        content: "Later working".into(),
                        status: TodoStatus::InProgress,
                    },
                ],
            },
        ];
        assert!(!progress.is_empty());
        assert_eq!(progress.counts(), (1, 6));
        assert_eq!(progress.current().unwrap().content, "Working");
        for task in &mut progress.phases[1].tasks {
            task.status = TodoStatus::Completed;
        }
        assert_eq!(progress.current().unwrap().content, "Pending");
        progress.phases[0].tasks[0].status = TodoStatus::Completed;
        assert_eq!(progress.current(), None);
        assert_eq!(progress.counts(), (6, 6));
    }

    #[test]
    fn reconnect_does_not_expose_tool_events_from_the_dropped_connection() {
        let shared = Arc::new(Shared::default());
        let (commands, receiver) = mpsc::channel();
        let client = CtlClient {
            shared: Arc::clone(&shared),
            commands,
            thread: None,
        };
        let mut worker = Worker {
            shared,
            commands: receiver,
            dir: PathBuf::new(),
            key_file: PathBuf::new(),
            on_update: Box::new(|| {}),
            pending: HashSet::new(),
        };
        let mut hello = false;
        assert!(worker.line(
            br#"{"t":"hello","v":1,"features":["tools","deliver","deliver_no_wake"],"tools":["ompdeck_wait_session"]}"#,
            &mut hello
        ));
        assert_eq!(client.tools(), ["ompdeck_wait_session"]);
        assert!(
            client
                .features()
                .iter()
                .any(|feature| feature == "deliver_no_wake")
        );
        assert!(worker.line(
            br#"{"t":"tool","id":1,"name":"notify","args":{"title":"old"},"root":null}"#,
            &mut hello,
        ));
        assert!(worker.line(br#"{"t":"tool_cancel","id":1}"#, &mut hello));
        assert_eq!(lock(&worker.shared.tool_requests).len(), 2);

        worker.reset();
        assert!(!client.connected());
        assert!(client.tools().is_empty());
        assert!(client.features().is_empty());
        assert!(client.take_tool_requests().is_empty());
        hello = false;
        assert!(worker.line(
            br#"{"t":"hello","v":1,"features":["tools","deliver"]}"#,
            &mut hello
        ));
        assert!(
            !client
                .features()
                .iter()
                .any(|feature| feature == "deliver_no_wake")
        );
        assert!(
            client.tools().is_empty(),
            "older extensions have no tool names"
        );
        assert!(worker.line(
            br#"{"t":"tool","id":2,"name":"sessions","args":{},"root":null}"#,
            &mut hello,
        ));
        assert_eq!(
            client.take_tool_requests(),
            [ToolEvent::Request(ToolRequest {
                id: 2,
                connection: 2,
                name: "sessions".into(),
                args: serde_json::json!({}),
                root: None,
            })],
        );
    }

    #[test]
    fn tool_protocol_has_exact_wire_shapes() {
        for (command, expected) in [
            (
                CtlCommand::Subscribe {
                    snapshots: false,
                    tools: true,
                },
                serde_json::json!({"rid":7,"t":"subscribe","snapshots":false,"tools":true}),
            ),
            (
                CtlCommand::ToolResult {
                    id: 12,
                    ok: true,
                    text: "Posted".into(),
                    details: None,
                },
                serde_json::json!({"rid":7,"t":"tool_result","id":12,"ok":true,"text":"Posted"}),
            ),
            (
                CtlCommand::ToolResult {
                    id: 12,
                    ok: false,
                    text: "Refused".into(),
                    details: Some(serde_json::json!({"why":"closed"})),
                },
                serde_json::json!({"rid":7,"t":"tool_result","id":12,"ok":false,"text":"Refused","details":{"why":"closed"}}),
            ),
            (
                CtlCommand::Deliver {
                    kind: DeliverKind::Wait,
                    root: "/s/opener.jsonl".into(),
                    title: "Background wait: child".into(),
                    text: "Finished".into(),
                    details: None,
                    trigger_turn: true,
                },
                serde_json::json!({"rid":7,"t":"deliver","root":"/s/opener.jsonl","title":"Background wait: child","text":"Finished","customType":"ompdeck-wait"}),
            ),
            (
                CtlCommand::Deliver {
                    kind: DeliverKind::Watch,
                    root: "/s/opener.jsonl".into(),
                    title: "Child".into(),
                    text: "Reply".into(),
                    details: Some(serde_json::json!({"session":"s-1234abcd"})),
                    trigger_turn: true,
                },
                serde_json::json!({"rid":7,"t":"deliver","root":"/s/opener.jsonl","title":"Child","text":"Reply","details":{"session":"s-1234abcd"},"customType":"ompdeck-watch"}),
            ),
            (
                CtlCommand::Deliver {
                    kind: DeliverKind::Message,
                    root: "/s/opener.jsonl".into(),
                    title: "Peer message".into(),
                    text: "Read this later".into(),
                    details: None,
                    trigger_turn: false,
                },
                serde_json::json!({"rid":7,"t":"deliver","root":"/s/opener.jsonl","title":"Peer message","text":"Read this later","triggerTurn":false,"customType":"ompdeck-message"}),
            ),
            (
                CtlCommand::AnswerUi {
                    id: 9,
                    value: serde_json::json!("once"),
                    root: "/s/child.jsonl".into(),
                    pid: None,
                },
                serde_json::json!({"rid":7,"t":"answer_ui","id":9,"value":"once","root":"/s/child.jsonl"}),
            ),
            (
                CtlCommand::AnswerUi {
                    id: 9,
                    value: serde_json::json!("deny"),
                    root: "/s/child.jsonl".into(),
                    pid: Some(42),
                },
                serde_json::json!({"rid":7,"t":"answer_ui","id":9,"value":"deny","root":"/s/child.jsonl","pid":42}),
            ),
        ] {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&encode(7, &command)).unwrap(),
                expected
            );
            assert_eq!(
                serde_json::from_value::<CtlCommand>(serde_json::to_value(&command).unwrap())
                    .unwrap(),
                command
            );
        }
        let request: WireMsg = serde_json::from_str(r#"{"t":"tool","id":12,"name":"notify","args":{"title":"Done"},"root":"/s/main.jsonl"}"#).unwrap();
        assert!(
            matches!(request, WireMsg::Tool { id:12, name, args, root } if name == "notify" && args == serde_json::json!({"title":"Done"}) && root == Some(PathBuf::from("/s/main.jsonl")))
        );
        let request: WireMsg =
            serde_json::from_str(r#"{"t":"tool","id":13,"name":"sessions","args":{},"root":null}"#)
                .unwrap();
        assert!(matches!(request, WireMsg::Tool { root: None, .. }));
        let cancel: WireMsg = serde_json::from_str(r#"{"t":"tool_cancel","id":12}"#).unwrap();
        assert!(matches!(cancel, WireMsg::ToolCancel { id: 12 }));
        let hello: WireMsg = serde_json::from_str(
            r#"{"t":"hello","v":1,"features":["tools"],"tools":["ompdeck_notify"]}"#,
        )
        .unwrap();
        assert!(matches!(hello, WireMsg::Hello(hello) if hello.features == ["tools"]));
    }
    #[test]
    fn switch_and_effort_commands_round_trip_and_encode() {
        for cmd in [
            CtlCommand::SwitchModel {
                selector: "@slow:high".into(),
            },
            CtlCommand::SetEffort {
                level: "low".into(),
            },
        ] {
            let back: CtlCommand =
                serde_json::from_str(&serde_json::to_string(&cmd).unwrap()).unwrap();
            assert_eq!(back, cmd);
        }
        let line = encode(
            7,
            &CtlCommand::SwitchModel {
                selector: "a/b".into(),
            },
        );
        let v: serde_json::Value = serde_json::from_slice(line.trim_ascii()).unwrap();
        assert_eq!(
            (v["t"].as_str(), v["selector"].as_str(), v["rid"].as_u64()),
            (Some("switch_model"), Some("a/b"), Some(7))
        );
        let line = encode(
            8,
            &CtlCommand::SetEffort {
                level: "off".into(),
            },
        );
        let v: serde_json::Value = serde_json::from_slice(line.trim_ascii()).unwrap();
        assert_eq!(
            (v["t"].as_str(), v["level"].as_str()),
            (Some("set_effort"), Some("off"))
        );
        let line = encode(
            9,
            &CtlCommand::RefreshProvider {
                provider: "zai".into(),
            },
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&line).unwrap(),
            serde_json::json!({"rid": 9, "t": "refresh_provider", "provider": "zai"})
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&encode(4, &CtlCommand::EditorState))
                .unwrap(),
            serde_json::json!({"rid": 4, "t": "editor_state"})
        );
    }

    /// Only an accepted answer says anything: an older extension's `unknown cmd` refusal, or a
    /// reply without the fact, leaves the question open (the injector then confirms the draft).
    #[test]
    fn only_an_accepted_editor_state_reply_says_whether_the_buffer_is_empty() {
        let reply = |json: &str| serde_json::from_str::<CtlReply>(json).unwrap();
        assert_eq!(
            reply(r#"{"rid":1,"ok":true,"value":{"empty":true}}"#).editor_empty(),
            Some(true)
        );
        assert_eq!(
            reply(r#"{"rid":1,"ok":true,"value":{"empty":false}}"#).editor_empty(),
            Some(false)
        );
        assert_eq!(
            reply(r#"{"rid":1,"ok":false,"error":"unknown cmd"}"#).editor_empty(),
            None
        );
        assert_eq!(reply(r#"{"rid":1,"ok":true}"#).editor_empty(), None);
    }

    #[test]
    fn navigate_payloads_without_a_summary_still_decode() {
        let old: CtlCommand =
            serde_json::from_str(r#"{"Navigate":{"root":"/s/a.jsonl","entry_id":"e1"}}"#).unwrap();
        assert_eq!(
            old,
            CtlCommand::Navigate {
                root: "/s/a.jsonl".into(),
                entry_id: "e1".into(),
                summary: BranchSummary::None,
                take_editor: false,
            }
        );
        let new: CtlCommand = serde_json::from_str(
            r#"{"Navigate":{"root":"/s/a.jsonl","entry_id":"e1","summary":{"Custom":"x"}}}"#,
        )
        .unwrap();
        assert!(
            matches!(new, CtlCommand::Navigate { summary: BranchSummary::Custom(t), .. } if t == "x")
        );
    }

    #[test]
    fn navigation_reply_decodes_tail_and_accepts_older_replies() {
        let shared = Arc::new(Shared::default());
        let (_tx, commands) = mpsc::channel();
        let mut worker = Worker {
            shared: Arc::clone(&shared),
            commands,
            dir: PathBuf::new(),
            key_file: PathBuf::new(),
            on_update: Box::new(|| {}),
            pending: [1, 2].into_iter().collect(),
        };
        let mut hello = true;
        assert!(worker.line(
            br#"{"t":"reply","rid":1,"ok":true,"leaf":"e1","tail":"e7"}"#,
            &mut hello
        ));
        assert!(worker.line(
            br#"{"t":"reply","rid":2,"ok":true,"leaf":"e1"}"#,
            &mut hello
        ));
        let replies = lock(&shared.replies);
        assert_eq!(replies[0].1.1.tail.as_deref(), Some("e7"));
        assert_eq!(replies[1].1.1.tail, None);
    }

    #[test]
    fn navigate_takes_editor_only_when_requested() {
        let render = |take_editor| {
            serde_json::from_slice::<serde_json::Value>(&encode(
                42,
                &CtlCommand::Navigate {
                    root: "/s/a.jsonl".into(),
                    entry_id: "e1".into(),
                    summary: BranchSummary::None,
                    take_editor,
                },
            ))
            .unwrap()
        };
        let legacy = serde_json::json!({
            "rid": 42, "t": "navigate", "root": "/s/a.jsonl", "entryId": "e1",
            "summarize": false, "customInstructions": null
        });
        assert_eq!(render(false), legacy);
        let mut taking = legacy;
        taking["takeEditor"] = true.into();
        assert_eq!(render(true), taking);

        let reply = |value| CtlReply {
            ok: true,
            value,
            ..CtlReply::default()
        };
        assert_eq!(
            NavigateOutcome::of(&reply(None)),
            NavigateOutcome::default()
        );
        let value = Some(serde_json::json!({"editorText":"", "editorImages": 2}));
        assert_eq!(
            NavigateOutcome::of(&reply(value)),
            NavigateOutcome {
                editor_text: Some(String::new()),
                editor_images: 2,
                editor_blobs: vec![],
            },
        );
    }

    #[test]
    fn ctl_updates_keep_wire_order_relative_to_latest_snapshot() {
        let shared = Arc::new(Shared::default());
        let (commands, rx) = mpsc::channel();
        let client = CtlClient {
            shared: Arc::clone(&shared),
            commands,
            thread: None,
        };
        let mut worker = Worker {
            shared,
            commands: rx,
            dir: PathBuf::new(),
            key_file: PathBuf::new(),
            on_update: Box::new(|| {}),
            pending: (1..=6).collect(),
        };
        assert_eq!(client.take_updates().connection, 0);
        let mut hello = false;
        assert!(worker.line(br#"{"t":"hello","v":1}"#, &mut hello));
        let mut arrive = |messages: &[&str]| {
            for line in messages {
                assert!(worker.line(line.as_bytes(), &mut hello));
            }
        };
        let updates = |tail: Option<&str>, ids: &[u64], before| {
            let got = client.take_updates();
            assert_eq!(got.snapshot.as_ref().and_then(|s| s.tail.as_deref()), tail);
            assert_eq!(got.snapshot.is_some(), tail.is_some());
            assert_eq!(got.snapshot_arrival, client.snapshot_arrival());
            assert_eq!(got.connection, 1);
            assert_eq!(got.replies.iter().map(|r| r.0).collect::<Vec<_>>(), ids);
            assert_eq!(got.replies_before_snapshot, before);
            if let Some(got) = got.snapshot {
                assert!(Arc::ptr_eq(&got, &client.latest().unwrap()));
            }
        };
        arrive(&[r#"{"t":"reply","rid":1,"ok":true}"#]);
        updates(None, &[1], 0);
        arrive(&[
            r#"{"t":"agents","tail":"a"}"#,
            r#"{"t":"reply","rid":2,"ok":true}"#,
        ]);
        updates(Some("a"), &[2], 0);
        arrive(&[
            r#"{"t":"reply","rid":3,"ok":true}"#,
            r#"{"t":"agents","tail":"b"}"#,
        ]);
        updates(Some("b"), &[3], 1);
        let prev_snapshot = client.latest().unwrap();
        let prev_arrival = client.snapshot_arrival().unwrap();
        arrive(&[
            r#"{"t":"reply","rid":4,"ok":true}"#,
            r#"{"t":"agents","tail":"b"}"#,
            r#"{"t":"reply","rid":5,"ok":true}"#,
        ]);
        assert!(Arc::ptr_eq(&prev_snapshot, &client.latest().unwrap()));
        assert!(client.snapshot_arrival().unwrap() > prev_arrival);
        updates(Some("b"), &[4, 5], 1);
        arrive(&[r#"{"t":"reply","rid":6,"ok":true}"#]);
        updates(Some("b"), &[6], 0);
        updates(Some("b"), &[], 0);
    }

    #[test]
    fn taking_updates_cannot_see_a_snapshot_ahead_of_its_reply() {
        const TOTAL: u32 = 2_000;
        let shared = Arc::new(Shared::default());
        let (commands, _rx) = mpsc::channel();
        let client = CtlClient {
            shared: Arc::clone(&shared),
            commands,
            thread: None,
        };
        let start = std::sync::Barrier::new(2);
        thread::scope(|threads| {
            // Each snapshot's pid identifies the reply that must already have been seen.
            threads.spawn(|| {
                start.wait();
                for pid in 1..=TOTAL {
                    shared.push_reply(u64::from(pid), CtlReply::default());
                    shared.publish_snapshot(LiveSnapshot {
                        pid,
                        ..LiveSnapshot::default()
                    });
                }
            });
            start.wait();
            let mut seen = 0;
            loop {
                let got = client.take_updates();
                let (before, after) = got.replies.split_at(got.replies_before_snapshot);
                if let Some((rid, _)) = before.last() {
                    seen = *rid;
                }
                if let Some(snapshot) = got.snapshot {
                    assert!(seen >= u64::from(snapshot.pid));
                    if snapshot.pid == TOTAL {
                        break;
                    }
                }
                if let Some((rid, _)) = after.last() {
                    seen = *rid;
                }
                thread::yield_now();
            }
        });
    }

    #[test]
    fn with_ctl_loads_the_extension_without_an_env_wrapper() {
        let argv = vec!["omp".to_string(), "--resume".into(), "/s/a.jsonl".into()];
        assert_eq!(
            with_ctl(&argv, Path::new("/x/ext.ts")),
            ["omp", "-e", "/x/ext.ts", "--resume", "/s/a.jsonl"]
        );
        assert!(with_ctl(&[], Path::new("/x/ext.ts")).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn ctl_env_points_the_extension_at_the_socket_dir() {
        let env = ctl_env(Path::new("/run/d")).unwrap();
        assert_eq!(env, [("OMPDECK_CTL_DIR", OsString::from("/run/d"))]);
    }

    #[test]
    fn pipe_tokens_bind_secret_and_pipe() {
        let secret = [7u8; 32];
        let t = pipe_token(&secret, r"\\.\pipe\ompdeck-ctl.u.ns.leaf");
        assert_eq!(t.len(), 64);
        assert!(
            t.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        // Pinned: sha256(secret || pipe) in lowercase hex.
        let mut input = secret.to_vec();
        input.extend_from_slice(br"\\.\pipe\ompdeck-ctl.u.ns.leaf");
        let want: String = Sha256::digest(&input)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(t, want);
        assert_ne!(t, pipe_token(&secret, r"\\.\pipe\ompdeck-ctl.u.ns.other"));
        assert_ne!(t, pipe_token(&[8u8; 32], r"\\.\pipe\ompdeck-ctl.u.ns.leaf"));
    }

    #[test]
    fn auth_line_is_one_json_line_with_the_token() {
        let line = auth_line("abc");
        assert_eq!(line, b"{\"t\":\"auth\",\"token\":\"abc\"}\n");
    }

    #[test]
    fn the_secret_is_created_once_and_reused() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("omp-deck/ctl.key");
        let first = load_or_create_secret(&path).unwrap();
        assert_ne!(first, [0u8; 32]);
        assert_eq!(load_or_create_secret(&path).unwrap(), first);
        assert_eq!(fs::read(&path).unwrap(), first);
        // A truncated key file is replaced, not trusted.
        fs::write(&path, b"short").unwrap();
        let second = load_or_create_secret(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), second);
    }

    #[test]
    fn pipe_names_are_per_user_namespace_and_key() {
        let name = pipe_name("0123456789abcdef", "omp-deck", "omp-abc");
        assert_eq!(
            name,
            format!(
                r"\\.\pipe\ompdeck-ctl.0123456789abcdef.omp-deck.{}",
                leaf_name("omp-abc")
            )
        );
        assert_ne!(name, pipe_name("0123456789abcdef", "omp-deck", "omp-abd"));
        assert_ne!(name, pipe_name("0123456789abcdef", "other", "omp-abc"));
        assert_ne!(name, pipe_name("fedcba9876543210", "omp-deck", "omp-abc"));
        // Windows limits a pipe name to 256 characters.
        let long = pipe_name("0123456789abcdef", &"n".repeat(500), &"k".repeat(500));
        assert!(long.len() < 256, "{}", long.len());
    }

    #[test]
    fn leaf_hash_is_pinned_fnv1a() {
        // Leaf names must never change across builds: FNV-1a 64 reference vectors.
        assert_eq!(leaf_name(""), "cbf29ce484222325");
        assert_eq!(leaf_name("a"), "af63dc4c8601ec8c");
    }

    #[test]
    fn install_extension_writes_once_and_repairs() {
        let tmp = tempfile::tempdir().unwrap();
        let p = install_extension(tmp.path()).unwrap();
        let installed = fs::read_to_string(&p).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        fs::write(&p, "stale").unwrap();
        install_extension(tmp.path()).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), installed);
    }

    #[test]
    fn namespace_components_are_distinct_and_bounded() {
        assert_eq!(namespace_component("omp-deck"), "omp-deck");
        assert_eq!(namespace_component("direct"), "direct");
        let long_a = format!("{}a", "x".repeat(60));
        let long_b = format!("{}b", "x".repeat(60));
        let names = [
            long_a.as_str(),
            long_b.as_str(),
            "a/b",
            "a_b",
            "a b",
            "",
            ".",
            "..",
            "_",
        ];
        let comps: HashSet<String> = names.iter().map(|n| namespace_component(n)).collect();
        assert_eq!(comps.len(), names.len(), "{comps:?}");
        for c in &comps {
            assert!(
                c.len() <= 41 && c != "." && c != ".." && !c.is_empty(),
                "{c}"
            );
            assert!(!c.contains('/'));
        }
        assert!(namespace_component(&long_a).starts_with(&"x".repeat(32)));
    }
}
