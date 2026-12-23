//! Where each model compacts and how large its context window is, read and saved by a headless omp
//! running `ompdeck-limits.ts`. The compaction point goes through omp's own setter
//! (`compaction.modelThresholds`); the window is one `contextWindow` value in omp's `models.yml`,
//! edited as text after a backup (omp has no command for it; user-approved).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Omp, OmpError, failed, headless};
use crate::platform;

/// A model's limits as omp applies them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelLimits {
    /// Tokens at which omp compacts; `None`: auto-compaction is off or the window is unknown.
    pub tokens: Option<u64>,
    /// omp's words for it: `fixed`, `85% of window`, `fixed 300K, capped by window`.
    pub basis: Option<String>,
    /// What decides it: `default`, `global`, or the key of the `compaction.modelThresholds` entry.
    pub source: Option<String>,
    /// The model's own entry as omp's input text: `f600k` (exact), `400k` (a base), `80%`.
    pub own: Option<String>,
    /// The context window in effect.
    pub window: Option<u64>,
    /// The model's own window from `models.yml`.
    pub own_window: Option<u64>,
    /// The window without `models.yml`.
    pub catalog_window: Option<u64>,
}

/// What a saved limit did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LimitSaved {
    Saved {
        limits: ModelLimits,
        /// The previous `models.yml`, when that file was changed.
        backup: Option<PathBuf>,
    },
    /// Nothing was written: omp's one-line warning to accept first (a larger window opens, which
    /// can cost more).
    Confirm(String),
}

const OUT_ENV: &str = "OMPDECK_LIMITS_OUT";
const REQ_ENV: &str = "OMPDECK_LIMITS_REQ";
const TIMEOUT: Duration = Duration::from_secs(20);

/// Saves are read-modify-write on omp's files.
static WRITE: Mutex<()> = Mutex::new(());

/// The helper installed in a private directory, and the file its answer appears in.
pub(super) struct LimitsProbe {
    dir: tempfile::TempDir,
    pub extension: PathBuf,
}

impl LimitsProbe {
    pub fn new() -> std::io::Result<LimitsProbe> {
        let dir = tempfile::Builder::new()
            .prefix("ompdeck-limits")
            .tempdir()?;
        let extension = crate::ctl::install_limits_extension(dir.path())?;
        Ok(LimitsProbe { dir, extension })
    }

    fn out(&self) -> PathBuf {
        self.dir.path().join("limits.json")
    }

    /// `omp` with the environment that makes the helper report the limits of every model.
    pub fn reading(&self, omp: &Omp) -> Omp {
        omp.clone().with_env(OUT_ENV, self.out())
    }

    /// The helper's answer once it is complete (the file appears whole).
    pub fn answer(&self) -> Option<Result<Value, OmpError>> {
        let text = std::fs::read(self.out()).ok()?;
        Some(match serde_json::from_slice::<Value>(&text) {
            Ok(v) if v["ok"] == true => Ok(v),
            Ok(v) => Err(failed(v["error"].as_str().unwrap_or("omp gave no reason"))),
            Err(e) => Err(OmpError::Parse(format!("model limits: {e}"))),
        })
    }
}

/// The per-model limits of the helper's catalog answer, keyed `provider/id`.
pub(super) fn parse_catalog(
    mut answer: Value,
) -> Result<std::collections::HashMap<String, ModelLimits>, OmpError> {
    serde_json::from_value(answer["models"].take())
        .map_err(|e| OmpError::Parse(format!("model limits: {e}")))
}

/// `omp-deck/models-backups` under the platform data directory: the `models.yml` files a saved
/// context window replaced (they can hold API keys, so they are private).
pub fn models_backup_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_default()
        .join("omp-deck")
        .join("models-backups")
}

