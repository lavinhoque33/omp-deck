//! The ongoing notification of an Android phone that asked for it: how many sessions work and
//! wait for the user, and what the longest-running one is doing.
//!
//! It is a status, not an alert: one silent notification per computer that the phone keeps up to
//! date from what this sends, with its own clock. A message goes out when the state changed, never
//! to refresh it, and changes that nobody needs at once share a small allowance. What happened is
//! told by the other notifications (`phone_push.rs`), whose answers and rules it does not touch.

use std::time::{Duration, Instant, SystemTime};

use deck_core::ctl::TodoStatus;
use deck_remote::api::PushPrefs;

use super::Engine;
use crate::controller::SessionTarget;
use crate::gateway::push::{self, Opens, Work};
use crate::status::TabStatus;

/// A turn counts once it has run this long.
const MATURE: Duration = Duration::from_secs(10);
/// Changes this close together are one message.
const SETTLE: Duration = Duration::from_secs(3);
/// The notification goes once nothing has run or waited for this long.
const ENDED: Duration = Duration::from_secs(10);
/// The same while it is not known what the phone shows: a gateway that just started finds its
/// sessions first.
const FOUND: Duration = Duration::from_secs(30);
/// The user left the computer this long ago.
const LEFT: Duration = Duration::from_secs(120);
/// Google delivers at once what stays within 20 messages and one more per three minutes; the
/// allowance keeps below that, with some left for changes the user acts on.
const BURST: f32 = 10.0;
const RESERVE: f32 = 3.0;
const REFILL: Duration = Duration::from_secs(180);
/// A message that did not get through goes again after this, then after twice as long, up to
/// [`RETRY_MAX`].
const RETRY: Duration = Duration::from_secs(120);
const RETRY_MAX: Duration = Duration::from_secs(3600);
/// So often the end of a notification that was turned off is tried again; after that it goes by
/// itself, when what it shows is too old.
const LAST_TRIES: u32 = 6;
/// The state is looked at this often at most.
const LOOK: Duration = Duration::from_millis(500);
/// A step of a session's plan is cut to this many characters.
const TASK_CHARS: usize = 100;

#[derive(Default)]
pub(super) struct PhoneWork {
    turns: Vec<Turn>,
    boards: Vec<Board>,
    looked: Option<Instant>,
}

/// The running turn of a session, from its first prompt to its last word: a question of omp in
/// between does not end it.
struct Turn {
    target: SessionTarget,
    since: Instant,
    since_unix_ms: u64,
    /// omp has been waiting for the user since then.
    asks: Option<Instant>,
    seen: bool,
}

/// All sessions together. The indices are those of [`PhoneWork::turns`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Fleet {
    working: u32,
    waiting: u32,
    /// The turn that has worked the longest.
    oldest: Option<usize>,
    /// The session that has waited for the user the longest.
    asks: Option<usize>,
    /// When the next turn counts.
    matures: Option<Duration>,
}

/// What a phone's settings can hide: titles, and that sessions wait for the user.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Private {
    titles: bool,
    waiting: bool,
}

impl Private {
    fn in_work(work: Option<&Work>) -> Private {
        Private {
            titles: work.is_some_and(|w| w.current.is_some()),
            waiting: work.is_some_and(|w| w.waiting > 0 || w.needs.is_some()),
        }
    }

    fn overlaps(self, other: Private) -> bool {
        self.titles && other.titles || self.waiting && other.waiting
    }

    fn and(self, other: Private) -> Private {
        Private {
            titles: self.titles || other.titles,
            waiting: self.waiting || other.waiting,
        }
    }
}

/// What one phone was told.
struct Board {
    device: String,
    /// The newest message. `None`: it is not known whether the phone shows it (the gateway just
    /// started, or messages were dropped or given up). `Some(None)`: nothing.
    shown: Option<Option<Work>>,
    /// Its number, until Google has it.
    sent: Option<u64>,
    /// Everything the phone may still be showing. `None`: anything (the gateway just started).
    may_show: Option<Private>,
    /// What did not get through, until when it is not tried again, and how often in a row.
    failed: Option<(Option<Work>, Instant)>,
    failures: u32,
    /// Since when the state differs from that, and whether there is nothing to show.
    differs: Option<(Instant, bool)>,
    allowance: f32,
    filled: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Nothing,
    In(Duration),
    Send,
}

