//! Steering under omp's `steeringTarget: aside` (19.8.2).
//!
//! With that setting a plain message entered while omp works is answered in a `/btw` side
//! conversation and never reaches the run. OmpDeck's Steer promises to steer it, so in such a
//! session the message goes through the control extension instead of the composer. Every other
//! session keeps the typed path. A message is never sent both ways: once it may have reached omp,
//! an unknown outcome is an error, not a retry.

use std::path::PathBuf;

use deck_core::ctl::{CtlCommand, CtlReply};

use crate::controller::{Command, RequestKey, RequestRecord, SessionTarget};
use crate::gateway::protocol::{Done, GatewayError};
use crate::inject::ComposeMode;

use super::Engine;

/// A steer sent over live control.
pub(super) struct Steering {
    target: SessionTarget,
    command: Command,
}

/// The message and its attachments when `command` steers with plain text. omp runs commands
/// (`/`), shell lines (`!`) and `$` evals of the composer itself and never answers those aside.
fn plain_steer(command: &Command) -> Option<(&str, &[PathBuf])> {
    let (text, attachments): (&str, &[PathBuf]) = match command {
        Command::Steer {
            text,
            follow_up: false,
        } => (text, &[]),
        Command::Compose {
            attachments,
            text,
            mode: ComposeMode::Steer,
        } => (text, attachments),
        _ => return None,
    };
    let plain = !text.trim().is_empty() && !text.trim_start().starts_with(['/', '!', '$']);
    (plain && attachments.iter().all(|p| p.is_absolute())).then_some((text, attachments))
}

/// What omp's answer to a steer means: `Err` is told to the user.
pub(super) fn steer_verdict(reply: &CtlReply) -> Result<(), String> {
    if reply.ok {
        return Ok(());
    }
    Err(match reply.error.as_deref().unwrap_or_default() {
        "" => "omp did not take the message".to_owned(),
        error @ ("connection closed" | "write failed") => {
            format!("The message may not have reached omp ({error}) — check the session")
        }
        error => format!("Nothing was sent: {error}"),
    })
}

impl Engine {
    /// The live-control command that steers controller `i` with `command`, when typing it would
    /// open a side conversation instead.
    pub(super) fn steer_command(&self, i: usize, command: &Command) -> Option<CtlCommand> {
        let m = &self.sess.managed[i];
        let (text, attachments) = plain_steer(command)?;
        // An earlier command still being typed: the controller refuses this one as busy.
        if !m.steers_aside() || m.exited() || m.ctl.is_busy() || !m.ctl.activity().is_busy() {
            return None;
        }
        Some(CtlCommand::Steer {
            root: m.ctl.session_path()?.to_owned(),
            text: text.to_owned(),
            attachments: attachments.to_vec(),
        })
    }

    /// Steers over live control when the session needs it; `false` leaves `command` to the typed
    /// path (which also reports its refusals).
    pub(super) fn try_steer_ctl(
        &mut self,
        conn: u64,
        id: u64,
        key: &RequestKey,
        i: usize,
        target: &SessionTarget,
        command: &Command,
    ) -> bool {
        if self.sess.managed[i].ctl.target() != target {
            return false;
        }
        let Some(steer) = self.steer_command(i, command) else {
            return false;
        };
        self.track(key, "steer", super::mutate::Post::None);
        self.accepted(conn, id, key);
        self.defer.steers.insert(
            key.clone(),
            Steering {
                target: target.clone(),
                command: command.clone(),
            },
        );
        self.queue_ctl(i, key.clone(), steer);
        true
    }

    /// The control socket answered (or could not): the outcome reads like a typed steer's.
    pub(super) fn steer_finished(
        &mut self,
        key: RequestKey,
        steering: Steering,
        result: Result<Done, GatewayError>,
    ) {
        let verdict = match result {
            Ok(Done::Ctl(reply)) => steer_verdict(&reply),
            Ok(_) => Err("unexpected answer from the control socket".to_owned()),
            Err(e) => Err(format!("Nothing was sent: {e}")),
        };
        match verdict {
            Ok(()) => {
                let record =
                    RequestRecord::delivered(key.clone(), steering.target, &steering.command);
                self.job_finished(key, Ok(Done::Submitted(record)));
            }
            Err(text) => self.job_failed(key, GatewayError::Failed(text)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_steer_goes_over_live_control() {
        let steer = |text: &str, follow_up| Command::Steer {
            text: text.to_owned(),
            follow_up,
        };
        assert!(plain_steer(&steer("use the other file", false)).is_some());
        // Queued for after the turn, omp's own composer commands, nothing to say.
        assert!(plain_steer(&steer("then test", true)).is_none());
        for text in ["/compact", " /tmp is full", "!ls", "$ 1+1", "  "] {
            assert!(plain_steer(&steer(text, false)).is_none(), "{text:?}");
        }
        let compose = |path: &str, mode| Command::Compose {
            attachments: vec![PathBuf::from(path)],
            text: "look".to_owned(),
            mode,
        };
        let absolute = if cfg!(windows) { r"C:\a.png" } else { "/a.png" };
        assert!(plain_steer(&compose(absolute, ComposeMode::Steer)).is_some());
        assert!(plain_steer(&compose(absolute, ComposeMode::FollowUp)).is_none());
        // The typed path refuses a relative attachment.
        assert!(plain_steer(&compose("a.png", ComposeMode::Steer)).is_none());
    }

    #[test]
    fn a_refused_steer_says_whether_it_may_have_arrived() {
        let refused = |error: &str| {
            steer_verdict(&CtlReply {
                ok: false,
                error: Some(error.to_owned()),
                ..CtlReply::default()
            })
            .unwrap_err()
        };
        assert!(refused("omp is idle: nothing to steer").starts_with("Nothing was sent"));
        assert!(refused("connection closed").contains("may not have reached"));
        assert!(
            steer_verdict(&CtlReply {
                ok: true,
                ..CtlReply::default()
            })
            .is_ok()
        );
    }
}