impl Omp {
    /// Sets where `provider/id` compacts, as omp's own model browser does: `f600000` (exactly
    /// there), `400000` (a base omp's policy scales), `80%`, or empty text to drop the model's own
    /// entry. `confirmed` accepts what a [`LimitSaved::Confirm`] answer warned about. Running
    /// sessions follow on ctl `RefreshLimits`.
    pub fn set_model_compaction(
        &self,
        provider: &str,
        id: &str,
        input: &str,
        confirmed: bool,
    ) -> Result<LimitSaved, OmpError> {
        self.save_limit(json!({
            "op": "compact", "provider": provider, "id": id, "input": input, "confirmed": confirmed,
        }))
    }

    /// Sets (`None`: removes) the model's own context window in `models.yml`. Only that value
    /// changes, after a copy of the file into `backups`; a file omp could not read back unchanged
    /// otherwise is left alone and reported. Running sessions follow on ctl `RefreshLimits`.
    pub fn set_model_window(
        &self,
        provider: &str,
        id: &str,
        tokens: Option<u64>,
        backups: &Path,
    ) -> Result<LimitSaved, OmpError> {
        self.save_limit(json!({
            "op": "window", "provider": provider, "id": id, "tokens": tokens, "backupDir": backups,
        }))
    }

    fn save_limit(&self, request: Value) -> Result<LimitSaved, OmpError> {
        let _write = WRITE.lock().unwrap_or_else(PoisonError::into_inner);
        let probe = LimitsProbe::new()?;
        let mut cmd = Command::new(&self.program);
        cmd.args(["--mode", "rpc", "--no-session", "--no-extensions", "-e"])
            .arg(&probe.extension)
            .current_dir(platform::root_dir())
            .env("NO_COLOR", "1")
            .env(OUT_ENV, probe.out())
            .env(REQ_ENV, request.to_string());
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        headless(&mut cmd);
        super::overlay::exclude_helper(self, &mut cmd);
        let end = run_helper(cmd, probe.dir.path(), TIMEOUT, || probe.answer().is_some())?;
        let Some(answer) = probe.answer() else {
            return Err(failed(end.why()));
        };
        let mut answer = answer?;
        if let Some(message) = answer["confirm"].as_str() {
            return Ok(LimitSaved::Confirm(message.to_owned()));
        }
        Ok(LimitSaved::Saved {
            limits: serde_json::from_value(answer["limits"].take())
                .map_err(|e| OmpError::Parse(format!("model limits: {e}")))?,
            backup: answer["backup"].as_str().map(PathBuf::from),
        })
    }
}

/// How a headless helper ended without the answer its caller waited for.
pub(super) struct HelperEnd {
    pub timed_out: bool,
    /// Trimmed, without a leading `Error: `.
    pub stderr: String,
}

impl HelperEnd {
    pub fn why(&self) -> String {
        match () {
            () if self.timed_out => "omp did not finish in time".to_owned(),
            () if self.stderr.is_empty() => "omp produced no result".to_owned(),
            () => self.stderr.clone(),
        }
    }
}

/// Runs a headless helper `cmd` until `done` (polled) or it exits or `timeout` passes, then ends
/// it with its process tree. `dir`: a private directory for its stderr.
pub(super) fn run_helper(
    mut cmd: Command,
    dir: &Path,
    timeout: Duration,
    mut done: impl FnMut() -> bool,
) -> std::io::Result<HelperEnd> {
    let err_path = dir.join("stderr");
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&err_path)?);
    let mut child = platform::spawn_killable(cmd)?;
    let deadline = std::time::Instant::now() + timeout;
    let mut timed_out = false;
    while !done() {
        match child.try_wait() {
            // The exit code is not trusted (omp exits 1 without a default model after the
            // extension ran); what the helper wrote is.
            Ok(Some(_)) => {
                done();
                break;
            }
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                timed_out = true;
                break;
            }
            Err(_) => break,
        }
    }
    drop(child); // kills the tree and reaps
    let stderr = std::fs::read(&err_path).unwrap_or_default();
    let stderr = String::from_utf8_lossy(&stderr[..stderr.len().min(64 * 1024)]);
    Ok(HelperEnd {
        timed_out,
        stderr: super::strip_error_prefix(stderr.trim()).to_owned(),
    })
}