impl Board {
    fn new(device: &str, now: Instant) -> Board {
        Board {
            device: device.to_owned(),
            shown: None,
            sent: None,
            may_show: None,
            failed: None,
            failures: 0,
            differs: None,
            allowance: BURST,
            filled: now,
        }
    }

    /// Whether `want` goes to the phone now. After [`Step::Send`] it counts as shown. `hidden`:
    /// what the settings keep from the phone. `visible`: the app is open in front of the user.
    fn step(&mut self, want: Option<&Work>, hidden: Private, visible: bool, now: Instant) -> Step {
        if self.shown.as_ref().is_some_and(|s| s.as_ref() == want) {
            self.differs = None;
            return Step::Nothing;
        }
        if let Some((what, _)) = &self.failed
            && what.as_ref() == want
            && let Some(left) = self.tries_again(now)
        {
            return Step::In(left);
        }
        // Something was hidden that the phone may still show: it is told at once, whatever
        // limits the other messages.
        let exposed = match &self.shown {
            Some(shown) => Private::in_work(shown.as_ref()).overlaps(hidden),
            None => self.may_show.is_some_and(|m| m.overlaps(hidden)),
        };
        if exposed {
            self.allowance = (self.allowance - 1.0).max(0.0);
            return self.send(want);
        }
        // Open in front of the user: only the end is told, the rest once they leave. A
        // notification from before this gateway started may show what is hidden by now.
        let unknown = self.shown.is_none() && self.may_show.is_none();
        if visible && want.is_some() && !(unknown && hidden != Private::default()) {
            return Step::Nothing;
        }
        let ends = want.is_none();
        let since = match self.differs {
            Some((at, e)) if e == ends => at,
            _ => {
                self.differs = Some((now, ends));
                now
            }
        };
        let settle = match (ends, &self.shown) {
            (false, _) => SETTLE,
            (true, Some(_)) => ENDED,
            (true, None) => FOUND,
        };
        if let Some(left) = settle
            .checked_sub(now.duration_since(since))
            .filter(|d| !d.is_zero())
        {
            return Step::In(left);
        }
        let waiting = |w: Option<&Work>| w.map_or(0, |w| w.waiting);
        let shown = self.shown.as_ref().and_then(Option::as_ref);
        let urgent = ends || waiting(shown) != waiting(want);
        let filled = now.duration_since(self.filled).as_secs_f32() / REFILL.as_secs_f32();
        self.allowance = (self.allowance + filled).min(BURST);
        self.filled = now;
        let short = RESERVE + 1.0 - self.allowance;
        if !urgent && short > 0.0 {
            let wait = REFILL.mul_f32(short).max(Duration::from_millis(1));
            return Step::In(wait);
        }
        self.allowance = (self.allowance - 1.0).max(0.0);
        self.send(want)
    }

    fn send(&mut self, want: Option<&Work>) -> Step {
        self.shown = Some(want.cloned());
        self.may_show = self.may_show.map(|m| m.and(Private::in_work(want)));
        self.differs = None;
        Step::Send
    }

    /// The message of [`Step::Send`] is queued as `number`, or it could not be.
    fn queued(&mut self, number: Option<u64>, now: Instant) {
        self.sent = number;
        if number.is_none() {
            self.fail(now);
        }
    }

    /// What became of the message `number`. An older one says nothing: what it showed is still
    /// counted in `may_show`.
    fn ended(&mut self, number: u64, sent: bool, now: Instant) {
        if self.sent != Some(number) {
            return;
        }
        self.sent = None;
        if !sent {
            self.fail(now);
        } else if let Some(shown) = &self.shown {
            self.may_show = Some(Private::in_work(shown.as_ref()));
            self.failed = None;
            self.failures = 0;
        }
    }

