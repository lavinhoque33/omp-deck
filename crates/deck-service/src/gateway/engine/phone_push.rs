//! Pushes to the paired phones: whom an event goes to, what waits while the user is at the
//! computer, and the answers a notification about a waiting question carries.
//!
//! An event waits for a phone while its user is at the computer and the computer can tell them
//! itself. It goes out when they leave, unless they saw it there: they opened the session, or it
//! was in view and they were still using the computer. A question waits as long as it is asked.
//!
//! Each button of a notification carries a token that works once, for one device and for exactly
//! the dialog the notification showed. It is not journaled: the phone answers without the app, on
//! a connection of its own, whose request numbers would collide with the app's.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use deck_core::ctl::{CtlCommand, CtlReply, PendingUi};
use deck_remote::api::{ApiError, PushAnswer, PushPrefs, Resp};

use super::Engine;
use crate::controller::SessionTarget;
use crate::gateway::presence::{Presence, State};
use crate::gateway::protocol::Role;
use crate::gateway::push::{self, question};
use crate::gateway::remote::registry::Device;
use crate::notifications::MobileKind;
use crate::status::TabStatus;

/// How long a question may take to show up over live control before it is pushed without it.
const SETTLE: Duration = Duration::from_millis(1500);
/// News older than this is not worth a push when the user leaves.
const STALE: Duration = Duration::from_secs(10 * 60);
/// How long omp may take to accept an answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// Tokens kept, and for how long.
const MAX_TOKENS: usize = 256;
const TOKEN_LIFE: Duration = Duration::from_secs(12 * 60 * 60);

#[derive(Default)]
pub(super) struct PhonePush {
    /// Watched from the first phone that wants to be left alone.
    presence: Option<Presence>,
    held: Vec<Held>,
    tokens: VecDeque<Token>,
}

/// An event some phone has not been told about.
#[derive(Clone, Debug)]
struct Held {
    target: SessionTarget,
    kind: MobileKind,
    title: String,
    at: Instant,
    /// The dialog a phone just answered: only another one is worth a push.
    answered: Option<u64>,
    /// The user had the session in view when it happened.
    in_view: bool,
    /// The phones that do not wait for the user to leave have it.
    waiting: bool,
}

impl Held {
    fn is_question(&self) -> bool {
        self.kind == MobileKind::Attention
    }
}

/// Which phones an event goes to now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Who {
    All,
    /// Only those that want pushes while the user is at the computer.
    Undisturbed,
    /// Only those that waited for the user to leave.
    Waited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    /// It goes to these phones; nothing is left to do.
    Send(Who),
    /// It goes to the undisturbed phones once, and waits for the others.
    Wait,
    Drop,
}

/// What becomes of `h`. `tells`: the computer itself can tell the user. `in_view`: the user has
/// the session in view now.
fn judge(h: &Held, now: Instant, presence: State, tells: bool, in_view: bool) -> Verdict {
    if !h.is_question() {
        let used_since = match presence {
            State::Away { since } => since > h.at,
            _ => !in_view,
        };
        if now.duration_since(h.at) > STALE || h.in_view && used_since {
            return Verdict::Drop;
        }
    }
    if presence == State::Here && tells {
        return Verdict::Wait;
    }
    Verdict::Send(if h.waiting { Who::Waited } else { Who::All })
}

fn is_quiet(prefs: &PushPrefs) -> bool {
    prefs.quiet.unwrap_or(true)
}

/// One button of one notification.
struct Token {
    token: String,
    device: String,
    target: SessionTarget,
    /// The dialog exactly as the notification stated it, and the omp process and conversation
    /// that asked.
    ui: PendingUi,
    pid: u32,
    root: PathBuf,
    value: serde_json::Value,
    at: Instant,
    state: TokenState,
}

enum TokenState {
    Open,
    Sent {
        rid: u64,
        until: Instant,
        /// The requests (connection, id) to answer.
        asking: Vec<(u64, u64)>,
    },
    Done(PushAnswer),
}

/// A dialog a session waits on, and the omp process and conversation that ask.
struct Dialog {
    ui: PendingUi,
    pid: u32,
    /// `None`: a conversation without a file yet cannot be answered from a notification.
    root: Option<PathBuf>,
}

