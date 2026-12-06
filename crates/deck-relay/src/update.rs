//! The relay only publishes update requests; installation belongs to the host updater.

use std::fs::{self, File};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use deck_remote::relay::{Room, room_id};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::RelayError;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const REQUEST: &str = "request.json";
// The host updater moves the consumed request here so the cooldown survives its relay restart.
const LAST_REQUEST: &str = ".last-request.json";
const STATUS: &str = "status.json";
const MAX_JSON_BYTES: usize = 4096;
const MAX_VERSION_BYTES: usize = 128;
const MAX_MESSAGE_BYTES: usize = 512;
const REQUEST_INTERVAL: Duration = Duration::from_secs(60);

pub(crate) struct Updater {
    dir: PathBuf,
    // The same lock covers the pending check, the rate limit, and publishing a new request.
    last_accepted: Mutex<Option<Instant>>,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum State {
    Idle,
    Requested,
    Running,
    Done,
    Failed,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Status {
    state: State,
    version: Option<String>,
    message: Option<String>,
    at_unix_ms: u64,
}

#[derive(Serialize)]
struct Request {
    requested_at_unix_ms: u64,
    room: String,
    current: &'static str,
}

#[derive(Deserialize)]
struct RequestTime {
    requested_at_unix_ms: u64,
}

impl Updater {
    pub(crate) fn new(dir: PathBuf) -> Result<Arc<Self>, RelayError> {
        tempfile::tempfile_in(&dir).map_err(|err| RelayError::Io(dir.clone(), err))?;
        log::info!("remote updates enabled via {}", dir.display());
        Ok(Arc::new(Self {
            dir,
            last_accepted: Mutex::new(None),
        }))
    }

    pub(crate) fn read(&self) -> Option<Status> {
        let status: Option<Status> = read_json(&self.dir.join(STATUS)).filter(|status: &Status| {
            status
                .version
                .as_ref()
                .is_none_or(|version| version.len() <= MAX_VERSION_BYTES)
                && status
                    .message
                    .as_ref()
                    .is_none_or(|message| message.len() <= MAX_MESSAGE_BYTES)
        });
        if status
            .as_ref()
            .is_some_and(|status| status.state == State::Running)
        {
            return status;
        }
        let request = self.dir.join(REQUEST);
        if let Ok(metadata) = fs::symlink_metadata(&request)
            && metadata.is_file()
        {
            return Some(Status {
                state: State::Requested,
                version: None,
                message: None,
                at_unix_ms: read_json::<RequestTime>(&request).map_or_else(
                    || metadata.modified().map_or(0, unix_ms),
                    |request| request.requested_at_unix_ms,
                ),
            });
        }
        status
    }

    pub(crate) fn request(&self, room: &Room) -> Response {
        match self.enqueue(room) {
            Ok(true) => json(StatusCode::ACCEPTED, r#"{"state":"requested"}"#),
            Ok(false) => StatusCode::TOO_MANY_REQUESTS.into_response(),
            Err(err) => {
                log::error!(
                    "writing relay update request in {}: {err}",
                    self.dir.display()
                );
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }

    /// `true` means pending (new or already queued); `false` means rate limited.
    fn enqueue(&self, room: &Room) -> io::Result<bool> {
        let mut last = self.last_accepted.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.dir.join(REQUEST);
        if path.try_exists()? {
            return Ok(true);
        }
        let now = unix_ms(SystemTime::now());
        let throttled = match *last {
            Some(accepted) => accepted.elapsed() < REQUEST_INTERVAL,
            None => read_json::<RequestTime>(&self.dir.join(LAST_REQUEST)).is_some_and(|request| {
                Duration::from_millis(now.saturating_sub(request.requested_at_unix_ms))
                    < REQUEST_INTERVAL
            }),
        };
        if throttled {
            return Ok(false);
        }
        let request = Request {
            requested_at_unix_ms: now,
            room: room_id(room),
            current: VERSION,
        };
        let mut tmp = tempfile::Builder::new()
            .prefix(".request-")
            .tempfile_in(&self.dir)?;
        serde_json::to_writer(&mut tmp, &request)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            tmp.as_file()
                .set_permissions(fs::Permissions::from_mode(0o644))?;
        }
        tmp.as_file().sync_all()?;
        match tmp.persist_noclobber(&path) {
            Ok(_) => {
                *last = Some(Instant::now());
                Ok(true)
            }
            Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => Ok(true),
            Err(err) => Err(err.error),
        }
    }
}

pub(crate) fn status_response(remote_update: bool, update: Option<Status>) -> Response {
    #[derive(Serialize)]
    struct View {
        version: &'static str,
        remote_update: bool,
        update: Option<Status>,
    }
    match serde_json::to_vec(&View {
        version: VERSION,
        remote_update,
        update,
    }) {
        Ok(body) => json(StatusCode::OK, body),
        Err(err) => {
            log::error!("serializing relay update status: {err}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

pub(crate) fn disabled() -> Response {
    json(
        StatusCode::FORBIDDEN,
        r#"{"error":"remote update is off on this relay"}"#,
    )
}

fn json(status: StatusCode, body: impl IntoResponse) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_JSON_BYTES as u64 {
        return None;
    }
    let mut data = Vec::with_capacity(metadata.len() as usize);
    File::open(path)
        .ok()?
        .take(MAX_JSON_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() > MAX_JSON_BYTES {
        return None;
    }
    serde_json::from_slice(&data).ok()
}

fn unix_ms(at: SystemTime) -> u64 {
    u64::try_from(
        at.duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}
