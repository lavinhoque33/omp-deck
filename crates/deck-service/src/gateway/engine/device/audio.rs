//! A foreground phone volunteers for one session. Only signaling crosses the
//! encrypted device link. A lost poll never replays an offer or a microphone grant.
use super::*;
use deck_tsp::terminal::{InputEncoding, encode_event, encode_reply};
use deck_tsp::wire::{AudioEndpoint, AudioQuery, Event as E, Reply as R};

const TTL: Duration = Duration::from_secs(8);

pub(super) struct Lease {
    conn: u64,
    target: SessionTarget,
    epoch: u64,
    endpoint: String,
    call: String,
    waiting: Option<&'static str>,
    deadline: Instant,
}

fn event(e: E) -> Vec<u8> {
    encode_event(&e, InputEncoding::native())
}

impl Lease {
    fn query(&mut self, q: AudioQuery) -> Result<Resp, ApiError> {
        let (action, data) = match q {
            AudioQuery::LiveOffer { call, endpoint }
                if self.call.is_empty()
                    && endpoint == self.endpoint
                    && !call.is_empty()
                    && call.len() <= 128 =>
            {
                self.call = call;
                ("offer", String::new())
            }
            AudioQuery::LiveAnswer { call, sdp } if call == self.call && !call.is_empty() => {
                ("answer", sdp)
            }
            AudioQuery::LiveMute { call, muted } if call == self.call && !call.is_empty() => {
                ("mute", muted.to_string())
            }
            AudioQuery::LiveClose { call } if call == self.call && !call.is_empty() => {
                ("close", String::new())
            }
            _ => return Err(bad("unexpected voice request")),
        };
        self.waiting = Some(action);
        Ok(Resp::LiveAudio {
            action: action.into(),
            call: self.call.clone(),
            data,
        })
    }
}

impl Engine {
    pub(super) fn expire_audio(&mut self, now: Instant) {
        for j in (0..self.devices.audio.len()).rev() {
            let l = &self.devices.audio[j];
            if now >= l.deadline
                || !self.device_conn(l.conn).is_some_and(|d| d.visible)
                || !self
                    .conns
                    .get(&l.conn)
                    .and_then(|c| self.mobile.permissions(&c.client_id))
                    .is_some_and(|p| p.control)
                || self.sess.find(&l.target.key).is_none_or(|i| {
                    let m = &self.sess.managed[i];
                    m.exited()
                        || m.ctl.target() != &l.target
                        || m.ctl.terminal().tsp().epoch() != l.epoch
                })
            {
                self.remove_audio(j);
            } else {
                self.soon = Some(self.soon.map_or(l.deadline, |t| t.min(l.deadline)));
            }
        }
    }

    fn remove_audio(&mut self, j: usize) {
        let l = self.devices.audio.swap_remove(j);
        let Some(i) = self.sess.find(&l.target.key) else {
            return;
        };
        let ctl = &mut self.sess.managed[i].ctl;
        let handle = ctl.terminal().tsp();
        handle.listen_audio(false);
        if ctl.target() != &l.target || handle.epoch() != l.epoch {
            return;
        }
        let mut out = Vec::new();
        if !l.call.is_empty() {
            if l.waiting == Some("offer") {
                out = encode_reply(
                    &R::LiveOffer {
                        call: l.call,
                        sdp: None,
                        error: Some("Viewer disconnected".into()),
                    },
                    InputEncoding::native(),
                );
            } else {
                out = event(E::LiveEnded { call: l.call });
            }
        }
        out.extend(event(E::AudioEndpoints {
            endpoints: vec![],
            active: None,
        }));
        let _ = ctl.write_input(&l.target, &out, InputMeta::default());
    }

    pub(super) fn audio_request(&mut self, conn: u64, op: Op) -> Result<Resp, ApiError> {
        let Op::LiveAudio {
            live,
            action,
            call,
            data,
            input,
            output,
        } = op
        else {
            return Err(ApiError::Unsupported {});
        };
        let target = self.live_target(&live)?;
        let i = self
            .sess
            .find(&target.key)
            .ok_or_else(|| not_found("session"))?;
        let now = Instant::now();
        self.expire_audio(now);
        if !self.device_conn(conn).is_some_and(|d| d.visible) {
            return Err(bad("Voice needs a foreground viewer"));
        }
        let ctl = &mut self.sess.managed[i].ctl;
        if ctl.target() != &target {
            return Err(ApiError::Stale {
                current: Some(live_ref(ctl.target())),
            });
        }
        let handle = ctl.terminal().tsp();
        if !handle.live()
            || !handle.with(|doc| doc.program().is_some_and(|p| p.supports("live-audio")))
        {
            return Err(ApiError::Unsupported {});
        }
        let write = |ctl: &mut crate::controller::SessionController, bytes: Vec<u8>| {
            ctl.write_input(&target, &bytes, InputMeta::default())
                .map_err(|_| bad("Voice connection interrupted"))
        };
        if action == "open" {
            if self
                .devices
                .audio
                .iter()
                .any(|l| l.target == target || l.conn == conn)
            {
                return Err(bad("Voice already connected"));
            }
            let endpoint = format!("phone-{}", next_id());
            handle.listen_audio(true);
            if let Err(e) = write(
                ctl,
                event(E::AudioEndpoints {
                    endpoints: vec![AudioEndpoint {
                        id: endpoint.clone(),
                        label: "OmpDeck phone".into(),
                    }],
                    active: Some(endpoint.clone()),
                }),
            ) {
                handle.listen_audio(false);
                return Err(e);
            }
            self.devices.audio.push(Lease {
                conn,
                target,
                epoch: handle.epoch(),
                endpoint,
                call: String::new(),
                waiting: None,
                deadline: now + TTL,
            });
            return Ok(Resp::Unit {});
        }
        let j = self
            .devices
            .audio
            .iter()
            .position(|l| l.conn == conn && l.target == target)
            .ok_or_else(|| not_found("voice endpoint"))?;
        if action == "stop" {
            self.remove_audio(j);
            return Ok(Resp::Unit {});
        }
        let lease = &mut self.devices.audio[j];
        if lease.call != call {
            return Err(bad("Voice call changed"));
        }
        lease.deadline = now + TTL;
        if action == "poll" && lease.waiting.is_none() {
            if let Some(q) = handle.take_audio() {
                return lease.query(q);
            }
            if !call.is_empty() {
                write(
                    ctl,
                    event(E::LiveLevels {
                        call,
                        input: f64::from(input) / 1000.,
                        output: f64::from(output) / 1000.,
                    }),
                )?;
            }
            return Ok(Resp::Unit {});
        }
        if lease.waiting != Some(&action) {
            return Err(bad("Unexpected voice reply"));
        }
        let r = match action.as_str() {
            "offer" if data.starts_with("v=0") => R::LiveOffer {
                call,
                sdp: Some(data),
                error: None,
            },
            "answer" => R::LiveAnswer { call },
            "mute" => R::LiveMute { call },
            "close" => R::LiveClose { call },
            _ => return Err(bad("Invalid voice reply")),
        };
        write(ctl, encode_reply(&r, InputEncoding::native()))?;
        lease.waiting = None;
        if action == "close" {
            lease.call.clear();
            self.remove_audio(j);
        }
        Ok(Resp::Unit {})
    }
}