    /// When what could not be sent is tried again.
    fn tries_again(&self, now: Instant) -> Option<Duration> {
        let (_, until) = self.failed.as_ref().filter(|_| self.shown.is_none())?;
        until.checked_duration_since(now).filter(|d| !d.is_zero())
    }

    fn fail(&mut self, now: Instant) {
        let Some(what) = self.shown.take() else {
            return;
        };
        let wait = RETRY
            .saturating_mul(1 << self.failures.min(8))
            .min(RETRY_MAX);
        self.failures += 1;
        self.failed = Some((what, now + wait));
    }

    /// The notification was turned off: whether its end goes to the phone now.
    fn end(&mut self, now: Instant) -> Step {
        if self.shows_nothing() {
            return Step::Nothing;
        }
        if let Some((None, _)) = &self.failed
            && let Some(left) = self.tries_again(now)
        {
            return Step::In(left);
        }
        self.send(None)
    }

    fn shows_nothing(&self) -> bool {
        matches!(self.shown, Some(None))
    }
}

impl PhoneWork {
    /// The state of every session now.
    fn note<'a>(
        &mut self,
        now: Instant,
        sessions: impl Iterator<Item = (&'a SessionTarget, TabStatus)>,
    ) {
        for (target, status) in sessions {
            let asks = match status {
                TabStatus::Busy => false,
                TabStatus::Attention => true,
                _ => continue,
            };
            let turn = match self.turns.iter().position(|t| t.target == *target) {
                Some(i) => &mut self.turns[i],
                None => {
                    self.turns.push(Turn {
                        target: target.clone(),
                        since: now,
                        since_unix_ms: unix_ms(),
                        asks: None,
                        seen: true,
                    });
                    let last = self.turns.len() - 1;
                    &mut self.turns[last]
                }
            };
            turn.seen = true;
            turn.asks = asks.then(|| turn.asks.unwrap_or(now));
        }
        self.turns
            .retain_mut(|t| std::mem::replace(&mut t.seen, false));
    }

    fn fleet(&self, now: Instant) -> Fleet {
        let mut f = Fleet::default();
        for (i, t) in self.turns.iter().enumerate() {
            if let Some(at) = t.asks {
                f.waiting += 1;
                let first = f.asks.and_then(|j| self.turns[j].asks);
                if first.is_none_or(|first| at < first) {
                    f.asks = Some(i);
                }
                continue;
            }
            let ran = now.duration_since(t.since);
            if ran < MATURE {
                let left = MATURE - ran;
                f.matures = Some(f.matures.map_or(left, |m| m.min(left)));
                continue;
            }
            f.working += 1;
            if f.oldest.is_none_or(|j| t.since < self.turns[j].since) {
                f.oldest = Some(i);
            }
        }
        f
    }

    /// Messages still queued for `device` were dropped: what it shows is not known any more.
    pub(super) fn unsure(&mut self, device: &str) {
        if let Some(b) = self.boards.iter_mut().find(|b| b.device == device) {
            b.shown = None;
            b.sent = None;
            b.failed = None;
            b.failures = 0;
        }
    }

    /// What became of the messages.
    pub(super) fn ended(&mut self, ends: Vec<push::WorkEnd>, now: Instant) {
        for e in ends {
            if let Some(b) = self.boards.iter_mut().find(|b| b.device == e.device) {
                b.ended(e.number, e.sent, now);
            }
        }
    }

    /// `device` is told nothing any more. Whether it may still show the notification.
    pub(super) fn forget(&mut self, device: &str) -> bool {
        let Some(at) = self.boards.iter().position(|b| b.device == device) else {
            return false;
        };
        !self.boards.swap_remove(at).shows_nothing()
    }
}

/// What everybody's notification is made of.
struct Scene {
    fleet: Fleet,
    /// The user wants to hear about waiting sessions on this computer at all.
    attention: bool,
    /// The user is at this computer, and it can tell them itself.
    at_computer: bool,
    current: String,
    since_unix_ms: Option<u64>,
    open: String,
    needs: Option<String>,
}