/// What live control says about a session's dialogs.
enum Asking {
    /// It cannot say.
    Unknown,
    Nothing,
    Dialog(Box<Dialog>),
}

impl PhonePush {
    /// The user caught up on the session, or it went on. A question stays: it is dropped once it
    /// is no longer asked.
    pub(super) fn withdraw(&mut self, target: &SessionTarget) {
        self.held.retain(|h| h.is_question() || h.target != *target);
    }

    pub(super) fn withdraw_all(&mut self) {
        self.held.retain(Held::is_question);
    }

    /// The device turned the answers off: its notifications' buttons stop working.
    pub(super) fn forget_answers(&mut self, device: &str) {
        self.tokens.retain(|t| t.device != device);
    }

    /// Whether `rid` of `target` answers a notification's button.
    pub(super) fn awaits(&self, target: &SessionTarget, rid: u64) -> bool {
        self.sent(target, rid).is_some()
    }

    fn sent(&self, target: &SessionTarget, rid: u64) -> Option<usize> {
        self.tokens.iter().position(|t| {
            matches!(t.state, TokenState::Sent { rid: r, .. } if r == rid) && t.target == *target
        })
    }

    /// The newest event of a session replaces its older news; a question and news stand apart.
    fn hold(&mut self, h: Held) {
        self.held
            .retain(|o| o.target != h.target || o.is_question() != h.is_question());
        self.held.push(h);
    }

    fn keep_tokens(&mut self, minted: Vec<Token>, now: Instant) {
        self.tokens
            .retain(|t| now.duration_since(t.at) <= TOKEN_LIFE);
        self.tokens.extend(minted);
        let extra = self.tokens.len().saturating_sub(MAX_TOKENS);
        self.tokens.drain(..extra);
    }
}

impl Engine {
    /// A canonical event: it goes to the phones now or when the user leaves.
    pub(super) fn push_to_devices(
        &mut self,
        target: SessionTarget,
        kind: MobileKind,
        title: String,
    ) {
        if self.any_phone(|_| true) {
            self.phone_event(target, kind, title, None);
        }
    }

    fn phone_event(
        &mut self,
        target: SessionTarget,
        kind: MobileKind,
        title: String,
        answered: Option<u64>,
    ) {
        let now = Instant::now();
        let in_view = self.in_view(&target);
        self.notify.phone.hold(Held {
            target,
            kind,
            title,
            at: now,
            answered,
            in_view,
            waiting: false,
        });
        self.step_phone_pushes(now);
    }

    /// Some device with a push subscription whose prefs satisfy `f`, while pushes can be sent.
    fn any_phone(&self, f: impl Fn(&PushPrefs) -> bool) -> bool {
        self.mobile.pwa_origin().is_some()
            && self.mobile.registry().is_some_and(|r| {
                r.devices()
                    .iter()
                    .filter_map(push::prefs)
                    .any(|prefs| f(&prefs))
            })
    }

    /// The user has the session in view: a focused window shows it.
    fn in_view(&self, target: &SessionTarget) -> bool {
        self.conns
            .values()
            .any(|c| c.is(Role::Gui) && c.state.focused && c.state.visible.contains(target))
    }

    /// Per step: sends what became due.
    pub(super) fn step_phone_pushes(&mut self, now: Instant) {
        if self.notify.phone.presence.is_none() && self.any_phone(is_quiet) {
            self.notify.phone.presence = Some(Presence::start(self.waker.callback()));
        }
        if self.notify.phone.held.is_empty() {
            return;
        }
        for h in std::mem::take(&mut self.notify.phone.held) {
            if let Some(h) = self.step_held(h, now) {
                self.notify.phone.held.push(h);
            }
        }
    }

