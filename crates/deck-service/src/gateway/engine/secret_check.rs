//! Secrets in a prompt.
//!
//! omp looks for tokens and passwords in text pasted into its composer and keeps what it finds out
//! of the conversation. A plain message under TSP goes to it as one `send` event, which skips that,
//! so its text is checked over live control first. omp masks a value it knows on every route: the
//! message is then sent as usual. A session that runs without live control, or with an extension
//! from before this check, sends as it always did.

use std::time::{Duration, Instant};

use deck_core::ctl::CtlCommand;

use crate::controller::{Command, RequestKey, SessionTarget};
use crate::gateway::protocol::{Done, GatewayError};

use super::Engine;

/// How long an answered question may stay on screen before the message is refused because of it.
const QUESTION_GONE: Duration = Duration::from_secs(2);
const LOOK_AGAIN: Duration = Duration::from_millis(50);

/// A message on its way to `target` once omp has looked at it.
pub(super) struct Checked {
    pub(super) target: SessionTarget,
    command: Command,
    /// The client that asked: it answers the draft confirmation.
    owner: String,
}

/// Whether the message may be sent now; `Err` is told to the user.
fn verdict(result: Result<Done, GatewayError>) -> Result<(), String> {
    let error = match result {
        Ok(Done::Ctl(reply)) if reply.ok => return Ok(()),
        Ok(Done::Ctl(reply)) => reply.error.unwrap_or_default(),
        Ok(_) => String::new(),
        Err(GatewayError::Failed(text)) => text,
        Err(e) => e.to_string(),
    };
    Err(match error.as_str() {
        // An older extension of a session that still runs.
        "unknown cmd" => return Ok(()),
        "" => "Nothing was sent: omp could not check it for secrets".to_owned(),
        error => format!("Nothing was sent: {error}"),
    })
}

impl Engine {
    /// Has omp look through `command`'s text before it is sent; `false` when there is no need.
    pub(super) fn try_secret_check(
        &mut self,
        conn: u64,
        id: u64,
        key: &RequestKey,
        i: usize,
        target: &SessionTarget,
        command: &Command,
    ) -> bool {
        let Command::Compose {
            attachments,
            text,
            mode,
        } = command
        else {
            return false;
        };
        let m = &self.sess.managed[i];
        // A message the controller would refuse now is left to it, before anybody is asked.
        if m.ctl.target() != target
            || m.exited()
            || m.ctl.is_busy()
            || m.ctl.activity().is_busy()
            || !m.ctl.native_send(attachments, *mode)
            || !m.may_have_live_control(self.running.latest().as_deref())
        {
            return false;
        }
        let check = CtlCommand::CheckSecrets { text: text.clone() };
        self.track(key, "secret-check", super::mutate::Post::None);
        self.accepted(conn, id, key);
        self.defer.checked.insert(
            key.clone(),
            Checked {
                target: target.clone(),
                command: command.clone(),
                owner: key.client.clone(),
            },
        );
        self.queue_ctl(i, key.clone(), check);
        true
    }

    /// omp has looked: send the message, or say why not.
    pub(super) fn secret_check_finished(
        &mut self,
        key: RequestKey,
        checked: Checked,
        result: Result<Done, GatewayError>,
    ) {
        match verdict(result) {
            Ok(()) => self.send_checked(key, checked, Instant::now() + QUESTION_GONE),
            Err(text) => self.job_failed(key, GatewayError::Failed(text)),
        }
    }

    /// Sends the message once omp's composer is back: omp answers the check as soon as the user
    /// answered its question, often before the terminal shows that question gone. After `deadline`
    /// the controller says what is in the way.
    pub(super) fn send_checked(&mut self, key: RequestKey, checked: Checked, deadline: Instant) {
        let Some(i) = self.sess.find(&checked.target.key) else {
            let closed = GatewayError::Failed("the session was closed".to_owned());
            return self.job_failed(key, closed);
        };
        if self.sess.managed[i].ctl.waits_for_the_user() && Instant::now() < deadline {
            self.wake_within(LOOK_AGAIN);
            return self.hold_checked(key, checked, deadline);
        }
        if let Err(r) = self.hand_over(
            i,
            key.clone(),
            &checked.owner,
            checked.target,
            checked.command,
        ) {
            self.job_failed(key, GatewayError::Rejected(r));
        }
    }
}

#[cfg(test)]
mod tests {
    use deck_core::ctl::CtlReply;

    use super::*;

    #[test]
    fn a_message_waits_for_omps_verdict_but_not_for_a_check_that_does_not_exist() {
        let reply = |ok, error: &str| {
            verdict(Ok(Done::Ctl(CtlReply {
                ok,
                error: Some(error.to_owned()),
                ..CtlReply::default()
            })))
        };
        assert_eq!(reply(true, ""), Ok(()));
        assert_eq!(reply(false, "unknown cmd"), Ok(()));
        for refused in ["", "not connected", "connection closed", "session changed"] {
            assert!(
                reply(false, refused).is_err_and(|e| e.starts_with("Nothing was sent")),
                "{refused}"
            );
        }
        // The session has live control, but its socket did not answer in time.
        assert_eq!(
            verdict(Err(GatewayError::Failed("no socket".to_owned()))),
            Err("Nothing was sent: no socket".to_owned())
        );
    }
}