impl Scene {
    /// What a phone with `prefs` should show.
    fn work(&self, prefs: &PushPrefs) -> Option<Work> {
        if prefs.quiet.unwrap_or(true) && self.at_computer {
            return None;
        }
        let tell = self.attention && prefs.attention;
        let waiting = if tell { self.fleet.waiting } else { 0 };
        if self.fleet.working == 0 && waiting == 0 {
            return None;
        }
        Some(Work {
            working: self.fleet.working,
            waiting,
            current: (prefs.show_titles && !self.current.is_empty()).then(|| self.current.clone()),
            since_unix_ms: self.since_unix_ms,
            navigate: self.open.clone(),
            needs: self.needs.clone().filter(|_| tell),
        })
    }
}

impl Engine {
    /// Per step: brings the phones that asked for it up to date.
    pub(super) fn step_phone_work(&mut self, now: Instant) {
        self.notify.work.note(
            now,
            self.sess
                .managed
                .iter()
                .map(|m| (m.ctl.target(), m.status())),
        );
        let wants = |d: &crate::gateway::remote::registry::Device| {
            d.android_push
                .as_ref()
                .is_some_and(|a| a.prefs.ongoing == Some(true))
        };
        let any = self
            .mobile
            .registry()
            .is_some_and(|r| r.devices().iter().any(wants));
        if !any && self.notify.work.boards.is_empty() {
            return;
        }
        if let Some(at) = self.notify.work.looked
            && now.duration_since(at) < LOOK
        {
            self.wake_within(LOOK - now.duration_since(at));
            return;
        }
        self.notify.work.looked = Some(now);
        let scene = self.work_scene(now);
        let mut wake = scene.as_ref().and_then(|s| s.fleet.matures);
        let mut soon = |d: Duration| wake = Some(wake.map_or(d, |w| w.min(d)));
        let desktop = self.mobile.desktop_id().unwrap_or_default();
        let visible: Vec<String> = self
            .mobile
            .registry()
            .into_iter()
            .flat_map(|r| r.devices())
            .filter(|d| wants(d) && self.device_visible(&d.id))
            .map(|d| d.id.clone())
            .collect();
        let Some(registry) = self.mobile.registry() else {
            return;
        };
        let attention = self.cfg.notify.attention;
        let notify = &mut self.notify;
        let boards = &mut notify.work.boards;
        boards.retain(|b| {
            registry
                .get(&b.device)
                .is_some_and(|d| d.android_push.is_some())
        });
        for d in registry.devices() {
            let Some(reg) = &d.android_push else {
                continue;
            };
            let at = boards.iter().position(|b| b.device == d.id);
            if reg.prefs.ongoing != Some(true) {
                // Turned off: it goes at once, and is forgotten once Google has that.
                let Some(at) = at else {
                    continue;
                };
                let b = &mut boards[at];
                if b.shows_nothing() && b.sent.is_none() || b.failures > LAST_TRIES {
                    boards.swap_remove(at);
                    continue;
                }
                match b.end(now) {
                    Step::Nothing => {}
                    Step::In(d) => soon(d),
                    Step::Send => b.queued(notify.push.work(d, &desktop, None), now),
                }
                if let Some(d) = b.tries_again(now) {
                    soon(d);
                }
                continue;
            }
            let at = at.unwrap_or_else(|| {
                boards.push(Board::new(&d.id, now));
                boards.len() - 1
            });
            let want = scene.as_ref().and_then(|s| s.work(&reg.prefs));
            let hidden = Private {
                titles: !reg.prefs.show_titles,
                waiting: !(attention && reg.prefs.attention),
            };
            let b = &mut boards[at];
            match b.step(want.as_ref(), hidden, visible.contains(&d.id), now) {
                Step::Nothing => {}
                Step::In(d) => soon(d),
                Step::Send => b.queued(notify.push.work(d, &desktop, want.as_ref()), now),
            }
            if let Some(d) = b.tries_again(now) {
                soon(d);
            }
        }
        if let Some(d) = wake {
            self.wake_within(d);
        }
    }