    /// `h` moved on; `Some`: it still waits.
    fn step_held(&mut self, mut h: Held, now: Instant) -> Option<Held> {
        let mut dialog = None;
        if h.is_question() {
            let i = self
                .sess
                .find(&h.target.key)
                .filter(|i| *self.sess.managed[*i].ctl.target() == h.target)?;
            if self.sess.managed[i].status() != TabStatus::Attention {
                return None;
            }
            match self.asking(i) {
                Asking::Dialog(d) if h.answered != Some(d.ui.id) => dialog = Some(d),
                Asking::Dialog(_) | Asking::Nothing
                    if !h.waiting && now.duration_since(h.at) < SETTLE =>
                {
                    self.wake_within(SETTLE.saturating_sub(now.duration_since(h.at)));
                    return Some(h);
                }
                _ if h.answered.is_some() => return None,
                _ => {}
            }
        }
        let (presence, tells) = self.at_computer();
        match judge(&h, now, presence, tells, self.in_view(&h.target)) {
            Verdict::Drop => None,
            Verdict::Send(who) => {
                self.send_push(&h, dialog, who, now);
                None
            }
            Verdict::Wait => {
                if !h.waiting {
                    h.waiting = true;
                    self.send_push(&h, dialog, Who::Undisturbed, now);
                }
                self.any_phone(|p| is_quiet(p) && push::wants(p, h.kind))
                    .then_some(h)
            }
        }
    }

    /// Whether the user is at this computer, and whether it can tell them itself: with a pop-up,
    /// or the window's own bell in front of them.
    pub(super) fn at_computer(&self) -> (State, bool) {
        let presence = self
            .notify
            .phone
            .presence
            .as_ref()
            .map_or(State::Unknown, Presence::state);
        let tells = self.cfg.notify.desktop && !self.notify.unavailable
            || self
                .conns
                .values()
                .any(|c| c.is(Role::Gui) && c.state.focused);
        (presence, tells)
    }

    /// The oldest dialog session `i` waits on.
    fn asking(&self, i: usize) -> Asking {
        let Some(client) = self.sess.managed[i]
            .live
            .as_ref()
            .map(|l| &l.client)
            .filter(|c| c.connected() && c.ui_hook())
        else {
            return Asking::Unknown;
        };
        let Some(snapshot) = client.latest() else {
            return Asking::Nothing;
        };
        match snapshot.pending_ui.first() {
            None => Asking::Nothing,
            Some(ui) => Asking::Dialog(Box::new(Dialog {
                ui: ui.clone(),
                pid: snapshot.pid,
                root: snapshot.session_file.clone(),
            })),
        }
    }

    /// Fans `h` out: each device's prefs decide, and a device whose app is visible on a live
    /// connection is skipped (it sees the event there).
    fn send_push(&mut self, h: &Held, dialog: Option<Box<Dialog>>, who: Who, now: Instant) {
        let Some(origin) = self.mobile.pwa_origin() else {
            return;
        };
        let opens = self.push_opens(&h.target);
        let fallback = h.target.key.to_string();
        let desktop = self.mobile.desktop_id().unwrap_or_default();
        let Some(registry) = self.mobile.registry() else {
            return;
        };
        let skip: HashSet<&str> = registry
            .devices()
            .iter()
            .filter(|d| {
                push::prefs(d).is_none_or(|p| match who {
                    Who::All => false,
                    Who::Undisturbed => is_quiet(&p),
                    Who::Waited => !is_quiet(&p),
                }) || self.device_visible(&d.id)
            })
            .map(|d| d.id.as_str())
            .collect();
        let asked = dialog
            .as_ref()
            .and_then(|d| Some((question::of(&d.ui)?, d)));
        let mut minted = Vec::new();
        let mut ask = |device: &Device, prefs: &PushPrefs| {
            let (question, dialog) = asked.as_ref()?;
            if !device.push_answers || !prefs.answers.unwrap_or(prefs.show_titles) {
                return None;
            }
            let mut actions = Vec::new();
            if let Some(root) = &dialog.root
                && device.permissions.control
            {
                for c in &question.answers {
                    let token = new_token()?;
                    minted.push(Token {
                        token: token.clone(),
                        device: device.id.clone(),
                        target: h.target.clone(),
                        ui: dialog.ui.clone(),
                        pid: dialog.pid,
                        root: root.clone(),
                        value: crate::ui_answer::value_for(&dialog.ui, &c.answer).ok()?,
                        at: now,
                        state: TokenState::Open,
                    });
                    actions.push(push::Action {
                        action: token,
                        title: c.label.clone(),
                        unlock: c.unlock,
                    });
                }
            }
            Some(push::Asked {
                body: question.body(prefs.show_titles.then_some(h.title.as_str())),
                actions,
            })
        };
        let offer = push::Offer {
            kind: h.kind,
            title: &h.title,
            opens: opens.as_ref(),
            fallback: &fallback,
            origin: &origin,
            desktop: &desktop,
        };
        self.notify
            .push
            .offer(registry.devices(), |id| skip.contains(id), &offer, &mut ask);
        self.notify.phone.keep_tokens(minted, now);
    }

