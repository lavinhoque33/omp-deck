//! HTTP relay status and update requests. Only the configured relay receives the room credential.

use std::io::Read;
use std::time::{Duration, Instant};

use serde::Deserialize;
use zeroize::Zeroizing;

use super::{Engine, Sched};
use crate::gateway::protocol::{GatewayError, RelayUpdateState, RelayUpdateStatus, RelayView};
use crate::gateway::remote::config::{RelayConfig, RelayUrl};

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_STATUS_BYTES: u64 = 8 * 1024;
const POLL_EVERY: Duration = Duration::from_secs(5);
const POLL_FOR: Duration = Duration::from_secs(3 * 60);

#[derive(Default)]
pub(super) struct RelayUpdates {
    generation: u64,
    view: Option<RelayView>,
    last_check: Option<Instant>,
    poll: Option<Poll>,
}

struct Poll {
    next: Option<Instant>,
    deadline: Instant,
    original_version: Option<String>,
}

impl RelayUpdates {
    pub(super) fn reset(&mut self, url: Option<&RelayUrl>) {
        *self = Self {
            generation: self.generation + 1,
            view: url.map(|url| RelayView {
                url: url.as_str().to_owned(),
                version: None,
                latest: None,
                update: None,
                remote_update: false,
                checked_unix_ms: None,
                error: None,
                requesting: false,
            }),
            ..Self::default()
        };
    }

    pub(super) fn view(&self, release: Option<&str>) -> Option<RelayView> {
        let mut view = self.view.clone()?;
        view.latest = self.newer_release(release).map(str::to_owned);
        Some(view)
    }

    fn newer_release<'a>(&self, release: Option<&'a str>) -> Option<&'a str> {
        let current = self.view.as_ref()?.version.as_deref()?;
        release.filter(|version| deck_core::selfupdate::is_newer(version, current))
    }

    pub(super) fn refusal(&self, release: Option<&str>) -> Option<GatewayError> {
        let reason = match &self.view {
            None => "no relay is configured",
            Some(view) if !view.remote_update => "remote update is off on this relay",
            Some(view) if view.requesting || self.poll.is_some() => {
                "a relay update was already requested"
            }
            Some(_) if self.newer_release(release).is_none() => "no newer relay release is known",
            Some(_) => return None,
        };
        Some(GatewayError::Refused(reason.to_owned()))
    }

    pub(super) fn begin_request(&mut self) -> Option<u64> {
        let view = self.view.as_mut()?;
        self.generation += 1;
        view.requesting = true;
        view.error = None;
        Some(self.generation)
    }

    pub(super) fn finish_request(
        &mut self,
        generation: u64,
        result: Result<(), String>,
        now: Instant,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        let Some(view) = &mut self.view else {
            return false;
        };
        self.generation += 1;
        view.requesting = false;
        match result {
            Ok(()) => {
                view.error = None;
                view.update = Some(RelayUpdateStatus {
                    state: RelayUpdateState::Requested,
                    version: None,
                    message: None,
                    at_unix_ms: crate::gateway::unix_ms(),
                });
                self.poll = Some(Poll {
                    next: Some(now + POLL_EVERY),
                    deadline: now + POLL_FOR,
                    original_version: view.version.clone(),
                });
            }
            Err(error) => view.error = Some(error),
        }
        true
    }

    pub(super) fn probe(&self, url: RelayUrl) -> Probe {
        Probe {
            url,
            generation: self.generation,
            timeout: HTTP_TIMEOUT,
            polling: false,
        }
    }

    /// Wait no longer than the poll deadline, with at most one polling request outstanding.
    fn next_poll(&mut self, now: Instant) -> (Option<Instant>, Option<Duration>) {
        let Some(poll) = &mut self.poll else {
            return (None, None);
        };
        if now >= poll.deadline {
            self.poll = None;
            return (None, None);
        }
        match poll.next {
            Some(next) if next <= now => {
                poll.next = None;
                (
                    Some(poll.deadline),
                    Some(HTTP_TIMEOUT.min(poll.deadline - now)),
                )
            }
            next => (next.or(Some(poll.deadline)), None),
        }
    }

    pub(super) fn checked(&mut self, result: Checked, now: Instant) -> bool {
        if result.generation != self.generation {
            return false;
        }
        if result.polling
            && let Some(poll) = &mut self.poll
        {
            // From the last start, unless the request itself took longer than the interval.
            poll.next = Some((result.started + POLL_EVERY).max(now).min(poll.deadline));
        }
        if self.last_check.is_some_and(|last| last > result.started) {
            return false;
        }
        let Some(view) = &mut self.view else {
            return false;
        };
        if view.requesting {
            return false;
        }
        self.last_check = Some(result.started);
        view.checked_unix_ms = Some(crate::gateway::unix_ms());
        match result.result {
            Ok(status) => {
                view.version = Some(status.version);
                view.remote_update = status.remote_update;
                view.update = status.update;
                view.error = None;
                if self.poll.as_ref().is_some_and(|poll| {
                    poll.original_version != view.version
                        || view.update.as_ref().is_some_and(|update| {
                            matches!(
                                update.state,
                                RelayUpdateState::Done | RelayUpdateState::Failed
                            )
                        })
                }) {
                    self.poll = None;
                }
            }
            Err(error) => view.error = Some(error),
        }
        true
    }
}