    /// `None`: phones cannot reach this computer.
    fn work_scene(&mut self, now: Instant) -> Option<Scene> {
        let origin = self.mobile.pwa_origin()?;
        let fleet = self.notify.work.fleet(now);
        let (presence, tells) = self.at_computer();
        let at_computer = tells
            && match presence {
                crate::gateway::presence::State::Here => true,
                crate::gateway::presence::State::Unknown => false,
                crate::gateway::presence::State::Away { since } => {
                    let left = LEFT.saturating_sub(now.duration_since(since));
                    if !left.is_zero() {
                        self.wake_within(left);
                    }
                    !left.is_zero()
                }
            };
        let turns = &self.notify.work.turns;
        let link = |i: Option<usize>| {
            let opens = i.map(|i| {
                let target = &turns[i].target;
                self.push_opens(target)
                    .unwrap_or_else(|| Opens::Live(target.key.to_string()))
            });
            push::navigate(&origin, opens.as_ref())
        };
        let named = fleet.oldest.or(fleet.asks);
        Some(Scene {
            attention: self.cfg.notify.attention,
            at_computer,
            current: named.map_or_else(String::new, |i| self.current_work(&turns[i].target)),
            since_unix_ms: fleet.oldest.map(|i| turns[i].since_unix_ms),
            open: link(named),
            needs: fleet.asks.map(|i| link(Some(i))),
            fleet,
        })
    }

    /// The session's title, and the step of its plan it is on.
    fn current_work(&self, target: &SessionTarget) -> String {
        let Some(m) = self.sess.managed.iter().find(|m| m.ctl.target() == target) else {
            return String::new();
        };
        let title = m.display_label();
        let title = push::cut(title.trim(), push::TITLE_CHARS);
        let snapshot = m.live.as_ref().and_then(|l| l.client.latest());
        let task = snapshot
            .as_ref()
            .and_then(|s| s.progress.as_ref()?.current())
            .filter(|t| t.status == TodoStatus::InProgress)
            .map(|t| t.content.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|t| !t.is_empty());
        match task {
            Some(task) => format!("{title}: {}", push::cut(&task, TASK_CHARS)),
            None => title.to_owned(),
        }
    }

    /// Mobile access of `gone` ended: its notification goes too.
    pub(super) fn end_phone_work(&mut self, gone: &crate::gateway::remote::registry::Device) {
        if self.notify.work.forget(&gone.id) {
            let desktop = self.mobile.desktop_id().unwrap_or_default();
            self.notify.push.work(gone, &desktop, None);
        }
    }