    // ---- answers ------------------------------------------------------------------------------

    /// `answer_push` of `device`: replies at once, or when omp took the answer.
    pub(super) fn answer_push(&mut self, conn: u64, id: u64, device: &str, token: &str) {
        if let Some(result) = self.start_answer(conn, id, device, token) {
            self.device_answer(conn, id, result.map(|result| Resp::PushAnswered { result }));
        }
    }

    fn start_answer(
        &mut self,
        conn: u64,
        id: u64,
        device: &str,
        token: &str,
    ) -> Option<Result<PushAnswer, ApiError>> {
        let at = self
            .notify
            .phone
            .tokens
            .iter()
            .position(|t| t.token == token && t.device == device);
        let Some(at) = at else {
            // Too old, or minted before the gateway restarted.
            return Some(Err(ApiError::Expired {}));
        };
        match &mut self.notify.phone.tokens[at].state {
            TokenState::Done(result) => return Some(Ok(*result)),
            TokenState::Sent { asking, .. } => {
                asking.push((conn, id));
                return None;
            }
            TokenState::Open => {}
        }
        let t = &self.notify.phone.tokens[at];
        let session = self.sess.find(&t.target.key).map(|i| &self.sess.managed[i]);
        let Some(m) = session.filter(|m| *m.ctl.target() == t.target && !m.exited()) else {
            return Some(Ok(self.settle_token(at, PushAnswer::Gone)));
        };
        let Some(client) = m
            .live
            .as_ref()
            .map(|l| &l.client)
            .filter(|c| c.connected() && c.ui_hook())
        else {
            return Some(Err(ApiError::Failed {
                message: "The session cannot be reached right now".to_owned(),
            }));
        };
        let connection = client.connection_serial();
        let asked = client.latest().is_some_and(|s| {
            s.pid == t.pid
                && s.session_file.as_ref() == Some(&t.root)
                && s.pending_ui.contains(&t.ui)
        });
        if !asked {
            return Some(Ok(self.settle_token(at, PushAnswer::Gone)));
        }
        let rid = client.send_on(
            connection,
            CtlCommand::AnswerUi {
                id: t.ui.id,
                value: t.value.clone(),
                root: t.root.clone(),
                pid: Some(t.pid),
            },
        );
        self.notify.phone.tokens[at].state = TokenState::Sent {
            rid,
            until: Instant::now() + ANSWER_TIMEOUT,
            asking: vec![(conn, id)],
        };
        self.wake_within(ANSWER_TIMEOUT);
        None
    }

    fn settle_token(&mut self, at: usize, result: PushAnswer) -> PushAnswer {
        self.notify.phone.tokens[at].state = TokenState::Done(result);
        result
    }

    /// omp's verdict on an answer given on a notification ([`PhonePush::awaits`]).
    pub(super) fn push_answer_reply(&mut self, target: &SessionTarget, rid: u64, reply: &CtlReply) {
        let Some(at) = self.notify.phone.sent(target, rid) else {
            return;
        };
        let result = if reply.ok {
            Ok(PushAnswer::Answered)
        } else if reply.error.as_deref() == Some("no such request") {
            Ok(PushAnswer::Gone)
        } else {
            // Not delivered, or refused: the button may be used again.
            Err(ApiError::Failed {
                message: "The session did not take the answer".to_owned(),
            })
        };
        let dialog = self.notify.phone.tokens[at].ui.id;
        self.finish_answer(at, &result);
        if result == Ok(PushAnswer::Answered)
            && let Some(i) = self.sess.find(&target.key)
        {
            // Another dialog may have waited behind this one: no new event would tell.
            let title = self.sess.managed[i].display_label();
            self.phone_event(target.clone(), MobileKind::Attention, title, Some(dialog));
        }
    }

