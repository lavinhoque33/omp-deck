//! Whether the user is at this computer: the pushes to a phone wait while they are
//! (`engine/phone_push.rs`).
//!
//! Only two facts are read, never what was typed: whether the keyboard and pointer have been
//! still for [`THRESHOLD`], and whether the screen is locked. Where neither can be had (no
//! graphical login, a desktop without the interfaces) the state is [`State::Unknown`] and
//! nothing waits.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::notifications::Wake;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

/// This long without keyboard or pointer input and the user has left.
const THRESHOLD: Duration = Duration::from_secs(60);
/// How often a source that must be asked is asked while the user is away.
#[cfg(any(target_os = "linux", windows))]
const AWAY_POLL: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Unknown,
    Here,
    Away {
        /// The last sign of the user: their last input, or the moment the screen was locked.
        since: Instant,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Input {
    Unknown,
    Active,
    Idle(Instant),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Facts {
    input: Input,
    locked: Option<Instant>,
}

impl Facts {
    fn state(self) -> State {
        match (self.input, self.locked) {
            (Input::Idle(since), Some(locked)) => State::Away {
                since: since.min(locked),
            },
            (Input::Idle(since), None) | (_, Some(since)) => State::Away { since },
            (Input::Active, None) => State::Here,
            (Input::Unknown, None) => State::Unknown,
        }
    }
}

/// What the sources report; a change of the state wakes the engine.
struct Shared {
    facts: Mutex<Facts>,
    wake: Wake,
}

impl Shared {
    fn new(wake: Wake) -> Arc<Shared> {
        Arc::new(Shared {
            facts: Mutex::new(Facts {
                input: Input::Unknown,
                locked: None,
            }),
            wake,
        })
    }

    fn state(&self) -> State {
        self.facts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .state()
    }

    fn update(&self, change: impl FnOnce(&mut Facts)) {
        let mut facts = self.facts.lock().unwrap_or_else(PoisonError::into_inner);
        let before = facts.state();
        change(&mut facts);
        let changed = facts.state() != before;
        drop(facts);
        if changed {
            (self.wake)();
        }
    }

    fn input(&self, input: Input) {
        self.update(|f| f.input = input);
    }

    /// Windows needs none: there a locked screen is still input.
    #[cfg(any(target_os = "linux", test))]
    fn locked(&self, locked: bool) {
        // A second report of the same lock keeps its first moment.
        self.update(|f| f.locked = locked.then(|| f.locked.unwrap_or_else(Instant::now)));
    }

    /// Follows a source that only answers how long the input has been still, until it fails.
    /// Asked again when the user could have left at the earliest, so rarely while they work.
    #[cfg(any(target_os = "linux", windows))]
    fn follow(&self, mut idle: impl FnMut() -> Option<Duration>) {
        while let Some(still) = idle() {
            let pause = if still >= THRESHOLD {
                self.idle_for(still);
                AWAY_POLL
            } else {
                self.input(Input::Active);
                (THRESHOLD - still).max(Duration::from_secs(1))
            };
            std::thread::sleep(pause);
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    fn idle_for(&self, still: Duration) {
        self.update(|f| {
            // The same absence, asked again: its start does not move.
            if !matches!(f.input, Input::Idle(_)) {
                let now = Instant::now();
                f.input = Input::Idle(now.checked_sub(still).unwrap_or(now));
            }
        });
    }
}

/// The watch of this computer's input and lock screen. It runs for the rest of the process.
pub struct Presence(Arc<Shared>);

/// Tests only (`test-push-loopback` builds, which never look at the real desktop): the file
/// holding `here`, `away` or nothing.
pub const TEST_FILE_ENV: &str = "OMP_DECK_TEST_PRESENCE";

impl Presence {
    pub fn start(wake: Wake) -> Presence {
        let shared = Shared::new(wake);
        if cfg!(feature = "test-push-loopback") {
            if let Some(path) = std::env::var_os(TEST_FILE_ENV) {
                let shared = shared.clone();
                spawn("test", move || follow_file(&shared, path.as_ref()));
            }
            return Presence(shared);
        }
        #[cfg(target_os = "linux")]
        linux::start(&shared);
        #[cfg(windows)]
        {
            let shared = shared.clone();
            spawn("input", move || shared.follow(windows::idle));
        }
        Presence(shared)
    }

    pub fn state(&self) -> State {
        self.0.state()
    }
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name(format!("presence-{name}"))
        .spawn(f);
    if let Err(e) = spawned {
        log::warn!("cannot watch whether the user is at the computer: {e}");
    }
}

fn follow_file(shared: &Shared, path: &std::path::Path) {
    loop {
        let input = match std::fs::read_to_string(path).unwrap_or_default().trim() {
            "here" => Input::Active,
            "away" => match shared.state() {
                State::Away { since } => Input::Idle(since),
                _ => Input::Idle(Instant::now()),
            },
            _ => Input::Unknown,
        };
        shared.input(input);
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[test]
    fn a_locked_screen_or_still_input_is_an_absence_that_starts_once() {
        let wakes = Arc::new(AtomicU32::new(0));
        let counted = wakes.clone();
        let shared = Shared::new(Arc::new(move || {
            counted.fetch_add(1, Ordering::Relaxed);
        }));
        assert_eq!(shared.state(), State::Unknown);
        shared.input(Input::Active);
        assert_eq!(shared.state(), State::Here);

        shared.idle_for(THRESHOLD);
        let State::Away { since } = shared.state() else {
            panic!("still input is an absence");
        };
        assert!(since.elapsed() >= THRESHOLD);
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
        shared.idle_for(THRESHOLD + AWAY_POLL);
        assert_eq!(shared.state(), State::Away { since });
        assert_eq!(wakes.load(Ordering::Relaxed), 2, "nothing changed");

        shared.locked(true);
        shared.input(Input::Active);
        let State::Away { since: locked } = shared.state() else {
            panic!("a locked screen is an absence whatever is typed into it");
        };
        shared.locked(true);
        assert_eq!(shared.state(), State::Away { since: locked });
        shared.locked(false);
        assert_eq!(shared.state(), State::Here);
    }
}