    /// The gateway ends and no other one takes over: nobody would keep the notifications true.
    pub(super) fn stop_phone_work(&mut self) {
        let desktop = self.mobile.desktop_id().unwrap_or_default();
        let boards = std::mem::take(&mut self.notify.work.boards);
        let Some(registry) = self.mobile.registry() else {
            return;
        };
        let mut told = false;
        for b in &boards {
            // Its end is on the way.
            told |= b.shows_nothing() && b.sent.is_some();
            if !b.shows_nothing()
                && let Some(d) = registry.get(&b.device)
            {
                told |= self.notify.push.work(d, &desktop, None).is_some();
            }
        }
        if told {
            self.notify.push.flush(Duration::from_secs(3));
        }
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::{ServiceEpoch, SessionKey};

    fn target(name: &str) -> SessionTarget {
        SessionTarget {
            epoch: ServiceEpoch::current(),
            key: SessionKey::tmux("t", name),
            generation: 1,
        }
    }

    fn work(working: u32, waiting: u32, current: &str) -> Work {
        Work {
            working,
            waiting,
            current: Some(current.to_owned()),
            since_unix_ms: Some(1),
            navigate: "https://r/#s=a".to_owned(),
            needs: None,
        }
    }

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    /// The seconds in `range` at which `b` sends, with the state `want` gives for each.
    fn sends(
        b: &mut Board,
        t0: Instant,
        range: std::ops::Range<u64>,
        want: impl Fn(u64) -> Option<Work>,
    ) -> Vec<u64> {
        range
            .filter(|s| {
                let now = t0 + secs(*s);
                b.step(want(*s).as_ref(), Private::default(), false, now) == Step::Send
            })
            .collect()
    }

    #[test]
    fn a_turn_counts_from_its_start_to_its_end_whatever_it_asks_in_between() {
        use TabStatus::{Attention, Busy, Idle};
        let (a, b, c) = (target("a"), target("b"), target("c"));
        let t0 = Instant::now();
        let mut w = PhoneWork::default();
        let mut at = |s: u64, states: [TabStatus; 3]| {
            w.note(t0 + secs(s), [&a, &b, &c].into_iter().zip(states));
            let f = w.fleet(t0 + secs(s));
            let name = |i: Option<usize>| i.map(|i| w.turns[i].target.clone());
            (
                f.working,
                f.waiting,
                name(f.oldest),
                name(f.asks),
                f.matures,
            )
        };
        assert_eq!(at(0, [Idle, Busy, Idle]), (0, 0, None, None, Some(MATURE)));
        assert_eq!(at(5, [Busy, Busy, Idle]), (0, 0, None, None, Some(secs(5))));
        assert_eq!(
            at(20, [Busy, Busy, Attention]),
            (2, 1, Some(b.clone()), Some(c.clone()), None)
        );
        // b asks: a leads; c has waited longer.
        assert_eq!(
            at(30, [Busy, Attention, Attention]),
            (1, 2, Some(a.clone()), Some(c.clone()), None)
        );
        // Answered: b leads again at once, with its old start.
        assert_eq!(
            at(31, [Busy, Busy, Idle]),
            (2, 0, Some(b.clone()), None, None)
        );
        assert_eq!(
            at(40, [Busy, Idle, Idle]),
            (1, 0, Some(a.clone()), None, None)
        );
        // Its next turn is a new one.
        assert_eq!(at(41, [Idle, Busy, Idle]), (0, 0, None, None, Some(MATURE)));
    }

    #[test]
    fn changes_are_sent_once_settled_and_nothing_is_sent_while_nothing_changes() {
        let t0 = Instant::now();
        let mut b = Board::new("d", t0);
        let state = |s: u64| match s {
            0..60 => Some(work(1, 0, "a")),
            // Back to what is shown within the settle time.
            60..62 => Some(work(2, 0, "a")),
            62..100 => Some(work(1, 0, "a")),
            // Three changes in a row, then hours of the same.
            100 => Some(work(2, 0, "a")),
            101 => Some(work(3, 0, "a")),
            102..20_000 => Some(work(4, 0, "b")),
            // A turn that starts right after the last one ended.
            20_000..20_008 => None,
            20_008..20_100 => Some(work(1, 0, "c")),
            _ => None,
        };
        assert_eq!(
            sends(&mut b, t0, 0..20_200, state),
            [3, 103, 20_011, 20_110]
        );
        assert!(b.shows_nothing());
    }

    #[test]
    fn a_busy_fleet_keeps_to_the_allowance_but_not_what_the_user_acts_on() {
        let t0 = Instant::now();
        let mut b = Board::new("d", t0);
        // Another step every five seconds for an hour.
        let sent = sends(&mut b, t0, 0..3600, |s| {
            Some(work(1, 0, &(s / 5).to_string()))
        });
        assert!((25..=28).contains(&sent.len()), "{sent:?}");
        // The allowance is used up: a question and its answer are shown all the same, then the end.
        let sent = sends(&mut b, t0, 3600..3640, |s| match s {
            0..3610 => Some(work(1, 1, "x")),
            3610..3620 => Some(work(1, 0, "x")),
            _ => None,
        });
        assert_eq!(sent, [3600, 3613, 3630]);
    }

    #[test]
    fn an_unknown_phone_is_told_the_state_or_that_there_is_none() {
        let t0 = Instant::now();
        let mut b = Board::new("d", t0);
        assert_eq!(sends(&mut b, t0, 0..100, |_| None), [30]);
        // A dropped queue: the same state goes again.
        assert_eq!(
            sends(&mut b, t0, 100..200, |_| Some(work(1, 0, "a"))),
            [103]
        );
        b.shown = None;
        assert_eq!(
            sends(&mut b, t0, 200..300, |_| Some(work(1, 0, "a"))),
            [203]
        );
    }

    const ALL: Private = Private {
        titles: true,
        waiting: true,
    };

    #[test]
    fn what_is_hidden_now_leaves_the_phone_at_once() {
        let titles = Private {
            titles: true,
            waiting: false,
        };
        let waits = Private {
            titles: false,
            waiting: true,
        };
        let untitled = |w: Work| Work { current: None, ..w };
        for (hidden, shown, want) in [
            // Titles were turned off while one is shown.
            (titles, work(2, 1, "secret"), untitled(work(2, 1, ""))),
            // Waiting sessions are not told any more while others still work.
            (waits, work(2, 1, "a"), work(2, 0, "a")),
        ] {
            let t0 = Instant::now();
            let mut b = Board::new("d", t0);
            assert_eq!(sends(&mut b, t0, 0..5, |_| Some(shown.clone())), [3]);
            b.queued(Some(1), t0 + secs(3));
            b.ended(1, true, t0 + secs(3));
            // The app is open in front of the user, and the allowance is used up.
            b.allowance = 0.0;
            let now = t0 + secs(5);
            let mut step = |want: &Work, hidden, s| b.step(Some(want), hidden, true, now + secs(s));
            assert_eq!(step(&shown, Private::default(), 0), Step::Nothing);
            assert_eq!(step(&want, hidden, 0), Step::Send);
            // Once: what changes after that waits until they leave.
            let later = Work {
                working: 3,
                ..want.clone()
            };
            assert_eq!(step(&want, hidden, 1), Step::Nothing);
            assert_eq!(step(&later, hidden, 60), Step::Nothing);
        }

        // The setting came from the phone, so what was queued for it is dropped: the title that
        // Google already had is still there.
        let t0 = Instant::now();
        let mut w = PhoneWork::default();
        w.boards.push(Board::new("d", t0));
        let b = &mut w.boards[0];
        assert_eq!(b.step(None, ALL, false, t0), Step::In(FOUND));
        let secret = work(1, 0, "secret");
        assert!(!sends(b, t0, 0..5, |_| Some(secret.clone())).is_empty());
        b.queued(Some(1), t0);
        b.ended(1, true, t0);
        w.unsure("d");
        let now = t0 + secs(6);
        let plain = untitled(work(1, 0, ""));
        let b = &mut w.boards[0];
        assert_eq!(b.step(Some(&plain), titles, true, now), Step::Send);
        // It does not get through: the title counts as shown until one does.
        b.queued(Some(2), now);
        b.ended(2, false, now);
        assert_eq!(b.step(Some(&plain), titles, true, now), Step::In(RETRY));
        let now = now + RETRY;
        assert_eq!(b.step(Some(&plain), titles, true, now), Step::Send);
        b.queued(Some(3), now);
        b.ended(3, true, now);
        assert_eq!(b.may_show, Some(Private::default()));
    }

    #[test]
    fn a_notification_from_before_the_gateway_started_is_replaced_under_an_open_app() {
        let plain = Work {
            current: None,
            ..work(1, 0, "")
        };
        for (hidden, told) in [(ALL, true), (Private::default(), false)] {
            let t0 = Instant::now();
            let mut b = Board::new("d", t0);
            let sent = (0..60)
                .filter(|s| b.step(Some(&plain), hidden, true, t0 + secs(*s)) == Step::Send)
                .count();
            assert_eq!(sent, usize::from(told));
        }
    }

    #[test]
    fn a_state_that_did_not_get_through_is_tried_again_ever_less_often() {
        let t0 = Instant::now();
        let mut b = Board::new("d", t0);
        let a = work(1, 0, "a");
        // Every send fails: given up by the sender, or not taken at all.
        let mut number = 0;
        let mut sent = Vec::new();
        for s in 0..4 * 3600 {
            let now = t0 + secs(s);
            if b.step(Some(&a), Private::default(), false, now) == Step::Send {
                number += 1;
                if number % 2 == 0 {
                    b.queued(None, now);
                } else {
                    b.queued(Some(number), now);
                    b.ended(number, false, now);
                }
                sent.push(s);
            }
        }
        let waits: Vec<u64> = sent.windows(2).map(|w| w[1] - w[0]).collect();
        // The pause, then the settle time.
        assert_eq!(waits, [123, 243, 483, 963, 1923, 3603, 3603]);
        // Another state does not wait for that.
        let now = t0 + secs(4 * 3600);
        let c = work(2, 0, "c");
        assert_eq!(
            b.step(Some(&c), Private::default(), false, now),
            Step::In(SETTLE)
        );
        assert_eq!(
            b.step(Some(&c), Private::default(), false, now + SETTLE),
            Step::Send
        );
        // The late report of an older message changes nothing.
        b.queued(Some(100), now);
        b.ended(99, false, now);
        assert_eq!(b.shown, Some(Some(c.clone())));
        b.ended(100, true, now);
        assert_eq!((b.failures, b.failed.is_none()), (0, true));
    }

    #[test]
    fn the_end_of_a_notification_that_was_turned_off_is_repeated_until_it_arrives() {
        let t0 = Instant::now();
        let mut b = Board::new("d", t0);
        assert_eq!(b.end(t0), Step::Send);
        b.queued(None, t0);
        assert_eq!(b.end(t0), Step::In(RETRY));
        let now = t0 + RETRY;
        assert_eq!(b.end(now), Step::Send);
        b.queued(Some(1), now);
        assert_eq!(b.end(now), Step::Nothing);
        b.ended(1, true, now);
        assert!(b.shows_nothing() && b.sent.is_none());
    }

    #[test]
    fn a_phone_sees_only_what_its_settings_allow() {
        let scene = |working, waiting| Scene {
            fleet: Fleet {
                working,
                waiting,
                ..Fleet::default()
            },
            attention: true,
            at_computer: false,
            current: "Fix the parser: Write tests".to_owned(),
            since_unix_ms: (working > 0).then_some(5),
            open: "https://r/#s=a".to_owned(),
            needs: (waiting > 0).then(|| "https://r/#s=b".to_owned()),
        };
        let prefs = PushPrefs::default();
        let titles = PushPrefs {
            show_titles: true,
            ..prefs
        };
        let plain = scene(2, 1).work(&prefs).unwrap();
        assert_eq!((plain.working, plain.waiting, plain.current), (2, 1, None));
        assert_eq!(plain.needs.as_deref(), Some("https://r/#s=b"));
        let named = scene(2, 1).work(&titles).unwrap();
        assert_eq!(
            named.current.as_deref(),
            Some("Fix the parser: Write tests")
        );
        assert_eq!(scene(0, 0).work(&titles), None);
        assert!(scene(0, 1).work(&prefs).is_some());

        // Waiting sessions are not told: by the phone, or for this computer as a whole.
        let deaf = PushPrefs {
            attention: false,
            ..prefs
        };
        let off = Scene {
            attention: false,
            ..scene(2, 1)
        };
        for w in [scene(2, 1).work(&deaf), off.work(&prefs)] {
            let w = w.unwrap();
            assert_eq!((w.working, w.waiting, w.needs), (2, 0, None));
        }
        assert_eq!(scene(0, 1).work(&deaf), None);

        // At the computer: only a phone that does not want to be left alone.
        let there = Scene {
            at_computer: true,
            ..scene(2, 1)
        };
        let loud = PushPrefs {
            quiet: Some(false),
            ..prefs
        };
        assert_eq!(there.work(&prefs), None);
        assert!(there.work(&loud).is_some());
    }
}