    fn finish_answer(&mut self, at: usize, result: &Result<PushAnswer, ApiError>) {
        let next = result
            .as_ref()
            .map_or(TokenState::Open, |r| TokenState::Done(*r));
        let was = std::mem::replace(&mut self.notify.phone.tokens[at].state, next);
        if let TokenState::Sent { asking, .. } = was {
            for (conn, id) in asking {
                let result = result.clone().map(|result| Resp::PushAnswered { result });
                self.device_answer(conn, id, result);
            }
        }
    }

    /// Answers omp never confirmed.
    pub(super) fn expire_push_answers(&mut self, now: Instant) {
        for at in 0..self.notify.phone.tokens.len() {
            let TokenState::Sent { until, .. } = self.notify.phone.tokens[at].state else {
                continue;
            };
            if until <= now {
                self.finish_answer(
                    at,
                    &Err(ApiError::Failed {
                        message: "omp did not confirm the answer".to_owned(),
                    }),
                );
            } else {
                self.wake_within(until - now);
            }
        }
    }
}

/// 128 random bits, base64url.
fn new_token() -> Option<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(URL_SAFE_NO_PAD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::{ServiceEpoch, SessionKey};

    fn held(kind: MobileKind, at: Instant, in_view: bool) -> Held {
        Held {
            target: SessionTarget {
                epoch: ServiceEpoch::current(),
                key: SessionKey::tmux("test", "s"),
                generation: 1,
            },
            kind,
            title: "fix bug".to_owned(),
            at,
            answered: None,
            in_view,
            waiting: false,
        }
    }

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn news_waits_for_the_user_to_leave_and_is_dropped_once_they_saw_it() {
        let at = Instant::now();
        let left = |after: Duration| State::Away { since: at + after };
        let news = |in_view| held(MobileKind::TurnFinished, at, in_view);
        let later = at + 70 * SECOND;

        // Nobody at the computer, or nobody can say: at once.
        for presence in [State::Unknown, State::Away { since: at }] {
            let v = judge(&news(false), at, presence, true, false);
            assert_eq!(v, Verdict::Send(Who::All), "{presence:?}");
        }
        assert_eq!(
            judge(&news(false), at, State::Here, true, false),
            Verdict::Wait
        );
        // With no pop-up and no window in front the phone is the only one to tell them.
        assert_eq!(
            judge(&news(false), at, State::Here, false, false),
            Verdict::Send(Who::All)
        );

        // Not in view: they leave without having seen it.
        let mut waited = news(false);
        waited.waiting = true;
        assert_eq!(
            judge(&waited, later, left(5 * SECOND), true, false),
            Verdict::Send(Who::Waited)
        );
        let v = judge(&waited, at + STALE + SECOND, left(STALE), true, false);
        assert_eq!(v, Verdict::Drop, "old news");

        // In view: seen when the computer was used after it, or they looked elsewhere.
        let mut viewed = news(true);
        viewed.waiting = true;
        assert_eq!(
            judge(&viewed, later, State::Here, true, true),
            Verdict::Wait
        );
        assert_eq!(
            judge(&viewed, later, State::Here, true, false),
            Verdict::Drop
        );
        assert_eq!(
            judge(&viewed, later, left(SECOND), true, true),
            Verdict::Drop
        );
        assert_eq!(
            judge(
                &viewed,
                later,
                State::Away { since: at - SECOND },
                true,
                true
            ),
            Verdict::Send(Who::Waited)
        );
    }

    #[test]
    fn a_question_still_asked_follows_the_user_even_if_they_saw_it() {
        let at = Instant::now();
        let mut asked = held(MobileKind::Attention, at, true);
        asked.waiting = true;
        let much_later = at + 3 * STALE;
        assert_eq!(
            judge(&asked, much_later, State::Here, true, false),
            Verdict::Wait
        );
        let left = State::Away {
            since: at + 2 * STALE,
        };
        assert_eq!(
            judge(&asked, much_later, left, true, false),
            Verdict::Send(Who::Waited)
        );
        let mut phone = PhonePush::default();
        phone.hold(asked.clone());
        phone.hold(held(MobileKind::Ended, at, false));
        phone.hold(held(MobileKind::TurnFinished, at, false));
        assert_eq!(phone.held.len(), 2, "the newest news and the question");
        phone.withdraw(&asked.target);
        assert!(matches!(&phone.held[..], [h] if h.is_question()));
    }
}