impl Engine {
    pub(super) fn step_relay_update(&mut self, now: Instant) -> Option<Instant> {
        let (next, timeout) = self.sched.relay.next_poll(now);
        if let Some(timeout) = timeout
            && let Some(config) = self.mobile.relay()
        {
            let probe = Probe {
                timeout,
                polling: true,
                ..self.sched.relay.probe(config.url.clone())
            };
            self.spawn_worker("relay-update-status", move || {
                Sched::RelayChecked(probe.check()).into()
            });
        }
        next
    }
}

#[derive(Deserialize)]
struct Status {
    version: String,
    remote_update: bool,
    update: Option<RelayUpdateStatus>,
}

pub(super) struct Probe {
    url: RelayUrl,
    generation: u64,
    timeout: Duration,
    polling: bool,
}

pub(crate) struct Checked {
    generation: u64,
    started: Instant,
    polling: bool,
    result: Result<Status, String>,
}

impl Probe {
    pub(super) fn check(self) -> Checked {
        Checked {
            started: Instant::now(),
            generation: self.generation,
            polling: self.polling,
            result: status(&self.url, self.timeout),
        }
    }
}

fn http(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .proxy(None)
        .timeout_global(Some(timeout))
        .user_agent(concat!("omp-deck/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn status(url: &RelayUrl, timeout: Duration) -> Result<Status, String> {
    let mut response = http(timeout)
        .get(format!("{}/status", url.pwa_origin()))
        .call()
        .map_err(|e| format!("could not check relay status: {e}"))?;
    if response.status().as_u16() != 200 {
        return Err(format!(
            "relay status returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_STATUS_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("could not read relay status: {e}"))?;
    if bytes.len() as u64 > MAX_STATUS_BYTES {
        return Err("relay status response is too large".to_owned());
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("invalid relay status: {e}"))
}

pub(super) fn request(config: &RelayConfig) -> Result<(), String> {
    let key = Zeroizing::new(config.room_key.encode());
    let auth = Zeroizing::new(format!("Bearer {}", key.as_str()));
    // Never include HTTP client errors or the response body, which could contain the credential.
    let response = http(HTTP_TIMEOUT)
        .post(format!("{}/update", config.url.pwa_origin()))
        .header("Authorization", auth.as_str())
        .send_empty()
        .map_err(|_| "could not request an update from the relay".to_owned())?;
    match response.status().as_u16() {
        202 => Ok(()),
        401 => Err("the relay refused the room key".to_owned()),
        403 => Err("remote update is off on this relay".to_owned()),
        429 => Err("the relay is limiting update requests; try again later".to_owned()),
        code => Err(format!("relay update returned HTTP {code}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record_status(
        relay: &mut RelayUpdates,
        now: Instant,
        version: &str,
        remote_update: bool,
        state: RelayUpdateState,
    ) {
        relay.checked(
            Checked {
                generation: relay.generation,
                started: now,
                polling: true,
                result: Ok(Status {
                    version: version.to_owned(),
                    remote_update,
                    update: Some(RelayUpdateStatus {
                        state,
                        version: None,
                        message: None,
                        at_unix_ms: 1,
                    }),
                }),
            },
            now,
        );
    }

    #[test]
    fn relay_updates_need_configuration_operator_opt_in_and_a_newer_version() {
        let mut relay = RelayUpdates::default();
        let now = Instant::now();
        let latest = Some("1.10.0");
        let refused = |relay: &RelayUpdates, release, reason: &str| {
            assert!(
                matches!(relay.refusal(release), Some(GatewayError::Refused(msg)) if msg == reason)
            );
        };
        refused(&relay, latest, "no relay is configured");
        relay.reset(Some(&RelayUrl::parse("wss://relay.example").unwrap()));
        record_status(&mut relay, now, "1.9.0", false, RelayUpdateState::Idle);
        refused(&relay, latest, "remote update is off on this relay");
        record_status(&mut relay, now, "1.9.0", true, RelayUpdateState::Idle);
        for version in [None, Some("1.8.0"), Some("1.9.0")] {
            refused(&relay, version, "no newer relay release is known");
            assert_eq!(relay.view(version).unwrap().latest, None);
        }
        assert!(relay.refusal(latest).is_none());
        assert_eq!(relay.view(latest).unwrap().latest.as_deref(), latest);
        let _ = relay.begin_request().unwrap();
        refused(&relay, latest, "a relay update was already requested");
    }

    #[test]
    fn a_requested_relay_is_polled_until_host_completion_or_version_change() {
        for (version, state) in [
            ("1.0.0", RelayUpdateState::Done),
            ("1.0.0", RelayUpdateState::Failed),
            ("1.1.0", RelayUpdateState::Running),
        ] {
            let mut relay = RelayUpdates::default();
            let now = Instant::now();
            let url = RelayUrl::parse("wss://relay.example").unwrap();
            relay.reset(Some(&url));
            record_status(&mut relay, now, "1.0.0", true, RelayUpdateState::Idle);
            let generation = relay.begin_request().unwrap();
            relay.finish_request(generation, Ok(()), now);
            assert_eq!(relay.next_poll(now), (Some(now + POLL_EVERY), None));
            let first = now + POLL_EVERY;
            assert_eq!(
                relay.next_poll(first),
                (Some(now + POLL_FOR), Some(HTTP_TIMEOUT))
            );
            record_status(&mut relay, first, "1.0.0", true, RelayUpdateState::Running);
            let second = first + POLL_EVERY;
            assert_eq!(relay.next_poll(second).1, Some(HTTP_TIMEOUT));
            record_status(&mut relay, second, version, true, state);
            assert_eq!(relay.next_poll(second), (None, None));
            let view = relay.view(Some("1.1.0")).unwrap();
            assert_eq!(
                view.latest.as_deref(),
                (version == "1.0.0").then_some("1.1.0")
            );
            assert_eq!(view.update.unwrap().state, state);
        }
    }

    #[test]
    fn slow_polling_never_starts_a_request_that_can_outlast_its_deadline() {
        let mut relay = RelayUpdates::default();
        let now = Instant::now();
        relay.reset(Some(&RelayUrl::parse("wss://relay.example").unwrap()));
        let generation = relay.begin_request().unwrap();
        relay.finish_request(generation, Ok(()), now);
        let deadline = now + POLL_FOR;
        let left = Duration::from_secs(2);
        assert_eq!(
            relay.next_poll(deadline - left),
            (Some(deadline), Some(left))
        );
        assert_eq!(relay.next_poll(deadline), (None, None));
    }
}

#[cfg(test)]
mod transport_tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    use deck_remote::relay::{ROOM_LEN, RoomKey, SECRET_LEN};

    use super::*;

    #[test]
    fn status_is_public_and_update_uses_the_enrolled_room_key() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let config = RelayConfig {
            url: RelayUrl::parse(&format!("ws://{}", listener.local_addr().unwrap())).unwrap(),
            room_key: RoomKey {
                room: [1; ROOM_LEN],
                secret: [2; SECRET_LEN],
            },
        };
        let authorization = format!("Bearer {}", config.room_key.encode());
        let server = std::thread::spawn(move || {
            for (path, auth, code, body) in [
                (
                    "GET /status HTTP/1.1\r\n",
                    None,
                    "200 OK",
                    r#"{"version":"1.2.3","remote_update":true,"update":null}"#,
                ),
                (
                    "POST /update HTTP/1.1\r\n",
                    Some(authorization.as_str()),
                    "202 Accepted",
                    r#"{"state":"requested"}"#,
                ),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line, path);
                let mut received = None;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':')
                        && key.eq_ignore_ascii_case("authorization")
                    {
                        received = Some(value.trim().to_owned());
                    }
                }
                assert_eq!(received.as_deref(), auth);
                write!(
                    stream,
                    "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let view = status(&config.url, Duration::from_secs(3)).unwrap();
        assert_eq!(view.version, "1.2.3");
        assert!(view.remote_update);
        request(&config).unwrap();
        server.join().unwrap();
    }
}
